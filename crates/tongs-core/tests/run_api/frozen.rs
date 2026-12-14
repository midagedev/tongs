use std::sync::{Arc, Mutex};

use serde_json::json;
use tongs_core::BoxFuture;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{Entry, EntryBody, ToolResult};
use tongs_core::events::Event;
use tongs_core::run::{RunError, Stop, StopCheck, UserInput};
use tongs_core::tools::{
    AllPermit, ApprovalError, ApprovalMode, ApprovalRequest, Approver, Decision, FROZEN_ERROR_NAME,
    FrozenBounds, FrozenMode, FrozenWatchError, Guard, ModeSeat, Protected, SandboxState,
    ShellConfig, StopChecks,
};
use tongs_core::units::Millis;
use tongs_core::workfolder::WorkFolder;

use super::support::{Step, TempDir, drain, rig, tool_spec, toolset};

fn write_file(dir: &TempDir, rel: &str, content: &str) {
    let path = dir.join(rel);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn tool_result<'a>(entries: &'a [Arc<Entry>], id: &str) -> &'a ToolResult {
    entries
        .iter()
        .find_map(|entry| {
            if let EntryBody::Tool(tool) = &entry.body
                && tool.call.as_str() == id
            {
                Some(&tool.result)
            } else {
                None
            }
        })
        .unwrap()
}

#[derive(Default)]
struct AllowOnceApprover {
    requests: Mutex<Vec<ApprovalRequest>>,
}

impl Approver for AllowOnceApprover {
    fn label(&self) -> &'static str {
        "allow_once"
    }

    fn decide<'a>(
        &'a self,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        self.requests.lock().unwrap().push(request.clone());
        Box::pin(std::future::ready(Ok(Decision::AllowOnce)))
    }
}

#[tokio::test]
async fn over_bound_frozen_baseline_refuses_start_without_sending_and_detect_only_runs() {
    let dir = TempDir::new("frozen_bounds");
    write_file(&dir, "tests/a.txt", "1234567890");
    write_file(&dir, "tests/b.txt", "1234567890");

    let work = WorkFolder::new([dir.path()]).unwrap();
    let protected = Protected::new(&work, None, None)
        .unwrap()
        .with_frozen_globs(["tests/**"])
        .unwrap();
    let tiny = FrozenBounds {
        max_files: 1,
        max_bytes: 15,
    };

    let mode = Arc::new(ModeSeat::new(AllPermit::Granted));
    mode.set(ApprovalMode::All).unwrap();
    let ts_refuse = toolset(Arc::new(AllowOnceApprover::default()))
        .mode(Arc::clone(&mode))
        .shell(ShellConfig::under(SandboxState::Off))
        .protected(protected.clone())
        .frozen_bounds(tiny);
    let r_refuse = rig()
        .toolset(ts_refuse)
        .build(vec![Step::reply(&["never"])]);
    let session = r_refuse.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let err = session
        .prompt(UserInput::typed("hi"), CancellationToken::new())
        .await
        .expect_err("over-bound baseline refuses run start");
    assert!(
        matches!(
            err,
            RunError::FrozenBaseline(FrozenWatchError::TooLarge { .. })
        ),
        "expected TooLarge, got {err:?}"
    );
    assert!(
        err.to_string().contains("--freeze-detect-only"),
        "error names --freeze-detect-only: {err}"
    );
    assert_eq!(
        r_refuse.engine.seen().len(),
        0,
        "no engine request is sent when frozen baseline exceeds bounds"
    );
    assert!(
        drain(&mut events)
            .iter()
            .any(|event| matches!(event, Event::RunFailed { .. })),
        "refused start emits RunFailed"
    );

    let ts_detect = toolset(Arc::new(AllowOnceApprover::default()))
        .mode(mode)
        .shell(ShellConfig::under(SandboxState::Off))
        .protected(protected)
        .frozen_bounds(tiny)
        .frozen_mode(FrozenMode::DetectOnly);
    let r_detect = rig().toolset(ts_detect).build(vec![
        Step::reply(&[]).call(
            "c1",
            "shell",
            &json!({"command": "echo mutated > tests/a.txt"}),
        ),
        Step::reply(&[]).call("c2", "shell", &json!({"command": "echo ok"})),
        Step::reply(&["done"]),
    ]);
    let session = r_detect.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(UserInput::typed("detect only"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn, "detect-only run finishes cleanly");
    let entries = r_detect.entries(session.id()).await;
    let c1 = tool_result(&entries, "c1");
    assert!(
        matches!(
            c1,
            ToolResult::Error { name, message }
                if name.as_str() == FROZEN_ERROR_NAME
                    && message == "the command changed tests/a.txt (detect-only: not restored)"
        ),
        "detect-only reports changed frozen file by name: {c1:?}"
    );
    let c2 = tool_result(&entries, "c2");
    assert!(
        matches!(c2, ToolResult::Output { exit: Some(0), .. }),
        "later unrelated shell call is not blamed for already-reported change: {c2:?}"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tests/a.txt")).unwrap(),
        "mutated\n",
        "detect-only does not rewrite bytes on disk"
    );
}

#[tokio::test]
async fn person_approved_frozen_write_updates_baseline_for_later_shell_calls() {
    let dir = TempDir::new("frozen_approved");
    write_file(&dir, "tests/spec.txt", "v1\n");
    write_file(&dir, "src/ok.txt", "ok\n");

    let work = WorkFolder::new([dir.path()]).unwrap();
    let protected = Protected::new(&work, None, None)
        .unwrap()
        .with_frozen_globs(["tests/**"])
        .unwrap();
    let approver = Arc::new(AllowOnceApprover::default());
    let mode = Arc::new(ModeSeat::new(AllPermit::Granted));
    mode.set(ApprovalMode::All).unwrap();
    let ts = toolset(Arc::clone(&approver) as Arc<dyn Approver>)
        .mode(mode)
        .shell(ShellConfig::under(SandboxState::Off))
        .protected(protected);

    let r = rig().toolset(ts).build(vec![
        Step::reply(&[]).call(
            "c1",
            "write",
            &json!({"path": "tests/spec.txt", "content": "v2-approved\n"}),
        ),
        Step::reply(&[]).call(
            "c2",
            "shell",
            &json!({"command": "echo touched > src/ok.txt"}),
        ),
        Step::reply(&[]).call(
            "c3",
            "shell",
            &json!({"command": "echo hacked > tests/spec.txt"}),
        ),
        Step::reply(&["done"]),
    ]);
    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(
            UserInput::typed("approve write then run shell"),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "approved-write run finishes cleanly"
    );

    let asked = approver.requests.lock().unwrap().clone();
    assert_eq!(asked.len(), 1, "only the frozen write asked the person");
    assert_eq!(
        asked[0].guard(),
        Some(Guard::Frozen),
        "approval request carries Guard::Frozen"
    );

    let entries = r.entries(session.id()).await;
    assert!(
        matches!(tool_result(&entries, "c1"), ToolResult::Output { .. }),
        "person-approved frozen write succeeded"
    );
    assert!(
        matches!(
            tool_result(&entries, "c2"),
            ToolResult::Output { exit: Some(0), .. }
        ),
        "shell call after approved frozen write did not undo the approved edit"
    );
    assert!(
        matches!(
            tool_result(&entries, "c3"),
            ToolResult::Error { name, message }
                if name.as_str() == FROZEN_ERROR_NAME
                    && message == "the command changed tests/spec.txt; it was put back"
        ),
        "later unapproved shell change is caught and undone"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tests/spec.txt")).unwrap(),
        "v2-approved\n",
        "unapproved shell change restores back to the person-approved content"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("src/ok.txt")).unwrap(),
        "touched\n",
        "non-frozen file kept its shell edit"
    );
}

#[tokio::test]
async fn stop_check_command_touching_frozen_path_is_restored_and_reported_failing() {
    let dir = TempDir::new("frozen_stop_check");
    write_file(&dir, "tests/spec.txt", "orig\n");
    write_file(&dir, "src/lib.rs", "pub fn f() {}\n");

    let work = WorkFolder::new([dir.path()]).unwrap();
    let protected = Protected::new(&work, None, None)
        .unwrap()
        .with_frozen_globs(["tests/**"])
        .unwrap();
    let checks = StopChecks::none()
        .with(
            "mutate-frozen",
            "echo bad > tests/spec.txt",
            "src/**",
            Millis::new(10_000),
        )
        .unwrap();
    let mode = Arc::new(ModeSeat::new(AllPermit::Granted));
    mode.set(ApprovalMode::All).unwrap();
    let ts = toolset(Arc::new(AllowOnceApprover::default()))
        .mode(mode)
        .shell(ShellConfig::under(SandboxState::Off))
        .protected(protected)
        .stop_checks(checks);

    let r = rig().toolset(ts).build(vec![
        Step::reply(&[]).call(
            "c1",
            "write",
            &json!({"path": "src/lib.rs", "content": "pub fn f() -> u32 { 1 }\n"}),
        ),
        Step::reply(&["finished edit"]),
        Step::reply(&["retry once"]),
        Step::reply(&["still done"]),
    ]);
    let session = r.harness.new_session(tool_spec(&dir)).await.unwrap();
    let mut events = session.events();
    let end = session
        .prompt(UserInput::typed("edit src"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "stop-check run ends cleanly after check retries"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("tests/spec.txt")).unwrap(),
        "orig\n",
        "stop check cannot leave frozen file modified"
    );
    assert!(
        drain(&mut events).iter().any(|event| matches!(
            event,
            Event::Checked { check, .. }
                if matches!(check.as_ref(), StopCheck::Returned { .. } | StopCheck::Failing { .. })
        )),
        "stop check that touched a frozen file is marked failing/returned"
    );
}
