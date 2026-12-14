#![cfg(test)]
//! The loop with tools (design §6.2, §7, D13), through the public API with the scripted engine and the built-in tools
//! on a temporary directory: calls run one at a time in order; a call with an effect is written ahead (`started`,
//! synced) and its result synced after; the session's tool list is its header's, fixed and sent as written; an
//! "always" answer is a `policy` entry that a reopened session keeps.

use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, EnvName, PolicyEvent, ToolResult};
use tongs_core::events::{CallOutcome, Event};
use tongs_core::run::{CommandError, SessionSpec, Stop, Toolset, UserInput};
use tongs_core::store::{Durability, Store};
use tongs_core::tools::{
    AllowAll, Allowance, BoxFuture, Decision, Effect, ExecError, LocalExecutor, Plan, ReadTool,
    Registry, Said, SchemaSubset, Scripted, ShellTool, Tool, ToolCx, ToolError, ToolOutput,
    ToolSpec, Toolbox,
};
use tongs_core::workfolder::WorkFolder;

use super::support::{
    Recording, Step, TEST_GRACE, TempDir, call_events, drain, kinds, result_of, rig, tool_spec,
};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

#[tokio::test]
async fn three_calls_run_in_order_and_each_effect_is_written_ahead() {
    let dir = TempDir::new("three-calls");
    dir.file("a.txt", "alpha\n");
    let store = Recording::new();
    let approver = Arc::new(Scripted::new(vec![
        Ok(Decision::AllowOnce),
        Ok(Decision::AllowOnce),
    ]));
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .tools(Arc::clone(&approver) as _)
        .build(vec![
            Step::reply(&["Let me look."])
                .call("c1", "read", &json!({"path": "a.txt"}))
                .call(
                    "c2",
                    "write",
                    &json!({"path": "b.txt", "content": "beta\n"}),
                )
                .call("c3", "shell", &json!({"command": "cat b.txt"})),
            Step::reply(&["Done."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(typed("Copy it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the calls ran and the model answered"
    );

    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        [
            "header",
            "policy",
            "user",
            "assistant",
            "tool",
            "started",
            "tool",
            "started",
            "tool",
            "assistant"
        ],
        "the policy before the first input; a read runs without `started`; each effect has `started` before its \
         result"
    );
    assert_eq!(
        dir.read("b.txt").as_deref(),
        Some("beta\n"),
        "the write ran"
    );
    let ToolResult::Output { text, exit, .. } = result_of(&entries, "c3") else {
        panic!("the command's output is its result");
    };
    assert_eq!(exit, Some(0), "the exit code is recorded beside the text");
    assert!(
        text.contains("beta"),
        "the command ran after the write, in call order: {text}"
    );
    let EntryBody::Policy(policy) = &entries[1].body else {
        panic!("a policy entry");
    };
    assert!(
        matches!(&policy.event, PolicyEvent::Start { env, .. } if env.iter().map(EnvName::as_str).eq(["PATH"])),
        "the start policy names the variables shell gets, never their values: {policy:?}"
    );

    // Durability, append by append: the assistant line is written and made durable by the first `started` sync
    // (a sync covers every earlier line); each `started` and each effectful result is synced before the next step.
    let durabilities: Vec<Durability> = store.appends().iter().map(|&(_, d)| d).collect();
    let (s, w) = (Durability::Synced, Durability::Written);
    assert_eq!(
        durabilities,
        [s, w, w, w, s, s, s, s, w, s],
        "policy, user, assistant, read result, started, write result, started, shell result, answer, the run's \
         last sync"
    );

    assert_eq!(
        approver.asked().len(),
        2,
        "the read ran by the policy; the write and the command asked"
    );
    assert_eq!(
        approver.asked()[1].describe(),
        r#"run "cat b.txt" in ."#,
        "the host is shown the exact command and where it runs, relative to the granted root"
    );
    let seen = rig.engine.seen();
    assert_eq!(seen[1].messages, 5, "user, assistant, three tool messages");
    assert!(
        seen[1].last.contains(r#""tool_call_id":"c3""#),
        "the next request ends with the last call's result"
    );

    let calls = call_events(&drain(&mut events));
    assert_eq!(
        calls,
        [
            "planned c1",
            "started c1",
            "wait-tool c1",
            "finished c1 output",
            "planned c2",
            "asked c2",
            "wait-approval c2",
            "decided c2",
            "started c2",
            "wait-tool c2",
            "finished c2 output",
            "planned c3",
            "asked c3",
            "wait-approval c3",
            "decided c3",
            "started c3",
            "wait-tool c3",
            "finished c3 output",
        ],
        "each call's events in order, one finish each"
    );
    rig.path_is_whole(session.id()).await;
}

#[tokio::test]
async fn the_header_lists_the_session_tools_in_its_order_and_a_reopen_sends_the_same_bytes() {
    let dir = TempDir::new("header");
    let rig = rig()
        .tools(Arc::new(AllowAll))
        .build(vec![Step::reply(&["One."]), Step::reply(&["Two."])]);
    let work = || WorkFolder::new([dir.path()]).unwrap();
    let spec = SessionSpec::new().tools(["shell", "read"]).work(work());
    let session = rig.harness.new_session(spec).await.unwrap();
    session
        .prompt(typed("Hello."), CancellationToken::new())
        .await
        .unwrap();
    let id = session.id();
    drop(session);
    let session = rig.harness.open_session_with(&id, work()).await.unwrap();
    session
        .prompt(typed("Again."), CancellationToken::new())
        .await
        .unwrap();

    let seen = rig.engine.seen();
    let tools = |body: &[u8]| {
        let body = String::from_utf8(body.to_vec()).unwrap();
        let start = body
            .find(r#""tools":"#)
            .expect("the request lists its tools");
        let end = body.find(r#","messages":"#).unwrap();
        body[start..end].to_owned()
    };
    let first = tools(&seen[0].body);
    assert!(
        first.starts_with(
            r#""tools":[{"type":"function","function":{"name":"shell","description":"#
        ),
        "the listed order, not the harness's: {first}"
    );
    assert_eq!(
        first.matches(r#""type":"function""#).count(),
        2,
        "only the listed tools"
    );
    assert!(
        first.contains(r#""parameters":{"type":"object""#),
        "each schema as one compact object: {first}"
    );
    assert_eq!(
        tools(&seen[1].body),
        first,
        "a reopened session sends its header's bytes again"
    );
}

#[tokio::test]
async fn a_reopened_session_names_the_tools_of_its_header_the_harness_lacks_in_the_header_s_order()
{
    let dir = TempDir::new("unavailable");
    let work = || WorkFolder::new([dir.path()]).unwrap();
    // The first harness has every built-in tool, so its header can list four of them.
    let author = rig()
        .tools(Arc::new(AllowAll))
        .build(vec![Step::reply(&["One."])]);
    let made = author
        .harness
        .new_session(
            SessionSpec::new()
                .tools(["read", "grep", "shell", "write"])
                .work(work()),
        )
        .await
        .unwrap();
    assert_eq!(
        made.unavailable_tools().unwrap(),
        Vec::<String>::new(),
        "a session made with the tools it lists lacks none"
    );
    assert_eq!(
        made.tool_names().unwrap(),
        ["read", "grep", "shell", "write"],
        "the names it was made with, in order"
    );
    made.prompt(typed("Hello."), CancellationToken::new())
        .await
        .unwrap();
    let id = made.id();
    drop(made);

    // The second has `read` and `shell` only: the header still lists the other two, and says so.
    let all = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap();
    let mut fewer = Registry::new(SchemaSubset::BLOOMERY);
    for name in ["read", "shell"] {
        fewer.register(Arc::clone(all.get(name).unwrap())).unwrap();
    }
    let toolset = Toolset::new(
        fewer,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::new(TEST_GRACE)),
    );
    let reader = rig()
        .store(Arc::clone(&author.store))
        .toolset(toolset)
        .build(vec![]);
    let opened = reader.harness.open_session_with(&id, work()).await.unwrap();
    assert_eq!(
        opened.unavailable_tools().unwrap(),
        ["grep", "write"],
        "the names the header lists and the harness lacks, in the header's order"
    );
    assert_eq!(
        opened.tool_names().unwrap(),
        ["read", "grep", "shell", "write"],
        "the header's names are the session's whatever the harness has"
    );
    drop(opened); // a session is open once: the next harness opens it after this one lets go

    // A harness with no tools at all lacks every one of them.
    let bare = rig().store(Arc::clone(&author.store)).build(vec![]);
    let opened = bare.harness.open_session_with(&id, work()).await.unwrap();
    assert_eq!(
        opened.unavailable_tools().unwrap(),
        ["read", "grep", "shell", "write"],
        "with no toolset every listed name is one the session cannot call"
    );
    assert_eq!(
        opened.tool_names().unwrap(),
        ["read", "grep", "shell", "write"],
        "and every one is still the session's"
    );
}

/// A host tool that says its description and schema, and does nothing.
struct Described {
    spec: ToolSpec,
}

impl Described {
    fn new(description: &str, schema: &str) -> Arc<Self> {
        Arc::new(Self {
            spec: ToolSpec::new("echo", description, schema).unwrap(),
        })
    }
}

impl Tool for Described {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Host {
                class: "echo".to_owned(),
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        _plan: Plan,
        _cx: &'a tongs_core::tools::ToolCx,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async { Ok(ToolOutput::new("ok".to_owned())) })
    }
}

/// A harness whose tools are the built-in `read` and a host tool `echo` described as `echo` says.
fn rig_with_echo(echo: Arc<Described>, store: Option<Arc<dyn Store>>) -> super::support::Rig {
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap();
    registry.register(echo).unwrap();
    let toolset = Toolset::new(
        registry,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::new(TEST_GRACE)),
    );
    let builder = rig().toolset(toolset);
    match store {
        Some(store) => builder.store(store).build(vec![]),
        None => builder.build(vec![]),
    }
}

#[tokio::test]
async fn a_reopened_session_names_the_tools_whose_description_or_schema_the_harness_lists_otherwise_now()
 {
    let dir = TempDir::new("changed");
    let work = || WorkFolder::new([dir.path()]).unwrap();
    let schema = r#"{"type":"object","properties":{"x":{"type":"integer"}}}"#;
    let author = rig_with_echo(Described::new("Says ok.", schema), None);
    let made = author
        .harness
        .new_session(SessionSpec::new().tools(["read", "echo"]).work(work()))
        .await
        .unwrap();
    assert!(
        made.changed_tools().unwrap().is_empty(),
        "a session made now holds the bytes its tools list"
    );
    let id = made.id();
    drop(made);
    let store = Arc::clone(&author.store);

    // The same description and schema: the header's bytes are the tool's.
    let same = rig_with_echo(Described::new("Says ok.", schema), Some(Arc::clone(&store)));
    let opened = same.harness.open_session_with(&id, work()).await.unwrap();
    assert!(
        opened.changed_tools().unwrap().is_empty(),
        "a tool that lists what its header says is not changed"
    );
    drop(opened);

    // Another description, and then another schema: each is one changed tool, `read` is not.
    for (what, description, schema) in [
        ("description", "Says hello.", schema),
        (
            "schema",
            "Says ok.",
            r#"{"type":"object","properties":{"x":{"type":"string"}}}"#,
        ),
    ] {
        let other = rig_with_echo(
            Described::new(description, schema),
            Some(Arc::clone(&store)),
        );
        let opened = other.harness.open_session_with(&id, work()).await.unwrap();
        assert_eq!(
            opened.changed_tools().unwrap(),
            ["echo"],
            "a tool whose {what} is not the header's is the one changed tool"
        );
        assert_eq!(
            opened.unavailable_tools().unwrap(),
            Vec::<String>::new(),
            "and it is still here: a call goes to it as it is now"
        );
        drop(opened);
    }
}

#[tokio::test]
async fn a_session_without_tools_sends_none_writes_no_policy_and_answers_unknown_tool() {
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "a.txt"})),
        Step::reply(&["Fine."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let end = session
        .prompt(typed("Read a."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "assistant", "tool", "assistant"],
        "a session that lists no tool keeps M0's journal: no policy entry"
    );
    assert!(
        !String::from_utf8_lossy(&rig.engine.seen()[0].body).contains(r#""tools""#),
        "and M0's request: no tools key"
    );
    let ToolResult::Error { name, .. } = result_of(&entries, "c1") else {
        panic!("a named error");
    };
    assert_eq!(
        name.as_str(),
        "unknown_tool",
        "a tool the session does not list is unknown"
    );
}

#[tokio::test]
async fn an_always_answer_is_a_policy_entry_that_a_reopened_session_keeps() {
    let dir = TempDir::new("always");
    // One answer only: a second request would find none and fail `approval_transport`.
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowAlways)]));
    let rig = rig().tools(Arc::clone(&approver) as _).build(vec![
        Step::reply(&[]).call("c1", "shell", &json!({"command": "echo one"})),
        Step::reply(&["Ran."]),
        Step::reply(&[]).call("c2", "shell", &json!({"command": "echo one"})),
        Step::reply(&["Ran again."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .prompt(typed("Run it."), CancellationToken::new())
        .await
        .unwrap();
    let id = session.id();
    drop(session);

    let session = rig
        .harness
        .open_session_with(&id, WorkFolder::new([dir.path()]).unwrap())
        .await
        .unwrap();
    let mut events = session.events();
    drain(&mut events);
    let end = session
        .prompt(typed("Again."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "the second call ran without asking"
    );
    assert_eq!(approver.asked().len(), 1, "the host was asked once");

    let entries = rig.entries(id).await;
    let keys: Vec<String> = entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Policy(policy) = &entry.body
                && let PolicyEvent::Always { key, .. } = &policy.event
            {
                Some(key.clone())
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        keys,
        ["process:echo one"],
        "the grant is the exact command, written once"
    );
    let starts = entries
        .iter()
        .filter(|entry| {
            matches!(&entry.body, EntryBody::Policy(policy) if matches!(policy.event, PolicyEvent::Start { .. }))
        })
        .count();
    assert_eq!(
        starts, 1,
        "the same approver and environment after a reopen add no second start"
    );
    let granted = drain(&mut events).into_iter().any(|event| {
        matches!(
            event,
            Event::CallStarted {
                allowance: Allowance::Granted,
                ..
            }
        )
    });
    assert!(
        granted,
        "the reopened session's gate holds the journal's grant"
    );
    let ToolResult::Output { text, .. } = result_of(&entries, "c2") else {
        panic!("it ran");
    };
    assert!(text.contains("one"), "{text}");
}

#[tokio::test]
async fn a_failed_commands_finish_event_says_its_last_line_and_the_journal_holds_only_the_models_text()
 {
    let dir = TempDir::new("said");
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call(
            "c1",
            "shell",
            &json!({"command": "echo 'step one'; echo 'cannot write x: no space left' >&2; exit 4"}),
        ),
        Step::reply(&["It failed."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let id = session.id();
    session
        .prompt(typed("Run it."), CancellationToken::new())
        .await
        .unwrap();
    let outcome = drain(&mut events)
        .into_iter()
        .find_map(|event| {
            if let Event::CallFinished { outcome, .. } = event {
                Some(outcome)
            } else {
                None
            }
        })
        .unwrap();
    let CallOutcome::Output { exit, said, .. } = outcome else {
        panic!("a command that exits non-zero is an output, not an error");
    };
    assert_eq!(exit, Some(4));
    assert_eq!(
        said,
        Said::line("cannot write x: no space left"),
        "the event carries the last line for a screen"
    );
    let entries = rig.entries(id).await;
    let ToolResult::Output { text, .. } = result_of(&entries, "c1") else {
        panic!("the journal holds an output");
    };
    assert_eq!(
        text, "exit_code: 4\nstep one\ncannot write x: no space left\n",
        "the journal and the model hold the whole output as before, with no said line"
    );
}

#[tokio::test]
async fn a_call_finished_event_carries_a_bounded_preview_and_the_exit() {
    let dir = TempDir::new("preview");
    dir.file("big.txt", &"x".repeat(4_000));
    let rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call("c1", "read", &json!({"path": "big.txt"})),
        Step::reply(&["Read."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    session
        .prompt(typed("Read it."), CancellationToken::new())
        .await
        .unwrap();
    let outcome = drain(&mut events)
        .into_iter()
        .find_map(|event| {
            if let Event::CallFinished { outcome, .. } = event {
                Some(outcome)
            } else {
                None
            }
        })
        .unwrap();
    let CallOutcome::Output {
        exit,
        bytes,
        preview,
        ..
    } = outcome
    else {
        panic!("an output");
    };
    assert_eq!(exit, None, "a file tool has no exit status");
    assert!(
        bytes.get() > 4_000,
        "the event counts the whole text: {bytes}"
    );
    assert_eq!(
        preview.len(),
        tongs_core::events::PREVIEW,
        "and carries only its start"
    );
}

#[tokio::test]
async fn an_edit_call_finished_carries_the_applied_hunks_and_a_rejected_edit_carries_none() {
    let dir = TempDir::new("edit-change");
    dir.file(
        "parse.rs",
        "fn parse(src: &str) -> bool {\n    !src.is_empty()\n}\n",
    );

    // Approved (AllowAll): CallFinished carries the applied hunks, and the journal's tool result has no diff.
    let ok_rig = rig().tools(Arc::new(AllowAll)).build(vec![
        Step::reply(&[]).call(
            "c1",
            "edit",
            &json!({
                "path": "parse.rs",
                "old_text": "!src.is_empty()",
                "new_text": "let s = src.trim();\n    !s.is_empty()"
            }),
        ),
        Step::reply(&["Edited."]),
    ]);
    let session = ok_rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let id = session.id();
    session
        .prompt(typed("Edit it."), CancellationToken::new())
        .await
        .unwrap();
    let change = drain(&mut events)
        .into_iter()
        .find_map(|event| {
            if let Event::CallFinished { change, .. } = event {
                Some(change)
            } else {
                None
            }
        })
        .unwrap();
    let applied = change.expect("an approved edit carries its applied change");
    assert_eq!(applied.added, 2);
    assert_eq!(applied.removed, 1);
    assert_eq!(applied.more_lines, 0);
    assert!(
        applied.diff.contains("@@")
            && applied.diff.contains("-    !src.is_empty()")
            && applied.diff.contains("+    let s = src.trim();"),
        "applied diff carries unified hunks: {}",
        applied.diff
    );
    let entries = ok_rig.entries(id).await;
    let ToolResult::Output { text, .. } = result_of(&entries, "c1") else {
        panic!("the journal holds the edit output");
    };
    assert!(
        !text.contains("@@"),
        "the model-visible tool result carries no diff: {text}"
    );

    // Rejected (DenyAll): CallFinished carries no applied change.
    let rej_rig = rig()
        .tools(Arc::new(tongs_core::tools::DenyAll::new("rejected")))
        .build(vec![
            Step::reply(&[]).call(
                "c2",
                "edit",
                &json!({
                    "path": "parse.rs",
                    "old_text": "let s = src.trim();",
                    "new_text": "let s = src;"
                }),
            ),
            Step::reply(&["Okay."]),
        ]);
    let session = rej_rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    session
        .prompt(typed("Edit again."), CancellationToken::new())
        .await
        .unwrap();
    let rej_change = drain(&mut events)
        .into_iter()
        .find_map(|event| {
            if let Event::CallFinished { change, .. } = event {
                Some(change)
            } else {
                None
            }
        })
        .unwrap();
    assert!(
        rej_change.is_none(),
        "a rejected edit carries no applied change: {rej_change:?}"
    );
}

#[tokio::test]
async fn toolset_without_executor_runs_file_tools_and_refuses_shell_by_name() {
    let dir = TempDir::new("without-executor");
    dir.file("hello.txt", "hello from disk\n");

    let mut registry = Registry::new(SchemaSubset::BLOOMERY);
    registry
        .register(Arc::new(ReadTool::new().unwrap()))
        .unwrap();
    registry
        .register(Arc::new(ShellTool::for_model().unwrap()))
        .unwrap();

    let rig = rig()
        .toolset(Toolset::without_executor(registry, Arc::new(AllowAll)))
        .build(vec![
            Step::reply(&[]).call("c1", "read", &json!({"path": "hello.txt"})),
            Step::reply(&[]).call("c2", "shell", &json!({"command": "echo hi"})),
            Step::reply(&["Done."]),
        ]);
    let spec = SessionSpec::new()
        .tools(["read", "shell"])
        .work(WorkFolder::new([dir.path()]).unwrap());
    let session = rig.harness.new_session(spec).await.unwrap();
    let end = session
        .prompt(typed("Read and run."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "session finishes cleanly after read and refused shell"
    );

    let entries = rig.entries(session.id()).await;
    let ToolResult::Output { text, .. } = result_of(&entries, "c1") else {
        panic!("read tool succeeded without an executor");
    };
    assert!(
        text.contains("hello from disk"),
        "read tool returns file contents: {text}"
    );
    let ToolResult::Error { name, message } = result_of(&entries, "c2") else {
        panic!("shell tool returned a named error without an executor");
    };
    assert_eq!(
        name.as_str(),
        "no_executor",
        "shell tool error is named no_executor: {message}"
    );

    let err = session
        .run_command("echo hi", CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            CommandError::Tool(ToolError::Exec(ExecError::NoExecutor))
        ),
        "run_command on a without_executor toolset returns ExecError::NoExecutor: {err}"
    );
}
