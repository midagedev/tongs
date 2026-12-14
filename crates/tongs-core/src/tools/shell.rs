//! The `shell` tool (design §7.5): `sh -c <command>` in a directory under a granted root, stdin closed, only the
//! environment the host lists, a timeout that always exists, the whole process group ended at the timeout or on cancel,
//! and a bounded, deterministic result: stdout and stderr in arrival order under a byte cap that keeps head and tail,
//! invalid UTF-8 replaced and said so, the exit always in it, a line when a process the command left behind still
//! held the output at the end, so that output that may be incomplete is never silent, and a line when the command
//! ended on its own with a process it started still in its group, so that its exit code is never read as the job
//! having started (issue #19).
//!
//! Approval belongs to the host: the plan carries one `Effect::Process` with the command as received, which the default
//! policy asks about. Where the command runs is the [`Executor`] seat.

mod capture;
mod executor;
mod local;
mod sandbox;

use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::task::Poll;
use std::time::Duration;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

pub use capture::Captured;
pub use executor::{
    EndOutcome, Event, ExecEnv, ExecError, ExecRequest, Executor, ExitReport, LeftBehind,
    NoExecutor, OutputEnd, RunningCommand,
};
pub use local::LocalExecutor;
pub use sandbox::{
    Confine, Engine, Kept, Probe, Sandbox, SandboxChoice, SandboxError, SandboxState, Unavailable,
    WorkConfinement,
};

pub(crate) use self::capture::Capture;
#[cfg(target_os = "linux")]
pub(crate) use self::sandbox::restrict_this_thread;
use super::cx::{DEFAULT_SHELL_TIMEOUT, MAX_SHELL_TIMEOUT, PersonEnv, ShellConfig, ToolCx};
use super::error::ToolError;
use super::name::ToolName;
use super::output::{Said, ToolOutput};
use super::plan::{Effect, Plan};
use super::registry::Tool;
use super::seam::{BoxFuture, Millis};
use super::spec::ToolSpec;
use super::support::{blocking, parse_args, push_fmt};
use crate::entry::CommandEnd;
use crate::workfolder::WorkPath;

/// What the model reads of the tool. The two limits in it are the constants `ShellConfig` starts from, written once, so
/// the words cannot drift from what a call gets. A process a command leaves running is ended with the command (the
/// group is ended at its exit), so the way past the longest limit is steps that each finish in time, never a job left
/// running to be polled.
fn description() -> String {
    format!(
        "Run a shell command with sh -c and get its output and exit code. It runs in the work folder or in cwd, with no input, and is ended when timeout_s seconds pass. A command with no timeout_s is ended after {} and none runs longer than {}, and a process it leaves running is ended with it, so split a longer job into steps that each finish in time. Output is cut in the middle if it is long, and the result says how much. Prefer the file tools for reading and changing files.",
        DEFAULT_SHELL_TIMEOUT.words(),
        MAX_SHELL_TIMEOUT.words()
    )
}

const SCHEMA: &str = r#"{"type":"object","properties":{"command":{"type":"string","description":"The command line, run with sh -c."},"cwd":{"type":"string","description":"The folder to run in. Default: the work folder."},"timeout_s":{"type":"integer","description":"Seconds before the command is ended. There is a default and a limit."}},"required":["command"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    command: String,
    cwd: Option<String>,
    timeout_s: Option<u64>,
}

/// How a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It exited with this code.
    Exited {
        /// The exit code.
        code: i32,
    },
    /// A signal ended it (not one tongs sent).
    Signaled {
        /// The signal's number.
        signal: i32,
    },
    /// The timeout passed and the process group was ended.
    TimedOut,
    /// The call was cancelled and the process group was ended.
    Cancelled,
}

impl From<ExitReport> for Ended {
    /// A command's own exit.
    fn from(exit: ExitReport) -> Self {
        match exit {
            ExitReport::Code(code) => Self::Exited { code },
            ExitReport::Signal(signal) => Self::Signaled { signal },
        }
    }
}

/// The line that tells the model its output may be incomplete ([`OutputEnd::HeldOpen`]).
const OUTPUT_HELD_OPEN: &str =
    "[output may be incomplete: a process the command left behind still holds its output]";

/// The line that says the command ended on its own with a process it started still in its group, which was ended with
/// it ([`LeftBehind::Running`]). It names no pid: a job that was killed has none to show for. The second way out is
/// one that works on Linux and on macOS, which has no `setsid` program: the launcher is the command's main process, it
/// forks the job into a session of its own and ends only once the job is there, so the job is out of the group before
/// the command ends. A plain `setsid … &` or `nohup … &` is not that: the job is still in the group when `sh` exits,
/// and it is ended before it leaves it [m: 2026-12-13, Linux aarch64, a stand-in for the executor's discipline (own
/// group, one look and the kill at the reap): 0 of 20 jobs survived either plain form, the recipe's 20 of 20].
const LEFT_RUNNING: &str = "note: a background process was still running when the command ended and was stopped. Run the job in the foreground with a timeout_s that covers it, or, to leave it running past the call, start it in a session of its own and end the command only then: perl -e 'use POSIX (); pipe(my $r, my $w); if (fork // exit 2) { close $w; <$r>; exit 0 } close $r; POSIX::setsid() or exit 3; print $w 1; close $w; exec @ARGV' JOB > job.log 2>&1";

/// What a person is told when a command they ran ended on its own with a process it started still in its group, which
/// was stopped with it (issue #19): the facts of the model's `note: ` line, without what the model is told to do.
pub const STOPPED_BACKGROUND_NOTICE: &str =
    "a background process was still running when the command ended and was stopped";

/// Where the timeout a call ran under came from, against the longest the host allows: what a result that ended on the
/// timeout says of it, and what the model can do next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    /// The call named none and the host's default applied, which is below the longest a call may have.
    Default {
        /// The longest timeout a call may have.
        ceiling: Millis,
    },
    /// The call's own `timeout_s` applied, below the longest a call may have.
    Asked {
        /// The longest timeout a call may have.
        ceiling: Millis,
    },
    /// The longest the host allows applied: the default or the call's own was that, or (the report's `clamped_from`) more.
    Ceiling,
}

impl Limit {
    /// The limit for a call that asked for `asked` (`None`: no `timeout_s`) under `config`, with the timeout that applies
    /// and what the call asked for when that was more than the host allows. The one place the default and the longest
    /// timeout are applied.
    fn settle(asked: Option<Millis>, config: &ShellConfig) -> (Millis, Option<Millis>, Self) {
        let ceiling = config.max_timeout;
        match asked {
            None if config.default_timeout < ceiling => {
                (config.default_timeout, None, Self::Default { ceiling })
            }
            None => (ceiling, None, Self::Ceiling),
            Some(asked) if asked > ceiling => (ceiling, Some(asked), Self::Ceiling),
            Some(asked) if asked == ceiling => (asked, None, Self::Ceiling),
            Some(asked) => (asked, None, Self::Asked { ceiling }),
        }
    }

    /// The line a result that ended on `timeout` ends with: which limit it was and what to do about it. Only the model's
    /// result carries it ([`ShellReport::render`]); a command's journal line says how it ended and no more
    /// ([`CommandEnd::status`]).
    fn advice(self, timeout: Millis) -> String {
        match self {
            Self::Default { ceiling } => format!(
                "note: no timeout_s was given, so the default of {} ended it. A command that needs longer takes timeout_s, up to {}; a job that needs more than that must be split into steps that each finish in time.",
                timeout.words(),
                ceiling.words()
            ),
            Self::Asked { ceiling } => format!(
                "note: the timeout_s of {} ended it. A command that needs longer takes a larger timeout_s, up to {}; a job that needs more than that must be split into steps that each finish in time.",
                timeout.words(),
                ceiling.words()
            ),
            Self::Ceiling => format!(
                "note: {} is the longest a command may run. Split the job into steps that each finish in time.",
                timeout.words()
            ),
        }
    }
}

/// What a command did: everything the result text is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellReport {
    /// How it ended.
    pub ended: Ended,
    /// The output, bounded.
    pub output: Captured,
    /// How the output ended: read to its end, or cut while a process the command left behind still held it. Not a
    /// count of dropped bytes: the cap's cut is in [`Captured::dropped_bytes`], this one is the pipe's.
    pub output_end: OutputEnd,
    /// The timeout that applied.
    pub timeout: Millis,
    /// The timeout the call asked for when it was more than the host allows.
    pub clamped_from: Option<Millis>,
    /// Where the timeout that applied came from.
    pub limit: Limit,
    /// The sandbox whose hint the result ends with: set when the command ran confined, exited with a non-zero code,
    /// and its output holds a phrase that may be the sandbox's refusal (`Sandbox::may_be_denial`). Never set for a
    /// command that ran unconfined.
    pub denial_hint: Option<Sandbox>,
    /// Whether a process the command started was still in its group when its main process ended, as the executor saw
    /// it ([`LeftBehind`]). The result makes the model's text of it ([`ShellReport::render`]);
    /// [`ShellReport::stopped_background`] is what a host reads to tell the person.
    pub left: LeftBehind,
}

impl ShellReport {
    /// The text the model reads. Deterministic: the same command output gives the same bytes.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = format!("{}\n", self.end().status());
        if let Some(asked) = self.clamped_from {
            push_fmt(
                &mut out,
                format_args!(
                    "note: timeout_s {} is above the limit; {} was used\n",
                    asked.words(),
                    self.timeout.words()
                ),
            );
        }
        self.push_output(&mut out);
        self.push_held_open(&mut out);
        self.push_left_running(&mut out);
        self.push_denial_hint(&mut out);
        self.push_timeout_advice(&mut out);
        out
    }

    /// What a person is told beside a failed command's row: the sandbox's hint in the forms a screen has of it when the
    /// result carries its hint, else the last non-empty line the command wrote; nothing for a command that exited 0, ran
    /// out of time or was cancelled (the row says so). The model's text ([`ShellReport::render`]) is not made from this.
    #[must_use]
    pub fn said(&self) -> Said {
        match self.ended {
            Ended::Exited { code: 0 } | Ended::TimedOut | Ended::Cancelled => return Said::Nothing,
            Ended::Exited { .. } | Ended::Signaled { .. } => {}
        }
        if let Some(forms) = self.denial_hint.and_then(Sandbox::hint_forms) {
            return Said::Sandbox(forms);
        }
        // What was kept ends in the tail when the cap cut the middle out, else in the head.
        [&self.output.tail, &self.output.head]
            .into_iter()
            .find_map(|part| {
                part.lines()
                    .rev()
                    .map(str::trim)
                    .find(|line| !line.is_empty())
            })
            .map_or(Said::Nothing, Said::line)
    }

    /// How the command ended, as the journal's [`CommandEnd`] says it (the timeout that applied rides with a timeout).
    #[must_use]
    pub fn end(&self) -> CommandEnd {
        match self.ended {
            Ended::Exited { code } => CommandEnd::Exited { code },
            Ended::Signaled { signal } => CommandEnd::Signaled { signal },
            Ended::TimedOut => CommandEnd::TimedOut {
                after: self.timeout,
            },
            Ended::Cancelled => CommandEnd::Cancelled,
        }
    }

    /// Whether the command ended on its own (an exit or a signal, not the timeout or a cancel) while a process it started
    /// was still in its group, so the group was ended with it ([`LeftBehind::Running`]): the model's result says so on
    /// its last `note: ` line, and a host tells the person ([`STOPPED_BACKGROUND_NOTICE`]).
    #[must_use]
    pub const fn stopped_background(&self) -> bool {
        matches!(self.ended, Ended::Exited { .. } | Ended::Signaled { .. })
            && matches!(self.left, LeftBehind::Running)
    }

    /// The output alone, as the model reads it after the exit line: what [`ShellReport::render`] has there, except that
    /// a command that wrote nothing gives an empty text (the result says `(no output)`). A person's command keeps this
    /// in its journal entry ([`crate::entry::CommandEntry::output`]).
    #[must_use]
    pub fn output_text(&self) -> String {
        let mut out = String::new();
        if self.output.total_bytes > 0 {
            self.push_output(&mut out);
        }
        self.push_held_open(&mut out);
        out
    }

    /// The line that says the output may be incomplete, when a process the command left behind still held it.
    fn push_held_open(&self, out: &mut String) {
        match self.output_end {
            OutputEnd::Closed => {}
            OutputEnd::HeldOpen => {
                if !out.is_empty() && !out.ends_with('\n') {
                    out.push('\n');
                }
                out.push_str(OUTPUT_HELD_OPEN);
            }
        }
    }

    /// For a command the timeout ended, the line that says which limit it was and what to do about it, on a line of its
    /// own after everything the command's output is made of.
    fn push_timeout_advice(&self, out: &mut String) {
        let Ended::TimedOut = self.ended else {
            return;
        };
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&self.limit.advice(self.timeout));
        out.push('\n');
    }

    /// The line that says a process the command started was ended with it, when the command ended on its own with
    /// one still in its group. A command the timeout or a cancel ended says so in its first line, which already
    /// names the processes it started, so it gets no second line; and a person's `!` line keeps the command's own
    /// bytes ([`Self::output_text`]), as it keeps no advice of the tool's.
    fn push_left_running(&self, out: &mut String) {
        if self.stopped_background() {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(LEFT_RUNNING);
            out.push('\n');
        }
    }

    /// The line that says the output may be incomplete, when a process the command left behind still held it.
    #[must_use]
    pub fn held_open(&self) -> Option<&'static str> {
        if self.output_end == OutputEnd::HeldOpen {
            Some(OUTPUT_HELD_OPEN)
        } else {
            None
        }
    }

    /// The sandbox's hint, on a line of its own after everything the command's output is made of.
    fn push_denial_hint(&self, out: &mut String) {
        if let Some(hint) = self.denial_hint.and_then(Sandbox::hint) {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(hint);
            out.push('\n');
        }
    }

    /// The output as the model reads it: the head, the cut in the middle and the tail when the cap dropped bytes, and
    /// the note about bytes that are not UTF-8.
    fn push_output(&self, out: &mut String) {
        if self.output.total_bytes == 0 {
            out.push_str("(no output)");
            return;
        }
        out.push_str(&self.output.head);
        if self.output.dropped_bytes > 0 {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            push_fmt(
                out,
                format_args!(
                    "[... {} of {} output bytes not shown ...]\n{}",
                    self.output.dropped_bytes, self.output.total_bytes, self.output.tail
                ),
            );
        }
        if self.output.invalid_utf8 {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("[output had bytes that are not valid UTF-8; they are shown as U+FFFD]");
        }
    }
}

/// What the tool is doing with one running command.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    /// Events are read, and the cancel token and the deadline are listened to.
    Running,
    /// The command was asked to end, once, for this cause, and was still running. Only what is left of its output and
    /// its exit are read; a second cause is not listened to, so the first one stands.
    Ending(Cause),
    /// A cause came after the command had exited on its own, so nothing was ended and the cause is not the result: only
    /// what is left of its output and its own exit are read.
    Finishing,
}

/// Why the tool asked a command to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cause {
    /// The call's cancel token fired.
    Cancelled,
    /// The deadline passed.
    TimedOut,
}

impl Phase {
    /// The transition out of `Running` when a cause came and the command was asked to end: what the command said it
    /// found ([`EndOutcome`]) decides whose exit the result is, and the winner is named by the command's look when it
    /// was asked to end: the main process had exited by then, or it had not. A command that was running at the look
    /// is ended for the cause, and the exit that follows is the cause's, even when the process went by itself a moment
    /// before the signal landed; one that had exited before the look finishes with its own exit.
    ///
    /// | cause, and what the end found | the phase | the result when the exit comes |
    /// |---|---|---|
    /// | cancel or deadline, `Signalled` | `Ending(cause)` | the cause, whatever the exit |
    /// | cancel or deadline, `AlreadyExited` | `Finishing` | the command's own exit |
    fn caused(cause: Cause, outcome: EndOutcome) -> Self {
        match outcome {
            EndOutcome::Signalled => Self::Ending(cause),
            EndOutcome::AlreadyExited => Self::Finishing,
        }
    }

    /// How the command ended, given the exit it reported in this phase: its own exit unless the tool ended it for a
    /// cause.
    fn ended(self, exit: ExitReport) -> Ended {
        match self {
            Self::Running | Self::Finishing => Ended::from(exit),
            Self::Ending(Cause::Cancelled) => Ended::Cancelled,
            Self::Ending(Cause::TimedOut) => Ended::TimedOut,
        }
    }
}

/// How a run came out: how the command ended, how its output did, and whether a process it started was still in its
/// group and was ended with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Done {
    pub(crate) ended: Ended,
    pub(crate) output_end: OutputEnd,
    pub(crate) left: LeftBehind,
}

/// What the tool heard first while the command runs.
enum Heard {
    Cancelled,
    DeadlinePassed,
    Event(Result<Event, ExecError>),
}

/// Waits for the first of the cancel token, the deadline and the command's next event. The winner of inputs that are
/// ready together is named by the order of the three polls below, at every poll: the cancel, then the deadline, then
/// the event. A `select!` picks the branch it starts with at random unless it is told not to; here the order is the
/// text and cannot be dropped.
async fn hear(
    running: &mut dyn RunningCommand,
    cancel: &CancellationToken,
    mut deadline: Pin<&mut impl Future<Output = ()>>,
) -> Heard {
    let mut cancelled = pin!(cancel.cancelled());
    let mut event = running.next();
    poll_fn(|cx| {
        if cancelled.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Heard::Cancelled);
        }
        if deadline.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Heard::DeadlinePassed);
        }
        event.as_mut().poll(cx).map(Heard::Event)
    })
    .await
}

/// Reads `running` into `capture` until it exits, and says how it ended.
///
/// Three inputs can be ready at once while the command runs, and the winner is named by order, never by scheduling:
/// `cancel` beats `deadline` beats an event ([`hear`]). The winner of the first two asks the command to end once, and
/// what the command says it found decides the phase ([`Phase::caused`]): if it was running, the command is
/// [`Phase::Ending`] and its exit, read after the end, is reported as the cause; if it had exited before the cause was
/// acted on, the cause is dropped and its own exit stands ([`Phase::Finishing`]). From then on only events are read, so
/// a later cancel or deadline changes nothing. An event that was ready at the same poll as the cause is read after the
/// end was asked for. The deadline is a future the caller passes in. The command's exit says how its output ended
/// ([`OutputEnd`]), and the result carries that on.
///
/// # Cancel safety
///
/// Not meant to be cancelled part way: dropped, it leaves `running` to its owner, and dropping that kills the group.
async fn drive(
    running: &mut dyn RunningCommand,
    capture: &mut Capture,
    cancel: &CancellationToken,
    deadline: impl Future<Output = ()>,
) -> Result<Done, ToolError> {
    let mut deadline = pin!(deadline);
    let mut phase = Phase::Running;
    loop {
        let event = match phase {
            Phase::Running => match hear(running, cancel, deadline.as_mut()).await {
                Heard::Cancelled => {
                    phase = Phase::caused(Cause::Cancelled, running.end().await?);
                    continue;
                }
                Heard::DeadlinePassed => {
                    phase = Phase::caused(Cause::TimedOut, running.end().await?);
                    continue;
                }
                Heard::Event(event) => event?,
            },
            Phase::Ending(_) | Phase::Finishing => running.next().await?,
        };
        match event {
            Event::Output(bytes) => capture.push(&bytes),
            Event::Exited { exit, output, left } => {
                return Ok(Done {
                    ended: phase.ended(exit),
                    output_end: output,
                    left,
                });
            }
        }
    }
}

/// Starts `request` on the context's executor and reads it to its end: the one place a command of the host's is started,
/// driven, bounded and ended on a deadline or a cancel. `shell` runs its calls through it, and so does the check that
/// follows a write ([`crate::tools`]'s `check`), which is a command like any other and runs under the same sandbox, in
/// the same process-group discipline.
///
/// # Errors
///
/// [`ToolError::Exec`] when the command could not be started or its output read.
///
/// # Cancel safety
///
/// On `cancel` the whole process group is ended and the result comes back with `Ended::Cancelled` and the output so
/// far. Dropped, the running command's guard kills the group at once and nothing outlives the future.
pub(crate) async fn launch(
    cx: &ToolCx,
    request: &ExecRequest,
    cancel: &CancellationToken,
    timeout: Millis,
    output_cap: usize,
) -> Result<(Done, Captured), ToolError> {
    let mut running = cx.executor().spawn(request).await?;
    let mut capture = Capture::new(output_cap);
    let deadline = tokio::time::sleep(Duration::from_millis(timeout.get()));
    let done = drive(&mut *running, &mut capture, cancel, deadline).await?;
    Ok((done, capture.finish()))
}

/// The `shell` tool, which runs the model's calls ([`ShellTool::for_model`]) and the lines a person types
/// ([`ShellTool::for_person`]). The two differ in one thing, the environment a command gets, and that is the tool's
/// whose-it-is, fixed by the constructor.
pub struct ShellTool {
    spec: ToolSpec,
    whose: Whose,
}

/// Whose commands a [`ShellTool`] runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whose {
    /// The model's: a command gets the variables the host lists ([`ShellConfig::env`]) and nothing else.
    Model,
    /// The person's: a command gets the environment the host holds for them ([`ShellConfig::person_env`]): by default
    /// that of the process that runs the chat, whole.
    Person,
}

impl Whose {
    /// The environment a command of this owner gets, where `config` is the host's.
    fn env(self, config: &ShellConfig) -> ExecEnv {
        match self {
            Self::Model => ExecEnv::Only(config.env.clone()),
            Self::Person => match &config.person_env {
                PersonEnv::Process => ExecEnv::Inherited,
                PersonEnv::Held(held) => ExecEnv::Held(held.clone()),
            },
        }
    }
}

impl ShellTool {
    /// The model's tool with its built-in spec: a call runs with the host's allow-list of variables.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn for_model() -> Result<Self, ToolError> {
        Self::made(Whose::Model)
    }

    /// The person's tool, for the lines they type (`!cmd` in the chat): a command gets the person's environment, whole
    /// (their `SSH_AUTH_SOCK`, cloud credentials, proxies), because it is their own command: the host's
    /// [`ShellConfig::person_env`], by default the environment of the process that runs the chat. Everything else is the
    /// model's tool's: the same process group, output bound and cancel.
    ///
    /// # Errors
    ///
    /// As [`ShellTool::for_model`].
    pub fn for_person() -> Result<Self, ToolError> {
        Self::made(Whose::Person)
    }

    fn made(whose: Whose) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(ToolName::new("shell")?.as_str(), &description(), SCHEMA)?,
            whose,
        })
    }

    /// Runs a planned call and returns the typed report, which [`Tool::run`] renders.
    ///
    /// # Errors
    ///
    /// [`ToolError::WorkFolder`] when `cwd` now leads elsewhere, [`ToolError::NotADirectory`] when it is not a
    /// directory, [`ToolError::Exec`] when the command could not be started or its output read.
    ///
    /// # Cancel safety
    ///
    /// On `cancel` the whole process group is ended (terminate, then kill after the grace period) and the report comes
    /// back with `Ended::Cancelled` and the output so far. Dropped, the running command's guard kills the group at
    /// once and nothing outlives the future.
    pub async fn execute(
        &self,
        plan: &Plan,
        cx: &ToolCx,
        cancel: &CancellationToken,
    ) -> Result<ShellReport, ToolError> {
        let args: Args = parse_args(plan.tool(), plan.arguments())?;
        let [Effect::Process { command, cwd }] = plan.effects() else {
            return Err(plan.foreign());
        };
        let config = cx.shell();
        let (timeout, clamped_from, limit) = Limit::settle(
            args.timeout_s
                .map(|seconds| Millis::new(seconds.saturating_mul(1000))),
            config,
        );
        let confine = self.confinement(cx)?;
        let cwd = recheck_directory(cx, cwd, cancel).await?;
        let request = ExecRequest {
            argv: shell_argv(command),
            cwd,
            env: self.whose.env(config),
            confine,
        };
        let cap = usize::try_from(config.output_cap.get()).unwrap_or(usize::MAX);
        let (done, output) = launch(cx, &request, cancel, timeout, cap).await?;
        let denial_hint = denial_hint(command, request.confine.level(), done.ended, &output);
        Ok(ShellReport {
            ended: done.ended,
            output,
            output_end: done.output_end,
            timeout,
            clamped_from,
            limit,
            denial_hint,
            left: done.left,
        })
    }

    /// How a command of this tool's is confined: the model's are held to the session's sandbox ([`ShellConfig::sandbox`]),
    /// the person's own lines never are (`!cmd` stays outside the sandbox; docs/permissions.md).
    ///
    /// # Errors
    ///
    /// [`ToolError::Exec`] with [`ExecError::Sandbox`] when the sandbox was asked for by name and this machine cannot
    /// enforce it: the command does not run.
    fn confinement(&self, cx: &ToolCx) -> Result<Confine, ToolError> {
        match self.whose {
            Whose::Model => cx
                .shell()
                .sandbox
                .confine(&cx.work().writable_roots())
                .map_err(|error| ToolError::Exec(ExecError::Sandbox(error))),
            Whose::Person => Ok(Confine::Unconfined),
        }
    }
}

/// The hint a confined command's result ends with: the level's, when the command exited with a non-zero code and what it
/// wrote holds a phrase the sandbox's refusal would also produce, unless the command only executed remotely (`ssh`,
/// `sftp`, `mosh`) with no local write redirection. A command that exited 0, was ended by a signal, a timeout or a
/// cancel, or ran unconfined, gets none.
fn denial_hint(command: &str, level: Sandbox, ended: Ended, output: &Captured) -> Option<Sandbox> {
    let failed = matches!(ended, Ended::Exited { code } if code != 0);
    if !failed || level.hint().is_none() || Sandbox::is_remote_command(command) {
        return None;
    }
    let said = Sandbox::may_be_denial(&output.head) || Sandbox::may_be_denial(&output.tail);
    said.then_some(level)
}

impl ShellTool {
    /// Runs `command`, a line the person typed (`!cmd` in the chat), as a call of this tool is run: planned like a call
    /// (the line must hold something; it runs in the work folder's first root), then executed by [`ShellTool::execute`]
    /// on the context's executor, with its environment, its output cap and the process group ended on cancel. It is
    /// never asked of the approver: the person typed it. The timeout is the host's longest (the person can stop the
    /// command at any time, so the model's default is not applied to them).
    ///
    /// # Errors
    ///
    /// [`ToolError::BadArguments`] for a line with nothing in it, [`ToolError::WorkFolder`] when the work folder cannot
    /// be resolved, and the errors of [`ShellTool::execute`].
    ///
    /// # Cancel safety
    ///
    /// As [`ShellTool::execute`]'s.
    pub async fn run_line(
        &self,
        command: &str,
        cx: &ToolCx,
        cancel: &CancellationToken,
    ) -> Result<ShellReport, ToolError> {
        let seconds = (cx.shell().max_timeout.get() / 1000).max(1);
        let arguments = serde_json::json!({ "command": command, "timeout_s": seconds }).to_string();
        let plan = Tool::plan(self, &arguments, cx)?;
        self.execute(&plan, cx, cancel).await
    }
}

/// The argument vector that runs `command` through the platform's shell.
fn shell_argv(command: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
    } else {
        vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]
    }
}

/// Resolves the planned directory again and checks it is one.
async fn recheck_directory(
    cx: &ToolCx,
    planned: &WorkPath,
    cancel: &CancellationToken,
) -> Result<WorkPath, ToolError> {
    let work = cx.work().clone();
    let planned = planned.clone();
    blocking(cancel, move |_| {
        let path = work.recheck(&planned)?;
        // The folder is opened below its root with no link followed: a file in its place is `NotADirectory`.
        match path.open_dir() {
            Ok(_) => Ok(path),
            Err(error) => Err(super::support::io_error("run in", &path, &error)),
        }
    })
    .await
}

impl Tool for ShellTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        let bad = |detail: &str| ToolError::BadArguments {
            tool: self.spec.name().to_string(),
            detail: detail.to_owned(),
        };
        if args.command.trim().is_empty() {
            return Err(bad("command is empty; send the command line to run"));
        }
        if args.timeout_s == Some(0) {
            return Err(bad("timeout_s must be at least 1"));
        }
        let cwd = cx.work().resolve(args.cwd.as_deref().unwrap_or("."))?;
        // A session that asked for the sandbox by name on a machine that cannot enforce it runs nothing, and says so
        // before the person is asked to approve a command that cannot run.
        self.confinement(cx)?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Process {
                command: args.command,
                cwd,
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let report = self.execute(&plan, cx, cancel).await?;
            let text = ToolOutput::new(report.render()).with_said(report.said());
            match report.ended {
                Ended::Cancelled => Err(ToolError::Cancelled {
                    partial: Some(Box::new(text)),
                }),
                Ended::Exited { code } => Ok(text.with_exit(code)),
                Ended::Signaled { signal } => Ok(text.with_exit(signal.saturating_add(128))),
                Ended::TimedOut => Ok(text),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::future::pending;
    use std::sync::Arc;

    use super::*;

    /// One thing a scripted command does when it is asked for its next event.
    enum Step {
        /// Gives this event.
        Give(Event),
        /// Fires this token, then goes on to the next step in the same call: an input that arrives while the event is
        /// being handed over.
        Fire(CancellationToken),
    }

    /// A command that runs its script and never touches a clock or a process: what it gives, and when the cancel
    /// token or the deadline fires, are the test's steps.
    struct Scripted {
        /// Read while the command runs.
        running: VecDeque<Step>,
        /// When `running` is empty and the command was not ended, `next` waits instead of giving anything.
        parks: bool,
        /// Held back until `end` is called, then read after what is left of `running`.
        after: VecDeque<Step>,
        /// Fired, in order, when `end` is called.
        on_end: Vec<CancellationToken>,
        /// How many times `end` was called.
        ends: usize,
        /// What `end` says it found: the command was running, or had exited before.
        end_outcome: EndOutcome,
        /// What `end` returns instead of `Ok`.
        end_error: Option<ExecError>,
    }

    impl Scripted {
        fn new(running: Vec<Step>) -> Self {
            Self {
                running: running.into(),
                parks: false,
                after: VecDeque::new(),
                on_end: Vec::new(),
                ends: 0,
                end_outcome: EndOutcome::Signalled,
                end_error: None,
            }
        }

        /// A command with nothing to give until it is ended, then `after`.
        fn parked(after: Vec<Step>) -> Self {
            Self {
                parks: true,
                after: after.into(),
                ..Self::new(Vec::new())
            }
        }
    }

    impl RunningCommand for Scripted {
        fn next(&mut self) -> BoxFuture<'_, Result<Event, ExecError>> {
            Box::pin(async move {
                loop {
                    match self.running.pop_front() {
                        Some(Step::Give(event)) => return Ok(event),
                        Some(Step::Fire(token)) => token.cancel(),
                        None if self.parks && self.ends == 0 => pending::<()>().await,
                        None => return Err(ExecError::Finished),
                    }
                }
            })
        }

        fn end(&mut self) -> BoxFuture<'_, Result<EndOutcome, ExecError>> {
            Box::pin(async move {
                self.ends += 1;
                self.running.extend(self.after.drain(..));
                for token in self.on_end.drain(..) {
                    token.cancel();
                }
                match self.end_error.take() {
                    Some(error) => Err(error),
                    None => Ok(self.end_outcome),
                }
            })
        }
    }

    fn output(text: &str) -> Step {
        Step::Give(Event::Output(text.as_bytes().to_vec()))
    }

    fn exits(exit: ExitReport) -> Step {
        Step::Give(Event::Exited {
            exit,
            output: OutputEnd::Closed,
            left: LeftBehind::Nothing,
        })
    }

    /// An exit whose output was cut while something outside the command's group still held it.
    fn exits_held_open(exit: ExitReport) -> Step {
        Step::Give(Event::Exited {
            exit,
            output: OutputEnd::HeldOpen,
            left: LeftBehind::Nothing,
        })
    }

    /// An exit that says a process the command started was still in its group and was ended with it.
    fn exits_leaving(exit: ExitReport) -> Step {
        Step::Give(Event::Exited {
            exit,
            output: OutputEnd::Closed,
            left: LeftBehind::Running,
        })
    }

    /// What `drive` made of the command: how it ended, how its output did, and the output it read. A deadline that
    /// never comes is a token nobody fires.
    async fn driven_whole(
        command: &mut Scripted,
        cancel: &CancellationToken,
        deadline: &CancellationToken,
    ) -> Result<(Done, String), ToolError> {
        let mut capture = Capture::new(1024);
        let done = tokio::time::timeout(
            Duration::from_secs(30),
            drive(command, &mut capture, cancel, deadline.cancelled()),
        )
        .await
        .expect("the command was read to its exit within 30 s")?;
        Ok((done, capture.finish().head))
    }

    /// The same, without the output's end.
    async fn driven(
        command: &mut Scripted,
        cancel: &CancellationToken,
        deadline: &CancellationToken,
    ) -> Result<(Ended, String), ToolError> {
        let (done, text) = driven_whole(command, cancel, deadline).await?;
        Ok((done.ended, text))
    }

    fn two() -> (CancellationToken, CancellationToken) {
        (CancellationToken::new(), CancellationToken::new())
    }

    #[test]
    fn the_phase_names_how_the_command_ended_by_the_phase_it_was_in() {
        for (phase, exit, want) in [
            (
                Phase::Running,
                ExitReport::Code(3),
                Ended::Exited { code: 3 },
            ),
            (
                Phase::Running,
                ExitReport::Signal(11),
                Ended::Signaled { signal: 11 },
            ),
            (
                Phase::Finishing,
                ExitReport::Code(3),
                Ended::Exited { code: 3 },
            ),
            (
                Phase::Finishing,
                ExitReport::Signal(11),
                Ended::Signaled { signal: 11 },
            ),
            (
                Phase::Ending(Cause::Cancelled),
                ExitReport::Code(0),
                Ended::Cancelled,
            ),
            (
                Phase::Ending(Cause::Cancelled),
                ExitReport::Signal(15),
                Ended::Cancelled,
            ),
            (
                Phase::Ending(Cause::TimedOut),
                ExitReport::Code(0),
                Ended::TimedOut,
            ),
            (
                Phase::Ending(Cause::TimedOut),
                ExitReport::Signal(9),
                Ended::TimedOut,
            ),
        ] {
            assert_eq!(
                phase.ended(exit),
                want,
                "{phase:?} with {exit:?}: the cause tongs ended it for beats the exit it reported, and nothing else does"
            );
        }
    }

    #[test]
    fn a_cause_ends_a_running_command_and_is_dropped_for_one_that_had_exited() {
        for (cause, outcome, want) in [
            (
                Cause::Cancelled,
                EndOutcome::Signalled,
                Phase::Ending(Cause::Cancelled),
            ),
            (
                Cause::TimedOut,
                EndOutcome::Signalled,
                Phase::Ending(Cause::TimedOut),
            ),
            (
                Cause::Cancelled,
                EndOutcome::AlreadyExited,
                Phase::Finishing,
            ),
            (Cause::TimedOut, EndOutcome::AlreadyExited, Phase::Finishing),
        ] {
            assert_eq!(
                Phase::caused(cause, outcome),
                want,
                "{cause:?} when the end found {outcome:?}: only a command that was running is ended for the cause"
            );
        }
    }

    #[tokio::test]
    async fn the_first_of_three_ready_inputs_is_the_cancel_then_the_deadline_then_the_event() {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![output("a\n")]);
        let mut late = pin!(deadline.cancelled());
        assert!(
            matches!(
                hear(&mut command, &cancel, late.as_mut()).await,
                Heard::Event(Ok(Event::Output(_)))
            ),
            "only the event is ready"
        );
        let mut command = Scripted::new(vec![output("a\n")]);
        deadline.cancel();
        assert!(
            matches!(
                hear(&mut command, &cancel, late.as_mut()).await,
                Heard::DeadlinePassed
            ),
            "the deadline and the event are ready: the deadline"
        );
        let mut command = Scripted::new(vec![output("a\n")]);
        cancel.cancel();
        assert!(
            matches!(
                hear(&mut command, &cancel, late.as_mut()).await,
                Heard::Cancelled
            ),
            "all three are ready: the cancel"
        );
    }

    #[tokio::test]
    async fn a_command_that_exits_on_its_own_is_reported_by_its_exit_and_never_ended() {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![output("a\n"), exits(ExitReport::Code(7))]);
        let (ended, text) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(ended, Ended::Exited { code: 7 }, "its own code");
        assert_eq!(text, "a\n", "its output");
        assert_eq!(command.ends, 0, "nothing asked it to end");

        let mut command = Scripted::new(vec![exits(ExitReport::Signal(11))]);
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::Signaled { signal: 11 },
            "a signal that was not ours"
        );
        assert_eq!(command.ends, 0, "and still nothing was ended");
    }

    #[tokio::test]
    async fn a_cancel_while_the_command_runs_ends_it_once_and_reads_what_follows() {
        let (cancel, deadline) = two();
        cancel.cancel();
        let mut command =
            Scripted::parked(vec![output("during-end\n"), exits(ExitReport::Signal(15))]);
        let (ended, text) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::Cancelled,
            "the cancel, not the signal, says why"
        );
        assert_eq!(text, "during-end\n", "what came after the end is read");
        assert_eq!(command.ends, 1, "ended once");
    }

    #[tokio::test]
    async fn a_deadline_while_the_command_runs_ends_it_once_and_reads_what_follows() {
        let (cancel, deadline) = two();
        deadline.cancel();
        let mut command =
            Scripted::parked(vec![output("during-end\n"), exits(ExitReport::Signal(15))]);
        let (ended, text) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::TimedOut,
            "the deadline, not the signal, says why"
        );
        assert_eq!(text, "during-end\n", "what came after the end is read");
        assert_eq!(command.ends, 1, "ended once");
    }

    #[tokio::test]
    async fn a_cancel_and_a_deadline_ready_at_the_same_poll_end_it_for_the_cancel() {
        let (cancel, deadline) = two();
        cancel.cancel();
        deadline.cancel();
        let mut command = Scripted::parked(vec![exits(ExitReport::Signal(15))]);
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(ended, Ended::Cancelled, "the cancel is first in the order");
        assert_eq!(command.ends, 1, "and the deadline did not end it again");
    }

    #[tokio::test]
    async fn a_deadline_that_passes_while_the_end_is_asked_for_changes_nothing() {
        let (cancel, deadline) = two();
        cancel.cancel();
        let mut command = Scripted::parked(vec![exits(ExitReport::Signal(15))]);
        command.on_end.push(deadline.clone());
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert!(
            deadline.is_cancelled(),
            "the deadline did pass during the end"
        );
        assert_eq!(ended, Ended::Cancelled, "the first cause stands");
        assert_eq!(command.ends, 1, "and the command was ended once");
    }

    #[tokio::test]
    async fn a_cancel_that_arrives_while_the_end_is_asked_for_changes_nothing() {
        let (cancel, deadline) = two();
        deadline.cancel();
        let mut command = Scripted::parked(vec![exits(ExitReport::Signal(15))]);
        command.on_end.push(cancel.clone());
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert!(
            cancel.is_cancelled(),
            "the cancel did arrive during the end"
        );
        assert_eq!(ended, Ended::TimedOut, "the first cause stands");
        assert_eq!(command.ends, 1, "and the command was ended once");
    }

    #[tokio::test]
    async fn an_exit_that_is_ready_with_a_cancel_is_read_after_the_end_and_reported_as_the_cancel()
    {
        let (cancel, deadline) = two();
        cancel.cancel();
        let mut command = Scripted::new(vec![exits(ExitReport::Code(0))]);
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::Cancelled,
            "the cancel is ahead of an event in the order"
        );
        assert_eq!(command.ends, 1, "the command was asked to end all the same");
    }

    #[tokio::test]
    async fn an_exit_that_is_ready_with_a_deadline_is_read_after_the_end_and_reported_as_the_timeout()
     {
        let (cancel, deadline) = two();
        deadline.cancel();
        let mut command = Scripted::new(vec![exits(ExitReport::Code(0))]);
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::TimedOut,
            "the deadline is ahead of an event in the order"
        );
        assert_eq!(command.ends, 1, "the command was asked to end all the same");
    }

    #[tokio::test]
    async fn a_cancel_that_comes_after_the_command_exited_leaves_its_own_exit_and_its_output() {
        let (cancel, deadline) = two();
        cancel.cancel();
        let mut command = Scripted::parked(vec![output("last\n"), exits(ExitReport::Code(7))]);
        command.end_outcome = EndOutcome::AlreadyExited;
        let (ended, text) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::Exited { code: 7 },
            "the command had exited before the cancel was acted on: its own exit, with its code"
        );
        assert_eq!(text, "last\n", "what it wrote is kept");
        assert_eq!(
            command.ends, 1,
            "the end was asked for once and found nothing to end"
        );
    }

    #[tokio::test]
    async fn a_deadline_that_comes_after_the_command_exited_leaves_its_own_exit_and_its_output() {
        let (cancel, deadline) = two();
        deadline.cancel();
        let mut command = Scripted::parked(vec![output("last\n"), exits(ExitReport::Signal(11))]);
        command.end_outcome = EndOutcome::AlreadyExited;
        let (ended, text) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::Signaled { signal: 11 },
            "the command had died of its own signal before the deadline was acted on"
        );
        assert_eq!(text, "last\n", "what it wrote is kept");
        assert_eq!(
            command.ends, 1,
            "the end was asked for once and found nothing to end"
        );
    }

    #[tokio::test]
    async fn a_second_cause_while_a_command_that_had_exited_finishes_changes_nothing() {
        let (cancel, deadline) = two();
        cancel.cancel();
        let mut command = Scripted::parked(vec![exits(ExitReport::Code(0))]);
        command.end_outcome = EndOutcome::AlreadyExited;
        command.on_end.push(deadline.clone());
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert!(deadline.is_cancelled(), "the deadline did pass meanwhile");
        assert_eq!(
            ended,
            Ended::Exited { code: 0 },
            "the command's own exit stands"
        );
        assert_eq!(command.ends, 1, "and it was not ended again");
    }

    #[tokio::test]
    async fn an_exit_handed_over_as_the_cancel_arrives_is_the_commands_own_exit() {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![
            output("a\n"),
            Step::Fire(cancel.clone()),
            exits(ExitReport::Code(0)),
        ]);
        let (ended, text) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert!(cancel.is_cancelled(), "the cancel did arrive");
        assert_eq!(
            ended,
            Ended::Exited { code: 0 },
            "the exit in hand was read before the cancel was looked at again"
        );
        assert_eq!(text, "a\n", "its output");
        assert_eq!(command.ends, 0, "and nothing was ended");
    }

    #[tokio::test]
    async fn an_exit_handed_over_as_the_deadline_arrives_is_the_commands_own_exit() {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![
            Step::Fire(deadline.clone()),
            exits(ExitReport::Code(0)),
        ]);
        let (ended, _) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert!(deadline.is_cancelled(), "the deadline did pass");
        assert_eq!(
            ended,
            Ended::Exited { code: 0 },
            "the exit in hand was read before the deadline was looked at again"
        );
        assert_eq!(command.ends, 0, "and nothing was ended");
    }

    #[tokio::test]
    async fn output_handed_over_as_the_cancel_arrives_is_kept_and_the_command_is_then_ended() {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![
            Step::Fire(cancel.clone()),
            output("last\n"),
            output("more\n"),
            exits(ExitReport::Signal(15)),
        ]);
        let (ended, text) = driven(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            ended,
            Ended::Cancelled,
            "the cancel was looked at before the next event"
        );
        assert_eq!(command.ends, 1, "ended once");
        assert_eq!(
            text, "last\nmore\n",
            "every byte that was handed over is in the result"
        );
    }

    #[tokio::test]
    async fn a_failed_end_is_the_calls_error() {
        let (cancel, deadline) = two();
        cancel.cancel();
        let mut command = Scripted::parked(vec![exits(ExitReport::Signal(15))]);
        command.end_error = Some(ExecError::Io {
            op: "end the group",
            kind: std::io::ErrorKind::PermissionDenied,
        });
        let error = driven(&mut command, &cancel, &deadline)
            .await
            .expect_err("the end failed");
        assert_eq!(error.name(), "exec_io", "named, and not a report");
    }

    #[tokio::test]
    async fn the_end_looks_decides_whose_exit_is_the_result_in_every_order() {
        // The end's look is the one input that names the winner: an exit after it is the cause's, whatever status the
        // process had; an exit before it is the command's own. Each cause, each look, each kind of exit.
        for cause in [Cause::Cancelled, Cause::TimedOut] {
            for exit in [
                ExitReport::Code(0),
                ExitReport::Code(3),
                ExitReport::Signal(15),
            ] {
                for (outcome, want) in [
                    (
                        EndOutcome::Signalled,
                        match cause {
                            Cause::Cancelled => Ended::Cancelled,
                            Cause::TimedOut => Ended::TimedOut,
                        },
                    ),
                    (EndOutcome::AlreadyExited, Ended::from(exit)),
                ] {
                    let (cancel, deadline) = two();
                    match cause {
                        Cause::Cancelled => cancel.cancel(),
                        Cause::TimedOut => deadline.cancel(),
                    }
                    let mut command = Scripted::parked(vec![exits(exit)]);
                    command.end_outcome = outcome;
                    let (ended, _) = driven(&mut command, &cancel, &deadline)
                        .await
                        .expect("runs");
                    assert_eq!(
                        ended, want,
                        "{cause:?}, the end found {outcome:?}, the exit was {exit:?}: the look names the winner"
                    );
                    assert_eq!(command.ends, 1, "the end was asked for once");
                }
            }
        }
    }

    #[tokio::test]
    async fn an_output_that_was_cut_is_carried_to_the_result_whichever_way_the_command_ended() {
        for (ended_by, want) in [
            (None, Ended::Exited { code: 4 }),
            (Some(Cause::Cancelled), Ended::Cancelled),
            (Some(Cause::TimedOut), Ended::TimedOut),
        ] {
            let (cancel, deadline) = two();
            let mut command = match ended_by {
                None => Scripted::new(vec![output("a\n"), exits_held_open(ExitReport::Code(4))]),
                Some(cause) => {
                    match cause {
                        Cause::Cancelled => cancel.cancel(),
                        Cause::TimedOut => deadline.cancel(),
                    }
                    Scripted::parked(vec![output("a\n"), exits_held_open(ExitReport::Code(4))])
                }
            };
            let (done, text) = driven_whole(&mut command, &cancel, &deadline)
                .await
                .expect("runs");
            assert_eq!(done.ended, want, "how the command ended, as before");
            assert_eq!(
                done.output_end,
                OutputEnd::HeldOpen,
                "{want:?}: the exit said the output was cut, and the result says so"
            );
            assert_eq!(text, "a\n", "the bytes that were read are kept");
        }
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![exits(ExitReport::Code(0))]);
        let (done, _) = driven_whole(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            done.output_end,
            OutputEnd::Closed,
            "an exit that read the output to its end says nothing is missing"
        );
    }

    /// A report of a command that exited with code 0, with `output` and the pipe's end as given.
    fn report(output: Captured, output_end: OutputEnd) -> ShellReport {
        ShellReport {
            ended: Ended::Exited { code: 0 },
            output,
            output_end,
            timeout: Millis::new(1000),
            clamped_from: None,
            limit: Limit::Ceiling,
            denial_hint: None,
            left: LeftBehind::Nothing,
        }
    }

    #[tokio::test]
    async fn an_exit_that_says_a_process_was_left_in_the_group_is_carried_to_the_result() {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![
            output("started\n"),
            exits_leaving(ExitReport::Code(0)),
        ]);
        let (done, _) = driven_whole(&mut command, &cancel, &deadline)
            .await
            .expect("runs");
        assert_eq!(
            done.left,
            LeftBehind::Running,
            "the executor's exit said so, and the result carries it"
        );
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![exits(ExitReport::Code(0))]);
        assert_eq!(
            driven_whole(&mut command, &cancel, &deadline)
                .await
                .expect("runs")
                .0
                .left,
            LeftBehind::Nothing,
            "and an exit that says nothing was left is carried as nothing"
        );
    }

    #[test]
    fn a_command_that_ended_on_its_own_with_a_process_left_in_its_group_says_it_was_stopped() {
        let plain = |ended: Ended| ShellReport {
            ended,
            ..report(captured("started\n", 0), OutputEnd::Closed)
        };
        for ended in [
            Ended::Exited { code: 0 },
            Ended::Exited { code: 3 },
            Ended::Signaled { signal: 9 },
        ] {
            let text = plain(ended).render();
            let status = text.lines().next().expect("a first line");
            let leaving = ShellReport {
                left: LeftBehind::Running,
                ..plain(ended)
            };
            assert_eq!(
                leaving.render(),
                format!("{status}\nstarted\n{LEFT_RUNNING}\n"),
                "{ended:?}: one line more at the end, in bytes that do not change, and nothing else moved"
            );
            assert_eq!(
                leaving.output_text(),
                "started\n",
                "{ended:?}: a person's line keeps the command's own bytes, as it keeps no advice"
            );
            assert_eq!(
                leaving.said(),
                plain(ended).said(),
                "{ended:?}: what a person is told beside the row is what it was"
            );
        }
        for ended in [Ended::TimedOut, Ended::Cancelled] {
            assert_eq!(
                ShellReport {
                    left: LeftBehind::Running,
                    ..plain(ended)
                }
                .render(),
                plain(ended).render(),
                "{ended:?}: the first line already says the processes it started were ended"
            );
        }
    }

    fn captured(head: &str, dropped_bytes: u64) -> Captured {
        Captured {
            head: head.to_owned(),
            tail: String::new(),
            total_bytes: u64::try_from(head.len()).expect("small") + dropped_bytes,
            dropped_bytes,
            invalid_utf8: false,
        }
    }

    #[test]
    fn a_cut_output_says_so_in_one_line_after_the_output() {
        let note =
            "[output may be incomplete: a process the command left behind still holds its output]";
        assert_eq!(
            report(captured("hello\n", 0), OutputEnd::HeldOpen).render(),
            format!("exit_code: 0\nhello\n{note}"),
            "the line follows the output, and the result still leads with the exit"
        );
        assert_eq!(
            report(captured("hello", 0), OutputEnd::HeldOpen).render(),
            format!("exit_code: 0\nhello\n{note}"),
            "on a line of its own"
        );
        assert_eq!(
            report(Captured::default(), OutputEnd::HeldOpen).render(),
            format!("exit_code: 0\n(no output)\n{note}"),
            "a command with no output can have been cut as well"
        );
        let mut cut = captured("head\n", 7);
        cut.tail = "tail\n".to_owned();
        assert_eq!(
            report(cut, OutputEnd::HeldOpen).render(),
            format!("exit_code: 0\nhead\n[... 7 of 12 output bytes not shown ...]\ntail\n{note}"),
            "the cap's cut and the pipe's cut are two facts, and each has its own line"
        );
    }

    /// `report` as a command that ended as `ended`.
    fn ended(ended: Ended, output: Captured) -> ShellReport {
        ShellReport {
            ended,
            ..report(output, OutputEnd::Closed)
        }
    }

    #[test]
    fn a_report_says_a_background_process_was_stopped_only_for_an_own_end_that_left_one() {
        let plain = |ended: Ended| ShellReport {
            ended,
            ..report(captured("started\n", 0), OutputEnd::Closed)
        };
        for ended in [
            Ended::Exited { code: 0 },
            Ended::Exited { code: 3 },
            Ended::Signaled { signal: 9 },
        ] {
            assert!(
                !plain(ended).stopped_background(),
                "{ended:?}: nothing left behind is nothing stopped"
            );
            let leaving = ShellReport {
                left: LeftBehind::Running,
                ..plain(ended)
            };
            assert!(
                leaving.stopped_background(),
                "{ended:?}: a command that ended on its own with a job still in its group had it stopped (issue #19)"
            );
        }
        for ended in [Ended::TimedOut, Ended::Cancelled] {
            let leaving = ShellReport {
                left: LeftBehind::Running,
                ..plain(ended)
            };
            assert!(
                !leaving.stopped_background(),
                "{ended:?}: the timeout or the cancel ended the group, and the first line already says so"
            );
        }
    }

    #[test]
    fn a_failed_command_says_the_last_non_empty_line_it_wrote() {
        let failed = |head: &str| ended(Ended::Exited { code: 1 }, captured(head, 0));
        assert_eq!(
            failed("making x\ncp: cannot create 'x': No such file\n").said(),
            Said::Line(Arc::from("cp: cannot create 'x': No such file")),
            "the last line, with stdout and stderr as one stream in arrival order"
        );
        assert_eq!(
            failed("error: first\n  \n\nerror: second  \n\n \n").said(),
            Said::Line(Arc::from("error: second")),
            "blank lines after it, and the space around it, are not the reason"
        );
        assert_eq!(
            failed("").said(),
            Said::Nothing,
            "a command that wrote nothing has no line to say"
        );
        assert_eq!(
            ended(Ended::Exited { code: 1 }, Captured::default()).said(),
            Said::Nothing,
            "nor one with no output at all"
        );
    }

    #[test]
    fn a_cut_output_says_the_last_line_of_its_tail() {
        let mut cut = captured("head line\n", 7);
        cut.tail = "middle of a li\nthe real error\n".to_owned();
        assert_eq!(
            ended(Ended::Exited { code: 2 }, cut).said(),
            Said::Line(Arc::from("the real error")),
            "what the cap kept at the end is where the command stopped"
        );
        let mut blank_tail = captured("only head says\n", 4);
        blank_tail.tail = "\n \n".to_owned();
        assert_eq!(
            ended(Ended::Exited { code: 2 }, blank_tail).said(),
            Said::Line(Arc::from("only head says")),
            "a tail with no line in it leaves the head's"
        );
    }

    #[test]
    fn a_signal_is_a_failure_that_says_a_line_and_the_other_ends_say_nothing() {
        let wrote = || captured("it wrote this\n", 0);
        assert_eq!(
            ended(Ended::Signaled { signal: 9 }, wrote()).said(),
            Said::Line(Arc::from("it wrote this")),
            "a signal ended it: its last line is the reason there is"
        );
        for (end, why) in [
            (Ended::Exited { code: 0 }, "it succeeded"),
            (Ended::TimedOut, "the row says the time ran out"),
            (Ended::Cancelled, "the person stopped it"),
        ] {
            assert_eq!(ended(end, wrote()).said(), Said::Nothing, "{why}");
        }
    }

    #[test]
    fn a_result_that_carries_the_sandbox_hint_says_its_forms_for_a_screen_and_not_the_last_line() {
        let mut refused = ended(
            Ended::Exited { code: 1 },
            captured("cp: x: Permission denied\n", 0),
        );
        refused.denial_hint = Some(Sandbox::WorkFolder);
        assert_eq!(
            refused.said(),
            Said::Sandbox(
                Sandbox::WorkFolder
                    .hint_forms()
                    .expect("the work-folder level has forms for a screen")
            ),
            "the sandbox's own forms for a person, in the core's words, the longer first"
        );
        let model_text = refused.render();
        assert!(
            model_text.ends_with(&format!(
                "\n{}\n",
                Sandbox::WorkFolder.hint().expect("the level has a hint")
            )),
            "the model still reads the long hint: {model_text}"
        );
        refused.ended = Ended::Exited { code: 0 };
        assert_eq!(
            refused.said(),
            Said::Nothing,
            "a hint on a command that succeeded is not a reason"
        );
    }

    #[test]
    fn an_output_read_to_its_end_has_no_such_line() {
        assert_eq!(
            report(captured("hello\n", 0), OutputEnd::Closed).render(),
            "exit_code: 0\nhello\n",
            "nothing is added to a result that is whole"
        );
        assert_eq!(
            report(Captured::default(), OutputEnd::Closed).render(),
            "exit_code: 0\n(no output)",
            "and a command with no output reads as before"
        );
    }

    #[tokio::test]
    async fn a_failed_read_is_the_calls_error() {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(Vec::new());
        let error = driven(&mut command, &cancel, &deadline)
            .await
            .expect_err("nothing to read and no exit");
        assert_eq!(
            error.name(),
            "exec_finished",
            "the executor's own error, by name"
        );
    }
}
