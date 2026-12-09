#![cfg(test)]
//! Cancellation and drop while calls are answered (design §6.2's table, the Approving and Running rows, and the
//! point between two calls), by token and by a dropped run future. For each: what the journal holds when the run is
//! gone, and what the same handle's next call and a fresh open do with it: a `started` call is settled
//! `interrupted`, any other unanswered call `not_run`, and no effect ever runs twice.
//!
//! The commands are the test's own, in a temporary directory; none is chosen by a model.

use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::json;
use tokio::task::JoinHandle;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::ToolResult;
use tongs_core::events::{ApprovalAnswer, CallOutcome, Event, Wait};
use tongs_core::run::{RunEnd, RunError, Session, Stop, UserInput};
use tongs_core::store::{Durability, Store};
use tongs_core::tools::AllowAll;
use tongs_core::workfolder::WorkFolder;

use super::support::{
    Holding, Recording, Rig, Stalling, Step, TempDir, call_events, drain, kinds, result_of, rig,
    tool_spec, wait_for, within,
};

/// Where the run goes on after the cancel or the drop.
#[derive(Clone, Copy, Debug)]
enum After {
    /// The same handle's next call.
    SameHandle,
    /// A fresh open of the session.
    Reopen,
}

const BOTH: [After; 2] = [After::SameHandle, After::Reopen];

/// Starts a prompt on its own task, so the test can fire its token or drop it.
fn spawn_prompt(
    session: &Session,
    cancel: &CancellationToken,
) -> JoinHandle<Result<RunEnd, RunError>> {
    let (session, cancel) = (session.clone(), cancel.clone());
    tokio::spawn(async move { session.prompt(UserInput::typed("Go."), cancel).await })
}

/// Drops the run future at the await it is held at.
async fn drop_run(run: JoinHandle<Result<RunEnd, RunError>>) {
    run.abort();
    let joined = within(run).await;
    assert!(
        joined.is_err_and(|error| error.is_cancelled()),
        "the run was dropped before it ended"
    );
}

/// Goes on as `after` says, with a plain answer next; the calls a repair answered, in order.
async fn go_on(
    rig: &Rig,
    session: Session,
    after: After,
    dir: &TempDir,
) -> Vec<(String, ToolResult)> {
    let (session, mut seen) = match after {
        After::SameHandle => {
            let mut events = session.events();
            drain(&mut events);
            (session, events)
        }
        After::Reopen => {
            let id = session.id();
            drop(session);
            let work = WorkFolder::new([dir.path()]).unwrap();
            let session = rig.harness.open_session_with(&id, work).await.unwrap();
            let events = session.events();
            (session, events)
        }
    };
    let end = session
        .prompt(UserInput::typed("Go on."), CancellationToken::new())
        .await
        .unwrap_or_else(|error| panic!("{after:?}: {error}"));
    assert_eq!(end.stop, Stop::EndTurn, "{after:?}");
    rig.path_is_whole(session.id()).await;
    drain(&mut seen)
        .into_iter()
        .filter_map(|event| {
            if let Event::JournalRepaired { calls, .. } = event {
                Some(calls)
            } else {
                None
            }
        })
        .flatten()
        .map(|call| (call.call.as_str().to_owned(), call.result))
        .collect()
}

/// The process id a command wrote at `rel`, once it is there.
async fn pid_in(dir: &TempDir, rel: &str) -> u32 {
    within(async {
        loop {
            if let Some(text) = dir.read(rel)
                && let Ok(pid) = text.trim().parse()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

/// Waits until process `pid` is gone, failing by name after the guard.
async fn gone(pid: u32) {
    let alive = || {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    within(async {
        while alive() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
}

/// A first answer whose write asks and is never answered, a read after it, and the answer after the cancel.
fn asking_script() -> Vec<Step> {
    vec![
        Step::reply(&[])
            .call("c1", "write", &json!({"path": "w.txt", "content": "x"}))
            .call("c2", "read", &json!({"path": "w.txt"})),
        Step::reply(&["After."]),
    ]
}

#[tokio::test]
async fn approving_a_fired_token_withdraws_the_request_and_cancels_every_call() {
    for after in BOTH {
        let dir = TempDir::new("approve-token");
        let holding = Arc::new(Holding::default());
        let rig = rig()
            .tools(Arc::clone(&holding) as _)
            .build(asking_script());
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        let mut events = session.events();
        let cancel = CancellationToken::new();
        let run = spawn_prompt(&session, &cancel);
        wait_for(&mut events, |event| {
            matches!(
                event,
                Event::Waiting {
                    wait: Wait::Approval { .. },
                    ..
                }
            )
        })
        .await;
        cancel.cancel();
        let end = within(run).await.unwrap().unwrap();
        assert_eq!(end.stop, Stop::Cancelled, "{after:?}");

        let entries = rig.entries(session.id()).await;
        assert_eq!(
            kinds(&entries),
            ["header", "policy", "user", "assistant", "tool", "tool"],
            "{after:?}: both calls answered, no `started`"
        );
        assert_eq!(result_of(&entries, "c1"), ToolResult::Cancelled);
        assert_eq!(result_of(&entries, "c2"), ToolResult::Cancelled);
        assert_eq!(
            (
                holding.asked.load(Ordering::SeqCst),
                holding.withdrawn.load(Ordering::SeqCst)
            ),
            (1, 1),
            "the request was withdrawn from the host"
        );
        let seen = drain(&mut events);
        assert!(seen.iter().any(|event| matches!(
            event,
            Event::ApprovalDecided {
                answer: ApprovalAnswer::Withdrawn,
                ..
            }
        )));
        assert_eq!(
            call_events(&seen),
            [
                "decided c1",
                "finished c1 cancelled",
                "finished c2 cancelled"
            ],
            "{after:?}: after the wait, the withdrawal and one finish per call"
        );

        assert_eq!(
            go_on(&rig, session, after, &dir).await,
            [],
            "{after:?}: nothing to repair"
        );
        assert_eq!(dir.read("w.txt"), None, "{after:?}: the write never ran");
    }
}

#[tokio::test]
async fn approving_a_dropped_run_leaves_its_calls_to_the_repair_as_not_run() {
    for after in BOTH {
        let dir = TempDir::new("approve-drop");
        let holding = Arc::new(Holding::default());
        let rig = rig()
            .tools(Arc::clone(&holding) as _)
            .build(asking_script());
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        let mut events = session.events();
        let run = spawn_prompt(&session, &CancellationToken::new());
        wait_for(&mut events, |event| {
            matches!(
                event,
                Event::Waiting {
                    wait: Wait::Approval { .. },
                    ..
                }
            )
        })
        .await;
        drop_run(run).await;
        assert_eq!(
            holding.withdrawn.load(Ordering::SeqCst),
            1,
            "{after:?}: dropping the run drops the host's request"
        );
        assert_eq!(
            kinds(&rig.entries(session.id()).await),
            ["header", "policy", "user", "assistant"],
            "{after:?}: the calls are unanswered"
        );

        assert_eq!(
            go_on(&rig, session, after, &dir).await,
            [
                ("c1".to_owned(), ToolResult::NotRun),
                ("c2".to_owned(), ToolResult::NotRun)
            ],
            "{after:?}: neither had started"
        );
        assert_eq!(dir.read("w.txt"), None, "{after:?}: the write never ran");
        assert_eq!(
            holding.asked.load(Ordering::SeqCst),
            1,
            "{after:?}: nothing asked again"
        );
    }
}

/// A command that counts its runs, starts a long `sleep` in its process group and writes the sleep's pid, then
/// waits; a read after it; the answer after the cancel.
fn running_script() -> Vec<Step> {
    vec![
        Step::reply(&[])
            .call(
                "c1",
                "shell",
                &json!({"command": "echo ran >> runs.txt; sleep 30 & echo $! > sleep.pid; wait"}),
            )
            .call("c2", "read", &json!({"path": "runs.txt"})),
        Step::reply(&["After."]),
    ]
}

#[tokio::test]
async fn running_a_fired_token_ends_the_process_group_and_cancels_the_rest() {
    for after in BOTH {
        let dir = TempDir::new("running-token");
        let store = Recording::new();
        let rig = rig()
            .store(Arc::clone(&store) as Arc<dyn Store>)
            .tools(Arc::new(AllowAll))
            .build(running_script());
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        let mut events = session.events();
        let cancel = CancellationToken::new();
        let run = spawn_prompt(&session, &cancel);
        let sleep = pid_in(&dir, "sleep.pid").await;
        cancel.cancel();
        let end = within(run).await.unwrap().unwrap();
        assert_eq!(end.stop, Stop::Cancelled, "{after:?}");
        gone(sleep).await;

        let entries = rig.entries(session.id()).await;
        assert_eq!(
            kinds(&entries),
            [
                "header",
                "policy",
                "user",
                "assistant",
                "started",
                "tool",
                "tool"
            ],
            "{after:?}"
        );
        assert_eq!(result_of(&entries, "c1"), ToolResult::Cancelled);
        assert_eq!(result_of(&entries, "c2"), ToolResult::Cancelled);
        assert_eq!(
            store.appends()[3].1,
            Durability::Synced,
            "{after:?}: `started` was durable before the command began"
        );
        let took = drain(&mut events).into_iter().find_map(|event| {
            if let Event::CallFinished {
                outcome: CallOutcome::Cancelled { took },
                ..
            } = event
            {
                Some(took)
            } else {
                None
            }
        });
        assert!(
            matches!(took, Some(Some(_))),
            "the cancelled command's time is reported: {took:?}"
        );

        assert_eq!(go_on(&rig, session, after, &dir).await, [], "{after:?}");
        assert_eq!(
            dir.read("runs.txt").as_deref(),
            Some("ran\n"),
            "{after:?}: the command ran once"
        );
    }
}

#[tokio::test]
async fn running_a_dropped_run_ends_the_process_group_and_the_repair_says_interrupted() {
    for after in BOTH {
        let dir = TempDir::new("running-drop");
        let rig = rig().tools(Arc::new(AllowAll)).build(running_script());
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        let run = spawn_prompt(&session, &CancellationToken::new());
        let sleep = pid_in(&dir, "sleep.pid").await;
        drop_run(run).await;
        gone(sleep).await;
        assert_eq!(
            kinds(&rig.entries(session.id()).await),
            ["header", "policy", "user", "assistant", "started"],
            "{after:?}: the call started, and no result landed"
        );

        let id = session.id();
        assert_eq!(
            go_on(&rig, session, after, &dir).await,
            [
                ("c1".to_owned(), ToolResult::Interrupted),
                ("c2".to_owned(), ToolResult::NotRun)
            ],
            "{after:?}: the started call is interrupted, never run again"
        );
        let entries = rig.entries(id).await;
        assert_eq!(result_of(&entries, "c1"), ToolResult::Interrupted);
        assert_eq!(
            dir.read("runs.txt").as_deref(),
            Some("ran\n"),
            "{after:?}: the command ran once"
        );
    }
}

/// A read that runs at once and a write after it; the answer after the cancel.
fn between_script() -> Vec<Step> {
    vec![
        Step::reply(&[])
            .call("c1", "read", &json!({"path": "a.txt"}))
            .call("c2", "write", &json!({"path": "b.txt", "content": "late"})),
        Step::reply(&["After."]),
    ]
}

#[tokio::test]
async fn between_two_calls_a_fired_token_cancels_the_rest_before_any_runs() {
    for after in BOTH {
        let dir = TempDir::new("between-token");
        dir.file("a.txt", "alpha\n");
        let store = Recording::new();
        let rig = rig()
            .store(Arc::clone(&store) as Arc<dyn Store>)
            .tools(Arc::new(AllowAll))
            .build(vec![
                Step::reply(&[])
                    .call("c1", "read", &json!({"path": "a.txt"}))
                    .call("c2", "list", &json!({"path": "."}))
                    .call("c3", "write", &json!({"path": "b.txt", "content": "late"})),
                Step::reply(&["After."]),
            ]);
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        let mut events = session.events();
        let cancel = CancellationToken::new();
        // policy, user, assistant, then the read's result: the token fires as the first call is answered.
        store.fire_on(4, cancel.clone());
        let end = session
            .prompt(UserInput::typed("Go."), cancel)
            .await
            .unwrap();
        assert_eq!(end.stop, Stop::Cancelled, "{after:?}");
        let entries = rig.entries(session.id()).await;
        assert_eq!(
            kinds(&entries),
            [
                "header",
                "policy",
                "user",
                "assistant",
                "tool",
                "tool",
                "tool"
            ],
            "{after:?}: no `started` for the write"
        );
        assert!(matches!(
            result_of(&entries, "c1"),
            ToolResult::Output { .. }
        ));
        assert_eq!(
            result_of(&entries, "c2"),
            ToolResult::Cancelled,
            "{after:?}: a read that needs no approval is not run either"
        );
        assert_eq!(result_of(&entries, "c3"), ToolResult::Cancelled);
        assert_eq!(
            call_events(&drain(&mut events)),
            [
                "planned c1",
                "started c1",
                "wait-tool c1",
                "finished c1 output",
                "finished c2 cancelled",
                "finished c3 cancelled"
            ],
            "{after:?}: the loop stops before the next call is planned, not the tool after it starts"
        );

        assert_eq!(go_on(&rig, session, after, &dir).await, [], "{after:?}");
        assert_eq!(dir.read("b.txt"), None, "{after:?}: the write never ran");
    }
}

#[tokio::test]
async fn between_two_calls_a_dropped_run_leaves_the_second_not_run() {
    for after in BOTH {
        let dir = TempDir::new("between-drop");
        dir.file("a.txt", "alpha\n");
        let store = Stalling::new();
        let rig = rig()
            .store(Arc::clone(&store) as Arc<dyn Store>)
            .tools(Arc::new(AllowAll))
            .build(between_script());
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        // policy, user, assistant, the read's result, then the write's `started`: held before a byte of it lands.
        store.stall_on(5);
        let run = spawn_prompt(&session, &CancellationToken::new());
        store.held().await;
        drop_run(run).await;
        let entries = rig.entries(session.id()).await;
        assert_eq!(
            kinds(&entries),
            ["header", "policy", "user", "assistant", "tool"],
            "{after:?}: the first call answered, the second not begun"
        );

        assert_eq!(
            go_on(&rig, session, after, &dir).await,
            [("c2".to_owned(), ToolResult::NotRun)],
            "{after:?}"
        );
        assert_eq!(dir.read("b.txt"), None, "{after:?}: the write never ran");
    }
}
