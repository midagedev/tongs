#![cfg(test)]
//! Every way a call fails is the model's next input or a named stop (design §6.2, §6.3, §6.4, §7.3), never a hang
//! and never a rewind: a tool's own error, arguments that do not parse or fit, a path outside the work folder, a
//! session with no folder granted, a rejection, an approver that cannot answer, a timeout, the repeat rule, and an
//! answer the engine could not read (one retry, then `unreadable`).

use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::engine::EngineError;
use tongs_core::entry::{EntryBody, ToolResult};
use tongs_core::events::{ApprovalAnswer, CallOutcome, Event, TurnEnd};
use tongs_core::run::{Limits, RunError, SessionSpec, Stop, UnreadableMark, UserInput};
use tongs_core::tools::{
    AllowAll, BoxFuture, Decision, Effect, Plan, Scripted as Answers, ShellConfig, ShellEnv, Tool,
    ToolCx, ToolError, ToolOutput, ToolSpec, Toolbox,
};
use tongs_core::units::Millis;
use tongs_core::workfolder::WorkFolder;

use super::support::{
    End, Step, TempDir, call_events, drain, kinds, result_of, rig, server_error, tool_spec, toolset,
};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn go() -> CancellationToken {
    CancellationToken::new()
}

#[tokio::test]
async fn a_tool_error_names_itself_once_to_the_model_and_in_full_to_a_person() {
    let dir = TempDir::new("tool-error");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "missing.txt"})),
        Step::reply(&["It is not there."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "a failed call is input, not a stop"
    );

    let entries = rig.entries(session.id()).await;
    let ToolResult::Error { name, message } = result_of(&entries, "c1") else {
        panic!("a named error");
    };
    assert!(
        !message.starts_with(name.as_str()),
        "the entry keeps the name apart: {message}"
    );
    let sent = &rig.engine.seen()[1].last;
    assert!(
        sent.contains(&format!(r#""content":"{name}: {message}""#)),
        "the model reads `<name>: <text>`, the name once: {sent}"
    );
    let refusal = drain(&mut events)
        .into_iter()
        .find_map(|event| {
            if let Event::CallFinished {
                outcome: CallOutcome::Failed { error, refusal, .. },
                ..
            } = event
            {
                Some((error, refusal))
            } else {
                None
            }
        })
        .unwrap();
    assert_eq!(refusal.0, name, "the event carries the same name");
    assert!(
        refusal.1.to_string().starts_with(&format!("{name}: ")),
        "and the person's text: {}",
        refusal.1
    );
}

#[tokio::test]
async fn arguments_that_do_not_parse_or_fit_are_slips_kept_as_the_server_sent_them() {
    let dir = TempDir::new("bad-arguments");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call_raw("c1", "read", r#"{"path": "a.txt""#),
        Step::reply(&[]).call("c2", "read", &json!({"file": "a.txt"})),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::SlipLimit, 2),
        "two turns with no usable call"
    );

    let entries = rig.entries(session.id()).await;
    let EntryBody::Assistant(first) = &entries[3].body else {
        panic!("an assistant entry");
    };
    assert_eq!(
        first.answer.calls[0].arguments, r#"{"path": "a.txt""#,
        "the arguments are the server's string, byte for byte"
    );
    for call in ["c1", "c2"] {
        let ToolResult::Error { name, .. } = result_of(&entries, call) else {
            panic!("a named error");
        };
        assert_eq!(name.as_str(), "bad_arguments", "{call}");
    }
    assert_eq!(
        call_events(&drain(&mut events)),
        [
            "slip c1 bad_arguments",
            "finished c1 bad_arguments",
            "slip c2 bad_arguments",
            "finished c2 bad_arguments"
        ],
        "a slip is never planned"
    );
}

#[tokio::test]
async fn a_path_outside_the_work_folder_is_answered_before_any_approval() {
    let dir = TempDir::new("outside");
    // No answers: a request would fail the run `approval_transport`.
    let answers = Arc::new(Answers::new(vec![]));
    let rig = rig().tools(Arc::clone(&answers) as _).build(vec![
        Step::reply(&[])
            .call("c1", "read", &json!({"path": "../secret.txt"}))
            .call(
                "c2",
                "write",
                &json!({"path": "../escape.txt", "content": "x"}),
            ),
        Step::reply(&["I stay inside."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Look around."), go()).await.unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "a refused path is usable input, not a slip"
    );
    let entries = rig.entries(session.id()).await;
    for call in ["c1", "c2"] {
        let ToolResult::Error { name, .. } = result_of(&entries, call) else {
            panic!("a named error");
        };
        assert_eq!(name.as_str(), "outside_work_folder", "{call}");
    }
    assert!(answers.asked().is_empty(), "the host was never asked");
    assert!(
        !dir.path().parent().unwrap().join("escape.txt").exists(),
        "nothing was written"
    );
    assert_eq!(
        call_events(&drain(&mut events)),
        [
            "finished c1 outside_work_folder",
            "finished c2 outside_work_folder"
        ],
        "neither a slip nor planned"
    );
}

#[tokio::test]
async fn a_tilde_path_means_the_home_folder_the_toolset_was_given_and_no_home_is_a_named_answer() {
    let dir = TempDir::new("tilde-home");
    std::fs::create_dir_all(dir.join("home")).unwrap();
    std::fs::create_dir_all(dir.join("proj")).unwrap();
    let home = dir.join("home");
    let calls = |first: &'static str| {
        vec![
            Step::reply(&[]).call("c1", "write", &json!({"path": first, "content": "x"})),
            Step::reply(&["Done."]),
        ]
    };
    let spec = || {
        SessionSpec::new()
            .tools(["write"])
            .work(WorkFolder::new([dir.join("proj")]).expect("grant proj"))
    };
    // With a home: `~/www/index.html` is in the home folder, outside the granted one, so it is answered before any approval.
    let answers = Arc::new(Answers::new(vec![]));
    let homed = toolset(Arc::clone(&answers) as _).home(home.to_str().unwrap());
    let homed_rig = rig().toolset(homed).build(calls("~/www/index.html"));
    let session = homed_rig.harness.new_session(spec()).await.unwrap();
    session.prompt(typed("Write it."), go()).await.unwrap();
    let entries = homed_rig.entries(session.id()).await;
    let ToolResult::Error { name, .. } = result_of(&entries, "c1") else {
        panic!("a named error");
    };
    assert_eq!(
        name.as_str(),
        "outside_work_folder",
        "the home is not granted"
    );
    assert!(answers.asked().is_empty(), "the host was never asked");
    // Without one: no folder named `~` is made, and the answer says why.
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .build(calls("~/www/index.html"));
    let session = rig.harness.new_session(spec()).await.unwrap();
    session.prompt(typed("Write it."), go()).await.unwrap();
    let entries = rig.entries(session.id()).await;
    let ToolResult::Error { name, .. } = result_of(&entries, "c1") else {
        panic!("a named error");
    };
    assert_eq!(name.as_str(), "no_home", "no home was given to the toolset");
    assert!(
        !dir.join("proj/~").exists() && !home.join("www").exists(),
        "nothing was made anywhere"
    );
}

#[tokio::test]
async fn a_session_with_tools_and_no_granted_folder_answers_not_granted() {
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        Step::reply(&["No folder."]),
    ]);
    let spec = SessionSpec::new().tools(["read"]);
    let session = rig.harness.new_session(spec).await.unwrap();
    let end = session.prompt(typed("Read it."), go()).await.unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    let ToolResult::Error { name, .. } = result_of(&rig.entries(session.id()).await, "c1") else {
        panic!("a named error");
    };
    assert_eq!(name.as_str(), "not_granted");
}

#[tokio::test]
async fn a_rejected_call_leaves_the_rest_of_its_turn_not_run_and_the_run_goes_on() {
    let dir = TempDir::new("rejected");
    let answers = Arc::new(Answers::new(vec![Ok(Decision::RejectOnce {
        why: "not today".to_owned(),
    })]));
    let rig = rig().tools(Arc::clone(&answers) as _).build(vec![
        Step::reply(&[])
            .call("c1", "write", &json!({"path": "w.txt", "content": "x"}))
            .call("c2", "read", &json!({"path": "w.txt"})),
        Step::reply(&["Understood."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Write."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the model reads the rejection"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        result_of(&entries, "c1"),
        ToolResult::Rejected {
            why: Some("not today".to_owned())
        }
    );
    assert_eq!(result_of(&entries, "c2"), ToolResult::NotRun);
    assert_eq!(dir.read("w.txt"), None);
    let calls = call_events(&drain(&mut events));
    assert_eq!(
        calls[calls.len() - 2..],
        ["finished c1 rejected", "finished c2 not_run"]
    );
}

#[tokio::test]
async fn a_turn_a_rejection_stopped_is_no_slip() {
    let dir = TempDir::new("rejected-slip");
    let answers = Arc::new(Answers::new(vec![Ok(Decision::RejectOnce {
        why: "not today".to_owned(),
    })]));
    let limits = Limits {
        slips: 1,
        ..Limits::default()
    };
    let rig = rig()
        .limits(limits)
        .tools(Arc::clone(&answers) as _)
        .build(vec![
            Step::reply(&[]).call("c1", "nope", &json!({})).call(
                "c2",
                "write",
                &json!({"path": "w.txt", "content": "x"}),
            ),
            Step::reply(&["Understood."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Write."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "a slip, then a rejection the model reads: the turn had a usable call, so one slip allowed is not reached"
    );
}

#[tokio::test]
async fn a_usable_turn_between_two_slips_starts_their_count_again() {
    let dir = TempDir::new("slip-usable-slip");
    dir.file("a.txt", "alpha\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "nope", &json!({})),
        Step::reply(&[]).call("c2", "read", &json!({"path": "a.txt"})),
        Step::reply(&[]).call("c3", "nope", &json!({})),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 4),
        "slip, usable, slip: never two slips in a row, the limit being two"
    );
}

#[tokio::test]
async fn two_slips_after_a_usable_turn_end_the_run() {
    let dir = TempDir::new("usable-slip-slip");
    dir.file("a.txt", "alpha\n");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        Step::reply(&[]).call("c2", "nope", &json!({})),
        Step::reply(&[]).call("c3", "nope", &json!({})),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::SlipLimit, 3),
        "usable, slip, slip: the usable turn counts nothing toward the two"
    );
}

#[tokio::test]
async fn an_approver_that_cannot_answer_fails_the_run_by_name_with_its_calls_answered() {
    let dir = TempDir::new("transport");
    let rig = rig().tools(Arc::new(Answers::new(vec![]))).build(vec![
        Step::reply(&[])
            .call("c1", "write", &json!({"path": "w.txt", "content": "x"}))
            .call("c2", "read", &json!({"path": "w.txt"})),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let error = session.prompt(typed("Write."), go()).await.unwrap_err();
    assert!(
        matches!(error, RunError::ApprovalTransport { .. }),
        "{error}"
    );
    assert!(
        error.to_string().starts_with("approval_transport: "),
        "{error}"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(result_of(&entries, "c1"), ToolResult::NotRun);
    assert_eq!(result_of(&entries, "c2"), ToolResult::NotRun);
    rig.path_is_whole(session.id()).await;
    assert!(drain(&mut events).iter().any(|event| matches!(
        event,
        Event::ApprovalDecided {
            answer: ApprovalAnswer::Failed { .. },
            ..
        }
    )));
}

#[tokio::test]
async fn a_command_past_its_timeout_is_output_without_an_exit_and_an_exit_code_is_kept() {
    let dir = TempDir::new("timeout");
    let tools = toolset(Arc::new(AllowAll)).shell(ShellConfig {
        env: ShellEnv::new([("PATH", "/usr/bin:/bin")]),
        default_timeout: Millis::new(200),
        ..ShellConfig::default()
    });
    let rig = rig().toolset(tools).build(vec![
        Step::reply(&[])
            .call("c1", "shell", &json!({"command": "echo begun; sleep 5"}))
            .call("c2", "shell", &json!({"command": "echo out; exit 3"})),
        Step::reply(&["Slow."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let begun = std::time::Instant::now();
    let end = session.prompt(typed("Run."), go()).await.unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert!(
        begun.elapsed() < std::time::Duration::from_secs(4),
        "the timeout ended the command"
    );
    let entries = rig.entries(session.id()).await;
    let ToolResult::Output { text, exit, .. } = result_of(&entries, "c1") else {
        panic!("a timed-out command's output is its result");
    };
    assert_eq!(exit, None, "no exit status: {text}");
    assert!(
        text.contains("begun"),
        "what it wrote before the timeout: {text}"
    );
    let ToolResult::Output { exit, .. } = result_of(&entries, "c2") else {
        panic!("an output");
    };
    assert_eq!(exit, Some(3), "a failing command's exit is recorded");
}

#[tokio::test]
async fn the_same_call_with_the_same_result_is_blocked_once_then_ends_the_run() {
    let dir = TempDir::new("repeat");
    dir.file("a.txt", "alpha\n");
    let read = json!({"path": "a.txt"});
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &read),
        Step::reply(&[]).call("c2", "read", &read),
        Step::reply(&[]).call("c3", "read", &read),
        Step::reply(&[]).call("c4", "read", &read),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Read."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::RepeatLimit, 4));
    let entries = rig.entries(session.id()).await;
    assert!(matches!(
        result_of(&entries, "c2"),
        ToolResult::Output { .. }
    ));
    let ToolResult::Error { name, message } = result_of(&entries, "c3") else {
        panic!("the third is answered by the rule");
    };
    assert_eq!(name.as_str(), "repeat_blocked");
    assert!(
        message.contains("ends the run"),
        "the model is told: {message}"
    );
    assert_eq!(result_of(&entries, "c4"), ToolResult::NotRun);
    assert!(
        drain(&mut events).iter().any(
            |event| matches!(event, Event::RepeatBlocked { call, .. } if call.as_str() == "c3")
        )
    );
    rig.path_is_whole(session.id()).await;
}

/// Approval and the repeat rule (design §6.2, §6.4) meet on one call, and the order between them is the code's:
/// the repeat rule is read before the host is asked, and a rejection is a result like another, so it counts. Two
/// rejections with the same reason are two identical results: the third call is blocked without the host being asked,
/// and the fourth ends the run. The script holds two answers only, so a request for a third fails the run by name.
#[tokio::test]
async fn a_rejected_call_counts_for_the_repeat_rule_which_is_read_before_the_host_is_asked() {
    let dir = TempDir::new("rejected-repeat");
    let reject = || {
        Ok(Decision::RejectOnce {
            why: "not today".to_owned(),
        })
    };
    let answers = Arc::new(Answers::new(vec![reject(), reject()]));
    let write = json!({"path": "w.txt", "content": "x"});
    let rig = rig().tools(Arc::clone(&answers) as _).build(vec![
        Step::reply(&[]).call("c1", "write", &write),
        Step::reply(&[]).call("c2", "write", &write),
        Step::reply(&[]).call("c3", "write", &write),
        Step::reply(&[]).call("c4", "write", &write),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Write."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::RepeatLimit, 4),
        "the host was not asked a third time: the repeat rule ended the run, not an approver that ran dry"
    );
    let entries = rig.entries(session.id()).await;
    let rejected = ToolResult::Rejected {
        why: Some("not today".to_owned()),
    };
    assert_eq!(result_of(&entries, "c1"), rejected);
    assert_eq!(result_of(&entries, "c2"), rejected);
    let ToolResult::Error { name, .. } = result_of(&entries, "c3") else {
        panic!("the third call is answered by the rule");
    };
    assert_eq!(name.as_str(), "repeat_blocked");
    assert_eq!(result_of(&entries, "c4"), ToolResult::NotRun);
    let events = drain(&mut events);
    let asked: Vec<&str> = events
        .iter()
        .filter_map(|event| {
            if let Event::ApprovalRequested { call, .. } = event {
                Some(call.as_str())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        asked,
        ["c1", "c2"],
        "only the first two calls reached the host"
    );
    assert_eq!(dir.read("w.txt"), None);
    rig.path_is_whole(session.id()).await;
}

/// The other half: a rejection counts only with the same result. A host that gives another reason each time gets
/// asked each time, the turn limit being the bound.
#[tokio::test]
async fn rejections_with_other_reasons_are_other_results_and_the_host_is_asked_each_time() {
    let dir = TempDir::new("rejected-reasons");
    let reject = |why: &str| {
        Ok(Decision::RejectOnce {
            why: why.to_owned(),
        })
    };
    let answers = Arc::new(Answers::new(vec![
        reject("first"),
        reject("second"),
        reject("third"),
    ]));
    let write = json!({"path": "w.txt", "content": "x"});
    let rig = rig().tools(Arc::clone(&answers) as _).build(vec![
        Step::reply(&[]).call("c1", "write", &write),
        Step::reply(&[]).call("c2", "write", &write),
        Step::reply(&[]).call("c3", "write", &write),
        Step::reply(&["Understood."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Write."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 4));
    let asked = drain(&mut events)
        .iter()
        .filter(|event| matches!(event, Event::ApprovalRequested { .. }))
        .count();
    assert_eq!(asked, 3, "each call with its own reason reached the host");
}

/// The error bloomery streams for a call it could not read.
fn unreadable() -> tongs_core::engine::ServerError {
    server_error("server_error", "tool-call markup: unclosed arguments")
}

/// Limits whose retries know bloomery's unreadable-call error.
fn marked() -> Limits {
    let mut limits = Limits::default();
    limits.retries.unreadable = Some(UnreadableMark::bloomery());
    limits
}

#[tokio::test]
async fn an_unreadable_answer_is_refused_and_retried_once_with_a_call_required() {
    let dir = TempDir::new("unreadable");
    dir.file("a.txt", "alpha\n");
    let rig = rig().limits(marked()).tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&["Let me "]).ending(End::Error(unreadable())),
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        Step::reply(&["Read."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session.prompt(typed("Read."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 3));

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "policy",
            "user",
            "refused",
            "assistant",
            "tool",
            "assistant"
        ],
        "the unreadable answer is kept off the path"
    );
    let EntryBody::Refused(refused) = &entries[3].body else {
        panic!("a refused entry");
    };
    assert_eq!(
        refused.answer.text, "Let me ",
        "what arrived before the error"
    );
    let bodies: Vec<String> = rig
        .engine
        .seen()
        .iter()
        .map(|seen| String::from_utf8(seen.body.clone()).unwrap())
        .collect();
    let required = r#""tool_choice":"required""#;
    assert_eq!(
        bodies
            .iter()
            .map(|body| body.contains(required))
            .collect::<Vec<_>>(),
        [false, true, false],
        "only the retry forces a call"
    );
    assert_eq!(
        rig.engine.seen()[1].messages,
        1,
        "the retry sends the path again, without the refused answer"
    );
    assert!(drain(&mut events).iter().any(|event| matches!(
        event,
        Event::TurnEnded {
            end: TurnEnd::Refused { .. },
            ..
        }
    )));
}

#[tokio::test]
async fn an_unreadable_answer_after_a_readable_one_gets_its_own_retry() {
    let dir = TempDir::new("unreadable-again");
    dir.file("a.txt", "alpha\n");
    let rig = rig().limits(marked()).tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).ending(End::Error(unreadable())),
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        Step::reply(&[]).ending(End::Error(unreadable())),
        Step::reply(&["Read."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session.prompt(typed("Read."), go()).await.unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 4),
        "two in a row fail the run; two apart do not"
    );
}

#[tokio::test]
async fn a_second_unreadable_answer_in_a_row_fails_the_run_by_name() {
    let dir = TempDir::new("unreadable-twice");
    let refused = EngineError::Http {
        status: 500,
        error: unreadable(),
        retry_after: None,
    };
    let rig = rig().limits(marked()).tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).ending(End::Error(unreadable())),
        Step::refuse(refused),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let error = session.prompt(typed("Read."), go()).await.unwrap_err();
    assert!(matches!(error, RunError::Unreadable { .. }), "{error}");
    assert!(error.to_string().starts_with("unreadable: "), "{error}");
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "policy", "user", "refused", "refused"],
        "both answers kept, neither on the path; the stream's and the refused request's alike"
    );
    rig.path_is_whole(session.id()).await;
}

#[tokio::test]
async fn without_the_mark_an_unreadable_answer_is_an_engine_error() {
    let dir = TempDir::new("unmarked");
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .build(vec![Step::reply(&[]).ending(End::Error(unreadable()))]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let error = session.prompt(typed("Read."), go()).await.unwrap_err();
    assert!(matches!(error, RunError::Engine(_)), "{error}");
}

/// A host tool whose schema the engine cannot constrain (`minLength` is outside bloomery's subset).
struct Loose {
    spec: ToolSpec,
}

impl Tool for Loose {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Host {
                class: "loose".to_owned(),
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        _plan: Plan,
        _cx: &'a ToolCx,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async { Ok(ToolOutput::new("ok".to_owned())) })
    }
}

#[tokio::test]
async fn an_unreadable_answer_with_a_tool_that_cannot_be_forced_gets_one_note() {
    let dir = TempDir::new("unreadable-note");
    let mut registry =
        Toolbox::builtin_registry(tongs_core::tools::SchemaSubset::BLOOMERY).unwrap();
    registry
        .register(Arc::new(Loose {
            spec: ToolSpec::new(
                "loose",
                "Takes a long name.",
                r#"{"type":"object","properties":{"name":{"type":"string","minLength":3}}}"#,
            )
            .unwrap(),
        }))
        .unwrap();
    let tools = tongs_core::run::Toolset::new(
        registry,
        Arc::new(AllowAll),
        Arc::new(tongs_core::tools::LocalExecutor::new(
            super::support::TEST_GRACE,
        )),
    );
    let rig = rig().limits(marked()).toolset(tools).build(vec![
        Step::reply(&[]).ending(End::Error(unreadable())),
        Step::reply(&["Fine."]),
    ]);
    let spec = SessionSpec::new()
        .tools(["read", "loose"])
        .work(tongs_core::workfolder::WorkFolder::new([dir.path()]).unwrap());
    let session = rig.harness.new_session(spec).await.unwrap();
    let end = session.prompt(typed("Go."), go()).await.unwrap();
    assert_eq!((end.stop, end.turns), (Stop::EndTurn, 2));
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "policy", "user", "refused", "user", "assistant"],
        "the note is a user entry on the path"
    );
    let retry = &rig.engine.seen()[1];
    assert!(
        !String::from_utf8_lossy(&retry.body).contains("tool_choice"),
        "nothing forced"
    );
    assert!(
        retry.last.contains("could not read"),
        "the retry ends with the note: {}",
        retry.last
    );
}
