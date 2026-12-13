#![cfg(test)]
//! The answer the person stops goes with their next message (design §3.1 `cut`, §3.4, §6.2): the first prompt after a
//! cancelled answer with text writes a `cut` entry on the path, and the request after it lists the answer as an
//! assistant message and the person's note that they stopped it, joined to the new text. Every request after that extends
//! the one before it, and a reopened session sends the same bytes with the same verdicts. A stop that is not carried is a
//! `partial` that stays off the path, as it always was.

use std::sync::Arc;

use serde_json::Value;
use tongs_core::compaction::Kept;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, HeadName, Kind};
use tongs_core::events::{Event, EventStream};
use tongs_core::facts::Tenancy;
use tongs_core::ids::SessionId;
use tongs_core::run::{RunEnd, RunError, Session, SessionSpec, Stop, UserInput};
use tongs_core::store::Store;
use tongs_core::units::Tokens;
use tongs_core::wire::{ReasoningRule, WireProfile};

use super::support::{
    End, Failing, Holding, Rig, RigBuilder, Step, TempDir, drain, event_verdicts, kinds, rig,
    server_error, tool_spec, within,
};

/// What the person tells the model of an answer they stopped, as the wire carries it: the words of the entry, written out
/// here so a change to them fails a test and not only the golden.
const NOTE: &str =
    "I stopped your last answer before you had finished it; it ends where I stopped it.";

/// What the note adds when the stopped answer had begun a tool call.
const CALL_NOTE: &str = "A tool call you had begun was cut off and did not run.";

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

/// The messages of a request body, each as a JSON value.
fn messages(body: &[u8]) -> Vec<Value> {
    let value: Value = serde_json::from_slice(body).expect("the request body is JSON");
    value["messages"]
        .as_array()
        .expect("the body has messages")
        .clone()
}

/// The role and the content of a message.
fn say(message: &Value) -> (String, String) {
    (
        message["role"].as_str().unwrap_or_default().to_owned(),
        message["content"].as_str().unwrap_or_default().to_owned(),
    )
}

/// The `messages` of a body as the bytes each was written in, for a byte-for-byte comparison.
fn raw_messages(body: &[u8]) -> Vec<String> {
    #[derive(serde::Deserialize)]
    struct Body<'a> {
        #[serde(borrow)]
        messages: Vec<&'a serde_json::value::RawValue>,
    }
    let parsed: Body<'_> = serde_json::from_slice(body).expect("the request body is JSON");
    parsed
        .messages
        .iter()
        .map(|message| message.get().to_owned())
        .collect()
}

/// A prompt run until `ready` matches an event, then cancelled by its token; the end it returns.
async fn stopped_on(session: &Session, text: &str, ready: fn(&Event) -> bool) -> RunEnd {
    let mut events = session.events();
    // The first reader of a session gets its backlog: what came before this run is not counted.
    drain(&mut events);
    let cancel = CancellationToken::new();
    let run = tokio::spawn({
        let (session, cancel, text) = (session.clone(), cancel.clone(), text.to_owned());
        async move { session.prompt(UserInput::typed(text), cancel).await }
    });
    within(wait(&mut events, ready)).await;
    cancel.cancel();
    let end = run.await.unwrap().unwrap();
    assert_eq!(end.stop, Stop::Cancelled);
    end
}

/// Reads events until one matches `ready`.
async fn wait(events: &mut EventStream, ready: fn(&Event) -> bool) {
    loop {
        if let Some(event) = events.next().await
            && ready(&event)
        {
            return;
        }
    }
}

fn is_text(event: &Event) -> bool {
    matches!(event, Event::TextDelta { .. })
}

/// The script every test below starts from: a colour, then a description the token cuts after its second piece of text.
fn colours() -> Vec<Step> {
    vec![
        Step::reply(&["Red."]).usage(30, 0),
        Step::hang(&["The ", "sea ", "is ", "wide"]),
    ]
}

/// A session with a first turn answered and a second one stopped after a few pieces of text; the text that arrived.
async fn stopped(rig: &Rig) -> (Session, String) {
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session
        .prompt(typed("Name one primary colour."), token())
        .await
        .unwrap();
    stopped_on(&session, "Describe the sea.", is_text).await;
    let arrived = partial_text(&rig.entries(session.id()).await);
    assert!(
        !arrived.is_empty() && "The sea is wide".starts_with(&arrived),
        "what arrived is the start of the answer: {arrived:?}"
    );
    (session, arrived)
}

/// The text of the journal's last `partial` entry.
fn partial_text(entries: &[Arc<tongs_core::entry::Entry>]) -> String {
    entries
        .iter()
        .rev()
        .find_map(|entry| {
            if let EntryBody::Partial(partial) = &entry.body {
                Some(partial.answer.text.clone())
            } else {
                None
            }
        })
        .expect("a partial entry")
}

#[tokio::test]
async fn the_next_message_after_a_stop_goes_with_the_cut_answer_and_the_note_that_it_was_stopped() {
    let rig = rig().build({
        let mut steps = colours();
        steps.push(Step::reply(&["Blue."]).usage(60, 30));
        steps
    });
    let (session, arrived) = stopped(&rig).await;
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "assistant", "user", "partial"],
        "a stop writes the partial, off the path, and nothing more"
    );

    session
        .prompt(typed("And the sky?"), token())
        .await
        .unwrap();

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "user",
            "assistant",
            "user",
            "partial",
            "cut",
            "user",
            "assistant"
        ],
        "the prompt writes the cut entry before its own"
    );
    let (partial, cut) = (&entries[4], &entries[5]);
    let EntryBody::Cut(carried) = &cut.body else {
        panic!("a cut entry");
    };
    assert_eq!(
        carried.partial, partial.id,
        "it names the partial it repeats"
    );
    assert_eq!(carried.answer.text, arrived);
    assert_eq!(carried.calls, 0);
    assert_eq!(
        cut.parent, partial.parent,
        "the cut hangs off the entry the stopped request ended at, as the partial does"
    );

    // RED-FIRST (the prediction, written before the run): the third request lists the first turn, the stopped message,
    // the stopped answer as the model's own, and one user message that is the note, a blank line and the new text.
    let seen = rig.engine.seen();
    assert_eq!(seen.len(), 3);
    let sent: Vec<(String, String)> = messages(&seen[2].body).iter().map(say).collect();
    assert_eq!(
        sent,
        [
            ("user".to_owned(), "Name one primary colour.".to_owned()),
            ("assistant".to_owned(), "Red.".to_owned()),
            ("user".to_owned(), "Describe the sea.".to_owned()),
            ("assistant".to_owned(), arrived.clone()),
            ("user".to_owned(), format!("{NOTE}\n\nAnd the sky?")),
        ]
    );
    // The bytes, not the values: the last two messages as written.
    let raw = raw_messages(&seen[2].body);
    assert_eq!(
        raw[3],
        format!(
            r#"{{"role":"assistant","content":{}}}"#,
            serde_json::to_string(&arrived).unwrap()
        )
    );
    assert_eq!(
        raw[4],
        format!(r#"{{"role":"user","content":"{NOTE}\n\nAnd the sky?"}}"#)
    );
    // What it replaces is the old behaviour: the stopped question and the new one as one user message.
    assert!(
        !raw.iter()
            .any(|message| message.contains("Describe the sea.\\n\\nAnd the sky?")),
        "the two messages are no longer merged"
    );
}

/// The script of the next tests: [`colours`], then two turns the model answers, with counts.
fn long_script() -> Vec<Step> {
    let mut steps = colours();
    steps.push(Step::reply(&["Blue."]).usage(60, 30));
    steps.push(Step::reply(&["You are welcome."]).usage(90, 60));
    steps
}

/// The events of a run of the script, with the session closed and opened again before each of the two prompts after
/// the stop when `reopen`.
async fn play(builder: RigBuilder, reopen: bool) -> (Rig, SessionId, Vec<Event>) {
    let rig = builder.build(long_script());
    let (mut session, _) = stopped(&rig).await;
    let id = session.id();
    let mut events = session.events();
    let mut all = drain(&mut events);
    for text in ["And the sky?", "Thank you."] {
        if reopen {
            drop(session);
            session = rig.harness.open_session(&id).await.unwrap();
            events = session.events();
            all.extend(drain(&mut events));
        }
        session.prompt(typed(text), token()).await.unwrap();
        all.extend(drain(&mut events));
    }
    (rig, id, all)
}

fn floors(events: &[Event]) -> Vec<Option<u64>> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::TurnEnded { verdict, .. } = event {
                Some(verdict.floor().map(Tokens::get))
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn every_request_after_the_stop_extends_the_one_before_and_a_reopen_sends_the_same_bytes_and_verdicts()
 {
    for model in ["live-append:1", "live-append:4", "whole", "doubling:8"] {
        let (straight, _, on) = play(rig().reuse(model, Tenancy::Shared), false).await;
        let (reopened, _, again) = play(rig().reuse(model, Tenancy::Shared), true).await;
        let seen = straight.engine.seen();
        assert_eq!(
            seen.len(),
            4,
            "{model}: two turns, the stopped one, two more"
        );
        assert_eq!(
            seen,
            reopened.engine.seen(),
            "{model}: a reopen sends the same bytes"
        );
        assert_eq!(event_verdicts(&on), event_verdicts(&again), "{model}");
        assert_eq!(floors(&on), floors(&again), "{model}");

        // The series rule: request 4 lists request 3's messages byte for byte, then its answer as the engine sent it.
        let (third, fourth) = (raw_messages(&seen[2].body), raw_messages(&seen[3].body));
        assert_eq!(
            fourth[..third.len()],
            third[..],
            "{model}: the prefix did not move"
        );
        assert_eq!(
            fourth[third.len()],
            r#"{"role":"assistant","content":"Blue."}"#,
            "{model}: then the answer"
        );
        // And request 3 lists request 2's, the stopped one's, as it was sent: the cut answer follows it.
        let second = raw_messages(&seen[1].body);
        assert_eq!(
            third[..second.len()],
            second[..],
            "{model}: the stopped request's list is kept"
        );
    }
}

#[tokio::test]
async fn the_verdicts_are_the_ones_the_rule_gives_for_a_list_that_holds_the_cut_answer() {
    // Predicted before the run, from design §4.3 with live-append:1 shared. The events of `play` are those of its two
    // prompts after the stop. The one that carries the cut answer reads the first turn as its shared estimate c = 30 (the
    // stopped request reported no counts and adds none), so its floor is min(30, 60 - 1) = 30 and the engine cached 30
    // (`met`); the next one's estimate is that request's 60, floor min(60, 90 - 1) = 60, cached 60 (`met`).
    let (_, _, events) = play(rig().reuse("live-append:1", Tenancy::Shared), false).await;
    assert_eq!(event_verdicts(&events), ["met", "met"]);
    assert_eq!(floors(&events), [Some(30), Some(60)]);
}

/// The session of the tool-loop tests: a call answered with an error the model reads, then a second request stopped after
/// some text, so the partial hangs off the result; the session closed and opened again when `reopen`, then the prompt
/// `Go on.`. The rig after it.
async fn stopped_in_a_tool_loop(reopen: bool) -> Rig {
    let rig = rig().build(vec![
        Step::reply(&["<r1> let me look"]).calls(&[("c1", "read")]),
        Step::hang(&["It ", "says ", "hello"]),
        Step::reply(&["Fine."]).usage(80, 40),
    ]);
    let mut session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let mut seen = 0;
    let end = {
        let mut events = session.events();
        drain(&mut events);
        let cancel = CancellationToken::new();
        let run = tokio::spawn({
            let (session, cancel) = (session.clone(), cancel.clone());
            async move { session.prompt(typed("Read it."), cancel).await }
        });
        within(async {
            // The first text is the answer with the call; the stop comes after the second request's second piece.
            while seen < 3 {
                if let Some(Event::TextDelta { .. }) = events.next().await {
                    seen += 1;
                }
            }
        })
        .await;
        cancel.cancel();
        run.await.unwrap().unwrap()
    };
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 2));
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "assistant", "tool", "partial"]
    );
    if reopen {
        let id = session.id();
        drop(session);
        session = rig.harness.open_session(&id).await.unwrap();
    }
    session.prompt(typed("Go on."), token()).await.unwrap();
    rig
}

#[tokio::test]
async fn a_stop_inside_a_tool_loop_is_carried_after_the_result_the_loop_left_also_after_a_reopen() {
    let straight = stopped_in_a_tool_loop(false).await;
    let reopened = stopped_in_a_tool_loop(true).await;
    assert_eq!(
        straight.engine.seen(),
        reopened.engine.seen(),
        "a reopen between the stop and the message sends the same bytes"
    );
    let rig = straight;
    let ids = rig.store.list().await.unwrap();
    let entries = rig.entries(ids[0]).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "user",
            "assistant",
            "tool",
            "partial",
            "cut",
            "user",
            "assistant"
        ],
        "the cut follows the result the partial hangs off"
    );
    assert_eq!(entries[5].parent, Some(entries[3].id));
    let sent: Vec<(String, String)> = messages(&rig.engine.seen()[2].body)
        .iter()
        .map(say)
        .collect();
    let roles: Vec<&str> = sent.iter().map(|(role, _)| role.as_str()).collect();
    assert_eq!(roles, ["user", "assistant", "tool", "assistant", "user"]);
    assert!(
        sent[3].1.starts_with("It "),
        "the stopped answer: {:?}",
        sent[3]
    );
    assert_eq!(sent[4].1, format!("{NOTE}\n\nGo on."));
}

#[tokio::test]
async fn reasoning_goes_with_the_cut_answer_under_send_and_stays_out_under_drop() {
    for (rule, sent) in [(ReasoningRule::Send, true), (ReasoningRule::Drop, false)] {
        let rig = rig().build(vec![
            Step::hang(&["Maybe "]).reasoning(&["hmm "]),
            Step::reply(&["Ok."]),
        ]);
        let session = rig
            .harness
            .new_session(SessionSpec::new().wire(WireProfile {
                reasoning: rule,
                ..WireProfile::default()
            }))
            .await
            .unwrap();
        stopped_on(&session, "Think.", is_text).await;
        session.prompt(typed("Well?"), token()).await.unwrap();
        let carried = &messages(&rig.engine.seen()[1].body)[1];
        assert_eq!(carried["role"], "assistant");
        assert_eq!(
            carried.get("reasoning_content").and_then(Value::as_str),
            sent.then_some("hmm "),
            "{rule:?}: the same rule as a whole answer's"
        );
    }
}

#[tokio::test]
async fn a_tool_call_the_stop_cut_is_not_carried_and_the_note_says_it_did_not_run() {
    let rig = rig().build(vec![
        Step::reply(&["Let me look. "])
            .call_raw("c9", "read", r#"{"pa"#)
            .ending(End::Hang),
        Step::reply(&["Ok."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    stopped_on(&session, "Check it.", |event| {
        matches!(event, Event::CallArgs { .. })
    })
    .await;
    session.prompt(typed("Well?"), token()).await.unwrap();

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "partial", "cut", "user", "assistant"]
    );
    let EntryBody::Cut(cut) = &entries[3].body else {
        panic!("a cut entry");
    };
    assert_eq!(cut.calls, 1, "one call had begun");
    assert!(cut.answer.calls.is_empty(), "and none is carried");
    let sent = messages(&rig.engine.seen()[1].body);
    assert_eq!(sent[1].get("tool_calls"), None, "no call on the wire");
    assert_eq!(say(&sent[1]).1, "Let me look. ");
    assert_eq!(say(&sent[2]).1, format!("{NOTE} {CALL_NOTE}\n\nWell?"));
}

#[tokio::test]
async fn an_answer_with_no_text_is_not_carried_and_the_messages_merge_as_they_always_did() {
    for (what, step) in [
        ("cancelled while waiting", Step::hang(&[])),
        (
            "cancelled while thinking",
            Step::hang(&[]).reasoning(&["hmm "]),
        ),
        ("white space only", Step::hang(&["\n "])),
    ] {
        let rig = rig().build(vec![step, Step::reply(&["Ok."])]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        // The stop comes once the request was sent, whatever has arrived.
        stopped_on(&session, "Think.", |event| {
            matches!(event, Event::Waiting { .. })
        })
        .await;
        session.prompt(typed("Well?"), token()).await.unwrap();
        let entries = rig.entries(session.id()).await;
        assert_eq!(
            kinds(&entries),
            ["header", "user", "partial", "user", "assistant"],
            "{what}: no cut"
        );
        let sent = messages(&rig.engine.seen()[1].body);
        assert_eq!(sent.len(), 1, "{what}: one user message, as before");
        assert_eq!(say(&sent[0]).1, "Think.\n\nWell?", "{what}");
    }
}

#[tokio::test]
async fn an_answer_the_server_cut_or_broke_is_not_carried_as_one_the_person_stopped() {
    // The note says "I stopped your last answer": true only of a stop by the person. A stream that ended on its own keeps
    // its text in the `partial`, off the path, as it always did.
    for (what, ending) in [
        ("a stream cut", End::Cut),
        (
            "a stream error",
            End::Error(server_error("server_error", "boom")),
        ),
    ] {
        let rig = rig().build(vec![
            Step::reply(&["The ", "sea"]).ending(ending),
            Step::reply(&["Ok."]),
        ]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        let error = session
            .prompt(typed("Describe the sea."), token())
            .await
            .unwrap_err();
        assert!(!matches!(error, RunError::Journal(_)), "{what}: {error:?}");
        assert_eq!(
            kinds(&rig.entries(session.id()).await),
            ["header", "user", "partial"],
            "{what}"
        );
        session.prompt(typed("Well?"), token()).await.unwrap();
        assert_eq!(
            kinds(&rig.entries(session.id()).await),
            ["header", "user", "partial", "user", "assistant"],
            "{what}: no cut"
        );
        let sent = messages(&rig.engine.seen()[1].body);
        assert_eq!(sent.len(), 1, "{what}: one user message, as before");
        assert_eq!(say(&sent[0]).1, "Describe the sea.\n\nWell?", "{what}");
    }
}

#[tokio::test]
async fn a_branch_at_the_stopped_question_itself_goes_on_from_the_same_place_and_carries_it() {
    // The head entry is a side entry and the path's tip is still the question the partial hangs off: nothing moved.
    let rig = rig().build(vec![Step::hang(&["The ", "sea"]), Step::reply(&["Blue."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    stopped_on(&session, "Describe the sea.", is_text).await;
    let question = rig.entries(session.id()).await[1].id;
    session
        .branch(question, HeadName::new("same-place").unwrap())
        .await
        .unwrap();
    session
        .prompt(typed("And the sky?"), token())
        .await
        .unwrap();
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        [
            "header",
            "user",
            "partial",
            "head",
            "cut",
            "user",
            "assistant"
        ]
    );
}

#[tokio::test]
async fn a_resume_sends_the_stopped_list_again_and_carries_nothing() {
    let rig = rig().build({
        let mut steps = colours();
        steps.push(Step::reply(&["The sea is wide."]).usage(90, 30));
        steps
    });
    let (session, _) = stopped(&rig).await;
    session.resume_run(token()).await.unwrap();
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        [
            "header",
            "user",
            "assistant",
            "user",
            "partial",
            "assistant"
        ]
    );
    let seen = rig.engine.seen();
    assert_eq!(
        seen[2].digest, seen[1].digest,
        "the resume repeats the stopped request"
    );
}

#[tokio::test]
async fn a_command_between_the_stop_and_the_message_leaves_the_stop_uncarried() {
    // The command is written after the partial: the stop is no longer the last thing that happened, and the message goes
    // as it always did.
    let dir = TempDir::new("carry-command");
    let rig = rig()
        .tools(Arc::new(Holding::default()))
        .build(vec![Step::hang(&["The ", "sea"]), Step::reply(&["Ok."])]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    stopped_on(&session, "Describe the sea.", is_text).await;
    session.run_command("true", token()).await.unwrap();
    session.prompt(typed("Well?"), token()).await.unwrap();
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        [
            "header",
            "policy",
            "user",
            "partial",
            "command",
            "user",
            "assistant"
        ],
        "no cut after a command"
    );
}

#[tokio::test]
async fn a_prompt_that_wrote_the_cut_and_not_its_message_leaves_one_cut_for_the_next_prompt() {
    // The store refuses the prompt's second append: the cut is written and the user entry is not.
    let store = Failing::new();
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .build(vec![Step::hang(&["The ", "sea"]), Step::reply(&["Blue."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    stopped_on(&session, "Describe the sea.", is_text).await;
    store.fail_on(2);
    let error = session
        .prompt(typed("And the sky?"), token())
        .await
        .unwrap_err();
    assert!(matches!(error, RunError::Journal(_)), "{error:?}");
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "partial", "cut"],
        "the cut landed and the message did not"
    );

    session
        .prompt(typed("The sky, I said."), token())
        .await
        .unwrap();
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "partial", "cut", "user", "assistant"],
        "one cut: the second prompt found the path ending in it"
    );
    let sent = messages(&rig.engine.seen()[1].body);
    let roles: Vec<&str> = sent
        .iter()
        .map(|message| message["role"].as_str().unwrap_or_default())
        .collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    assert_eq!(say(&sent[2]).1, format!("{NOTE}\n\nThe sky, I said."));
}

#[tokio::test]
async fn a_compaction_between_the_stop_and_the_message_leaves_the_stop_uncarried() {
    let rig = rig().build({
        let mut steps = colours();
        steps.push(
            Step::reply(&["The user asked for a colour and it was named. Nothing else is open."])
                .usage(70, 0),
        );
        steps.push(Step::reply(&["Ok."]).usage(90, 0));
        steps
    });
    let (session, _) = stopped(&rig).await;
    session.compact(None, token()).await.unwrap();
    session.prompt(typed("Well?"), token()).await.unwrap();
    let entries = rig.entries(session.id()).await;
    assert!(
        !kinds(&entries).contains(&"cut"),
        "the compaction is the last thing that happened: {:?}",
        kinds(&entries)
    );
}

#[tokio::test]
async fn a_head_the_stopped_answer_is_not_on_does_not_carry_it() {
    let rig = rig().build(vec![
        Step::reply(&["Red."]).usage(30, 0),
        Step::hang(&["The ", "sea"]),
        Step::reply(&["Blue."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.prompt(typed("Name one."), token()).await.unwrap();
    let answer = rig.entries(session.id()).await[2].id;
    stopped_on(&session, "Describe the sea.", is_text).await;
    session
        .branch(answer, HeadName::new("elsewhere").unwrap())
        .await
        .unwrap();
    session.prompt(typed("Another."), token()).await.unwrap();
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        [
            "header",
            "user",
            "assistant",
            "user",
            "partial",
            "head",
            "user",
            "assistant"
        ],
        "no cut on a branch the stopped answer is not on"
    );
}

#[tokio::test]
async fn the_tree_shows_the_cut_answer_as_a_node_that_opens_no_turn_and_a_branch_may_start_at() {
    let rig = rig().build({
        let mut steps = colours();
        steps.push(Step::reply(&["Blue."]).usage(60, 30));
        steps
    });
    let (session, arrived) = stopped(&rig).await;
    session
        .prompt(typed("And the sky?"), token())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    let (cut, next) = (&entries[5], &entries[6]);
    assert_eq!((cut.kind(), next.kind()), (Kind::Cut, Kind::User));

    let view = session.tree().await.unwrap();
    let node = view.node(cut.id).expect("the cut is a node of the tree");
    assert_eq!(node.kind, Kind::Cut);
    assert_eq!(node.label, arrived, "labelled by the text it carries");
    assert_eq!(
        node.turn,
        view.node(entries[3].id).unwrap().turn,
        "the cut belongs to the turn it ends and opens none"
    );
    assert_eq!(view.node(next.id).unwrap().turn, node.turn + 1);
    assert!(node.is_branch_point(), "a branch may start at a cut answer");
}

#[tokio::test]
async fn a_path_that_ends_at_a_cut_answer_is_not_resumable_and_compacts_as_an_unfinished_turn() {
    let rig = rig().build({
        let mut steps = colours();
        steps.push(Step::reply(&["Blue."]).usage(60, 30));
        steps.push(Step::reply(&["The user asked for a colour and a description. Both were given and nothing is open."]).usage(70, 0));
        steps.push(Step::reply(&["Ok."]).usage(90, 0));
        steps
    });
    let (session, _) = stopped(&rig).await;
    session
        .prompt(typed("And the sky?"), token())
        .await
        .unwrap();
    // The path as a crash between the cut entry and the message would leave it: ending at the cut.
    let cut = rig.entries(session.id()).await[5].id;
    session
        .branch(cut, HeadName::new("at-cut").unwrap())
        .await
        .unwrap();
    let error = session.resume_run(token()).await.unwrap_err();
    assert!(
        matches!(
            error,
            RunError::NothingToResume {
                last: Kind::Cut,
                ..
            }
        ),
        "a cut answer is not a request to send again: {error:?}"
    );

    let mut events = session.events();
    drain(&mut events);
    session.compact(None, token()).await.unwrap();
    let compacted = drain(&mut events);
    let Some(Event::Compacted {
        summarized, kept, ..
    }) = compacted
        .iter()
        .find(|event| matches!(event, Event::Compacted { .. }))
    else {
        panic!("a compacted event");
    };
    assert_eq!(
        (*summarized, *kept),
        (1, Kept::Unfinished),
        "the answered turn is summarized; the stopped one is kept as it stands"
    );
    session.prompt(typed("Thanks."), token()).await.unwrap();
    let sent = messages(&rig.engine.seen().last().unwrap().body);
    let tail: Vec<(String, String)> = sent[sent.len() - 3..].iter().map(say).collect();
    assert_eq!(tail[0].0, "user");
    assert!(
        tail[0]
            .1
            .starts_with("[Summary of the earlier conversation")
            && tail[0].1.ends_with("\n\nDescribe the sea."),
        "the summary joins the stopped turn's own message: {:?}",
        tail[0].1
    );
    assert_eq!(tail[1].0, "assistant");
    assert_eq!(tail[2], ("user".to_owned(), format!("{NOTE}\n\nThanks.")));
}
