//! The `shell` tool against a scripted executor: what it asks the seat for, and what it does with the events that come
//! back. No process starts here, so these run the same on every platform.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    BoxFuture, EndOutcome, Ended, Event, ExecEnv, ExecError, ExecRequest, Executor, ExitReport,
    Millis, OutputEnd, RunningCommand, ShellConfig, ShellEnv, ShellTool, Tool, ToolCx,
};
use tongs_core::workfolder::WorkFolder;

use crate::support::{TempDir, bounded};

/// What the fake does for one command.
#[derive(Clone)]
struct Script {
    first: Vec<Event>,
    after_end: Vec<Event>,
    exit: ExitReport,
    /// How the exit says the output ended.
    output_end: OutputEnd,
    /// When set, `next` has nothing to say until `end` is called.
    hang_until_end: bool,
    /// Cancelled the first time `next` is asked: the cancel arrives while the command runs, at the same place every run.
    cancel_on_first_next: Option<CancellationToken>,
    /// What `end` says it found: the command was running, or had exited before.
    end_outcome: EndOutcome,
}

struct Fake {
    script: Script,
    requests: Arc<Mutex<Vec<ExecRequest>>>,
    ends: Arc<AtomicUsize>,
    refuse: Option<ExecError>,
}

struct FakeRunning {
    queue: VecDeque<Event>,
    after_end: VecDeque<Event>,
    exit: ExitReport,
    output_end: OutputEnd,
    hang: bool,
    cancel_on_first_next: Option<CancellationToken>,
    end_outcome: EndOutcome,
    ended: bool,
    exited: bool,
    ends: Arc<AtomicUsize>,
}

impl Executor for Fake {
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        self.requests.lock().expect("lock").push(request.clone());
        let result: Result<Box<dyn RunningCommand>, ExecError> = match &self.refuse {
            Some(error) => Err(error.clone()),
            None => Ok(Box::new(FakeRunning {
                queue: self.script.first.clone().into(),
                after_end: self.script.after_end.clone().into(),
                exit: self.script.exit,
                output_end: self.script.output_end,
                hang: self.script.hang_until_end,
                cancel_on_first_next: self.script.cancel_on_first_next.clone(),
                end_outcome: self.script.end_outcome,
                ended: false,
                exited: false,
                ends: Arc::clone(&self.ends),
            })),
        };
        Box::pin(async move { result })
    }
}

impl RunningCommand for FakeRunning {
    fn next(&mut self) -> BoxFuture<'_, Result<Event, ExecError>> {
        Box::pin(async move {
            if self.exited {
                return Err(ExecError::Finished);
            }
            if let Some(token) = self.cancel_on_first_next.take() {
                token.cancel();
            }
            if let Some(event) = self.queue.pop_front() {
                return Ok(event);
            }
            if self.hang && !self.ended {
                // Nothing to say until `end`: the caller drops this call when it ends the command, and asks again.
                std::future::pending::<()>().await;
            }
            self.exited = true;
            Ok(Event::Exited {
                exit: self.exit,
                output: self.output_end,
                left: tongs_core::tools::LeftBehind::Nothing,
            })
        })
    }

    fn end(&mut self) -> BoxFuture<'_, Result<EndOutcome, ExecError>> {
        Box::pin(async move {
            self.ends.fetch_add(1, Ordering::SeqCst);
            self.ended = true;
            self.queue.extend(self.after_end.drain(..));
            Ok(self.end_outcome)
        })
    }
}

struct Rig {
    dir: TempDir,
    cx: ToolCx,
    tool: ShellTool,
    requests: Arc<Mutex<Vec<ExecRequest>>>,
    ends: Arc<AtomicUsize>,
}

fn rig(test: &str, script: Script, refuse: Option<ExecError>, config: ShellConfig) -> Rig {
    let dir = TempDir::new(test);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let ends = Arc::new(AtomicUsize::new(0));
    let fake = Fake {
        script,
        requests: Arc::clone(&requests),
        ends: Arc::clone(&ends),
        refuse,
    };
    let work = WorkFolder::new([dir.path()]).expect("grant the folder");
    let cx = ToolCx::new(work, Arc::new(fake)).with_shell(config);
    Rig {
        dir,
        cx,
        tool: ShellTool::for_model().expect("spec"),
        requests,
        ends,
    }
}

fn exits(code: i32, output: &[&[u8]]) -> Script {
    Script {
        first: output
            .iter()
            .map(|bytes| Event::Output(bytes.to_vec()))
            .collect(),
        after_end: Vec::new(),
        exit: ExitReport::Code(code),
        output_end: OutputEnd::Closed,
        hang_until_end: false,
        cancel_on_first_next: None,
        end_outcome: EndOutcome::Signalled,
    }
}

fn config(env: &[(&str, &str)]) -> ShellConfig {
    ShellConfig {
        env: ShellEnv::new(env.iter().copied()),
        ..ShellConfig::default()
    }
}

#[tokio::test]
async fn the_seat_is_asked_for_sh_dash_c_in_the_planned_folder_with_exactly_the_hosts_environment()
{
    let rig = rig(
        "seat_request",
        exits(0, &[b"ok\n"]),
        None,
        config(&[("A", "1"), ("B", "2")]),
    );
    rig.dir.dir("sub");
    let plan = rig
        .tool
        .plan(
            &json!({"command": "make all", "cwd": "sub"}).to_string(),
            &rig.cx,
        )
        .expect("plans");
    let report = bounded(
        "the command",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(
        report.render(),
        "exit_code: 0\nok\n",
        "the fake's output and exit"
    );
    let requests = rig.requests.lock().expect("lock");
    let request = requests.first().expect("one request");
    let argv: Vec<&str> = request.argv.iter().map(String::as_str).collect();
    let want: &[&str] = if cfg!(windows) {
        &["cmd", "/C", "make all"]
    } else {
        &["/bin/sh", "-c", "make all"]
    };
    assert_eq!(
        argv, want,
        "the command line is one argument to the shell, not split by tongs"
    );
    assert_eq!(
        request.cwd.as_path(),
        rig.dir.join("sub"),
        "the directory is the planned one"
    );
    assert_eq!(
        request.env,
        ExecEnv::Only(ShellEnv::new([("A", "1"), ("B", "2")])),
        "the host's variables, and no others"
    );
}

/// 2026-12-11: the person's own line gets the environment the chat was started with, and the model's call
/// gets the host's allow-list, from the one tool: they differ in the constructor and in nothing else.
#[tokio::test]
async fn a_persons_line_is_started_with_the_inherited_environment_and_the_models_call_with_the_allow_list()
 {
    let rig = rig(
        "seat_whose_env",
        exits(0, &[b"ok\n"]),
        None,
        config(&[("PATH", "/usr/bin")]),
    );
    let mine = ShellTool::for_person().expect("spec");
    let report = bounded(
        "the person's line",
        mine.run_line("make all", &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(report.render(), "exit_code: 0\nok\n", "the line ran");
    let plan = rig
        .tool
        .plan(&json!({"command": "make all"}).to_string(), &rig.cx)
        .expect("plans");
    bounded(
        "the model's call",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    let requests = rig.requests.lock().expect("lock");
    let envs: Vec<&ExecEnv> = requests.iter().map(|request| &request.env).collect();
    assert_eq!(
        envs,
        [
            &ExecEnv::Inherited,
            &ExecEnv::Only(ShellEnv::new([("PATH", "/usr/bin")]))
        ],
        "the person's line inherits what the chat was started with; the model's call gets the allow-list, and no more"
    );
}

#[tokio::test]
async fn output_split_inside_a_character_is_joined_before_it_is_read() {
    let bytes = "caf\u{e9} \u{1f600} ok\n".as_bytes();
    let (left, right) = bytes.split_at(4); // inside the two-byte e-acute
    let (middle, tail) = right.split_at(3); // inside the four-byte emoji
    let rig = rig(
        "seat_split",
        exits(0, &[left, middle, tail]),
        None,
        config(&[]),
    );
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let report = bounded(
        "the command",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(
        report.render(),
        "exit_code: 0\ncaf\u{e9} \u{1f600} ok\n",
        "whole characters, no replacement marks"
    );
    assert!(!report.output.invalid_utf8, "a split is not an error");
}

#[tokio::test]
async fn a_timeout_asks_the_seat_to_end_the_group_once_and_still_reads_what_came_after() {
    let script = Script {
        first: vec![Event::Output(b"before\n".to_vec())],
        after_end: vec![Event::Output(b"during-end\n".to_vec())],
        exit: ExitReport::Signal(15),
        output_end: OutputEnd::Closed,
        hang_until_end: true,
        cancel_on_first_next: None,
        end_outcome: EndOutcome::Signalled,
    };
    let rig = rig(
        "seat_timeout",
        script,
        None,
        ShellConfig {
            default_timeout: Millis::new(1),
            ..config(&[])
        },
    );
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let report = bounded(
        "the command",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(
        report.ended,
        Ended::TimedOut,
        "the timeout, not the signal the fake reports, says why it ended"
    );
    assert_eq!(
        rig.ends.load(Ordering::SeqCst),
        1,
        "end was asked for exactly once"
    );
    // Re-pinned 2026-12-13: the result of a call the timeout ended ends with the note that says which limit it was
    // (the default, here 1 ms, since the call named none) and what to do next, after the output. Red before the change:
    // `ends_with("before\nduring-end\n")` failed on that line. The whole text is pinned, so the bytes written while the
    // group ended are still shown to be in it, in their place, which the old tail check did only by their being last.
    assert_eq!(
        report.render(),
        "exit_code: none (timed_out after 1 ms; the command and the processes it started were ended)\nbefore\nduring-end\nnote: no timeout_s was given, so the default of 1 ms ended it. A command that needs longer takes timeout_s, up to 600 s; a job that needs more than that must be split into steps that each finish in time.\n",
        "bytes written while the group ended are in the result"
    );
}

#[tokio::test]
async fn a_cancel_asks_the_seat_to_end_the_group_once() {
    let cancel = CancellationToken::new();
    let script = Script {
        first: Vec::new(),
        after_end: Vec::new(),
        exit: ExitReport::Signal(15),
        output_end: OutputEnd::Closed,
        hang_until_end: true,
        cancel_on_first_next: Some(cancel.clone()),
        end_outcome: EndOutcome::Signalled,
    };
    let rig = rig("seat_cancel", script, None, config(&[]));
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let report = bounded(
        "the cancelled command",
        rig.tool.execute(&plan, &rig.cx, &cancel),
    )
    .await
    .expect("reports");
    assert_eq!(report.ended, Ended::Cancelled, "cancelled");
    assert_eq!(
        rig.ends.load(Ordering::SeqCst),
        1,
        "end was asked for exactly once"
    );
}

#[tokio::test]
async fn a_cancel_that_arrives_after_the_command_exited_is_not_the_result() {
    let cancel = CancellationToken::new();
    let script = Script {
        first: vec![Event::Output(b"a\n".to_vec())],
        after_end: Vec::new(),
        exit: ExitReport::Code(0),
        output_end: OutputEnd::Closed,
        hang_until_end: false,
        cancel_on_first_next: Some(cancel.clone()),
        end_outcome: EndOutcome::AlreadyExited,
    };
    let rig = rig("seat_cancel_after_exit", script, None, config(&[]));
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let report = bounded("the command", rig.tool.execute(&plan, &rig.cx, &cancel))
        .await
        .expect("reports");
    assert_eq!(
        report.ended,
        Ended::Exited { code: 0 },
        "the seat said the command had exited before the end was asked for, so its own exit is the result"
    );
    assert_eq!(
        report.render(),
        "exit_code: 0\na\n",
        "with the output it wrote"
    );
    assert_eq!(
        rig.ends.load(Ordering::SeqCst),
        1,
        "the end was asked for once"
    );
}

#[tokio::test]
async fn an_exit_that_says_the_output_was_cut_puts_one_line_in_the_result_the_model_reads() {
    let script = Script {
        first: vec![Event::Output(b"a\n".to_vec())],
        after_end: Vec::new(),
        exit: ExitReport::Code(2),
        output_end: OutputEnd::HeldOpen,
        hang_until_end: false,
        cancel_on_first_next: None,
        end_outcome: EndOutcome::Signalled,
    };
    let rig = rig("seat_output_held_open", script, None, config(&[]));
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let report = bounded(
        "the command",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(
        report.output_end,
        OutputEnd::HeldOpen,
        "the exit's fact is the report's"
    );
    let output = bounded(
        "the command",
        rig.tool.run(plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(
        output.text(),
        "exit_code: 2\na\n[output may be incomplete: a process the command left behind still holds its output]",
        "the model is told in one line, after the output, and the exit code still leads"
    );
    assert_eq!(output.exit(), Some(2), "the exit code is the command's");
}

#[tokio::test]
async fn an_exit_that_read_the_output_to_its_end_adds_no_line() {
    let rig = rig("seat_output_closed", exits(2, &[b"a\n"]), None, config(&[]));
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let report = bounded(
        "the command",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(report.output_end, OutputEnd::Closed, "the output ended");
    assert_eq!(
        report.render(),
        "exit_code: 2\na\n",
        "and the result is as it always was"
    );
}

#[tokio::test]
async fn a_process_that_ends_by_a_signal_the_tool_did_not_send_is_named_that_way() {
    let script = Script {
        first: Vec::new(),
        after_end: Vec::new(),
        exit: ExitReport::Signal(11),
        output_end: OutputEnd::Closed,
        hang_until_end: false,
        cancel_on_first_next: None,
        end_outcome: EndOutcome::Signalled,
    };
    let rig = rig("seat_signal", script, None, config(&[]));
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let report = bounded(
        "the command",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect("runs");
    assert_eq!(
        report.ended,
        Ended::Signaled { signal: 11 },
        "a signal that was not ours"
    );
    assert_eq!(
        rig.ends.load(Ordering::SeqCst),
        0,
        "and nothing was ended by the tool"
    );
}

#[tokio::test]
async fn a_seat_that_cannot_start_the_command_gives_a_named_error() {
    let refuse = ExecError::Spawn {
        program: "/bin/sh".to_owned(),
        kind: std::io::ErrorKind::PermissionDenied,
    };
    let rig = rig("seat_refuse", exits(0, &[]), Some(refuse), config(&[]));
    let plan = rig.tool.plan(r#"{"command":"x"}"#, &rig.cx).expect("plans");
    let error = bounded(
        "the command",
        rig.tool.execute(&plan, &rig.cx, &CancellationToken::new()),
    )
    .await
    .expect_err("refused");
    assert_eq!(
        error.name(),
        "spawn_failed",
        "the seat's refusal is the call's error, by name"
    );
    assert_eq!(
        error.for_model(),
        "spawn_failed: /bin/sh could not be started (permission denied); check that the program exists.",
        "one sentence, with the kind and what to check"
    );
}
