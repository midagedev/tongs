//! The stop check's command kind (design §7.10) through the run loop: a scripted engine writes a file a configured
//! check names and ends its turn, and the harness runs the check's command through the `shell` tool's own plan and
//! executor before it accepts the end. Every command is a fixed one (`true`, `exit 3`) or a scripted executor; nothing
//! a model chose runs. The page kind is driven by the fake browser `run_api/check.rs` starts.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use tongs_core::BoxFuture;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, NoteKind, ToolResult};
use tongs_core::events::{Event, EventStream};
use tongs_core::run::{
    NotChecked, RETURNS, Session, SessionSpec, Stop, StopCheck, Toolset, UserInput,
};
use tongs_core::tools::{
    AllPermit, AllowAll, ApprovalMode, BUILTIN, Browser, Browsers, DenyAll, EndOutcome, ExecError,
    ExecRequest, ExitReport, LocalExecutor, ModeSeat, OutputEnd, PageCheck, PageSeat, Probe, Rules,
    RunningCommand, SandboxChoice, SandboxState, SchemaSubset, ShellConfig, ShellEnv, StopChecks,
    Toolbox, Waits,
};

use tongs_core::units::Millis;
use tongs_core::workfolder::WorkFolder;
use tongs_fake::browser::SCENE_VAR;

use super::support::{ALL_TOOLS, Rig, Step, TempDir, drain, rig, tool_spec};

/// A page with nothing wrong.
const CLEAN: &str = "<!doctype html><title>World</title><p>A world.</p>";

/// A page the fake throws on.
const THROWS: &str = "<!doctype html><title>World</title><p>A world.</p><!-- fake:throws -->";

/// What one prompt came to.
struct Turn {
    stop: Stop,
    checks: Vec<StopCheck>,
    notes: Vec<String>,
    requests: usize,
    answer: Option<String>,
}

/// A check named `tests` that runs `exit 3` for any `.rs` file: the failing one.
fn failing() -> StopChecks {
    check("tests", "exit 3", "*.rs")
}

/// A check named `ok` that runs `true`: the clean one.
fn clean() -> StopChecks {
    check("ok", "true", "*.rs")
}

fn check(name: &str, command: &str, when: &str) -> StopChecks {
    StopChecks::none()
        .with(name, command, when, ShellConfig::DEFAULT_TIMEOUT)
        .expect("a row of stop checks")
}

/// The kinds of the `checked` events a turn gave, in order.
fn kinds(checks: &[StopCheck]) -> Vec<&'static str> {
    checks
        .iter()
        .map(|check| match check {
            StopCheck::Clean { .. } => "clean",
            StopCheck::Returned { .. } => "returned",
            StopCheck::Failing { .. } => "failing",
            StopCheck::NotChecked { .. } => "not checked",
            StopCheck::Held { .. } => "held",
        })
        .collect()
}

/// The line of a turn's only event.
fn line(check: &StopCheck) -> String {
    let lines = check.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    lines[0].clone()
}

/// Writes `content` to `path`.
fn write(id: &'static str, path: &str, content: &str) -> Step {
    Step::reply(&[]).call(id, "write", &json!({"path": path, "content": content}))
}

fn done(words: &[&'static str]) -> Step {
    Step::reply(words)
}

async fn turn(rig: &Rig, session: &Session, events: &mut EventStream, text: &str) -> Turn {
    let end = session
        .prompt(UserInput::typed(text), CancellationToken::new())
        .await
        .unwrap();
    let checks = drain(events)
        .into_iter()
        .filter_map(|event| {
            if let Event::Checked { check, .. } = event {
                Some((*check).clone())
            } else {
                None
            }
        })
        .collect();
    let notes = rig
        .entries(session.id())
        .await
        .iter()
        .filter_map(|entry| {
            let EntryBody::Note(note) = &entry.body else {
                return None;
            };
            (note.note == NoteKind::Check).then(|| note.text.clone())
        })
        .collect();
    let answer = if let EntryBody::Assistant(assistant) = &end.last.body {
        Some(assistant.answer.text.clone())
    } else {
        None
    };
    Turn {
        stop: end.stop,
        checks,
        notes,
        requests: rig.engine.seen().len(),
        answer,
    }
}

/// A session over the built-in tools with `checks` as its stop checks, in `mode`, holding `rules`, commands started
/// on `executor`.
async fn start(
    steps: Vec<Step>,
    executor: Arc<dyn tongs_core::tools::Executor>,
    checks: StopChecks,
    mode: ApprovalMode,
    rules: Rules,
) -> (Rig, Session, EventStream, TempDir) {
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    seat.set(mode).expect("a permitted mode");
    start_with(seat, steps, executor, checks, rules).await
}

/// [`start`] on a seat the test keeps, so it can switch the mode between two turns.
async fn start_with(
    seat: Arc<ModeSeat>,
    steps: Vec<Step>,
    executor: Arc<dyn tongs_core::tools::Executor>,
    checks: StopChecks,
    rules: Rules,
) -> (Rig, Session, EventStream, TempDir) {
    start_by(seat, Arc::new(AllowAll), steps, executor, checks, rules).await
}

/// [`start_with`] on the approver `approver`: one that refuses answers a call that asks.
async fn start_by(
    seat: Arc<ModeSeat>,
    approver: Arc<dyn tongs_core::tools::Approver>,
    steps: Vec<Step>,
    executor: Arc<dyn tongs_core::tools::Executor>,
    checks: StopChecks,
    rules: Rules,
) -> (Rig, Session, EventStream, TempDir) {
    let registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    let tools = Toolset::new(registry, approver, executor)
        .shell(ShellConfig {
            env: ShellEnv::new([("PATH", "/usr/bin:/bin")]),
            ..ShellConfig::default()
        })
        .stop_checks(checks)
        .mode(seat)
        .rules(rules);
    let rig: Rig = rig().toolset(tools).build(steps);
    // Each session its own folder: the tests of this file run together, and a folder of one name would be removed
    // under another test's session.
    let work = TempDir::new(&format!(
        "stop-check-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let session = rig.harness.new_session(tool_spec(&work)).await.unwrap();
    let events = session.events();
    // The folder is returned so the test holds it: dropped, it is removed under the session.
    (rig, session, events, work)
}

fn local() -> Arc<LocalExecutor> {
    Arc::new(LocalExecutor::new(super::support::TEST_GRACE))
}

#[tokio::test]
async fn a_stop_check_command_runs_for_a_matching_change_and_a_failing_one_goes_back_twice_then_fails()
 {
    let (rig, session, mut events, _work) = start(
        vec![
            write("w1", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            done(&["Still done."]),
            done(&["Really done."]),
        ],
        local(),
        failing(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let first = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(first.stop, Stop::EndTurn);
    assert_eq!(first.requests, 4, "two returns, then the end is accepted");
    assert_eq!(
        first.answer.as_deref(),
        Some("Really done."),
        "the run ends on the answer, not on the note"
    );
    assert_eq!(kinds(&first.checks), ["returned", "returned", "failing"]);
    assert_eq!(RETURNS, 2);
    assert_eq!(
        first.checks,
        vec![
            StopCheck::Returned {
                nth: 1,
                lines: vec!["tests (exit 3) exited 3 in 0.0 s".to_owned()]
            },
            StopCheck::Returned {
                nth: 2,
                lines: vec!["tests (exit 3) exited 3 in 0.0 s".to_owned()]
            },
            StopCheck::Failing {
                lines: vec!["tests (exit 3) exited 3 in 0.0 s".to_owned()]
            },
        ]
    );
    assert_eq!(
        first.checks[2].lines(),
        ["failing: tests (exit 3) exited 3 in 0.0 s"],
        "the line a person reads at the end"
    );
    assert_eq!(first.notes.len(), 3, "a note a check that ran");
    assert!(
        first.notes[0].starts_with(
            "Context from tongs, not from the user: you ended your turn, and before tongs accepts the end tongs ran \
             the stop check tests your config names for what you changed."
        ),
        "{}",
        first.notes[0]
    );
    assert!(
        first.notes[0].contains("stop check tests (exit 3) exited 3 in 0.0 s."),
        "the model reads the command's result: {}",
        first.notes[0]
    );
    assert!(
        first.notes[0].contains("When you end your turn, tongs runs it again."),
        "{}",
        first.notes[0]
    );
    assert!(
        first.notes[1].contains("This is the last time tongs hands this back"),
        "{}",
        first.notes[1]
    );
    rig.path_is_whole(session.id()).await;
}

#[tokio::test]
async fn a_clean_stop_check_command_ends_the_turn_with_a_checked_line() {
    let (rig, session, mut events, _work) = start(
        vec![write("w1", "lib.rs", "fn f() {}\n"), done(&["Done."])],
        local(),
        clean(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(ran.requests, 2, "the end was accepted: no request after it");
    assert_eq!(
        ran.checks,
        vec![StopCheck::Clean {
            lines: vec!["ok (true) exited 0 in 0.0 s".to_owned()]
        }]
    );
    assert_eq!(
        ran.checks[0].lines(),
        ["checked: ok (true) exited 0 in 0.0 s"]
    );
    assert_eq!(ran.notes.len(), 1, "the journal says the check ran");
    assert!(
        ran.notes[0].starts_with(
            "Context from tongs, not from the user: before your turn ended, tongs ran the stop check ok your \
             config names for what you changed: ok (true) exited 0 in 0.0 s."
        ),
        "{}",
        ran.notes[0]
    );
}

#[tokio::test]
async fn a_stop_check_command_is_not_run_when_no_file_it_names_changed_or_since_it_ran() {
    let (rig, session, mut events, _work) = start(
        vec![
            write("w1", "readme.md", "notes\n"),
            done(&["Done."]),
            write("w2", "lib.rs", "fn f() {}\n"),
            done(&["Done again."]),
            done(&["Nothing to do."]),
        ],
        local(),
        clean(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let other = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(other.stop, Stop::EndTurn);
    assert!(
        other.checks.is_empty(),
        "no matching change: {:?}",
        other.checks
    );
    assert!(other.notes.is_empty(), "nothing ran, nothing is written");
    let matching = turn(&rig, &session, &mut events, "now the source").await;
    assert_eq!(matching.requests, 4, "a request a turn");
    assert_eq!(
        kinds(&matching.checks),
        ["clean"],
        "the matching change is checked once"
    );
    assert_eq!(matching.notes.len(), 1);
    let idle = turn(&rig, &session, &mut events, "thanks").await;
    assert_eq!(idle.requests, 5);
    assert!(
        idle.checks.is_empty(),
        "checked since the change: not due again in a turn that changed nothing: {:?}",
        idle.checks
    );
    assert_eq!(idle.notes.len(), 1, "no second note");
}

#[tokio::test]
async fn a_stop_check_command_the_mode_would_ask_for_is_not_run_and_says_once_how_to_allow_it() {
    let (rig, session, mut events, _work) = start(
        vec![
            write("w1", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            write("w2", "lib.rs", "fn g() {}\n"),
            done(&["Done again."]),
        ],
        local(),
        failing(),
        ApprovalMode::Ask,
        Rules::none(),
    )
    .await;
    let first = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(first.stop, Stop::EndTurn);
    assert_eq!(
        first.requests, 2,
        "the end is accepted: the check is not a return"
    );
    assert!(first.notes.is_empty(), "nothing went to the model");
    let [
        StopCheck::Held {
            checks: names,
            why: NotChecked::NotPermitted(why),
        },
    ] = first.checks.as_slice()
    else {
        panic!("{:?}", first.checks);
    };
    assert_eq!(names.as_slice(), ["tests"], "the check is named");
    assert!(why.contains("mode ask"), "{why}");
    assert!(
        why.contains("shell(exit 3)"),
        "it says the rule that allows it: {why}"
    );
    assert_eq!(
        first.checks[0].lines(),
        [format!("not checked: tests: {why}")],
        "the line a person reads"
    );
    let again = turn(&rig, &session, &mut events, "and again").await;
    assert_eq!(again.requests, 4);
    assert!(
        again.checks.is_empty(),
        "held again for the same reason: said once in the session: {:?}",
        again.checks
    );
}

#[tokio::test]
async fn a_deny_rule_or_plan_mode_holds_a_stop_check_command_and_an_allow_rule_lets_edits_run_it() {
    let denied = Rules::parse(&[], &["shell(exit *)".to_owned()], &BUILTIN).expect("a rule");
    let (rig, session, mut events, _work) = start(
        vec![write("w1", "lib.rs", "fn f() {}\n"), done(&["Done."])],
        local(),
        failing(),
        ApprovalMode::All,
        denied,
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "make it").await;
    let [StopCheck::Held { why, .. }] = ran.checks.as_slice() else {
        panic!("{:?}", ran.checks);
    };
    assert!(
        matches!(why, NotChecked::NotPermitted(why) if why.contains("denied_by_rule")),
        "a deny rule wins over the mode: {why:?}"
    );

    // Plan mode bars the write too, so the change is made before the switch: a row held in `edits` is judged again
    // when the person switches to `plan`, and the new reason is said.
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    seat.set(ApprovalMode::Edits).expect("a permitted mode");
    let (rig, session, mut events, _work) = start_with(
        Arc::clone(&seat),
        vec![
            write("w1", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            done(&["Still done."]),
        ],
        local(),
        failing(),
        Rules::none(),
    )
    .await;
    let first = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(kinds(&first.checks), ["held"], "in edits the row asks");
    seat.set(ApprovalMode::Plan).expect("a permitted mode");
    let in_plan = turn(&rig, &session, &mut events, "and in plan").await;
    let [StopCheck::Held { why, .. }] = in_plan.checks.as_slice() else {
        panic!("{:?}", in_plan.checks);
    };
    assert!(
        matches!(why, NotChecked::NotPermitted(why) if why.contains("plan_mode")),
        "plan mode runs nothing that changes anything, and the new reason is said: {why:?}"
    );

    let allowed = Rules::parse(&["shell(exit 3)".to_owned()], &[], &BUILTIN).expect("a rule");
    let (rig, session, mut events, _work) = start(
        vec![
            write("w1", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            done(&["Still done."]),
            done(&["Really done."]),
        ],
        local(),
        failing(),
        ApprovalMode::Edits,
        allowed,
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(
        kinds(&ran.checks),
        ["returned", "returned", "failing"],
        "the rule lets it run in edits, to the bound of the turn"
    );
}

/// What the scripted executor does with a command.
#[derive(Clone)]
enum Script {
    /// Writes `output` and exits with `code`.
    Exits { code: i32, output: &'static [u8] },
    /// Ends `token` at its first event and then neither writes nor ends until `end` is asked.
    Hangs { token: Option<CancellationToken> },
    /// Is not started.
    Refuses(ExecError),
}

/// The executor seat of these tests: each command takes the next script; a spawn is recorded and an end is counted.
struct Fake {
    scripts: Mutex<VecDeque<Script>>,
    commands: Mutex<Vec<String>>,
    ends: Arc<AtomicUsize>,
}

impl Fake {
    fn new(scripts: Vec<Script>) -> Arc<Self> {
        Arc::new(Self {
            scripts: Mutex::new(scripts.into()),
            commands: Mutex::new(Vec::new()),
            ends: Arc::new(AtomicUsize::new(0)),
        })
    }

    fn count(self: &Arc<Self>) -> Arc<AtomicUsize> {
        Arc::clone(&self.ends)
    }
}

impl tongs_core::tools::Executor for Fake {
    fn spawn<'a>(
        &'a self,
        request: &'a ExecRequest,
    ) -> BoxFuture<'a, Result<Box<dyn RunningCommand>, ExecError>> {
        let mut scripts = self.scripts.lock().expect("the scripts");
        let script = scripts.pop_front().unwrap_or(Script::Exits {
            code: 0,
            output: b"",
        });
        self.commands
            .lock()
            .expect("the commands")
            .push(request.argv.join(" "));
        let running: Result<Box<dyn RunningCommand>, ExecError> = match script {
            Script::Refuses(error) => Err(error),
            Script::Exits { .. } | Script::Hangs { .. } => Ok(Box::new(Running {
                script,
                written: false,
                ended: false,
                exited: false,
                ends: Arc::clone(&self.ends),
            })),
        };
        Box::pin(async move { running })
    }
}

struct Running {
    script: Script,
    written: bool,
    ended: bool,
    exited: bool,
    ends: Arc<AtomicUsize>,
}

impl RunningCommand for Running {
    fn next(&mut self) -> BoxFuture<'_, Result<tongs_core::tools::Event, ExecError>> {
        Box::pin(async move {
            if self.exited {
                return Err(ExecError::Finished);
            }
            if let Script::Hangs { token: Some(token) } = &self.script {
                token.cancel();
            }
            if !self.written {
                self.written = true;
                if let Script::Exits { output, .. } = &self.script {
                    return Ok(tongs_core::tools::Event::Output(output.to_vec()));
                }
            }
            match &self.script {
                Script::Exits { code, .. } => {
                    self.exited = true;
                    Ok(tongs_core::tools::Event::Exited {
                        exit: ExitReport::Code(*code),
                        output: OutputEnd::Closed,
                        left: tongs_core::tools::LeftBehind::Nothing,
                    })
                }
                Script::Hangs { .. } => {
                    if !self.ended {
                        std::future::pending::<()>().await;
                    }
                    self.exited = true;
                    Ok(tongs_core::tools::Event::Exited {
                        exit: ExitReport::Signal(15),
                        output: OutputEnd::Closed,
                        left: tongs_core::tools::LeftBehind::Nothing,
                    })
                }
                Script::Refuses(_) => Err(ExecError::Finished),
            }
        })
    }

    fn end(&mut self) -> BoxFuture<'_, Result<EndOutcome, ExecError>> {
        Box::pin(async move {
            self.ends.fetch_add(1, Ordering::SeqCst);
            self.ended = true;
            Ok(EndOutcome::Signalled)
        })
    }
}

#[tokio::test]
async fn a_stop_check_command_that_does_not_end_in_time_is_a_finding_and_is_ended_once() {
    let fake = Fake::new(vec![
        Script::Hangs { token: None },
        Script::Exits {
            code: 0,
            output: b"",
        },
    ]);
    let ends = fake.count();
    let checks = StopChecks::none()
        .with("slow", "sleep 60", "*.rs", Millis::new(1_000))
        .expect("a row of stop checks");
    let (rig, session, mut events, _work) = start(
        vec![
            write("w1", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            done(&["Fixed."]),
        ],
        fake,
        checks,
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let ran = super::support::within(turn(&rig, &session, &mut events, "make it")).await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(
        ends.load(Ordering::SeqCst),
        1,
        "the one hanging run is ended once, at the limit"
    );
    assert_eq!(
        kinds(&ran.checks),
        ["returned", "clean"],
        "a timeout is a finding handed back; then it is due again"
    );
    assert_eq!(
        ran.checks[0].lines(),
        [
            "checked: slow (sleep 60) did not end in 1.0 s and was ended (handed back to the model, 1 of 2)"
        ]
    );
    assert!(
        ran.notes[0].contains("stop check slow (sleep 60) did not end in 1.0 s and was ended."),
        "{}",
        ran.notes[0]
    );
    assert_eq!(ran.requests, 3);
}

#[tokio::test]
async fn a_cancelled_stop_check_command_is_ended_once_and_nothing_is_written_or_said() {
    let token = CancellationToken::new();
    let fake = Fake::new(vec![Script::Hangs {
        token: Some(token.clone()),
    }]);
    let ends = fake.count();
    let (rig, session, mut events, _work) = start(
        vec![write("w1", "lib.rs", "fn f() {}\n"), done(&["Done."])],
        fake,
        failing(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let end = super::support::within(session.prompt(UserInput::typed("make it"), token.clone()))
        .await
        .unwrap();
    assert_eq!(
        end.stop,
        Stop::EndTurn,
        "a cancelled check accepts the end, as a page's does"
    );
    assert_eq!(ends.load(Ordering::SeqCst), 1, "ended once, with the run");
    assert!(
        drain(&mut events)
            .iter()
            .all(|event| !matches!(event, Event::Checked { .. })),
        "a cancelled check says nothing: {events:?}"
    );
    let notes = rig
        .entries(session.id())
        .await
        .iter()
        .filter(
            |entry| matches!(&entry.body, EntryBody::Note(note) if note.note == NoteKind::Check),
        )
        .count();
    assert_eq!(notes, 0, "a cancelled check writes no note");
}

#[tokio::test]
async fn a_stop_check_command_s_output_is_cut_to_its_end_and_the_cut_is_said() {
    // The output of a stop check that is cut: 20,000 bytes of `a`, then 20,000 of `b`.
    let mut output = vec![b'a'; 20_000];
    output.extend(std::iter::repeat_n(b'b', 20_000));
    let output: &'static [u8] = Box::leak(output.into_boxed_slice());
    let fake = Fake::new(vec![Script::Exits { code: 1, output }]);
    let (rig, session, mut events, _work) = start(
        vec![
            write("w1", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            done(&["Fixed."]),
        ],
        fake,
        failing(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(kinds(&ran.checks), ["returned", "clean"]);
    let [StopCheck::Returned { nth: 1, lines }, ..] = ran.checks.as_slice() else {
        panic!("{:?}", ran.checks);
    };
    assert_eq!(lines, &["tests (exit 3) exited 1 in 0.0 s".to_owned()]);
    let cut = "[... 31808 of 40000 bytes of its output are not shown; what follows is its end ...]";
    assert!(
        ran.notes[0].contains(cut),
        "the cut is said with its count: {}",
        &ran.notes[0][ran.notes[0].len().saturating_sub(600)..]
    );
    let kept = ran.notes[0]
        .split(cut)
        .nth(1)
        .and_then(|rest| rest.trim_start_matches('\n').lines().next())
        .unwrap_or_default();
    assert_eq!(
        kept,
        "b".repeat(8_192),
        "the last 8 KiB are kept, on a line of their own, and the head is not"
    );
    assert!(
        !ran.notes[0].contains(&"a".repeat(64)),
        "the head of the output is dropped"
    );
}

#[tokio::test]
async fn a_stop_check_command_that_cannot_be_started_is_said_once_and_not_tried_again() {
    let fake = Fake::new(vec![
        Script::Refuses(ExecError::Spawn {
            program: "/bin/sh".to_owned(),
            kind: std::io::ErrorKind::NotFound,
        }),
        Script::Exits {
            code: 0,
            output: b"",
        },
    ]);
    let (rig, session, mut events, _work) = start(
        vec![
            write("w1", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            write("w2", "lib.rs", "fn g() {}\n"),
            done(&["Done again."]),
        ],
        fake.clone(),
        failing(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let first = turn(&rig, &session, &mut events, "make it").await;
    let [StopCheck::Held { checks, why }] = first.checks.as_slice() else {
        panic!("{:?}", first.checks);
    };
    assert_eq!(checks.as_slice(), ["tests"]);
    assert!(
        matches!(why, NotChecked::Failed(said) if said.starts_with("could not be started")),
        "{why:?}"
    );
    assert!(
        line(&first.checks[0]).starts_with("not checked: tests: could not be started ("),
        "{}",
        line(&first.checks[0])
    );
    assert!(first.notes.is_empty());
    let again = turn(&rig, &session, &mut events, "and again").await;
    assert!(
        again.checks.is_empty(),
        "remembered for the session: not tried and not said again: {:?}",
        again.checks
    );
    assert_eq!(
        fake.commands.lock().expect("the commands").len(),
        1,
        "the second turn's change did not start it again"
    );
}

// ---- with the page kind: the fake browser, as `run_api/check.rs` starts it ----

/// The next session's folder number.
static NEXT: AtomicUsize = AtomicUsize::new(0);

/// A folder for the work, one for the browser's profiles, and the program that starts the fake browser.
struct Place {
    work: TempDir,
    profiles: PathBuf,
    fake: PathBuf,
}

impl Place {
    fn new(test: &str) -> Self {
        use std::os::unix::fs::PermissionsExt as _;
        let work = TempDir::new(&format!("stop-check-pages-{test}"));
        // As `run_api/check.rs` places them: a profile must leave room for the browser's socket below it, and cargo's
        // temporary folder is too deep for that one.
        let raw =
            std::env::temp_dir().join(format!("tongs-stop-check-{test}-{}", std::process::id()));
        std::fs::remove_dir_all(&raw).ok();
        std::fs::create_dir_all(&raw).expect("the profiles folder");
        let profiles = std::fs::canonicalize(&raw).expect("the profiles folder resolves");
        let exe = std::env::current_exe().expect("the test binary");
        let fake = profiles.join("fake-browser");
        std::fs::write(
            &fake,
            format!(
                "#!/bin/sh\nexec '{}' check::fake_browser --exact --ignored --nocapture --test-threads=1 -q\n",
                exe.display()
            ),
        )
        .expect("the fake's program");
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).expect("runnable");
        Self {
            work,
            profiles,
            fake,
        }
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.profiles).ok();
    }
}

/// A session with the `page` tool and both kinds of the stop check, in `mode` with `rules`.
async fn both(
    place: &Place,
    steps: Vec<Step>,
    checks: StopChecks,
    mode: ApprovalMode,
    rules: Rules,
) -> (Rig, Session, EventStream) {
    let registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    seat.set(mode).expect("a permitted mode");
    let waits = Waits {
        start: Duration::from_secs(10),
        frames: Duration::from_millis(300),
        said: Duration::from_secs(2),
        ..Waits::default()
    };
    let tools = Toolset::new(registry, Arc::new(AllowAll), local())
        .shell(ShellConfig {
            env: ShellEnv::new([("PATH", "/usr/bin:/bin"), (SCENE_VAR, "page")]),
            ..ShellConfig::under(SandboxState::resolve(
                SandboxChoice::Default,
                &Probe::detect(),
                Some(place.profiles.clone()),
                &[],
            ))
        })
        .page(
            PageSeat::new(
                Browsers::Found(Browser::chromium(place.fake.clone())),
                place.profiles.clone(),
            )
            .with_waits(waits)
            .with_check(PageCheck::BeforeEnd),
        )
        .stop_checks(checks)
        .mode(seat)
        .rules(rules);
    let rig: Rig = rig().toolset(tools).build(steps);
    let mut names = ALL_TOOLS.to_vec();
    names.push("page");
    let spec = SessionSpec::new()
        .tools(names)
        .work(WorkFolder::new([place.work.path()]).expect("grant the test directory"));
    let session = rig.harness.new_session(spec).await.unwrap();
    let events = session.events();
    (rig, session, events)
}

#[tokio::test]
async fn a_page_return_and_a_stop_check_command_return_in_a_turn_spend_the_same_two() {
    let place = Place::new("shared");
    let (rig, session, mut events) = both(
        &place,
        vec![
            write("w1", "world.html", THROWS),
            done(&["Done."]),
            write("w2", "world.html", CLEAN),
            write("w3", "lib.rs", "fn f() {}\n"),
            done(&["Fixed."]),
            done(&["Really done."]),
        ],
        failing(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "make a world page").await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(
        ran.requests, 6,
        "two returns, then the end is accepted: a request a step"
    );
    assert_eq!(
        kinds(&ran.checks),
        ["returned", "clean", "returned", "clean", "failing"]
    );
    assert!(
        matches!(&ran.checks[0], StopCheck::Returned { nth: 1, lines } if lines[0].contains("world.html opened")),
        "the page took the first return: {:?}",
        ran.checks[0]
    );
    assert!(
        matches!(&ran.checks[1], StopCheck::Clean { lines } if lines[0].contains("world.html opened")),
        "the page is clean the second time, and says so itself"
    );
    assert!(
        matches!(&ran.checks[2], StopCheck::Returned { nth: 2, lines } if lines[0] == "tests (exit 3) exited 3 in 0.0 s"),
        "the command took the second: the bound is one: {:?}",
        ran.checks[2]
    );
    assert_eq!(
        ran.checks[4].lines(),
        ["failing: tests (exit 3) exited 3 in 0.0 s"],
        "the third time the findings go to the person"
    );
    assert_eq!(ran.notes.len(), 3, "one note a stop, whatever ran");
}

#[tokio::test]
async fn a_stop_check_command_held_beside_a_page_note_is_not_due_again_until_a_later_change() {
    let place = Place::new("held");
    let rules = Rules::parse(&["page".to_owned()], &[], &BUILTIN).expect("a rule");
    let (rig, session, mut events) = both(
        &place,
        vec![
            write("w1", "world.html", CLEAN),
            write("w2", "lib.rs", "fn f() {}\n"),
            done(&["Done."]),
            done(&["Nothing new."]),
            write("w3", "lib.rs", "fn g() {}\n"),
            done(&["Changed it."]),
        ],
        failing(),
        ApprovalMode::Edits,
        rules,
    )
    .await;
    let first = turn(&rig, &session, &mut events, "make a page").await;
    assert_eq!(
        kinds(&first.checks),
        ["held", "clean"],
        "the page ran; the command was held and said once"
    );
    assert!(
        line(&first.checks[0]).starts_with("not checked: tests: "),
        "{}",
        line(&first.checks[0])
    );
    assert_eq!(first.notes.len(), 1, "the page kind wrote its note");
    let idle = turn(&rig, &session, &mut events, "go on").await;
    assert!(
        idle.checks.is_empty(),
        "a known limit: the page's note counts as a check of the held command, so it is not due again until a \
         later change: {:?}",
        idle.checks
    );
    let later = turn(&rig, &session, &mut events, "and again").await;
    assert!(
        later
            .checks
            .iter()
            .all(|check| !matches!(check, StopCheck::Held { .. })),
        "due again after the later change, held again for the same reason: said once in the session (the file was \
         written beside the page, which opens the page again): {:?}",
        later.checks
    );
}

#[tokio::test]
async fn two_stop_check_rows_held_at_one_stop_are_each_said_under_their_own_reason() {
    let checks = StopChecks::none()
        .with("build", "cargo build", "*.rs", ShellConfig::DEFAULT_TIMEOUT)
        .and_then(|all| all.with("test", "cargo test", "*.rs", ShellConfig::DEFAULT_TIMEOUT))
        .expect("two rows");
    let (rig, session, mut events, _work) = start(
        vec![write("w1", "lib.rs", "fn f() {}\n"), done(&["Done."])],
        local(),
        checks,
        ApprovalMode::Ask,
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(ran.requests, 2, "the end is accepted: nothing went back");
    assert!(ran.notes.is_empty());
    let held: Vec<(Vec<String>, String)> = ran
        .checks
        .iter()
        .map(|check| match check {
            StopCheck::Held { checks, why } => {
                let NotChecked::NotPermitted(why) = why else {
                    panic!("a row is held by the gate: {why:?}");
                };
                (checks.clone(), why.clone())
            }
            StopCheck::Clean { .. }
            | StopCheck::Returned { .. }
            | StopCheck::Failing { .. }
            | StopCheck::NotChecked { .. } => panic!("only held rows are due: {check:?}"),
        })
        .collect();
    assert_eq!(held.len(), 2, "one report a row: {held:?}");
    for (name, command, other) in [
        ("build", "cargo build", "cargo test"),
        ("test", "cargo test", "cargo build"),
    ] {
        let (names, why) = held
            .iter()
            .find(|(names, _)| names.iter().any(|said| said == name))
            .unwrap_or_else(|| panic!("{name} is named: {held:?}"));
        assert_eq!(
            names,
            &[name.to_owned()],
            "a row alone, under its own reason"
        );
        assert!(
            why.contains(&format!("shell({command})")),
            "{name}: its reason names its own rule: {why}"
        );
        assert!(
            !why.contains(other),
            "{name}: its reason names no other row's rule: {why}"
        );
    }
    let lines: Vec<String> = ran.checks.iter().flat_map(StopCheck::lines).collect();
    assert!(
        lines[0].starts_with("not checked: build: the stop check build ")
            && lines[1].starts_with("not checked: test: the stop check test "),
        "a line a row, each under its own reason: {lines:?}"
    );
}

// ---- rule (b): a `shell` or MCP call that ran makes every row due, whatever its glob ----

/// A row named `gate` whose glob names no file of these tests: only rule (b) can make it due.
fn gate() -> StopChecks {
    check("gate", "printf gate", "*.zz")
}

/// A `shell` call of the model's that runs `true` and writes nothing.
fn shell_true(id: &'static str) -> Step {
    Step::reply(&[]).call(id, "shell", &json!({"command": "true"}))
}

/// How many commands the executor started for the row `gate`.
fn gate_runs(fake: &Fake) -> usize {
    fake.commands
        .lock()
        .expect("the commands")
        .iter()
        .filter(|command| command.ends_with(" -c printf gate"))
        .count()
}

/// Two scripts that end at once with nothing written: the model's call, then the row's command.
fn quiet(n: usize) -> Vec<Script> {
    vec![
        Script::Exits {
            code: 0,
            output: b"",
        };
        n
    ]
}

#[tokio::test]
async fn a_shell_call_that_ran_makes_every_stop_check_row_due_whatever_its_glob() {
    let fake = Fake::new(quiet(2));
    let (rig, session, mut events, _work) = start(
        vec![shell_true("s1"), done(&["Done."])],
        fake.clone(),
        gate(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "look around").await;
    assert_eq!(ran.requests, 2, "a clean check accepts the end");
    assert_eq!(
        kinds(&ran.checks),
        ["clean"],
        "the row ran at the stop although no file its glob names changed: {:?}",
        ran.checks
    );
    assert_eq!(
        line(&ran.checks[0]),
        "checked: gate (printf gate) exited 0 in 0.0 s"
    );
    assert_eq!(gate_runs(&fake), 1, "once at the stop");
    assert_eq!(ran.notes.len(), 1);
}

#[tokio::test]
async fn a_shell_call_refused_for_approval_makes_no_stop_check_row_due() {
    let fake = Fake::new(quiet(2));
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    seat.set(ApprovalMode::Ask).expect("a permitted mode");
    let (rig, session, mut events, _work) = start_by(
        seat,
        Arc::new(DenyAll::new("refused: nobody approves a command here")),
        vec![shell_true("s1"), done(&["Done."])],
        fake.clone(),
        gate(),
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "look around").await;
    assert_eq!(
        ran.requests, 2,
        "the refused call is answered to the model, then the end"
    );
    assert!(
        a_call_was_rejected(&rig, session.id()).await,
        "the shell call was refused for approval"
    );
    assert!(
        ran.checks.is_empty(),
        "a call that did not run makes nothing due: {:?}",
        ran.checks
    );
    assert_eq!(gate_runs(&fake), 0, "nothing started for the row");
    assert!(
        fake.commands.lock().expect("the commands").is_empty(),
        "the model's call did not run either"
    );
}

#[tokio::test]
async fn a_turn_of_read_list_and_grep_calls_only_runs_no_stop_check() {
    let fake = Fake::new(quiet(4));
    let (rig, session, mut events, work) = start(
        vec![
            Step::reply(&[]).call("r1", "read", &json!({"path": "a.txt"})),
            Step::reply(&[]).call("l1", "list", &json!({"path": "."})),
            Step::reply(&[]).call("g1", "grep", &json!({"pattern": "alpha", "path": "."})),
            done(&["Done."]),
        ],
        fake.clone(),
        gate(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    work.file("a.txt", "alpha\n");
    let ran = turn(&rig, &session, &mut events, "look around").await;
    assert_eq!(ran.requests, 4, "three reads, then the end");
    assert!(
        ran.checks.is_empty(),
        "nothing that can change a file ran: {:?}",
        ran.checks
    );
    assert!(
        fake.commands.lock().expect("the commands").is_empty(),
        "no command was started"
    );
    assert!(ran.notes.is_empty());
}

#[tokio::test]
async fn after_a_shell_triggered_row_ran_clean_it_does_not_run_again_without_a_new_call_or_change()
{
    let fake = Fake::new(quiet(2));
    let (rig, session, mut events, work) = start(
        vec![
            shell_true("s1"),
            done(&["Done."]),
            Step::reply(&[]).call("r1", "read", &json!({"path": "a.txt"})),
            done(&["Nothing new."]),
        ],
        fake.clone(),
        gate(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    work.file("a.txt", "alpha\n");
    let first = turn(&rig, &session, &mut events, "look around").await;
    assert_eq!(kinds(&first.checks), ["clean"]);
    assert_eq!(gate_runs(&fake), 1);
    let idle = turn(&rig, &session, &mut events, "and again").await;
    assert_eq!(idle.requests, 4);
    assert!(
        idle.checks.is_empty(),
        "checked since the call: not due again in a turn with no new call and no new change: {:?}",
        idle.checks
    );
    assert_eq!(gate_runs(&fake), 1, "the row ran once in the session");
}

#[tokio::test]
async fn a_file_tool_change_no_row_s_glob_names_runs_nothing_when_no_shell_call_ran() {
    let fake = Fake::new(quiet(2));
    let (rig, session, mut events, _work) = start(
        vec![write("w1", "lib.rs", "fn f() {}\n"), done(&["Done."])],
        fake.clone(),
        gate(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "make it").await;
    assert_eq!(ran.requests, 2);
    assert!(
        ran.checks.is_empty(),
        "rule (a) stays gated by the glob: {:?}",
        ran.checks
    );
    assert_eq!(gate_runs(&fake), 0);
}

#[tokio::test]
async fn a_shell_triggered_row_that_keeps_failing_goes_back_twice_and_ends_the_turn_failing() {
    let fake = Fake::new(vec![
        Script::Exits {
            code: 0,
            output: b"",
        },
        Script::Exits {
            code: 3,
            output: b"",
        },
        Script::Exits {
            code: 3,
            output: b"",
        },
        Script::Exits {
            code: 3,
            output: b"",
        },
    ]);
    let (rig, session, mut events, _work) = start(
        vec![
            shell_true("s1"),
            done(&["Done."]),
            done(&["Still done."]),
            done(&["Really done."]),
        ],
        fake.clone(),
        gate(),
        ApprovalMode::All,
        Rules::none(),
    )
    .await;
    let ran = turn(&rig, &session, &mut events, "look around").await;
    assert_eq!(ran.stop, Stop::EndTurn);
    assert_eq!(ran.requests, 4, "two returns, then the end is accepted");
    assert_eq!(kinds(&ran.checks), ["returned", "returned", "failing"]);
    assert_eq!(
        ran.notes.len(),
        3,
        "the returns are the notes, as for every kind"
    );
    assert_eq!(
        gate_runs(&fake),
        3,
        "the shared bound: three runs, not more"
    );
    assert_eq!(
        ran.checks[2].lines(),
        ["failing: gate (printf gate) exited 3 in 0.0 s"]
    );
}

/// Whether a call of the session's journal was rejected: not run.
async fn a_call_was_rejected(rig: &Rig, session: tongs_core::ids::SessionId) -> bool {
    rig.entries(session)
        .await
        .iter()
        .any(|entry| matches!(&entry.body, EntryBody::Tool(tool) if matches!(tool.result, ToolResult::Rejected { .. })))
}
