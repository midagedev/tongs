#![cfg(test)]
//! One turn, calls and their slips, limits, counts in each mode, a cut and an in-stream error, resume, busy, and the
//! harness's own refusals.

use std::sync::Arc;

use tongs_core::engine::{CancellationToken, Engine, EngineError};
use tongs_core::entry::{Ended, EntryBody, Kind, NoteKind, ToolResult};
use tongs_core::events::{CallOutcome, Event};
use tongs_core::ids::SeqIds;
use tongs_core::journal::JournalError;
use tongs_core::outcome::{Reused, Verdict};
use tongs_core::run::{
    ConfigError, EventCapacity, Harness, HarnessConfig, Limits, RunError, Session, SessionError,
    SessionSpec, Stop, UserInput,
};
use tongs_core::store::{Durability, MemStore, Store};
use tongs_core::units::Tokens;

use super::support::{
    End, Failing, Recording, Scripted, Step, drain, engine_id, http, kinds, rig, server_error,
    within,
};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

#[tokio::test]
async fn a_prompt_is_one_turn_journaled_with_its_digest_counts_and_verdict() {
    let rig = rig().build(vec![Step::reply(&["Hel", "lo."]).usage(30, 0)]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("You are terse."))
        .await
        .unwrap();
    let end = session.prompt(typed("Hi."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 1));

    let entries = rig.entries(session.id()).await;
    assert_eq!(kinds(&entries), ["header", "user", "assistant"]);
    assert_eq!(end.last, entries[2]);
    let EntryBody::Assistant(assistant) = &entries[2].body else {
        panic!("an assistant entry");
    };
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(assistant.request.digest, seen[0].digest);
    assert_eq!(assistant.request.messages, 2);
    assert_eq!(assistant.request.engine, engine_id());
    assert_eq!(assistant.answer.text, "Hello.");
    assert_eq!(
        assistant.usage.reused,
        Reused::Reported {
            prompt: Tokens::new(30),
            cached: Tokens::new(0)
        }
    );
    assert_eq!(assistant.verdict, Verdict::NoFloor);
    assert_eq!(entries[2].parent, Some(entries[1].id));
}

#[tokio::test]
async fn an_input_of_parts_is_one_user_message() {
    let rig = rig().build(vec![Step::reply(&["ok"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let input = typed("first").and("second", tongs_core::entry::Origin::Attachment);
    session.prompt(input, token()).await.unwrap();
    let entries = rig.entries(session.id()).await;
    assert_eq!(kinds(&entries), ["header", "user", "user", "assistant"]);
    // No system text: the request is the one merged user message.
    assert_eq!(rig.engine.seen()[0].messages, 1);
    assert!(rig.engine.seen()[0].last.contains("first\\n\\nsecond"));
}

#[tokio::test]
async fn each_call_gets_unknown_tool_and_two_slips_in_a_row_end_the_run() {
    let rig = rig().build(vec![
        Step::reply(&["Reading."]).calls(&[("c1", "read")]),
        Step::reply(&[]).calls(&[("c2", "write"), ("c3", "read")]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Fix it."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::SlipLimit, 2));

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "user",
            "assistant",
            "tool",
            "assistant",
            "tool",
            "tool"
        ]
    );
    assert_eq!(end.last, entries[6]);
    for (at, call) in [(3, "c1"), (5, "c2"), (6, "c3")] {
        let EntryBody::Tool(tool) = &entries[at].body else {
            panic!("a tool entry");
        };
        assert_eq!(tool.call.as_str(), call);
        let ToolResult::Error { name, message } = &tool.result else {
            panic!("a named error");
        };
        assert_eq!(name.as_str(), "unknown_tool");
        assert!(
            message.starts_with("there is no tool named "),
            "the entry keeps the text after the name, which the tool message writes first: {message}"
        );
    }
    // The second request carries the first turn's call and its result, the error's name written once.
    let seen = rig.engine.seen();
    assert_eq!(seen[1].messages, 3);
    assert!(seen[1].last.contains("\"tool_call_id\":\"c1\""));
    assert!(
        seen[1]
            .last
            .contains(r#""content":"unknown_tool: there is no tool named \"read\". "#),
        "the model reads the name once, then the text: {}",
        seen[1].last
    );
    rig.path_is_whole(session.id()).await;

    let slips: Vec<String> = drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::Slip { call, error, .. } = event {
                Some(format!("{call}:{error}"))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        slips,
        ["c1:unknown_tool", "c2:unknown_tool", "c3:unknown_tool"]
    );
}

#[tokio::test]
async fn a_slip_then_an_answer_ends_the_turn() {
    let rig = rig().build(vec![
        Step::reply(&[]).calls(&[("c1", "read")]),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session.prompt(typed("Go."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
}

#[tokio::test]
async fn the_turn_limit_asks_once_more_after_a_note_and_the_answer_ends_the_run() {
    let limits = Limits {
        turns: 2,
        slips: 10,
        ..Limits::default()
    };
    let rig = rig().limits(limits).build(vec![
        Step::reply(&[]).calls(&[("c1", "read")]),
        Step::reply(&[]).calls(&[("c2", "read")]),
        Step::reply(&["Done: nothing. Not done: all. Next: ask."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Go."), token()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::TurnLimit, 3),
        "the run ends as its limit ends it, after the one request past it"
    );
    assert_eq!(rig.engine.left(), 0, "the third request was made");
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 3, "two turns and the last one");
    let note = "Context from tongs, not from the user: this run has reached its limit of 2 turns. Do not call a tool. \
                Say what is done, what is not, and the next step.";
    assert!(
        seen[2].last.contains(note),
        "the third request ends with the limit note: {}",
        seen[2].last
    );
    assert!(
        !seen[1].last.contains("reached its limit"),
        "the second request carries no limit note"
    );
    let EntryBody::Assistant(answer) = &end.last.body else {
        panic!("the run's last entry is the last turn's answer");
    };
    assert_eq!(
        answer.answer.text,
        "Done: nothing. Not done: all. Next: ask."
    );
    let noted: Vec<_> = drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::Noted { note, text, .. } = event {
                Some((note, text.to_string()))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        noted,
        vec![(NoteKind::Limit, note.to_owned())],
        "one note event, of the limit kind, with the text as sent"
    );
    rig.path_is_whole(session.id()).await;
}

#[tokio::test]
async fn a_call_in_the_last_turn_is_answered_turn_limit_and_nothing_runs() {
    let limits = Limits {
        turns: 1,
        slips: 10,
        ..Limits::default()
    };
    let rig = rig().limits(limits).build(vec![
        Step::reply(&[]).calls(&[("c1", "read")]),
        Step::reply(&["Still going."]).calls(&[("c2", "read"), ("c3", "list")]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Go."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::TurnLimit, 2));
    let entries = rig.entries(session.id()).await;
    let errors: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Tool(tool) = &entry.body
                && let ToolResult::Error { name, .. } = &tool.result
            {
                Some(name.as_str().to_owned())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        errors,
        ["unknown_tool", "turn_limit", "turn_limit"],
        "the first turn's call was a slip as before; each call of the last turn is turn_limit, never looked up or planned"
    );
    assert_eq!(
        entries.last().map(|entry| entry.kind()),
        Some(Kind::Tool),
        "the run ends on the last call's result"
    );
    let finished: Vec<_> = drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::CallFinished { call, outcome, .. } = event {
                Some((call.as_str().to_owned(), outcome))
            } else {
                None
            }
        })
        .collect();
    let last_two: Vec<_> = finished.iter().rev().take(2).collect();
    for (call, outcome) in last_two {
        let CallOutcome::Failed { error, refusal, .. } = outcome else {
            panic!("{call} failed by name: {outcome:?}");
        };
        assert_eq!(
            error.as_str(),
            "turn_limit",
            "{call} is refused by the limit"
        );
        assert!(
            refusal
                .to_string()
                .starts_with("turn_limit: the run reached its limit of 1 turns"),
            "a person reads the limit in the refusal's grammar: {refusal}"
        );
    }
    rig.path_is_whole(session.id()).await;
}

#[tokio::test]
async fn an_answer_that_ends_on_its_own_before_the_limit_writes_no_limit_note() {
    let limits = Limits {
        turns: 2,
        ..Limits::default()
    };
    let rig = rig().limits(limits).build(vec![
        Step::reply(&[]).calls(&[("c1", "read")]),
        Step::reply(&["All done."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Go."), token()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    assert!(
        !drain(&mut events)
            .iter()
            .any(|event| matches!(event, Event::Noted { .. })),
        "a run that ended on its own wrote no note"
    );
}

#[tokio::test]
async fn a_length_finish_stops_length() {
    // PIN(2026-12-13): a cut answer is asked to go on twice in a row (design §6.3), so the length stop is the third cut
    // (red before this re-pin: the go-on request found no step). `run_api/cuts.rs` holds the go-on itself.
    let rig = rig().build(vec![
        Step::reply(&["It was a"]).finish("length"),
        Step::reply(&[" dark and"]).finish("length"),
        Step::reply(&[" stormy"]).finish("length"),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session
        .prompt(typed("Tell a story."), token())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::Length);
    assert_eq!(Stop::Length.name(), "length");
}

#[tokio::test]
async fn counts_in_each_mode_reach_the_entry_and_the_event() {
    let rig = rig().build(vec![
        Step::reply(&["a"]).usage(30, 12),
        Step::reply(&["b"]).timings(4, 40),
        Step::reply(&["c"]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    for text in ["one", "two", "three"] {
        session.prompt(typed(text), token()).await.unwrap();
    }
    let entries = rig.entries(session.id()).await;
    let reused: Vec<Reused> = entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Assistant(assistant) = &entry.body {
                Some(assistant.usage.reused)
            } else {
                None
            }
        })
        .collect();
    let r = |prompt, cached| Reused::Reported {
        prompt: Tokens::new(prompt),
        cached: Tokens::new(cached),
    };
    assert_eq!(reused, [r(30, 12), r(44, 40), Reused::NotReported]);
    let rereads: Vec<Option<Tokens>> = drain(&mut events)
        .into_iter()
        .filter_map(|event| {
            if let Event::TurnEnded { reread, .. } = event {
                Some(reread)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(rereads, [Some(Tokens::new(18)), Some(Tokens::new(4)), None]);
}

#[tokio::test]
async fn a_cut_stream_journals_a_partial_and_resume_sends_the_list_again() {
    let rig = rig()
        .reuse("live-append:1", tongs_core::facts::Tenancy::Exclusive)
        .build(vec![
            Step::reply(&["The ", "sea"]).ending(End::Cut),
            Step::reply(&["The sea is deep."]).usage(40, 39),
        ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let error = session
        .prompt(typed("Describe the sea."), token())
        .await
        .unwrap_err();
    assert!(matches!(
        &error,
        RunError::Engine(EngineError::StreamCut { partial }) if partial.text == "The sea"
    ));
    assert!(error.to_string().starts_with("stream_cut: "));
    let entries = rig.entries(session.id()).await;
    assert_eq!(kinds(&entries), ["header", "user", "partial"]);
    let EntryBody::Partial(partial) = &entries[2].body else {
        panic!("a partial entry");
    };
    assert_eq!(partial.ended, Ended::Cut);
    assert_eq!(partial.answer.text, "The sea");
    assert_eq!(entries[2].parent, Some(entries[1].id));

    let end = session.resume_run(token()).await.unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    let seen = rig.engine.seen();
    assert_eq!(seen[1].digest, seen[0].digest, "an exact repeat");
    let EntryBody::Assistant(assistant) = &end.last.body else {
        panic!("an assistant entry");
    };
    // c = P for the repeat; the floor is P − slack.
    assert_eq!(
        assistant.verdict,
        Verdict::Met {
            floor: Tokens::new(39),
            cached: Tokens::new(39)
        }
    );
}

#[tokio::test]
async fn an_in_stream_error_journals_a_partial_naming_it() {
    let error = server_error("server_error", "out of memory");
    let rig = rig().build(vec![
        Step::reply(&["Par"]).ending(End::Error(error.clone())),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let failed = session.prompt(typed("Go."), token()).await.unwrap_err();
    assert!(matches!(
        &failed,
        RunError::Engine(EngineError::StreamError { .. })
    ));
    assert!(failed.to_string().starts_with("stream_error: "));
    let entries = rig.entries(session.id()).await;
    let EntryBody::Partial(partial) = &entries[2].body else {
        panic!("a partial entry");
    };
    assert_eq!(partial.ended, Ended::StreamError { error });
    assert_eq!(partial.answer.text, "Par");
}

#[tokio::test]
async fn resume_needs_a_path_that_ends_in_a_user_or_tool_entry() {
    let rig = rig().build(vec![Step::reply(&["ok"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let error = session.resume_run(token()).await.unwrap_err();
    assert!(matches!(
        error,
        RunError::NothingToResume {
            last: Kind::Header,
            ..
        }
    ));
    session.prompt(typed("Hi."), token()).await.unwrap();
    let error = session.resume_run(token()).await.unwrap_err();
    assert!(matches!(
        error,
        RunError::NothingToResume {
            last: Kind::Assistant,
            ..
        }
    ));
    assert!(error.to_string().starts_with("nothing_to_resume: "));
}

#[tokio::test]
async fn a_call_from_a_clone_while_a_run_is_on_is_busy_and_never_waits() {
    let rig = rig().build(vec![Step::hang(&["The "])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    let cancel = token();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(typed("Describe the sea."), cancel).await }
    });
    // The run is streaming once its first delta is an event.
    within(async { while !matches!(events.next().await, Some(Event::TextDelta { .. })) {} }).await;

    let other = session.clone();
    assert!(matches!(
        other.prompt(typed("And?"), token()).await,
        Err(RunError::Busy { session: id }) if id == session.id()
    ));
    assert!(matches!(
        other.resume_run(token()).await,
        Err(RunError::Busy { .. })
    ));
    // Readers and the id never touch the run's state.
    let _late = other.events();
    assert_eq!(other.id(), session.id());

    cancel.cancel();
    let end = run.await.unwrap().unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 1));
    // The refused calls wrote nothing.
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "partial"]
    );
}

#[tokio::test]
async fn a_session_open_elsewhere_is_locked() {
    let rig = rig().build(vec![]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let error = rig.harness.open_session(&session.id()).await.unwrap_err();
    assert!(matches!(error, SessionError::Locked { session: id, .. } if id == session.id()));
    assert!(error.to_string().starts_with("locked: "));
    drop(session);
    let id = rig.store.list().await.unwrap()[0];
    rig.harness.open_session(&id).await.unwrap();
}

#[tokio::test]
async fn the_harness_refuses_a_configuration_it_cannot_run() {
    let config = || HarnessConfig::new(Arc::new(MemStore::new()), Arc::new(SeqIds::new()));
    assert!(matches!(Harness::new(config()), Err(ConfigError::NoEngine)));
    let twice = config()
        .engine(Scripted::new(vec![]) as Arc<dyn Engine>)
        .engine(Scripted::new(vec![]) as Arc<dyn Engine>);
    assert!(matches!(
        Harness::new(twice),
        Err(ConfigError::DuplicateEngine { engine }) if engine == engine_id()
    ));
    assert!(matches!(
        EventCapacity::new(0),
        Err(ConfigError::EventCapacity { given: 0, .. })
    ));
    assert!(EventCapacity::new(EventCapacity::MAX + 1).is_err());
    assert_eq!(EventCapacity::new(8).unwrap().get(), 8);

    let rig = rig().build(vec![]);
    let mut other = engine_id();
    other.fingerprint = "another".into();
    let error = rig
        .harness
        .new_session(SessionSpec::new().engine(other))
        .await
        .unwrap_err();
    assert!(matches!(error, SessionError::UnknownEngine { .. }));
    assert!(error.to_string().starts_with("unknown_engine: "));
}

#[test]
fn the_handles_and_the_run_future_cross_threads() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>(_: &T) {}
    send_sync::<Harness>();
    send_sync::<Session>();
    send_sync::<RunError>();
    let rig = rig().build(vec![]);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let session = runtime
        .block_on(rig.harness.new_session(SessionSpec::new()))
        .unwrap();
    let prompt = session.prompt(typed("Hi."), token());
    send(&prompt);
    let resume = session.resume_run(token());
    send(&resume);
    send(&session.events());
}

#[tokio::test]
async fn the_runs_last_write_is_synced_however_it_ends() {
    let cases: [(&str, Vec<Step>, usize); 5] = [
        ("end_turn", vec![Step::reply(&["Hi."])], 2),
        (
            "slip_limit",
            vec![
                Step::reply(&[]).calls(&[("c1", "read")]),
                Step::reply(&[]).calls(&[("c2", "read")]),
            ],
            5,
        ),
        ("cut", vec![Step::reply(&["Par"]).ending(End::Cut)], 2),
        (
            "refused",
            vec![Step::refuse(http(500, "server_error", None))],
            1,
        ),
        (
            "context_full",
            vec![Step::refuse(http(400, "exceed_context_size_error", None))],
            1,
        ),
    ];
    for (name, steps, entries) in cases {
        let store = Recording::new();
        let rig = rig()
            .store(Arc::clone(&store) as Arc<dyn Store>)
            .build(steps);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        // The outcome does not matter here, only the last write.
        let _ended = session.prompt(typed("Go."), token()).await;
        let appends = store.appends();
        let written: Vec<&(usize, Durability)> =
            appends.iter().filter(|(len, _)| *len > 0).collect();
        assert_eq!(written.len(), entries, "{name}");
        assert_eq!(
            appends.last().map(|&(_, durability)| durability),
            Some(Durability::Synced),
            "{name}"
        );
    }
}

#[tokio::test]
async fn a_run_a_store_failure_ends_still_syncs_the_lines_it_had_written() {
    let store = Failing::new();
    // The input and the answer are written; the slip's `tool` entry, the third append, is refused by the disk.
    store.fail_on(3);
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .build(vec![
            Step::reply(&[]).calls(&[("c1", "read")]),
            Step::reply(&["Fine."]),
        ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let error = session.prompt(typed("Go."), token()).await.unwrap_err();
    assert!(
        matches!(error, RunError::Journal(JournalError::Store(_))),
        "the run's own failure is what is returned: {error}"
    );
    let appends = store.appends();
    assert_eq!(
        appends.len(),
        4,
        "the input, the answer, the refused write, and then the run's closing sync: {appends:?}"
    );
    assert_eq!(
        appends.last(),
        Some(&(0, Durability::Synced)),
        "the two lines written before the failure are made durable though the journal is unsettled: a sync writes no \
         line, so it cannot tear one (design §3.3: a run's last entry is synced however the run ends)"
    );

    // The next call settles the journal first, and goes on.
    let end = session.prompt(typed("Again."), token()).await.unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    rig.path_is_whole(session.id()).await;
}

#[tokio::test]
async fn session_extra_fields_flow_to_wire_survive_reopen_and_reject_budget_collision() {
    use std::collections::BTreeMap;
    use tongs_core::wire::{BudgetField, ExtraField, Reasoning, ReasoningBudget, WireError};

    let rig = rig().build(vec![
        Step::reply(&["First."]),
        Step::reply(&["Second."]),
        Step::reply(&["Third."]),
    ]);
    let spec = SessionSpec::new()
        .extra_field(
            ExtraField::new("output_lang").unwrap(),
            serde_json::json!("ko"),
        )
        .extra_field(
            ExtraField::new("timings_per_token").unwrap(),
            serde_json::json!(true),
        )
        .extra_field(
            ExtraField::new("response_format").unwrap(),
            serde_json::json!({"type": "json_object"}),
        );
    let session = rig.harness.new_session(spec).await.unwrap();
    let id = session.id();
    session.prompt(typed("One."), token()).await.unwrap();

    // Update extra fields on the live session before the second turn.
    let mut updated = BTreeMap::new();
    updated.insert(
        ExtraField::new("cache").unwrap(),
        serde_json::json!({"mode": "prefix"}),
    );
    session.set_extra_fields(updated.clone()).unwrap();
    assert_eq!(
        session.extra_fields().unwrap(),
        updated,
        "extra_fields returns what set_extra_fields installed"
    );
    session.prompt(typed("Two."), token()).await.unwrap();

    // Reopen restores the last request's extra fields from the journal.
    drop(session);
    let reopened = rig.harness.open_session(&id).await.unwrap();
    assert_eq!(
        reopened.extra_fields().unwrap(),
        updated,
        "reopening a session restores the last request's extra fields"
    );
    reopened.prompt(typed("Three."), token()).await.unwrap();

    let sent = rig.engine.seen();
    assert_eq!(sent.len(), 3, "three turns sent three requests");
    let first_body: serde_json::Value = serde_json::from_slice(&sent[0].body).unwrap();
    assert_eq!(
        first_body["output_lang"], "ko",
        "turn 1 sends output_lang extra field"
    );
    assert_eq!(
        first_body["timings_per_token"], true,
        "turn 1 sends timings_per_token extra field"
    );
    assert_eq!(
        first_body["response_format"]["type"], "json_object",
        "turn 1 sends response_format extra field"
    );
    let second_body: serde_json::Value = serde_json::from_slice(&sent[1].body).unwrap();
    assert_eq!(
        second_body["cache"]["mode"], "prefix",
        "turn 2 sends updated cache extra field"
    );
    assert!(
        second_body.get("output_lang").is_none(),
        "turn 2 drops replaced output_lang extra field"
    );
    let third_body: serde_json::Value = serde_json::from_slice(&sent[2].body).unwrap();
    assert_eq!(
        third_body["cache"]["mode"], "prefix",
        "turn 3 after reopen keeps cache extra field from the journal"
    );

    // Colliding with a custom budget_field is refused by new_session, set_extra_fields, and set_reasoning.
    let collision_spec = SessionSpec::new()
        .reasoning(Reasoning {
            effort: None,
            thinking: None,
            budget: Some(ReasoningBudget::Tokens(512)),
            budget_field: Some(BudgetField::new("custom_budget").unwrap()),
        })
        .extra_field(
            ExtraField::new("custom_budget").unwrap(),
            serde_json::json!(1024),
        );
    let Err(err) = rig.harness.new_session(collision_spec).await else {
        panic!("collision rejected by new_session");
    };
    assert!(
        matches!(err, SessionError::Wire(WireError::BadExtraField { .. })),
        "new_session rejects budget_field collision: {err}"
    );

    let err = reopened
        .set_reasoning(Reasoning {
            effort: None,
            thinking: None,
            budget: Some(ReasoningBudget::Tokens(512)),
            budget_field: Some(BudgetField::new("cache").unwrap()),
        })
        .unwrap_err();
    assert!(
        matches!(err, SessionError::Wire(WireError::BadExtraField { .. })),
        "set_reasoning rejects collision with existing extra field: {err}"
    );

    reopened
        .set_reasoning(Reasoning {
            effort: None,
            thinking: None,
            budget: Some(ReasoningBudget::Tokens(512)),
            budget_field: Some(BudgetField::new("custom_budget").unwrap()),
        })
        .unwrap();
    let mut colliding = BTreeMap::new();
    colliding.insert(
        ExtraField::new("custom_budget").unwrap(),
        serde_json::json!(999),
    );
    let err = reopened.set_extra_fields(colliding).unwrap_err();
    assert!(
        matches!(err, SessionError::Wire(WireError::BadExtraField { .. })),
        "set_extra_fields rejects collision with active budget_field: {err}"
    );
}
