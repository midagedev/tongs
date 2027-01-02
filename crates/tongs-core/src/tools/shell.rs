mod capture;
mod executor;
mod jobs;
mod local;
mod log;
mod oom;
mod said;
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
pub use jobs::{Jobs, JobsLeft, KeptJob, MoveRefused};
pub use local::LocalExecutor;
pub use log::KeptLog;
pub use oom::{MEMORY_KILL_NOTICE, MemoryKill};
pub(crate) use said::said_in;
pub use said::said_of;
pub use sandbox::{
    Confine, Engine, Kept, Probe, Sandbox, SandboxChoice, SandboxError, SandboxState, Unavailable,
    WorkConfinement,
};

pub(crate) use self::capture::Capture;
pub use self::jobs::{JobEnd, JobView, Which};
use self::jobs::{MOST_JOBS, MoveTicket, Watched};
use self::log::Spool;
use self::oom::KillCount;
use super::cx::{DEFAULT_SHELL_TIMEOUT, MAX_SHELL_TIMEOUT, PersonEnv, ShellConfig, ToolCx};
use super::error::ToolError;
use super::name::ToolName;
use super::output::{Said, ToolOutput};
use super::plan::{Effect, Plan, Runs};
use super::registry::Tool;
use super::seam::{BoxFuture, Millis};
use super::spec::ToolSpec;
use super::support::{blocking, parse_args, push_fmt};
use crate::entry::CommandEnd;
use crate::ids::SessionId;
use crate::workfolder::WorkPath;

fn description() -> String {
    format!(
        "Run a shell command with sh -c and get its output and exit code. It runs in the work folder or in cwd, with no input, and is ended when timeout_s seconds pass. A command with no timeout_s is ended after {} and none runs longer than {}. For a server or a longer job, end the command with & or set run_in_background: it runs on as job [N] with its output in the log the result names, you are told when it ends, and stop: \"N\" stops it. Output is cut in the middle if it is long, and the result says how much. Put temporary files in ${{TMPDIR:-/tmp}}: /tmp itself may be read-only. Prefer the file tools for reading and changing files.",
        DEFAULT_SHELL_TIMEOUT.words(),
        MAX_SHELL_TIMEOUT.words()
    )
}

const SCHEMA: &str = r#"{"type":"object","properties":{"command":{"type":"string","description":"The command line, run with sh -c."},"cwd":{"type":"string","description":"The folder to run in. Default: the work folder."},"timeout_s":{"type":"integer","description":"Seconds before the command is ended. There is a default and a limit."},"run_in_background":{"type":"boolean","description":"Return at once and keep the command running as a job."},"keep":{"type":"boolean","description":"With run_in_background, leave the job running after tongs ends."},"stop":{"type":"string","description":"A job number, or all: stop those jobs. With a command, they are stopped before it runs."}},"additionalProperties":false}"#;

const NAME: &str = "shell";

// WHY: in a chat a job's end starts a turn of its own, so a model that sleeps or polls for it holds its turn for
// nothing (#94); only a session whose host wakes the model gets the sentence, so `tongs run` reads what it did.
const TOLD_AT_END: &str =
    " You are told when it ends, in a new turn if yours has ended, so do not sleep or poll for it.";

const IDLE_COMMANDS: [&str; 3] = ["", "true", ":"];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    #[serde(default)]
    command: String,
    cwd: Option<String>,
    timeout_s: Option<u64>,
    #[serde(default)]
    run_in_background: bool,
    #[serde(default)]
    keep: bool,
    stop: Option<String>,
}

impl Args {
    fn stop(&self) -> Option<Which> {
        match self.stop.as_deref()?.trim_start_matches('%') {
            "all" => Some(Which::All),
            word => word.parse().ok().map(Which::One),
        }
    }
}

pub(crate) fn does_nothing(tool: &str, arguments: &str) -> bool {
    tool == NAME
        && serde_json::from_str::<Args>(arguments)
            .is_ok_and(|args| args.stop.is_none() && IDLE_COMMANDS.contains(&args.command.trim()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    Exited { code: i32 },
    Signaled { signal: i32 },
    TimedOut,
    Cancelled,
}

impl From<ExitReport> for Ended {
    fn from(exit: ExitReport) -> Self {
        match exit {
            ExitReport::Code(code) => Self::Exited { code },
            ExitReport::Signal(signal) => Self::Signaled { signal },
        }
    }
}

const OUTPUT_HELD_OPEN: &str =
    "[output may be incomplete: a process the command left behind still holds its output]";

const LEFT_RUNNING: &str = "note: a background process was still running when the command ended and was stopped. Run the job in the foreground with a timeout_s that covers it, or with run_in_background to leave it running past the call.";

pub const STOPPED_BACKGROUND_NOTICE: &str =
    "a background process was still running when the command ended and was stopped";

const NO_OUTPUT: &str = "(no output)";

const INVALID_UTF8: &str = "[output had bytes that are not valid UTF-8; they are shown as U+FFFD]";

const KEPT_JOB: &str = " It stays running after tongs ends.";

const STOPPED_NOTHING: &str = "no running job of yours to stop";

// WHY: a call that stops jobs and runs a command says both, the stop first, as it happened.
fn after_stopping(stopped: Option<String>, mut job: JobStarted) -> JobStarted {
    if let Some(said) = stopped {
        job.line = format!("{said}\n{}", job.line);
    }
    job
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Limit {
    Default { ceiling: Millis },
    Asked { ceiling: Millis },
    Ceiling,
}

impl Limit {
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
                "note: {} is the longest a command may run. Split the job into steps that each finish in time, or start it with run_in_background and look at its log in later calls.",
                timeout.words()
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellReport {
    pub stopped: Option<String>,
    pub ended: Ended,
    pub output: Captured,
    pub output_end: OutputEnd,
    pub timeout: Millis,
    pub clamped_from: Option<Millis>,
    pub limit: Limit,
    pub denial_hint: Option<Sandbox>,
    pub left: LeftBehind,
    pub memory_kill: Option<MemoryKill>,
    pub log: Option<KeptLog>,
    pub job: Option<JobStarted>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JobStarted {
    pub line: String,
}

impl ShellReport {
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = match &self.stopped {
            Some(said) => format!("{said}\n{}\n", self.end().status()),
            None => format!("{}\n", self.end().status()),
        };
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
        self.push_memory_kill(&mut out);
        self.push_left_running(&mut out);
        self.push_denial_hint(&mut out);
        self.push_timeout_advice(&mut out);
        out
    }

    #[must_use]
    pub fn said(&self) -> Said {
        self.said_beside(&self.render())
    }

    fn said_beside(&self, text: &str) -> Said {
        match &self.job {
            Some(job) => said_in(&job.line),
            None => said_in(text),
        }
        .unwrap_or_default()
    }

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

    #[must_use]
    pub const fn stopped_background(&self) -> bool {
        matches!(self.ended, Ended::Exited { .. } | Ended::Signaled { .. })
            && matches!(self.left, LeftBehind::Running)
            && self.job.is_none()
    }

    #[must_use]
    pub fn output_text(&self) -> String {
        let mut out = String::new();
        if self.output.total_bytes > 0 {
            self.push_output(&mut out);
        }
        self.push_held_open(&mut out);
        if self.job.is_some() {
            self.push_left_running(&mut out);
        }
        out
    }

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

    fn push_memory_kill(&self, out: &mut String) {
        if let Some(kill) = self.memory_kill {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&kill.note());
            out.push('\n');
        }
    }

    fn push_left_running(&self, out: &mut String) {
        let line = match &self.job {
            Some(job) => job.line.as_str(),
            None if self.stopped_background() => LEFT_RUNNING,
            None => return,
        };
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(line);
        out.push('\n');
    }

    #[must_use]
    pub fn held_open(&self) -> Option<&'static str> {
        if self.output_end == OutputEnd::HeldOpen {
            Some(OUTPUT_HELD_OPEN)
        } else {
            None
        }
    }

    fn push_denial_hint(&self, out: &mut String) {
        if let Some(hint) = self.denial_hint.and_then(Sandbox::hint) {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(hint);
            out.push('\n');
        }
    }

    fn push_output(&self, out: &mut String) {
        if self.output.total_bytes == 0 {
            out.push_str(NO_OUTPUT);
            return;
        }
        out.push_str(&self.output.head);
        if self.output.dropped_bytes > 0 {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            let (dropped, total) = (self.output.dropped_bytes, self.output.total_bytes);
            match &self.log {
                None => push_fmt(
                    out,
                    format_args!("[... {dropped} of {total} output bytes not shown ...]\n"),
                ),
                Some(KeptLog::Whole { path }) => push_fmt(
                    out,
                    format_args!(
                        "[... {dropped} of {total} output bytes not shown; all of it is in {path}]\n"
                    ),
                ),
                Some(KeptLog::First { path, bytes }) => push_fmt(
                    out,
                    format_args!(
                        "[... {dropped} of {total} output bytes not shown; the first {bytes} are in {path}]\n"
                    ),
                ),
            }
            out.push_str(&self.output.tail);
        }
        if self.output.invalid_utf8 {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(INVALID_UTF8);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Running,
    Ending(Cause),
    Finishing,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cause {
    Cancelled,
    TimedOut,
}

impl Phase {
    fn caused(cause: Cause, outcome: EndOutcome) -> Self {
        match outcome {
            EndOutcome::Signalled => Self::Ending(cause),
            EndOutcome::AlreadyExited => Self::Finishing,
        }
    }

    fn ended(self, exit: ExitReport) -> Ended {
        match self {
            Self::Running | Self::Finishing => Ended::from(exit),
            Self::Ending(Cause::Cancelled) => Ended::Cancelled,
            Self::Ending(Cause::TimedOut) => Ended::TimedOut,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Done {
    pub(crate) ended: Ended,
    pub(crate) output_end: OutputEnd,
    pub(crate) left: LeftBehind,
}

enum Heard {
    Cancelled,
    DeadlinePassed,
    Moved,
    Event(Result<Event, ExecError>),
}

async fn hear(
    running: &mut dyn RunningCommand,
    cancel: &CancellationToken,
    mut deadline: Pin<&mut impl Future<Output = ()>>,
    moved: &mut BoxFuture<'static, ()>,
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
        if moved.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Heard::Moved);
        }
        event.as_mut().poll(cx).map(Heard::Event)
    })
    .await
}

pub(crate) fn never_moved() -> BoxFuture<'static, ()> {
    Box::pin(std::future::pending())
}

async fn drive(
    running: &mut dyn RunningCommand,
    capture: &mut Capture,
    spool: &mut Spool,
    cancel: &CancellationToken,
    deadline: impl Future<Output = ()>,
    mut moved: BoxFuture<'static, ()>,
) -> Result<Option<Done>, ToolError> {
    let mut deadline = pin!(deadline);
    let mut phase = Phase::Running;
    loop {
        let event = match phase {
            Phase::Running => match hear(running, cancel, deadline.as_mut(), &mut moved).await {
                Heard::Moved => return Ok(None),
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
            Event::Output(bytes) => {
                let earlier = capture.push(&bytes);
                spool.push(earlier, bytes, cancel).await;
            }
            Event::Exited { exit, output, left } => {
                return Ok(Some(Done {
                    ended: phase.ended(exit),
                    output_end: output,
                    left,
                }));
            }
        }
    }
}

pub(crate) async fn launch(
    cx: &ToolCx,
    request: &ExecRequest,
    cancel: &CancellationToken,
    timeout: Millis,
    output_cap: usize,
) -> Result<(Done, Captured), ToolError> {
    let (done, output, _) = launch_into(
        cx,
        request,
        cancel,
        timeout,
        output_cap,
        &mut Spool::off(),
        (false, never_moved()),
    )
    .await?;
    Ok((done.ok_or(ToolError::JobOutsideRun)?, output))
}

async fn launch_into(
    cx: &ToolCx,
    request: &ExecRequest,
    cancel: &CancellationToken,
    timeout: Millis,
    output_cap: usize,
    spool: &mut Spool,
    (keep, moved): (bool, BoxFuture<'static, ()>),
) -> Result<(Option<Done>, Captured, Box<dyn RunningCommand>), ToolError> {
    let mut running = cx.executor().spawn(request).await?;
    if keep {
        running.keep_left();
    }
    let mut capture = Capture::new(output_cap);
    let deadline = tokio::time::sleep(Duration::from_millis(timeout.get()));
    let done = drive(&mut *running, &mut capture, spool, cancel, deadline, moved).await?;
    Ok((done, capture.finish(), running))
}

pub struct ShellTool {
    spec: ToolSpec,
    whose: Whose,
    kill_count: KillCount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Whose {
    Model,
    Person,
}

impl Whose {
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
    pub fn for_model() -> Result<Self, ToolError> {
        Self::made(Whose::Model)
    }

    pub fn for_person() -> Result<Self, ToolError> {
        Self::made(Whose::Person)
    }

    fn made(whose: Whose) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(ToolName::new(NAME)?.as_str(), &description(), SCHEMA)?,
            whose,
            kill_count: KillCount::of_this_machine(),
        })
    }

    pub async fn execute(
        &self,
        plan: &Plan,
        cx: &ToolCx,
        cancel: &CancellationToken,
    ) -> Result<ShellReport, ToolError> {
        match self.ran(plan, cx, cancel).await? {
            Ran::Report(report) => Ok(report),
            Ran::Job(_) => Err(ToolError::JobOutsideRun),
        }
    }

    async fn ran(
        &self,
        plan: &Plan,
        cx: &ToolCx,
        cancel: &CancellationToken,
    ) -> Result<Ran, ToolError> {
        let args: Args = parse_args(plan.tool(), plan.arguments())?;
        let [Effect::Process { command, cwd, .. }] = plan.effects() else {
            return match args.stop() {
                Some(which) => Ok(Ran::Job(JobStarted {
                    line: self.stopping(which, cx).await?,
                })),
                None => Err(plan.foreign()),
            };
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
        // WHY: the stop comes after the work folder and the sandbox are read, so a call refused there stops no job, and
        // before the job table is, so stopping jobs makes room for the one this call starts.
        let stopped = match args.stop() {
            Some(which) => Some(self.stopping(which, cx).await?),
            None => None,
        };
        let mut spool = Spool::waiting(cx.work());
        let home = job_home(cx);
        let person = self.whose == Whose::Person;
        if args.run_in_background {
            let session = home?;
            let job = Job {
                session,
                command,
                kept: args.keep,
                person,
            };
            return job
                .start(cx, &request, spool, Handed::Fresh, Vec::new(), cancel)
                .await
                .map(|job| Ran::Job(after_stopping(stopped, job)));
        }
        let cap = usize::try_from(config.output_cap.get()).unwrap_or(usize::MAX);
        let kills = self.kill_count.so_far(cancel).await;
        let ticket = match (cx.site(), cx.work().logs(), self.whose) {
            (Some(site), Some(_), Whose::Model) => Some(cx.jobs().movable(site.session)),
            (None, _, _) | (_, None, _) | (_, _, Whose::Person) => None,
        };
        let moved = ticket.as_ref().map_or_else(never_moved, MoveTicket::moved);
        let held = (home.is_ok(), moved);
        let (done, output, running) =
            launch_into(cx, &request, cancel, timeout, cap, &mut spool, held).await?;
        let Some(done) = done else {
            let (Some(site), Some(ticket)) = (cx.site(), ticket) else {
                return Err(ToolError::JobOutsideRun);
            };
            let job = Job {
                session: site.session,
                command,
                kept: false,
                person,
            };
            let handed = Handed::Moved(running, ticket);
            let started = job.start(cx, &request, spool, handed, printed(&output), cancel);
            return started
                .await
                .map(|job| Ran::Job(after_stopping(stopped, job)));
        };
        let (job, log) = match home {
            Ok(session)
                if done.left == LeftBehind::Running
                    && matches!(done.ended, Ended::Exited { .. } | Ended::Signaled { .. }) =>
            {
                let earlier = printed(&output);
                let job = Job {
                    session,
                    command,
                    kept: false,
                    person,
                };
                // WHY: a job that cannot be kept (its log refused) is dropped, which kills its group as before.
                let job = job.start(cx, &request, spool, Handed::Left(running), earlier, cancel);
                (job.await.ok(), None)
            }
            Ok(_) | Err(_) => {
                drop(running);
                (None, spool.finish())
            }
        };
        let memory_kill = self.kill_count.since(kills, cancel).await;
        let denial_hint = denial_hint(command, request.confine.level(), done.ended, &output);
        Ok(Ran::Report(ShellReport {
            stopped,
            ended: done.ended,
            output,
            output_end: done.output_end,
            timeout,
            clamped_from,
            limit,
            denial_hint,
            left: done.left,
            memory_kill,
            log,
            job,
        }))
    }

    async fn stopping(&self, which: Which, cx: &ToolCx) -> Result<String, ToolError> {
        let session = cx.site().ok_or(ToolError::JobOutsideRun)?.session;
        let stopped = cx
            .jobs()
            .stop(session, which, self.whose == Whose::Person)
            .await;
        Ok(Jobs::said_stopped(&stopped).unwrap_or_else(|| STOPPED_NOTHING.to_owned()))
    }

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

enum Ran {
    Report(ShellReport),
    Job(JobStarted),
}

fn job_home(cx: &ToolCx) -> Result<SessionId, ToolError> {
    let session = cx.site().ok_or(ToolError::JobOutsideRun)?.session;
    if cx.work().logs().is_none() {
        return Err(ToolError::NoJobLog);
    }
    if !cx.jobs().has_room() {
        return Err(ToolError::TooManyJobs { most: MOST_JOBS });
    }
    Ok(session)
}

fn printed(output: &Captured) -> Vec<u8> {
    if output.dropped_bytes == 0 {
        output.head.clone().into_bytes()
    } else {
        Vec::new()
    }
}

enum Handed {
    Fresh,
    Left(Box<dyn RunningCommand>),
    Moved(Box<dyn RunningCommand>, MoveTicket),
}

struct Job<'a> {
    session: SessionId,
    command: &'a str,
    kept: bool,
    person: bool,
}

impl Job<'_> {
    fn start<'a>(
        self,
        cx: &'a ToolCx,
        request: &'a ExecRequest,
        mut spool: Spool,
        handed: Handed,
        earlier: Vec<u8>,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<JobStarted, ToolError>>
    where
        Self: 'a,
    {
        Box::pin(async move {
            // WHY: the first push makes the log now, through the spool's own create, with what the call printed so far.
            spool.push(Some(earlier), Vec::new(), cancel).await;
            let (log, shown, file) = spool.for_job(self.kept).ok_or(ToolError::NoJobLog)?;
            let (mut running, still, leader_gone, ticket) = match handed {
                Handed::Left(running) => (running, "still ", true, None),
                Handed::Moved(running, ticket) => (running, "still ", false, Some(ticket)),
                Handed::Fresh => {
                    let spawning = match file {
                        Some(file) => cx.executor().spawn_kept(request, file),
                        None => cx.executor().spawn(request),
                    };
                    (spawning.await?, "", false, None)
                }
            };
            running.keep_left();
            let pgid = running.group().ok_or(ExecError::Io {
                op: "read the job's process group",
                kind: std::io::ErrorKind::InvalidData,
            })?;
            let number = log
                .file_stem()
                .and_then(|stem| stem.to_str()?.strip_prefix("shell-")?.parse().ok())
                .unwrap_or_default();
            let mut line =
                format!("[{number}] {still}running in the background: pid {pgid}, log {shown}.");
            if self.kept {
                line.push_str(KEPT_JOB);
            }
            if !self.person && cx.jobs().woken(self.session) {
                line.push_str(TOLD_AT_END);
            }
            cx.jobs().adopt(Watched {
                session: self.session,
                number,
                command: self.command.to_owned(),
                pgid,
                shown,
                kept: self.kept,
                person: self.person,
                leader_gone,
                ticket,
                running,
                spool,
            });
            Ok(JobStarted { line })
        })
    }
}

fn denial_hint(command: &str, level: Sandbox, ended: Ended, output: &Captured) -> Option<Sandbox> {
    let Ended::Exited { code } = ended else {
        return None;
    };
    if level.hint().is_none() || Sandbox::is_remote_command(command) {
        return None;
    }
    let denied = if code == 0 {
        Sandbox::may_be_shared_temp_denial
    } else {
        Sandbox::may_be_denial
    };
    let said = denied(&output.head) || denied(&output.tail);
    said.then_some(level)
}

impl ShellTool {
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

fn shell_argv(command: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
    } else {
        vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]
    }
}

async fn recheck_directory(
    cx: &ToolCx,
    planned: &WorkPath,
    cancel: &CancellationToken,
) -> Result<WorkPath, ToolError> {
    let work = cx.work().clone();
    let planned = planned.clone();
    blocking(cancel, move |_| {
        let path = work.recheck(&planned)?;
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
        let alone = args.command.trim().is_empty();
        if args.stop.is_some() {
            if args.stop().is_none() {
                return Err(bad("stop takes a job number or all"));
            }
            if alone {
                return Ok(Plan::new(self.spec.name().clone(), arguments, Vec::new()));
            }
        } else if alone {
            return Err(bad("command is empty; send the command line to run"));
        }
        if args.timeout_s == Some(0) {
            return Err(bad("timeout_s must be at least 1"));
        }
        if args.keep && !args.run_in_background {
            return Err(bad(
                "keep applies to a job run_in_background starts; send run_in_background with it, and the job stays \
                 running after tongs ends",
            ));
        }
        let cwd = cx.work().resolve(args.cwd.as_deref().unwrap_or("."))?;
        self.confinement(cx)?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Process {
                command: args.command,
                cwd,
                runs: match (args.run_in_background, args.keep) {
                    (false, _) => Runs::Foreground,
                    (true, false) => Runs::Background,
                    (true, true) => Runs::Kept,
                },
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
            let report = match self.ran(&plan, cx, cancel).await? {
                Ran::Report(report) => report,
                Ran::Job(job) => {
                    let said = said_in(&job.line).unwrap_or_default();
                    return Ok(ToolOutput::new(job.line).with_said(said));
                }
            };
            let text = report.render();
            let said = report.said_beside(&text);
            let text = ToolOutput::new(text).with_said(said);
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

    enum Step {
        Give(Event),
        Fire(CancellationToken),
    }

    struct Scripted {
        running: VecDeque<Step>,
        parks: bool,
        after: VecDeque<Step>,
        on_end: Vec<CancellationToken>,
        ends: usize,
        end_outcome: EndOutcome,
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

    fn exits_held_open(exit: ExitReport) -> Step {
        Step::Give(Event::Exited {
            exit,
            output: OutputEnd::HeldOpen,
            left: LeftBehind::Nothing,
        })
    }

    fn exits_leaving(exit: ExitReport) -> Step {
        Step::Give(Event::Exited {
            exit,
            output: OutputEnd::Closed,
            left: LeftBehind::Running,
        })
    }

    async fn driven_whole(
        command: &mut Scripted,
        cancel: &CancellationToken,
        deadline: &CancellationToken,
    ) -> Result<(Done, String), ToolError> {
        let mut capture = Capture::new(1024);
        let done = tokio::time::timeout(
            Duration::from_secs(30),
            drive(
                command,
                &mut capture,
                &mut Spool::off(),
                cancel,
                deadline.cancelled(),
                never_moved(),
            ),
        )
        .await
        .expect("the command was read to its exit within 30 s")?
        .expect("a call nobody moved runs to its end");
        Ok((done, capture.finish().head))
    }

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
    fn only_a_shell_call_whose_command_is_empty_true_or_a_colon_does_nothing() {
        for command in ["", "  ", "true", " true\n", ":", "\t:"] {
            let arguments = serde_json::json!({ "command": command }).to_string();
            assert!(
                does_nothing("shell", &arguments),
                "{command:?} runs nothing"
            );
        }
        for command in [
            "true && ls",
            ": x",
            "false",
            "echo true",
            "exit 0",
            "./true",
        ] {
            let arguments = serde_json::json!({ "command": command }).to_string();
            assert!(
                !does_nothing("shell", &arguments),
                "{command:?} runs something"
            );
        }
        assert!(
            !does_nothing("read", r#"{"command":"true"}"#),
            "only the shell tool's command is read"
        );
        assert!(
            !does_nothing("shell", r#"{"command":"true","stray":1}"#),
            "arguments the tool would refuse are not a command that does nothing"
        );
        assert!(
            !does_nothing("shell", "not json"),
            "unreadable arguments run nothing and say nothing"
        );
        assert!(
            does_nothing("shell", r#"{"command":"true","timeout_s":5,"cwd":"."}"#),
            "the other fields the schema has do not change what the command does"
        );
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
    async fn the_first_of_four_ready_inputs_is_the_cancel_then_the_deadline_then_the_move_then_the_event()
     {
        let (cancel, deadline) = two();
        let mut command = Scripted::new(vec![output("a\n")]);
        let mut late = pin!(deadline.cancelled());
        let mut still = never_moved();
        assert!(
            matches!(
                hear(&mut command, &cancel, late.as_mut(), &mut still).await,
                Heard::Event(Ok(Event::Output(_)))
            ),
            "only the event is ready"
        );
        let mut command = Scripted::new(vec![output("a\n")]);
        let mut moved: BoxFuture<'static, ()> = Box::pin(std::future::ready(()));
        assert!(
            matches!(
                hear(&mut command, &cancel, late.as_mut(), &mut moved).await,
                Heard::Moved
            ),
            "the move and the event are ready: the move"
        );
        let mut command = Scripted::new(vec![output("a\n")]);
        deadline.cancel();
        assert!(
            matches!(
                hear(&mut command, &cancel, late.as_mut(), &mut moved).await,
                Heard::DeadlinePassed
            ),
            "the deadline and the event are ready: the deadline"
        );
        let mut command = Scripted::new(vec![output("a\n")]);
        cancel.cancel();
        assert!(
            matches!(
                hear(&mut command, &cancel, late.as_mut(), &mut moved).await,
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

    fn report(output: Captured, output_end: OutputEnd) -> ShellReport {
        ShellReport {
            stopped: None,
            ended: Ended::Exited { code: 0 },
            output,
            output_end,
            timeout: Millis::new(1000),
            clamped_from: None,
            limit: Limit::Ceiling,
            denial_hint: None,
            left: LeftBehind::Nothing,
            memory_kill: None,
            log: None,
            job: None,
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

    #[test]
    fn the_way_to_start_a_background_job_is_said_once_at_the_longest_limit_or_after_a_stopped_job()
    {
        let ceiling = Millis::new(600_000);
        for ended in [
            Ended::Exited { code: 0 },
            Ended::Signaled { signal: 9 },
            Ended::TimedOut,
            Ended::Cancelled,
        ] {
            for left in [LeftBehind::Nothing, LeftBehind::Running] {
                for limit in [
                    Limit::Default { ceiling },
                    Limit::Asked { ceiling },
                    Limit::Ceiling,
                ] {
                    let report = ShellReport {
                        ended,
                        limit,
                        left,
                        ..report(captured("made\n", 0), OutputEnd::Closed)
                    };
                    let at_the_longest = ended == Ended::TimedOut && limit == Limit::Ceiling;
                    assert_eq!(
                        report.render().matches("run_in_background").count(),
                        usize::from(at_the_longest || report.stopped_background()),
                        "{ended:?}, {left:?}, {limit:?}: where a larger timeout_s is possible that stays the advice"
                    );
                }
            }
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
    fn a_cut_marker_names_the_log_whole_or_its_first_bytes_and_nothing_without_one() {
        let cut = Captured {
            head: "head\n".to_owned(),
            tail: "tail\n".to_owned(),
            total_bytes: 30,
            dropped_bytes: 20,
            invalid_utf8: false,
        };
        let with = |log: Option<KeptLog>| ShellReport {
            log,
            ..report(cut.clone(), OutputEnd::Closed)
        };
        let status = "exit_code: 0\n";
        for (log, marker) in [
            (None, "[... 20 of 30 output bytes not shown ...]"),
            (
                Some(KeptLog::Whole {
                    path: "/s/logs/shell-4.log".to_owned(),
                }),
                "[... 20 of 30 output bytes not shown; all of it is in /s/logs/shell-4.log]",
            ),
            (
                Some(KeptLog::First {
                    path: "/s/logs/shell-4.log".to_owned(),
                    bytes: 25,
                }),
                "[... 20 of 30 output bytes not shown; the first 25 are in /s/logs/shell-4.log]",
            ),
        ] {
            assert_eq!(
                with(log).render(),
                format!("{status}head\n{marker}\ntail\n"),
                "the marker is the one line that says where the rest is"
            );
        }
        let whole = ShellReport {
            log: Some(KeptLog::Whole {
                path: "/s/logs/shell-5.log".to_owned(),
            }),
            ..report(captured("all\n", 0), OutputEnd::Closed)
        };
        assert_eq!(
            whole.render(),
            format!("{status}all\n"),
            "an output shown whole names no log, kept or not"
        );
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
    fn a_failed_command_says_the_last_lines_it_wrote_that_are_not_blank() {
        let failed = |head: &str| ended(Ended::Exited { code: 1 }, captured(head, 0));
        assert_eq!(
            failed("making x\ncp: cannot create 'x': No such file\n").said(),
            Said::Line(Arc::from("making x\ncp: cannot create 'x': No such file")),
            "the last lines, with stdout and stderr as one stream in arrival order"
        );
        assert_eq!(
            failed("error: first\n  \n\nerror: second  \n\n \n").said(),
            Said::Line(Arc::from("error: first\nerror: second")),
            "blank lines and the space around a line are not the reason"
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

    fn said_by_the_fields(report: &ShellReport) -> Said {
        if let Some(job) = &report.job {
            return said_in(&job.line).expect("a job's line");
        }
        match report.ended {
            Ended::Exited { code: 0 } | Ended::TimedOut | Ended::Cancelled => return Said::Nothing,
            Ended::Exited { .. } | Ended::Signaled { .. } => {}
        }
        if let Some(forms) = report.denial_hint.and_then(Sandbox::hint_forms) {
            return Said::Sandbox(forms);
        }
        match Said::last_lines(report.output.tail.lines()) {
            Said::Nothing => Said::last_lines(report.output.head.lines()),
            said @ (Said::Line(_) | Said::Sandbox(_) | Said::Job(_)) => said,
        }
    }

    fn outputs() -> Vec<Captured> {
        let printed = [
            "",
            "[3] running in the background: pid 41, log /s/logs/shell-3.log.\n",
            "boom\n",
            "one\ntwo",
            "\n \n",
            "stopped [1]\nexit_code: 1\nboom\n",
            "note: the kernel killed a process for memory while this command ran\n[sandbox: x]\n[... 3 dots\nlast\n",
        ];
        let mut all: Vec<Captured> = printed.iter().map(|text| captured(text, 0)).collect();
        for tail in ["tail\n", "", " \n", "no end"] {
            let mut cut = captured("head\n", 70);
            cut.tail = tail.to_owned();
            all.push(cut);
        }
        let mut broken = captured("b\u{fffd}d", 0);
        broken.invalid_utf8 = true;
        all.push(broken);
        all
    }

    fn every_form() -> Vec<ShellReport> {
        let job = |line: &str| JobStarted {
            line: line.to_owned(),
        };
        let stops = [None, Some("stopped [1] [2]"), Some(STOPPED_NOTHING)];
        let ends = [
            Ended::Exited { code: 0 },
            Ended::Exited { code: 1 },
            Ended::Signaled { signal: 9 },
            Ended::TimedOut,
            Ended::Cancelled,
        ];
        let lefts = [
            (LeftBehind::Nothing, None),
            (LeftBehind::Running, None),
            (
                LeftBehind::Running,
                Some(job(
                    "[2] still running in the background: pid 7, log /s/a b. c/logs/shell-2.log.",
                )),
            ),
        ];
        let notes = (0..32).map(|bits: u32| move |bit: u32| bits & (1 << bit) != 0);
        let mut all = Vec::new();
        for has in notes {
            for (stop, ended) in stops
                .iter()
                .flat_map(|stop| ends.map(|ended| (stop, ended)))
            {
                for ((left, job), output) in lefts
                    .iter()
                    .flat_map(|left| outputs().into_iter().map(move |output| (left, output)))
                {
                    // WHY: a command the timeout or a cancel ended leaves nothing running, so no job comes of it.
                    if job.is_some() && matches!(ended, Ended::TimedOut | Ended::Cancelled) {
                        continue;
                    }
                    let log = KeptLog::Whole {
                        path: "/s/logs/shell-4.log".to_owned(),
                    };
                    let held = if has(0) {
                        OutputEnd::HeldOpen
                    } else {
                        OutputEnd::Closed
                    };
                    all.push(ShellReport {
                        stopped: stop.map(str::to_owned),
                        ended,
                        left: *left,
                        job: job.clone(),
                        clamped_from: has(1).then(|| Millis::new(9000)),
                        memory_kill: has(2).then_some(MemoryKill { limit: None }),
                        denial_hint: has(3).then_some(Sandbox::WorkFolder),
                        log: has(4).then_some(log),
                        ..report(output, held)
                    });
                }
            }
        }
        all
    }

    #[test]
    fn what_a_row_says_is_read_back_from_every_form_of_the_text() {
        let all = every_form();
        assert!(all.len() > 10_000, "{}", all.len());
        for report in all {
            let text = report.render();
            assert_eq!(report.said(), said_by_the_fields(&report), "{text}");
            if report.job.is_none() {
                assert_eq!(said_in(&text), Some(said_by_the_fields(&report)), "{text}");
            } else {
                assert!(
                    !matches!(said_in(&text), Some(Said::Job(_)) | None),
                    "{text}"
                );
            }
        }
    }

    #[test]
    fn a_result_that_only_starts_or_stops_jobs_says_its_job() {
        let job = "[3] running in the background: pid 41, log /h/.tongs/s/logs/shell-3.log.";
        let row = "[3] running · pid 41 · logs/shell-3.log";
        let kept = format!("{job}{KEPT_JOB}{TOLD_AT_END}");
        for (text, said) in [
            ("stopped [1]".to_owned(), Said::Nothing),
            (STOPPED_NOTHING.to_owned(), Said::Nothing),
            (job.to_owned(), Said::job(row)),
            (format!("{job}{TOLD_AT_END}"), Said::job(row)),
            (format!("{STOPPED_NOTHING}\n{job}"), Said::job(row)),
            (kept, Said::job(&format!("{row} · stays after tongs"))),
        ] {
            assert_eq!(said_in(&text), Some(said), "{text}");
        }
        assert_eq!(said_in("words of another tool"), None);
    }

    #[test]
    fn a_cut_output_says_the_lines_of_its_tail_last() {
        let mut cut = captured("head line\n", 7);
        cut.tail = "middle of a li\nthe real error\n".to_owned();
        assert_eq!(
            ended(Ended::Exited { code: 2 }, cut).said(),
            Said::Line(Arc::from("middle of a li\nthe real error")),
            "what the cap kept at the end is where the command stopped, and a line of the head was never next to it"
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
    fn a_kill_for_memory_is_one_line_after_the_output_whichever_way_the_command_ended() {
        let note = "note: the kernel killed a process for memory while this command ran: one of this command's, or another in the same cgroup.\n";
        for ended in [
            Ended::Exited { code: 0 },
            Ended::Exited { code: 137 },
            Ended::Signaled { signal: 9 },
            Ended::TimedOut,
            Ended::Cancelled,
        ] {
            for left in [LeftBehind::Nothing, LeftBehind::Running] {
                let plain = ShellReport {
                    ended,
                    left,
                    ..report(captured("made x", 0), OutputEnd::Closed)
                };
                let killed = ShellReport {
                    memory_kill: Some(MemoryKill { limit: None }),
                    ..plain.clone()
                };
                let text = killed.render();
                assert!(
                    text.contains(&format!("\nmade x\n{note}")),
                    "{ended:?}: on a line of its own, under the output: {text}"
                );
                assert_eq!(
                    text.replacen(note, "", 1).trim_end(),
                    plain.render().trim_end(),
                    "{ended:?}: and nothing else of the result moved"
                );
                assert_eq!(
                    killed.output_text(),
                    "made x",
                    "{ended:?}: a person's line keeps the command's own bytes"
                );
            }
        }
    }

    #[cfg(unix)]
    mod kills {
        use std::path::PathBuf;

        use super::*;
        use crate::workfolder::WorkFolder;

        struct Rig {
            folder: PathBuf,
            cx: ToolCx,
            tool: ShellTool,
        }

        impl Rig {
            fn new(test: &str) -> Self {
                let folder =
                    std::env::temp_dir().join(format!("tongs-oom-{}-{test}", std::process::id()));
                std::fs::create_dir_all(&folder).expect("a folder");
                let folder = folder.canonicalize().expect("it is there");
                for (file, text) in [
                    ("memory.events", "oom 4\noom_kill 4\n"),
                    ("memory.max", "8589934592\n"),
                    ("meminfo", "MemTotal: 263000000 kB\n"),
                ] {
                    std::fs::write(folder.join(file), text).expect("written");
                }
                let mut tool = ShellTool::for_model().expect("the built-in spec is valid");
                tool.kill_count = KillCount::read_from(folder.clone(), folder.join("meminfo"));
                Self {
                    cx: ToolCx::new(
                        WorkFolder::new([&folder]).expect("a work folder"),
                        Arc::new(LocalExecutor::default()),
                    ),
                    folder,
                    tool,
                }
            }

            async fn text(&self, command: &str) -> String {
                let arguments = serde_json::json!({ "command": command }).to_string();
                let plan = self.tool.plan(&arguments, &self.cx).expect("plans");
                self.tool
                    .execute(&plan, &self.cx, &CancellationToken::new())
                    .await
                    .expect("runs")
                    .render()
            }

            fn lose(&self, file: &str) {
                std::fs::remove_file(self.folder.join(file)).expect("removed");
            }
        }

        impl Drop for Rig {
            fn drop(&mut self) {
                std::fs::remove_dir_all(&self.folder).ok();
            }
        }

        const KILLS_ONE: &str = "echo 'oom_kill 5' > memory.events; echo made";
        const NOTE: &str = "note: the kernel killed a process for memory while this command ran: one of this command's, or another in the same cgroup. That cgroup's memory limit is 8 GB, whatever `free` says.\n";

        #[tokio::test]
        async fn a_count_that_rose_while_the_command_ran_is_said_and_an_earlier_one_is_not() {
            let rig = Rig::new("rose");
            assert_eq!(
                rig.text("echo made").await,
                "exit_code: 0\nmade\n",
                "four kills before the command are not its news"
            );
            assert_eq!(
                rig.text(KILLS_ONE).await,
                format!("exit_code: 0\nmade\n{NOTE}"),
                "a fifth while it ran is, though the command itself exited 0"
            );
            assert_eq!(
                rig.text("echo made").await,
                "exit_code: 0\nmade\n",
                "and it is said once, not by every command after it"
            );
        }

        #[tokio::test]
        async fn a_count_not_known_before_or_after_the_command_says_nothing() {
            let rig = Rig::new("unknown");
            rig.lose("memory.events");
            assert_eq!(
                rig.text(KILLS_ONE).await,
                "exit_code: 0\nmade\n",
                "with nothing to compare with, a count of 5 is no news"
            );
            assert_eq!(
                rig.text("rm memory.events; echo made").await,
                "exit_code: 0\nmade\n",
                "nor is a count that went away, and the command's result stands"
            );
        }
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
