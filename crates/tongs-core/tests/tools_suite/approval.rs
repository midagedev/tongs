//! The approval gate: the default policy, the four decisions, what an "always" covers, cancellation, and the test
//! approvers. `admit` is called without `run`, so nothing here starts a command or writes a file unless a test says so.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    AllowAll, Allowance, ApprovalError, ApprovalGate, ApprovalPolicy, ApprovalRequest, Approver,
    BoxFuture, Decision, DenyAll, Effect, ReadPolicy, Scripted, ToolError, Toolbox,
};

use crate::support::{TempDir, cx_over, toolbox_with};

fn once() -> Decision {
    Decision::AllowOnce
}

fn always() -> Decision {
    Decision::AllowAlways
}

fn reject(why: &str) -> Decision {
    Decision::RejectOnce {
        why: why.to_owned(),
    }
}

fn reject_always(why: &str) -> Decision {
    Decision::RejectAlways {
        why: why.to_owned(),
    }
}

/// A toolbox over a fresh folder and a scripted approver, with the folder (kept alive by the caller).
fn scripted_box(test: &str, answers: Vec<Decision>) -> (TempDir, Arc<Scripted>, Toolbox) {
    scripted_box_raw(test, answers.into_iter().map(Ok).collect())
}

/// The same with answers that may be errors.
fn scripted_box_raw(
    test: &str,
    answers: Vec<Result<Decision, ApprovalError>>,
) -> (TempDir, Arc<Scripted>, Toolbox) {
    let dir = TempDir::new(test);
    dir.file("a.txt", "a");
    let approver = Arc::new(Scripted::new(answers));
    let toolbox = toolbox_with(
        cx_over(&[dir.path()]),
        Arc::clone(&approver) as Arc<dyn Approver>,
    );
    (dir, approver, toolbox)
}

async fn admit(
    toolbox: &Toolbox,
    tool: &str,
    args: &serde_json::Value,
) -> Result<Allowance, ToolError> {
    let prepared = toolbox
        .prepare(tool, &args.to_string())
        .expect("the call plans");
    toolbox
        .admit(prepared, &CancellationToken::new())
        .await
        .map(|admitted| admitted.allowance().clone())
}

#[tokio::test]
async fn by_default_reads_in_a_granted_root_pass_and_everything_else_asks() {
    let (_dir, approver, toolbox) =
        scripted_box("gate_default", vec![once(), once(), once(), once()]);
    for (tool, args) in [
        ("read", json!({"path": "a.txt"})),
        ("list", json!({})),
        ("grep", json!({"pattern": "a"})),
    ] {
        assert_eq!(
            admit(&toolbox, tool, &args)
                .await
                .expect("a read is let through"),
            Allowance::ByPolicy,
            "{tool} inside the folder does not ask"
        );
    }
    assert!(approver.asked().is_empty(), "no read reached the approver");
    for (tool, args) in [
        ("write", json!({"path": "n.txt", "content": "x"})),
        (
            "edit",
            json!({"path": "a.txt", "old_text": "a", "new_text": "b"}),
        ),
        ("move", json!({"from": "a.txt", "to": "b.txt"})),
        ("shell", json!({"command": "echo hi"})),
    ] {
        assert_eq!(
            admit(&toolbox, tool, &args)
                .await
                .expect("the approver allows"),
            Allowance::Once,
            "{tool} asks and is let through once"
        );
    }
    assert_eq!(
        approver.asked().len(),
        4,
        "write, edit, move and shell each asked once"
    );
}

#[tokio::test]
async fn the_policy_can_make_reads_ask_too() {
    let dir = TempDir::new("gate_reads_ask");
    dir.file("a.txt", "a");
    let approver = Arc::new(Scripted::new(vec![Ok(once())]));
    let cx = cx_over(&[dir.path()]);
    let registry =
        Toolbox::builtin_registry(tongs_core::tools::SchemaSubset::BLOOMERY).expect("registry");
    let policy = ApprovalPolicy {
        reads: ReadPolicy::Ask,
    };
    let toolbox = Toolbox::new(
        registry,
        cx,
        ApprovalGate::new(Arc::clone(&approver) as _, policy),
    );
    admit(&toolbox, "read", &json!({"path": "a.txt"}))
        .await
        .expect("allowed once");
    assert_eq!(
        approver.asked().len(),
        1,
        "with ReadPolicy::Ask a read asks"
    );
}

#[tokio::test]
async fn the_request_carries_the_arguments_as_sent_and_one_line_per_effect() {
    let (_dir, approver, toolbox) = scripted_box("gate_request", vec![once()]);
    let args = r#"{ "from" : "a.txt",   "to": "b.txt" }"#;
    let prepared = toolbox.prepare("move", args).expect("plans");
    toolbox
        .admit(prepared, &CancellationToken::new())
        .await
        .expect("allowed");
    let asked = approver.asked();
    let request: &ApprovalRequest = asked.first().expect("one request");
    assert_eq!(
        request.arguments(),
        args,
        "the bytes the server sent, spacing included"
    );
    assert_eq!(request.tool().as_str(), "move", "the tool is named");
    assert_eq!(
        request.describe(),
        "move a.txt to b.txt",
        "one line saying exactly what would happen"
    );
    assert!(
        matches!(request.effects(), [Effect::Move { .. }]),
        "the effects are the plan's: {:?}",
        request.effects()
    );
}

#[tokio::test]
async fn allow_once_asks_again_for_the_next_call() {
    let (_dir, approver, toolbox) = scripted_box("gate_once", vec![once(), once()]);
    let args = json!({"command": "echo hi"});
    assert_eq!(
        admit(&toolbox, "shell", &args).await.expect("first"),
        Allowance::Once,
        "first call"
    );
    assert_eq!(
        admit(&toolbox, "shell", &args).await.expect("second"),
        Allowance::Once,
        "second call"
    );
    assert_eq!(approver.asked().len(), 2, "allow-once covers one call");
}

#[tokio::test]
async fn allow_always_for_a_process_covers_that_exact_command_and_nothing_else() {
    let (_dir, approver, toolbox) = scripted_box(
        "gate_always_process",
        vec![always(), once(), once(), once(), once()],
    );
    let first = admit(&toolbox, "shell", &json!({"command": "cargo test"}))
        .await
        .expect("allowed always");
    let Allowance::Always(key) = first else {
        panic!("the answer was always, got {first:?}");
    };
    assert_eq!(
        key.to_string(),
        "process:cargo test",
        "the key is the command string as received"
    );
    assert_eq!(
        admit(&toolbox, "shell", &json!({"command": "cargo test"}))
            .await
            .expect("granted"),
        Allowance::Granted,
        "the same command passes without asking"
    );
    assert_eq!(approver.asked().len(), 1, "the grant answered it");
    for other in ["cargo test ", "cargo test --all", "cargo  test", "cargo"] {
        assert_eq!(
            admit(&toolbox, "shell", &json!({"command": other}))
                .await
                .expect("asked"),
            Allowance::Once,
            "{other:?} is another string and asks (no prefix or pattern match)"
        );
    }
    assert_eq!(
        approver.asked().len(),
        5,
        "the always, then each of the four other strings"
    );
}

#[tokio::test]
async fn allow_always_for_a_write_covers_that_tool_in_that_root_only() {
    let (dir, approver, toolbox) =
        scripted_box("gate_always_write", vec![always(), once(), once()]);
    admit(
        &toolbox,
        "write",
        &json!({"path": "one.txt", "content": "1"}),
    )
    .await
    .expect("always");
    assert_eq!(
        admit(
            &toolbox,
            "write",
            &json!({"path": "deeper/two.txt", "content": "2"})
        )
        .await
        .expect("granted"),
        Allowance::Granted,
        "another file in the same root, by the same tool"
    );
    assert_eq!(
        admit(
            &toolbox,
            "edit",
            &json!({"path": "a.txt", "old_text": "a", "new_text": "b"})
        )
        .await
        .expect("asked"),
        Allowance::Once,
        "another tool asks even for the same root"
    );
    drop(dir);
    assert_eq!(approver.asked().len(), 2, "the always, then the edit");
}

#[tokio::test]
async fn a_second_root_is_not_covered_by_the_first_roots_grant() {
    let first = TempDir::new("gate_roots_a");
    let second = TempDir::new("gate_roots_b");
    let approver = Arc::new(Scripted::new(vec![Ok(always()), Ok(once())]));
    let toolbox = toolbox_with(
        cx_over(&[first.path(), second.path()]),
        Arc::clone(&approver) as Arc<dyn Approver>,
    );
    let in_first = first.join("x.txt");
    let in_second = second.join("x.txt");
    admit(
        &toolbox,
        "write",
        &json!({"path": in_first.to_str().expect("utf-8"), "content": "1"}),
    )
    .await
    .expect("always");
    let result = admit(
        &toolbox,
        "write",
        &json!({"path": in_second.to_str().expect("utf-8"), "content": "2"}),
    )
    .await
    .expect("asked");
    assert_eq!(
        result,
        Allowance::Once,
        "the grant names its root, so the other root asks"
    );
}

#[tokio::test]
async fn a_grant_for_one_root_does_not_cover_a_move_into_another() {
    let first = TempDir::new("gate_partial_a");
    let second = TempDir::new("gate_partial_b");
    first.file("f.txt", "f");
    let approver = Arc::new(Scripted::new(vec![Ok(always()), Ok(once())]));
    let toolbox = toolbox_with(
        cx_over(&[first.path(), second.path()]),
        Arc::clone(&approver) as Arc<dyn Approver>,
    );
    let into_first = first.join("moved.txt");
    let from = first.join("f.txt");
    let into_second = second.join("g.txt");
    admit(
        &toolbox,
        "move",
        &json!({"from": from.to_str().expect("utf-8"), "to": into_first.to_str().expect("utf-8")}),
    )
    .await
    .expect("always, for moves inside the first root");
    let across = admit(
        &toolbox,
        "move",
        &json!({"from": from.to_str().expect("utf-8"), "to": into_second.to_str().expect("utf-8")}),
    )
    .await
    .expect("asked");
    assert_eq!(
        across,
        Allowance::Once,
        "half of the move is covered by the grant and half is not, so it asks"
    );
    assert_eq!(
        approver.asked().len(),
        2,
        "the always, then the move across"
    );
}

#[tokio::test]
async fn a_move_across_two_roots_needs_a_grant_for_each() {
    let first = TempDir::new("gate_move_a");
    let second = TempDir::new("gate_move_b");
    first.file("f.txt", "f");
    let approver = Arc::new(Scripted::new(vec![Ok(always()), Ok(once())]));
    let toolbox = toolbox_with(
        cx_over(&[first.path(), second.path()]),
        Arc::clone(&approver) as Arc<dyn Approver>,
    );
    let from = first.join("f.txt");
    let to = second.join("g.txt");
    let granted = admit(
        &toolbox,
        "move",
        &json!({"from": from.to_str().expect("utf-8"), "to": to.to_str().expect("utf-8")}),
    )
    .await
    .expect("always");
    let Allowance::Always(key) = granted else {
        panic!("expected an always key, got {granted:?}")
    };
    assert_eq!(
        key.parts().count(),
        2,
        "a move across roots names both roots in its key"
    );
    assert_eq!(
        admit(
            &toolbox,
            "write",
            &json!({"path": to.to_str().expect("utf-8"), "content": "x"})
        )
        .await
        .expect("asked"),
        Allowance::Once,
        "a write is another tool: the move's grant does not cover it"
    );
}

#[tokio::test]
async fn a_rejection_gives_the_models_text_and_runs_nothing() {
    let (dir, approver, toolbox) = scripted_box("gate_reject", vec![reject("not in this project")]);
    let prepared = toolbox
        .prepare("write", r#"{"path":"new.txt","content":"x"}"#)
        .expect("plans");
    let error = toolbox
        .admit(prepared, &CancellationToken::new())
        .await
        .expect_err("rejected");
    assert_eq!(
        error.for_model(),
        "rejected: the user did not allow this call to write (not in this project); do not repeat it, ask the user or choose another way.",
        "the host's reason reaches the model in one sentence"
    );
    assert!(!dir.join("new.txt").exists(), "nothing ran");
    assert_eq!(approver.asked().len(), 1, "the request was asked once");
}

#[tokio::test]
async fn reject_once_asks_again_and_reject_always_is_remembered() {
    let (_dir, approver, toolbox) = scripted_box(
        "gate_reject_always",
        vec![reject("no"), reject_always("never")],
    );
    let args = json!({"command": "rm -rf build"});
    let first = admit(&toolbox, "shell", &args)
        .await
        .expect_err("rejected once");
    assert_eq!(first.name(), "rejected", "first answer");
    let second = admit(&toolbox, "shell", &args)
        .await
        .expect_err("rejected always");
    assert!(
        second.for_model().contains("(never)"),
        "the second request was asked and answered: {}",
        second.for_model()
    );
    assert_eq!(approver.asked().len(), 2, "reject-once does not stick");
    let third = admit(&toolbox, "shell", &args)
        .await
        .expect_err("remembered");
    assert!(
        third.for_model().contains("(never)"),
        "the remembered rejection gives the same reason: {}",
        third.for_model()
    );
    assert_eq!(
        approver.asked().len(),
        2,
        "reject-always answered the third call without asking"
    );
    let other = admit(&toolbox, "shell", &json!({"command": "ls"}))
        .await
        .expect_err("asked, and the script is empty");
    assert_eq!(
        other.name(),
        "approval_transport",
        "a different command is not covered by the rejection: it asked, and the empty script could not answer"
    );
}

/// An approver whose request never resolves, and which records when the request was dropped.
struct Hanging {
    dropped: Arc<AtomicBool>,
}

struct SetOnDrop(Arc<AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl Approver for Hanging {
    fn decide<'a>(
        &'a self,
        _request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        let guard = SetOnDrop(Arc::clone(&self.dropped));
        Box::pin(async move {
            let _guard = guard;
            std::future::pending::<Result<Decision, ApprovalError>>().await
        })
    }
}

#[tokio::test]
async fn cancel_while_the_host_is_deciding_withdraws_the_request_and_records_no_grant() {
    let dir = TempDir::new("gate_cancel");
    let dropped = Arc::new(AtomicBool::new(false));
    let toolbox = toolbox_with(
        cx_over(&[dir.path()]),
        Arc::new(Hanging {
            dropped: Arc::clone(&dropped),
        }),
    );
    let prepared = toolbox
        .prepare("shell", r#"{"command":"echo hi"}"#)
        .expect("plans");
    let plan = prepared.plan().clone();
    let cancel = CancellationToken::new();
    let canceller = cancel.clone();
    let (result, ()) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            toolbox.admit(prepared, &cancel)
        ),
        async move {
            tokio::task::yield_now().await;
            canceller.cancel();
        }
    );
    let error = result
        .expect("the gate stopped waiting for the host within 10 s of the cancel")
        .expect_err("cancelled while asking");
    assert_eq!(
        error.name(),
        "cancelled",
        "the call is cancelled, not rejected"
    );
    assert!(
        dropped.load(Ordering::SeqCst),
        "the approver's future was dropped: the request is withdrawn"
    );
    let fresh = CancellationToken::new();
    let again = toolbox.gate().admit(&plan, &fresh);
    let asked_again = tokio::time::timeout(std::time::Duration::from_millis(50), again).await;
    assert!(
        asked_again.is_err(),
        "no grant or rejection was recorded: the next call asks (and hangs) again"
    );
}

#[tokio::test]
async fn a_host_that_cancels_its_request_and_a_failed_transport_are_named_apart() {
    let (_dir, _approver, toolbox) = scripted_box_raw(
        "gate_errors",
        vec![
            Err(ApprovalError::Cancelled),
            Err(ApprovalError::Transport {
                detail: "pipe closed".to_owned(),
            }),
        ],
    );
    let args = json!({"command": "echo hi"});
    let cancelled = admit(&toolbox, "shell", &args)
        .await
        .expect_err("host cancelled");
    assert_eq!(
        cancelled.name(),
        "cancelled",
        "the host's cancel is a cancelled call"
    );
    let transport = admit(&toolbox, "shell", &args)
        .await
        .expect_err("no answer");
    assert_eq!(
        transport.name(),
        "approval_transport",
        "a broken channel is named"
    );
    assert_eq!(
        transport.for_model(),
        "approval_transport: permission could not be asked for; nothing was run.",
        "and the model is told nothing ran, without the transport's detail"
    );
    assert!(
        transport.to_string().contains("pipe closed"),
        "the person's text keeps the detail: {transport}"
    );
}

#[tokio::test]
async fn an_empty_script_is_a_named_transport_error_not_a_panic() {
    let (_dir, _approver, toolbox) = scripted_box("gate_empty_script", Vec::new());
    let error = admit(&toolbox, "shell", &json!({"command": "echo hi"}))
        .await
        .expect_err("no answer left");
    assert_eq!(error.name(), "approval_transport", "the script ran out");
}

#[tokio::test]
async fn the_test_approvers_answer_as_named() {
    let dir = TempDir::new("gate_seats");
    let allow = toolbox_with(cx_over(&[dir.path()]), Arc::new(AllowAll));
    assert_eq!(
        admit(&allow, "shell", &json!({"command": "echo hi"}))
            .await
            .expect("allowed"),
        Allowance::Once,
        "AllowAll allows once per request"
    );
    assert_eq!(
        allow.gate().label(),
        "allow_all",
        "and names itself for the session's policy entry"
    );
    let deny = toolbox_with(
        cx_over(&[dir.path()]),
        Arc::new(DenyAll::new("denied by test")),
    );
    let error = admit(&deny, "shell", &json!({"command": "echo hi"}))
        .await
        .expect_err("denied");
    assert!(
        error.for_model().contains("(denied by test)"),
        "DenyAll's reason is the host's: {}",
        error.for_model()
    );
    assert_eq!(deny.gate().label(), "deny_all", "label");
}

#[tokio::test]
async fn an_always_key_is_sorted_and_the_same_for_the_same_plan() {
    let first = TempDir::new("gate_key_a");
    let second = TempDir::new("gate_key_b");
    first.file("f.txt", "f");
    let toolbox = toolbox_with(cx_over(&[first.path(), second.path()]), Arc::new(AllowAll));
    let from = first.join("f.txt");
    let to = second.join("g.txt");
    let args = json!({"from": from.to_str().expect("utf-8"), "to": to.to_str().expect("utf-8")})
        .to_string();
    let one = toolbox
        .prepare("move", &args)
        .expect("plans")
        .plan()
        .always_key();
    let two = toolbox
        .prepare("move", &args)
        .expect("plans")
        .plan()
        .always_key();
    assert_eq!(one, two, "the same plan writes the same key");
    let parts: Vec<String> = one.parts().map(ToString::to_string).collect();
    let mut sorted = parts.clone();
    sorted.sort();
    assert_eq!(parts, sorted, "the parts are in one fixed order");
}
