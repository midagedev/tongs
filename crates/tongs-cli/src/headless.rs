//! `tongs run PROMPT` (design §11.2): the chat's tool loop with no terminal and nobody to ask.
//!
//! It is the same loop, built from the same owners: the work folder, the protected places, the tools and the MCP servers
//! come from the functions of [`crate::chat`], the session is made or reopened as the chat's is, and the run is the core's
//! [`Session::prompt`] with its events read beside it. What differs is only what a terminal gave the chat:
//!
//! - **Who answers an ask.** The core's gate decides which calls run, are refused or ask, in the chat and here alike; the
//!   chat answers an ask with a card, this answers with a named refusal ([`unattended`]), so the run goes on.
//! - **What is shown.** The final text on stdout; one row a tool call on stderr, made by the chat's own row text
//!   ([`tongs_tui::tool_row`]); one summary line; or with `--json` every event on stdout ([`eventlog`]) and a `result`;
//!   or with `--quiet` the text alone ([`report`]).
//! - **Which engine.** A saved session goes on where it last ran, by the chat's one rule ([`Basis::continue_on_last`]); one
//!   that cannot be found again is refused by name, where the chat draws a row and goes on. A session left on an address
//!   goes on at the address `$TONGS_ENDPOINT` holds when the same model answers there, and is refused, once connected,
//!   when another model does ([`Basis::engine_left_for_another`]). A flag that names the engine, the address or the model
//!   moves the session and writes the `engine` entry, as `/model` does ([`Placed::started`]).
//! - **What bounds it.** `--max-turns` and the core's repeat and slip guards end the run by name; `--timeout`, SIGINT and
//!   SIGTERM cancel the engine's request and any tool running, and the run is journaled and exits with its code. A second
//!   signal drops the run at once; the servers' and the tools' process groups end with their handles, so no child is
//!   left behind.
//!
//! ```text
//!   argv ─▶ settings ─▶ prompt ─▶ work folder ─▶ session (new | -c | --session) ─▶ engine ─▶ tools
//!                                                               │
//!        signals / --timeout ─▶ CancellationToken ─▶ Session::prompt ─▶ events ─▶ Tally ─▶ Sink (stdout/stderr)
//!                                                               │
//!                                   compaction when the policy says ─▶ servers ended ─▶ exit
//! ```

mod changed;
mod report;
mod tally;
mod unattended;

use std::future::Future;
use std::io::{self, Read as _, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::select;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until};
use tongs_core::clock::{Clock, SystemClock};
use tongs_core::compaction::Upkeep;
use tongs_core::engine::openai::{OpenAi, OpenAiConfig, Wait as LoadingWait};
use tongs_core::engine::{CancellationToken, Engine, EngineId};
use tongs_core::entry::EngineEntry;
use tongs_core::events::{Event, EventStream, HookOutcome, Wait};
use tongs_core::hooks::{Hooks, SessionEndReason};
use tongs_core::memory::Notebook;
use tongs_core::run::{
    Deadline, Harness, Limits, RunEnd, RunError, STREAM_IDLE, Session, Stop, TokioTimer, UserInput,
};
use tongs_core::schema::{JsonSchema, MAX_SCHEMA_BYTES, SchemaError};
use tongs_core::sight::Sight;
use tongs_core::skills::SkillCatalog;
use tongs_core::store::{DirStore, Holder};
use tongs_core::todo::Nudge;
use tongs_core::tools::{AllPermit, ApprovalMode, Reopened};
use tongs_core::units::{Bytes, Millis};
use tongs_core::wire::ReasoningRule;
use tongs_core::workfolder::WorkFolder;
use tongs_tui::{HookRowKind, ToolOutcome, UiEvent};

pub(crate) use self::report::RESULT;
use self::report::{Bounds, Cause, Compaction, Ended, Report, Sandboxing, exit_of};
use self::tally::{Refusal, Tally};
use self::unattended::Unattended;
use crate::app::input::{Input, Prompt};
use crate::app::{Env, Here, Process, SESSIONS};
use crate::args::{Agent, ArgError, JsonDeltas, Output, Said};
use crate::chat::{
    self, Basis, Context, Finish, Mapper, Mcp, Now, Placed, Running, Served, Start, Tools,
    Unworked, Window, unlisted_row,
};
use crate::config::{self, Overview, Resolved};
use crate::effort::{self, Settled};
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::loading;
use crate::mail::{self, Mail};
use crate::mcp::{InSession, Servers, Shutdown, Started};
use crate::memory::notebook_of;
use crate::player::{Incomplete, PlayError};
use crate::printed::{self, Stdout};
use crate::reach;
use crate::script::Place;
use crate::served::ServedAs;
use crate::signals::Signals;
use crate::situation::{self, Also, Attention, Today, Where};
use crate::system::{self, Choice, Listing};
use crate::{eventlog, state_dir};

/// The widest a progress row is drawn, in cells: a row is one line in a log, so a long command is cut with an ellipsis.
// PIN(2026-12-11): design value [d], not measured: wide enough for a path and a short command, narrow enough that a row is
// one line in a CI log; a reader that wants a command whole has `--json` and the journal.
const ROW_WIDTH: u16 = 100;

/// The refusal of a prompt the run cannot make: the text is blank, or `-` found nothing on standard input.
fn prompt_of(said: &Said, input: Input<'_>) -> Result<Prompt, Failure> {
    match said {
        Said::Text(text) => Prompt::compose(text, Input::Terminal),
        Said::Stdin => Prompt::compose("", input),
    }
    .map_err(Failure::Prompt)
}

/// The run's time limit (`--timeout` or the file's `timeout`), counted once from one start in two places.
#[derive(Clone, Copy, Debug)]
struct Timed {
    /// For the model's notes: the limit and what is left of it, on the clock the harness runs on ([`SystemClock`], the seat
    /// the CLI never replaces). The session is told it ([`Session::set_deadline`]).
    deadline: Deadline,
    /// The instant the driver stops the run at, on the monotonic clock. This is the authority: a laptop that sleeps or a
    /// wall clock that is stepped moves `deadline` and not this, so neither ends a run early or keeps it past its limit.
    /// The two are read back to back from the start, so the notes can differ from the stop by the wall clock's own drift
    /// and no more.
    stop_at: Instant,
    /// The seconds the run was given, for the refusal that names them.
    seconds: NonZeroU64,
}

/// How far past its start a stop is put when the limit is too long for the clock to count to: longer than any run lives.
const FAR: Duration = Duration::from_secs(60 * 60 * 24 * 365 * 30);

/// The time limit of the run, counted from now: `--timeout` or the file's `timeout`.
fn deadline_of(settings: &Resolved) -> Option<Timed> {
    let seconds = settings.timeout.as_ref()?.value;
    let total = Millis::new(seconds.get().saturating_mul(1000));
    let (now, started) = (SystemClock.now(), Instant::now());
    let stop_at = started
        .checked_add(Duration::from_millis(total.get()))
        .or_else(|| started.checked_add(FAR))
        .unwrap_or(started);
    Some(Timed {
        deadline: Deadline::counted_from(now, total),
        stop_at,
        seconds,
    })
}

/// The window as the chat settles it (the file's `context`, else what the server declares at `/props`) and the file's
/// `compact_at`: compaction between turns and the run's own between rounds both go by it.
fn context_of(settings: &Resolved, engine: &OpenAi) -> Context {
    Context::of(
        Window::settle(settings.context, engine.context_window()).tokens(),
        settings.compact_at,
    )
}

/// The limits the run goes under: the harness's own, with the turn bound `--max-turns` or the file's `max_turns` gives,
/// and the idle limit of a stream `--idle-timeout` or the file's `idle_timeout` gives, else the default every command has.
fn limits_of(settings: &Resolved) -> Limits {
    let defaults = Limits::default();
    Limits {
        turns: settings
            .max_turns
            .as_ref()
            .map_or(defaults.turns, |given| given.value.get()),
        idle: Some(settings.idle_timeout.as_ref().map_or(STREAM_IDLE, |given| {
            Millis::new(given.value.get().saturating_mul(1_000))
        })),
        ..defaults
    }
}

/// Runs `tongs run PROMPT`: refuses what it can before the network, cheapest first (the flags were read; then the config
/// file, the endpoint, the prompt, the work folder, the engine's settings, the state directory, how the session starts),
/// then runs the prompt and writes what the output mode says.
///
/// # Errors
///
/// A [`Failure`] naming what was refused before the run began. A run that began never fails here: what ended it is its
/// exit, with the named line on stderr and the result.
pub(crate) fn run(
    args: &Agent,
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    input: Input<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let Process {
        os,
        holder,
        today,
        stdout,
        ..
    } = *process;
    let settings = config::settings(os, args.config.as_deref(), &args.flags(), env)
        .map_err(Failure::ConfigFile)?;
    if settings.endpoint.is_none() {
        return Err(Failure::Args(crate::args::missing_endpoint()));
    }
    let prompt = prompt_of(&args.said, input)?;
    let output_schema = load_optional_output_schema(args.output_schema.as_deref(), here)?;
    let chosen = chat::work_folder(args.work.as_deref(), here, &settings.add_dirs)?;
    let mail = Mail::of(
        args.inbox.as_deref(),
        args.outbox.as_deref(),
        here,
        Asker::Chat,
    )?;
    let work = chosen.folder().clone();
    let root = work.roots().into_iter().next().unwrap_or_default();
    let mut basis = Basis::of_owing(settings, &args.flags(), env)?;
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let protected = chat::protected_of(
        &work,
        basis.settings.config_path.as_deref(),
        &state,
        here,
        &basis.settings.frozen,
    )?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(Failure::Runtime)?;
    let journal = state.join(SESSIONS);
    let start = chat::start(
        &args.opening,
        Choice {
            project: args.project,
            system: &basis.settings.system_source(),
            language: basis.settings.language(),
        },
        &work,
        Path::new(&root),
        &journal,
        holder,
        &runtime,
    )?;
    // A saved session goes on where it last ran, by the rule the chat's reopening uses; the tools read the settings of the
    // engine that rule settles, so they are made after it.
    let last = start.left_on(&DirStore::new(&journal, holder), &runtime);
    if let Some(unplaced) = basis.continue_on_last(
        last.as_ref(),
        args.config.as_deref(),
        &args.flags(),
        os,
        env,
    ) {
        return Err(Failure::SessionEngine(unplaced));
    }
    // The effort is asked of the engine the session runs on, so a refusal of it waits for that engine to be placed.
    basis.pay()?;
    let skills = discover_skills(basis.settings.skills, args, Path::new(&root), os, env);
    let start = start.with_skills(&skills);
    // The chat's one function makes the tools and settles what holds the `shell` tool's commands (`--sandbox`, the file's
    // `sandbox`, what this machine can enforce, the places of tongs's own in the folder), once, before anything is sent.
    // `sandbox` owns the session's temp folder, so it lives until the run is over.
    let (tools, mcp, sandbox, shell_names) = chat::tools_of(
        permit_for(args.mode),
        args.tooling.mcp(),
        args.tooling.no_tools(),
        &basis.settings,
        env,
        Path::new(&root),
        protected,
    )?;
    // Memory on gives the run a notebook: `remember` and `forget` save into it, and a new session's first message reads it
    // into a note. `--no-memory` and the file's `memory` set to `off` give none.
    let memory = notebook_of(basis.settings.memory, &state, &root, today);
    let tools = tools
        .homed(chat::home_for(os, env))
        .remembering(memory.clone())
        .telling(mail.outbox())
        .with_skills(Some(Arc::clone(&skills)));
    // `work-folder` asked for by name and not available: no command may run unconfined, so the run ends here, with
    // nothing sent. Nothing asked is no refusal: the state is said below and the run goes on.
    let sandboxing =
        Sandboxing::of(args.tooling.no_tools(), &sandbox.state()).map_err(Failure::SandboxRun)?;
    let (hooks, project_hooks_row) = resolve_hooks(args, &basis.settings, env, &root)?;
    let limits = limits_of(&basis.settings);
    let bounds = bounds_of(&limits, &basis.settings);
    let afloat = Afloat {
        agent: args,
        basis: &basis,
        journal,
        holder,
        start,
        last,
        prompt: prompt.into_text(),
        sandbox: sandboxing,
        sandbox_row: sandbox.row(),
        project_hooks_row,
        hooks,
        place: place_of(
            root,
            today,
            args.tooling.no_tools(),
            memory,
            &shell_names,
            &work,
            basis.settings.overview,
        ),
        shell_row: shell_names.row(),
        mail,
        skills,
        bounds,
        limits,
        stdout,
        output_schema,
    };
    let sailed = runtime.block_on(sail(basis.config.clone(), &mcp, tools, afloat, out, err));
    chat::end_runtime(runtime, chat::BLOCKING_GRACE);
    sailed
}

/// Whether `mode` grants `AllPermit` for a headless run.
const fn permit_for(mode: ApprovalMode) -> AllPermit {
    match mode {
        ApprovalMode::All => AllPermit::Granted,
        ApprovalMode::Ask | ApprovalMode::Edits | ApprovalMode::Plan => AllPermit::Withheld,
    }
}

/// The bounds of a headless run from its settled limits and config settings.
fn bounds_of(limits: &Limits, settings: &config::Resolved) -> Bounds {
    Bounds {
        max_turns: limits.turns,
        timeout: settings.timeout.as_ref().map(|given| given.value),
        repeats: limits.repeats,
        slips: limits.slips,
    }
}

/// The situation description handed to a headless run's opening turn.
fn place_of(
    folder: String,
    today: Today,
    no_tools: bool,
    memory: Option<Arc<Notebook>>,
    shell_names: &chat::ShellNames,
    work: &WorkFolder,
    overview: Overview,
) -> Where {
    Where {
        folder,
        today,
        // The harness lists no tool exactly when `--no-tools` is given, which is also what picks the system text.
        listing: if no_tools {
            Listing::NoTools
        } else {
            Listing::Tools
        },
        memory,
        also: Also {
            shell_names: shell_names.passed.clone(),
            folders: chat::folders_text(work),
        },
        overview: (overview == Overview::On && !no_tools).then(|| work.clone()),
    }
}

/// Loads `--output-schema FILE` when passed, returning `Ok(None)` when absent.
fn load_optional_output_schema(
    path: Option<&Path>,
    here: Here<'_>,
) -> Result<Option<JsonSchema>, Failure> {
    path.map(|path| load_output_schema(path, here)).transpose()
}

/// Reads and validates `--output-schema FILE` up front before any server request is sent, capping the read at
/// [`MAX_SCHEMA_BYTES`] + 1 byte so a huge file is refused without unbounded allocation.
fn load_output_schema(path: &Path, here: Here<'_>) -> Result<JsonSchema, Failure> {
    let resolved = if path.is_absolute() {
        path.to_path_buf()
    } else {
        here()
            .map_err(|error| Failure::CurrentDir {
                error,
                asker: Asker::Chat,
            })?
            .join(path)
    };
    let file = std::fs::File::open(&resolved).map_err(|error| Failure::OutputSchemaRead {
        path: resolved.clone(),
        error,
    })?;
    let cap = MAX_SCHEMA_BYTES.get().saturating_add(1);
    let mut bytes = Vec::new();
    file.take(cap)
        .read_to_end(&mut bytes)
        .map_err(|error| Failure::OutputSchemaRead {
            path: resolved.clone(),
            error,
        })?;
    if Bytes::of_len(bytes.len()) > MAX_SCHEMA_BYTES {
        return Err(Failure::OutputSchema {
            path: resolved,
            error: SchemaError::TooLarge {
                bytes: Bytes::of_len(bytes.len()),
                limit: MAX_SCHEMA_BYTES,
            },
        });
    }
    let text = String::from_utf8(bytes).map_err(|_| Failure::OutputSchemaRead {
        path: resolved.clone(),
        error: io::Error::new(io::ErrorKind::InvalidData, "file is not valid UTF-8"),
    })?;
    JsonSchema::parse(&text).map_err(|error| Failure::OutputSchema {
        path: resolved,
        error,
    })
}

/// Resolves user and trusted repository hooks for a headless `tongs run PROMPT` (never prompts).
fn resolve_hooks(
    args: &Agent,
    settings: &crate::config::Resolved,
    env: Env<'_>,
    root: &str,
) -> Result<(Arc<dyn Hooks>, Option<String>), Failure> {
    let (hook_shell_env, _) = chat::shell_env(env, &settings.shell_env);
    crate::hooks::project::resolve_headless(
        settings,
        &hook_shell_env,
        Path::new(root),
        root,
        args.trust_project_hooks.as_deref(),
    )
    .map_err(Failure::Hooks)
}

/// Discovers Agent Skills for a headless `tongs run`.
fn discover_skills(
    setting: crate::config::Skills,
    args: &Agent,
    work_root: &Path,
    os: crate::state_dir::Os,
    env: Env<'_>,
) -> Arc<tongs_core::skills::SkillCatalog> {
    Arc::new(crate::skills::discover(
        setting,
        args.tooling.no_tools(),
        work_root,
        args.project,
        os,
        env,
    ))
}

/// What was settled before the network, for the part that runs once the servers are up.
struct Afloat<'a> {
    agent: &'a Agent,
    /// The engine's settings and how to connect, after a saved session's last engine was settled.
    basis: &'a Basis,
    journal: PathBuf,
    holder: Holder,
    start: Start,
    /// The last `engine` entry of the session a saved start reopens, which the engine that connects is read against
    /// ([`Basis::engine_left_for_another`]).
    last: Option<EngineEntry>,
    prompt: String,
    /// What holds the run's `shell` commands, for the `result`.
    sandbox: Sandboxing,
    /// The row that says it when this machine could not give the sandbox, said once before the first request.
    sandbox_row: Option<String>,
    /// The row that says repository-level hook files were found and ignored, said once in every output.
    project_hooks_row: Option<String>,
    /// User-configured lifecycle hooks (or `NoHooks` when absent/disabled).
    hooks: Arc<dyn Hooks>,
    /// The line that names the `--shell-env` names that were not set, said in every output like the sandbox's.
    shell_row: Option<String>,
    /// Where the work folder is and where the date comes from, for the place note of a new session.
    place: Where,
    /// The inbox and the outbox the flags named.
    mail: Mail,
    /// The Agent Skills discovered for this run.
    skills: Arc<SkillCatalog>,
    bounds: Bounds,
    limits: Limits,
    /// Where the run's standard output goes: the answer is written out for a terminal.
    stdout: Stdout,
    /// Parsed `--output-schema` for two-phase final-output validation, when requested.
    output_schema: Option<JsonSchema>,
}

/// The part that needs the runtime: the engine's connect, the servers' start, the run and the servers' end, with the
/// signals listened for through all of it. A signal before the session exists ends the command with its exit (and, with
/// `--json`, a `result` that says nothing ran).
///
/// # Errors
///
/// A [`Failure`] from the connect, the servers' names, the harness or the session; the servers that started are ended
/// first.
async fn sail(
    config: OpenAiConfig,
    mcp: &Mcp,
    tools: Tools,
    afloat: Afloat<'_>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let mut signals =
        Signals::new().map_err(|error| Failure::Chat(chat::ChatError::Signals(error)))?;
    let (output, bounds, sandbox) = (afloat.agent.output, afloat.bounds, afloat.sandbox.clone());
    let show = afloat.basis.settings.show;
    let nothing = |exit: Exit, out: &mut dyn Write| -> Result<Exit, Failure> {
        let tally = Tally::default();
        let report = Report {
            session: None,
            ended: Ended::NotStarted,
            cause: Some(Cause::Signal(exit)),
            exit,
            bounds,
            compaction: Compaction::NotDue,
            error: None,
            sandbox: &sandbox,
            tally: &tally,
            show,
            validated_json: None,
        };
        match output {
            Output::Json => writeln!(out, "{}", report.result_json()).map_err(Failure::Output)?,
            Output::Human | Output::Quiet => {}
        }
        Ok(exit)
    };
    // A server that is loading its model is waited for, as long as `--timeout` leaves (else as long as the transport waits
    // for a silent server), and said once on stderr, where the progress rows go; `--json` and `--quiet` keep stderr for
    // refusals.
    let limit = loading::Limit::of(&config, afloat.bounds.timeout);
    let server = config.endpoint().to_string();
    let wait = LoadingWait {
        clock: &SystemClock,
        timer: &TokioTimer,
        limit: limit.wait,
    };
    let mut told = output != Output::Human;
    let connected = signals
        .or_exit(OpenAi::connect_ready(config, &wait, &mut |_| {
            if !told {
                told = true;
                // R4 reason: a courtesy line; a standard error that is gone has nowhere to take it, and the wait goes on.
                writeln!(err, "{}", loading::once(&server, limit.wait)).ok();
            }
        }))
        .await;
    let engine = match connected {
        Ok(connected) => connected.map_err(|error| {
            limit.ended(error, |error| {
                Failure::connect(error, &afloat.basis.settings)
            })
        })?,
        Err(exit) => return nothing(exit, out),
    };
    let servers = match mcp.start_quietly(&mut signals).await? {
        Started::Ready(servers) => servers,
        Started::Ended(exit) => return nothing(exit, out),
    };
    // From here the servers run, and every way out of this block ends them gracefully: the part that can fail returns its
    // result, whatever it is, and the shutdown follows it. (A panic ends them as their handles are dropped.)
    let ran = Box::pin(afloat.go(tools, engine, &servers, &mut signals, out, err)).await;
    let quiet = output == Output::Quiet;
    let shutdown = servers
        .shutdown_until(&mut signals, |waiting| {
            let names: Vec<&str> = waiting.iter().map(|name| name.as_str()).collect();
            if !quiet {
                // R4 reason: a courtesy line; a standard error that is gone has nowhere to take it, and the second step
                // of the shutdown runs all the same.
                writeln!(err, "{}", crate::mcp::ending_line(&names, ROW_WIDTH)).ok();
            }
        })
        .await;
    match (ran?, shutdown) {
        // A signal that cut the shutdown short is the exit of a run that otherwise ended: the person asked to stop.
        (_, Shutdown::Cut(signal)) => Ok(signal),
        (exit, Shutdown::Finished) => Ok(exit),
    }
}

/// How a driven task came back.
enum Driven {
    /// The task returned.
    Ended(Result<RunEnd, RunError>),
    /// A second signal came after the first had cancelled the run: the task was dropped, and this is the signal's exit.
    Forced(Exit),
}

/// The pieces of one block of streamed text, gathered under `--json-deltas off`.
struct Held {
    /// Whether the pieces are the answer's text or its reasoning.
    reasoning: bool,
    /// The pieces so far, in the order they came.
    text: String,
}

impl Held {
    /// The one event line of the whole block.
    fn line(self) -> String {
        let text = Arc::<str>::from(self.text);
        eventlog::line(&if self.reasoning {
            Event::ThoughtDelta { text }
        } else {
            Event::TextDelta { text }
        })
    }
}

/// What is written where, as the events go by.
/// One open tool call row tracked by [`Sink`] in human output mode.
struct OpenTool {
    id: u64,
    name: String,
    command: Option<String>,
    rewritten: Option<String>,
    filtered: Option<String>,
}

struct Sink<'a> {
    out: &'a mut dyn Write,
    err: &'a mut dyn Write,
    output: Output,
    /// With `--json`: whether each streamed piece of text is a line or each finished block is.
    deltas: JsonDeltas,
    /// With `--json-deltas off`: the text or reasoning block being gathered, written as one line before whatever line
    /// comes next on stdout.
    held: Option<Held>,
    /// The model the request asked for, and whether the server's answering as another has been said.
    asked: String,
    served: ServedAs,
    /// The chat's mapping of events to its rows: only the rows of tool calls are read from it.
    mapper: Mapper,
    /// The calls whose rows are open.
    open: Vec<OpenTool>,
    /// Where `out` goes: on a terminal the answer is written out for the screen.
    stdout: Stdout,
}

impl<'a> Sink<'a> {
    /// The sink of a run of `agent` that asked the server for `asked`.
    fn new(
        out: &'a mut dyn Write,
        err: &'a mut dyn Write,
        (output, deltas): (Output, JsonDeltas),
        asked: &str,
        stdout: Stdout,
    ) -> Self {
        Self {
            out,
            err,
            output,
            deltas,
            held: None,
            asked: asked.to_owned(),
            served: ServedAs::default(),
            mapper: Mapper::new(None),
            open: Vec::new(),
            stdout,
        }
    }
}

impl Sink<'_> {
    /// A line on stdout, flushed: a reader of a pipe sees each event when it happens. A block of text that is being
    /// gathered ([`JsonDeltas::Off`]) is written first, so no line passes the text that came before it.
    fn stdout_line(&mut self, line: &str) -> Result<(), PlayError> {
        if let Some(held) = self.held.take() {
            self.write_line(&held.line())?;
        }
        self.write_line(line)
    }

    /// One line on stdout, flushed, with nothing held back ahead of it.
    fn write_line(&mut self, line: &str) -> Result<(), PlayError> {
        writeln!(self.out, "{}", self.stdout.json_line(line))
            .and_then(|()| self.out.flush())
            .map_err(PlayError::Output)
    }

    /// With `--json-deltas off`, a piece of text joins the block being gathered (a piece of the other kind ends that
    /// block first); true when `event` was such a piece and is held, so it is not a line of its own.
    fn hold(&mut self, event: &Event) -> Result<bool, PlayError> {
        if self.deltas == JsonDeltas::On {
            return Ok(false);
        }
        let (reasoning, text) = if let Event::TextDelta { text } = event {
            (false, text)
        } else if let Event::ThoughtDelta { text } = event {
            (true, text)
        } else {
            return Ok(false);
        };
        match &mut self.held {
            Some(held) if held.reasoning == reasoning => held.text.push_str(text),
            other => {
                if let Some(held) = other.take() {
                    self.write_line(&held.line())?;
                }
                self.held = Some(Held {
                    reasoning,
                    text: text.to_string(),
                });
            }
        }
        Ok(true)
    }

    /// A line on stderr, flushed: unless the output is `--quiet`.
    fn stderr_line(&mut self, line: &str) -> Result<(), PlayError> {
        match self.output {
            Output::Quiet => Ok(()),
            Output::Human | Output::Json => self.stderr_always(line),
        }
    }

    /// A line on stderr, flushed, whatever the output is: what a reader must not miss even when they asked for the text
    /// alone.
    fn stderr_always(&mut self, line: &str) -> Result<(), PlayError> {
        writeln!(self.err, "{line}")
            .and_then(|()| self.err.flush())
            .map_err(PlayError::Output)
    }

    /// One event: a JSON line on stdout with `--json`, a row on stderr when it ends a tool call in the default output.
    fn event(&mut self, event: &Event, refusal: Option<Refusal>) -> Result<(), PlayError> {
        // A server that answers as another model than the one asked for is said once, whatever the output is: what a
        // reader must not miss, as the sandbox's state is.
        if let Event::TurnEnded { model, .. } = event
            && let Some(note) = self.served.note(&self.asked, model.as_ref())
        {
            self.stderr_always(&note)?;
        }
        match self.output {
            Output::Json => {
                if self.hold(event)? {
                    Ok(())
                } else {
                    self.stdout_line(&eventlog::line(event))
                }
            }
            Output::Quiet => {
                if let Event::Hooked {
                    event: hook_event,
                    hook,
                    origin,
                    tool,
                    outcome: outcome @ HookOutcome::Failed { .. },
                    ..
                } = event
                    && let Some((line, HookRowKind::Failed)) = crate::hooks::format_hooked(
                        *hook_event,
                        hook,
                        *origin,
                        tool.as_ref(),
                        outcome,
                    )
                {
                    self.stderr_always(&format!("! {}", printed::inert(&line)))?;
                }
                Ok(())
            }
            Output::Human => {
                self.mail_row(event)?;
                self.rows(event, refusal)
            }
        }
    }

    /// The row of a message that arrived, a line of the inbox that was refused, or a line the model told: said once each,
    /// so a person who tails stderr sees the mail beside the tool rows.
    fn mail_row(&mut self, event: &Event) -> Result<(), PlayError> {
        if let Event::Received { from, text, .. } = event {
            return self.stderr_line(&mail::row(&format!("message from {from}: "), text));
        }
        if let Event::InboxRefused { refusal, .. } = event {
            return self.stderr_line(&mail::row("", refusal.text()));
        }
        // The run goes on without compacting its tool loop again: said once, as a refusal row is. The text quotes the
        // server's own error message, so it is any text: one line and inert, as every row above it.
        if let Event::CompactionStopped { refusal } = event {
            return self.stderr_line(&printed::inert(refusal.text()));
        }
        if let Event::Posted { text, .. } = event {
            return self.stderr_line(&mail::row("told: ", text));
        }
        if let Event::Hooked {
            event: hook_event,
            hook,
            origin,
            tool,
            outcome,
            ..
        } = event
        {
            let Some((line, kind)) =
                crate::hooks::format_hooked(*hook_event, hook, *origin, tool.as_ref(), outcome)
            else {
                return Ok(());
            };
            return match kind {
                HookRowKind::Failed => self.stderr_always(&format!("! {}", printed::inert(&line))),
                HookRowKind::Note | HookRowKind::Action => {
                    self.stderr_line(&format!("· {}", printed::inert(&line)))
                }
            };
        }
        Ok(())
    }

    /// The row of the tool call `event` ends, if it ends one, from the chat's mapping and the chat's row text.
    fn rows(&mut self, event: &Event, refusal: Option<Refusal>) -> Result<(), PlayError> {
        // A retry's wait is not a tool call's row, and a person watching must not think the run hung: the chat's own words.
        if let Event::Waiting {
            wait:
                Wait::Retry {
                    attempt,
                    of,
                    after,
                    cause,
                    ..
                },
            ..
        } = event
        {
            let why = chat::retry_why(*cause);
            return self.stderr_line(&tongs_tui::retry_words(why, *attempt, *of, after.get()));
        }
        // The mapping reads the file a write would change, for the card of an approval; nobody is shown a card here.
        if matches!(event, Event::ApprovalRequested { .. }) {
            return Ok(());
        }
        let mut mapped = Vec::new();
        self.mapper.map(
            event,
            Running::Turns,
            Now {
                mono: tongs_tui::Mono(0),
                unix: 0,
            },
            &mut mapped,
        );
        for ui in mapped {
            if let UiEvent::ToolStarted { id, name, command } = &ui {
                self.open.push(OpenTool {
                    id: *id,
                    name: name.clone(),
                    command: command.clone(),
                    rewritten: None,
                    filtered: None,
                });
            } else if let UiEvent::ToolRewritten { id, hook, command } = &ui {
                if let Some(entry) = self.open.iter_mut().find(|open| open.id == *id) {
                    entry.rewritten = Some(hook.clone());
                    if let Some(cmd) = command {
                        entry.command = Some(cmd.clone());
                    }
                }
            } else if let UiEvent::ToolFiltered { id, filter } = &ui {
                if let Some(entry) = self.open.iter_mut().find(|open| open.id == *id) {
                    entry.filtered = Some(filter.hook.clone());
                }
            } else if let UiEvent::Note { reason, next_step } = &ui {
                // An answer that held nothing: the chat's own row, as a line, so a person watching a run sees why a
                // second request follows.
                self.stderr_line(&format!("{reason} — {next_step}"))?;
            } else if let UiEvent::ToolFinished {
                id,
                outcome,
                took_ms,
                images,
                // The reason, applied diff and read span are for the screen; `tongs run` keeps one plain line per call.
                reason: _,
                change: _,
                read: _,
            } = ui
            {
                let Some(at) = self.open.iter().position(|open| open.id == id) else {
                    continue;
                };
                let OpenTool {
                    name,
                    command,
                    rewritten,
                    filtered,
                    ..
                } = self.open.remove(at);
                // The chat says "rejected" for a call the person turned down; a call nobody could be asked about is said
                // by its own words.
                let outcome = match (outcome, refusal) {
                    (ToolOutcome::Rejected, Some(Refusal::NeedsApproval)) => {
                        ToolOutcome::NeedsApproval
                    }
                    (ToolOutcome::Rejected, Some(Refusal::Frozen)) => ToolOutcome::Frozen,
                    (outcome, _) => outcome,
                };
                let row = tongs_tui::tool_row_annotated(
                    &name,
                    command.as_deref(),
                    &outcome,
                    took_ms,
                    &images,
                    rewritten.as_deref(),
                    filtered.as_deref(),
                    ROW_WIDTH,
                );
                self.stderr_line(&row)?;
            }
        }
        Ok(())
    }
}

/// The run being driven: the events read from the session, what they add up to, where they go, and what bounds it.
struct Driver<'a> {
    events: EventStream,
    tally: Tally,
    sink: Sink<'a>,
    signals: &'a mut Signals,
    cancel: CancellationToken,
    /// `--timeout`: when the whole run must end, and the seconds it was given.
    deadline: Option<Timed>,
    cause: Option<Cause>,
}

/// What the session is told before its prompt of how the run is bounded: whether it compacts its own tool loop, whether
/// a run the model ends with todo items left asks it once more (`todo_nudge`) and, when `--timeout` is set, the limit,
/// which is the instant the run is stopped at (the model's notes and the stop come from one).
fn bound(
    session: &Session,
    upkeep: Upkeep,
    timed: Option<Timed>,
    nudge: Nudge,
) -> Result<(), RunError> {
    session.set_upkeep(upkeep)?;
    session.set_todo_nudge(nudge)?;
    session.set_deadline(timed.map(|timed| timed.deadline))
}

impl Driver<'_> {
    /// What the run says before its prompt goes: `--json`'s session line (`session_line`), the rows `always` says in every
    /// output, a quiet run's too, and the opening `notes`. A sandbox this machine could not give is said so, since what the
    /// commands run under is not progress and a run that hid it would be the silent downgrade the sandbox rules out; so is a
    /// shell name asked for that is not set, a fact about what the commands get, as the sandbox's state is.
    ///
    /// # Errors
    ///
    /// A [`PlayError`] when an output cannot be written.
    fn say_opening(
        &mut self,
        session_line: Option<&str>,
        always: [&Option<String>; 3],
        notes: &[String],
    ) -> Result<(), PlayError> {
        if let Some(line) = session_line {
            self.sink.stdout_line(line)?;
        }
        for row in always.into_iter().flatten() {
            self.sink.stderr_always(row)?;
        }
        for note in notes {
            self.sink.stderr_line(note)?;
        }
        Ok(())
    }

    /// Runs `task` (a prompt or a compaction of the session whose events are read) to its end while its events are read, the first signal and
    /// `--timeout` cancel it, and a second signal drops it. The events still in the ring when it ends are read too.
    ///
    /// # Errors
    ///
    /// A [`PlayError`] when an output cannot be written, the reader fell behind, or the task did not come back.
    async fn drive(
        &mut self,
        task: impl Future<Output = Result<RunEnd, RunError>> + Send + 'static,
        place: Place,
    ) -> Result<Driven, PlayError> {
        self.drive_boxed(Box::pin(task), place).await
    }

    #[inline(never)]
    async fn drive_boxed(
        &mut self,
        task: std::pin::Pin<Box<dyn Future<Output = Result<RunEnd, RunError>> + Send + 'static>>,
        place: Place,
    ) -> Result<Driven, PlayError> {
        let mut tasks = JoinSet::new();
        tasks.spawn(task);
        let mut open = true;
        let joined = loop {
            let armed = self.deadline.filter(|_| self.cause.is_none());
            select! {
                biased;
                exit = self.signals.next() => {
                    if self.cause.is_some() {
                        return Ok(Driven::Forced(exit));
                    }
                    self.cause = Some(Cause::Signal(exit));
                    self.cancel.cancel();
                }
                () = sleep_until(armed.map_or_else(Instant::now, |timed| timed.stop_at)), if armed.is_some() => {
                    self.cause = armed.map(|timed| Cause::Timeout(timed.seconds));
                    self.cancel.cancel();
                }
                event = self.events.next(), if open => match event {
                    Some(event) => self.see(&event)?,
                    None => open = false,
                },
                joined = tasks.join_next() => break joined,
            }
        };
        // The run is over: what it sent before returning is still in the ring.
        while let Some(event) = self.events.try_next() {
            self.see(&event)?;
        }
        joined
            .ok_or(PlayError::RunVanished { at: place })?
            .map(Driven::Ended)
            .map_err(PlayError::Task)
    }

    /// Counts one event and writes what it means.
    fn see(&mut self, event: &Event) -> Result<(), PlayError> {
        if let Event::Lagged { dropped } = event {
            return Err(PlayError::Lagged { dropped: *dropped });
        }
        let refusal = self.tally.see(event);
        self.sink.event(event, refusal)
    }
}

impl Afloat<'_> {
    /// The harness the run goes under: the engine, the facts, the bounds, and unless `--no-tools` the chat's tools with the
    /// unattended approver in the mode the command line gave; with the tools' names and the engine's id for the session.
    ///
    /// # Errors
    ///
    /// [`Failure::Ids`], [`Failure::Tools`] and [`Failure::Config`] as the chat's harness refuses; [`Failure::Args`] when
    /// the mode is one the seat will not take (cannot happen: the seat's permit is made from the mode).
    fn harness(
        &self,
        tools: Tools,
        engine: OpenAi,
        servers: &Servers,
    ) -> Result<(Harness, Vec<String>, EngineId), Failure> {
        let agent = self.agent;
        let engine_id = engine.id().clone();
        // What an engine's session is made of is the chat's one owner's: the images of a session are kept in blob files
        // beside its journal and the engine's `vision` in the config file is its sight, exactly as in the chat.
        let served = Served {
            engine,
            facts: self.basis.facts.clone(),
            vision: self.basis.settings.vision,
        };
        let (config, _store) = chat::engine_harness(served, &self.journal, self.holder)?;
        let config = config
            .limits(self.limits.clone())
            .hooks(Arc::clone(&self.hooks));
        let (config, names) = if agent.tooling.no_tools() {
            (config, Vec::new())
        } else {
            let (config, names, seat) =
                chat::with_tools(config, tools, Arc::new(Unattended), servers)?;
            // The mode is the command line's, never the session's recorded one: a run does what it was told to do.
            if let Reopened::Downgraded { .. } = seat.reopen(agent.mode) {
                return Err(Failure::Args(ArgError::BadValue {
                    flag: "--mode",
                    given: agent.mode.word().to_owned(),
                    expected: "a mode this run permits",
                }));
            }
            (config, names)
        };
        let harness = Harness::new(config).map_err(Failure::Config)?;
        Ok((harness, names, engine_id))
    }

    /// What the run could not learn of a server whose model list was not read, said once with the run's other rows; none
    /// for a server whose list was read. The window it names unknown is the one tongs has from the file or `/props`.
    fn unlisted_row(&self, engine: &OpenAi) -> Option<String> {
        engine.unlisted().map(|why| {
            unlisted_row(
                &engine.id().served_model,
                why,
                Window::settle(self.basis.settings.context, engine.context_window()),
                Sight::decide(self.basis.settings.vision, engine.declared_vision()),
            )
        })
    }

    /// The rows the run says of how it starts, in the order they are written: what the server's list could not tell
    /// (`unlisted`), the endpoint's reach, the servers' starts, and unless `--no-tools` the rules the servers' tools are
    /// under, for the tools `names`.
    fn opening_notes(
        &self,
        unlisted: Option<String>,
        servers: &Servers,
        names: &[String],
    ) -> Vec<String> {
        let mut notes: Vec<String> = unlisted.into_iter().collect();
        notes.extend(reach::row(
            self.basis.config.endpoint(),
            self.basis.settings.show,
        ));
        notes.extend(crate::skills::skipped_rows(&self.skills));
        notes.extend(servers.start_rows());
        if !self.agent.tooling.no_tools() {
            notes.extend(servers.rule_rows(&self.basis.settings.rules, names));
        }
        notes
    }

    /// The row the run says when a reply language it was given is dropped: a new session whose system text has nowhere to
    /// carry it, or a saved one that keeps the language it was made with. A language only the config file names is a
    /// default for new sessions and is not a flag dropped, so a saved session says nothing of it.
    fn language_row(&self) -> Option<String> {
        match &self.start {
            Start::New(parts, _) => parts.language_ignored(),
            Start::Reopen(_) => self.agent.language.as_ref().map(system::reopened_row),
        }
    }

    /// The harness, the session, the run, the compaction when the policy says, and what is written of them.
    ///
    /// # Errors
    ///
    /// [`Failure::Ids`], [`Failure::Tools`], [`Failure::Config`] for the harness; what [`chat::new_session`] refuses for a
    /// new session, [`Failure::Open`] for a saved one; [`Failure::Play`] when an output cannot be written or the reader
    /// fell behind. A run that began and ended is not a failure here.
    async fn go(
        self,
        tools: Tools,
        engine: OpenAi,
        servers: &Servers,
        signals: &mut Signals,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> Result<Exit, Failure> {
        let agent = self.agent;
        let unlisted = self.unlisted_row(&engine);
        let context = context_of(&self.basis.settings, &engine);
        let asker = effort::handle(&engine);
        let (harness, names, engine_id) = self.harness(tools, engine, servers)?;
        if let Some(unplaced) = self
            .basis
            .engine_left_for_another(self.last.as_ref(), &engine_id)
        {
            return Err(Failure::SessionEngine(unplaced));
        }
        let mut notes = self.opening_notes(unlisted, servers, &names);
        notes.extend(self.language_row());
        let placed = Placed::started(self.basis, engine_id.clone());
        // The effort is settled with the facts kept for the engine, which the id the connect made known reads, with what the
        // server declared and, when neither says, one request to it: an ask that nothing learned takes is refused here, before
        // the first turn.
        let (effort, not_kept) = self
            .basis
            .effort_learned(&asker, &harness, &engine_id)
            .await?;
        notes.extend(not_kept);
        let asks = Asks {
            reasoning: self.basis.settings.reasoning,
            effort: effort.clone(),
        };
        let session = open_session(
            &harness, &engine_id, names, asks, self.start, servers, &mut notes,
        )
        .await?;
        notes.extend(effort::default_row(&session, &effort).map_err(Failure::Open)?);
        self.mail.begin(&session).await?;
        let id = session.id();
        let mut driver = Driver {
            events: session.events(),
            tally: Tally::default(),
            sink: Sink::new(
                out,
                err,
                (agent.output, agent.json_deltas),
                engine_id.served_model.as_str(),
                self.stdout,
            ),
            signals,
            cancel: CancellationToken::new(),
            deadline: deadline_of(&self.basis.settings),
            cause: None,
        };
        let play = |error: PlayError| Failure::Play(Box::new(error));
        let session_line =
            (agent.output == Output::Json).then(|| eventlog::session_line(&id, &self.journal));
        driver
            .say_opening(
                session_line.as_deref(),
                [&self.sandbox_row, &self.shell_row, &self.project_hooks_row],
                &notes,
            )
            .map_err(play)?;
        let prompt_text = schema_prompt(self.prompt, self.output_schema.as_ref());
        let prompt = {
            let (session, cancel) = (session.clone(), driver.cancel.clone());
            let (prompt, place, timed) = (prompt_text, self.place, driver.deadline);
            let nudge = self.basis.settings.todo_nudge.nudge();
            // The journal is made to name the engine the request goes to first, as the chat's is; one that cannot be
            // written sends nothing and ends the run as any run's journal failure does.
            async move {
                placed.keep(&session).await?;
                bound(&session, context.upkeep(), timed, nudge)?;
                // Nobody is there to answer: the notes the path is owed (the place of a new session, and that this run is
                // unattended) go before the prompt.
                let notes = situation::notes(&session, &place, Attention::Unattended).await?;
                session
                    .prompt(UserInput::typed(prompt).noted(notes), cancel)
                    .await
            }
        };
        let (mut ended, mut whole, mut failed) = Box::pin(drive_turn(&mut driver, prompt))
            .await
            .map_err(play)?;
        let validated_json = match self.output_schema.as_ref() {
            Some(schema) if is_clean_turn(failed.as_ref(), driver.cause, ended, &whole) => {
                Box::pin(validate_or_repair(
                    &mut driver,
                    &session,
                    schema,
                    &mut ended,
                    &mut whole,
                    &mut failed,
                ))
                .await
                .map_err(play)?
            }
            _ => None,
        };
        let compaction = if is_clean_turn(failed.as_ref(), driver.cause, ended, &whole) {
            compacted(&mut driver, &session, context)
                .await
                .map_err(play)?
        } else {
            Compaction::NotDue
        };
        finish_session_hooks(&session, &mut driver, ended, failed.is_some())
            .await
            .map_err(play)?;
        let cause = driver.cause;
        let Verdict { exit, line } =
            verdict(failed.as_ref(), cause, &whole, driver.tally.exit_refusals());
        let report = Report {
            session: Some(id),
            ended,
            cause,
            exit,
            bounds: self.bounds,
            compaction,
            error: line.clone(),
            sandbox: &self.sandbox,
            tally: &driver.tally,
            show: self.basis.settings.show,
            validated_json: validated_json.as_deref(),
        };
        finish(&mut driver.sink, &report, line.as_deref()).map_err(play)?;
        Ok(exit)
    }
}

/// Appends the output schema instruction to the Phase 1 prompt only when `--output-schema` was passed.
fn schema_prompt(prompt: String, schema: Option<&JsonSchema>) -> String {
    match schema {
        Some(schema) => format!(
            "{prompt}\n\nWhen you finish, format your final answer as JSON matching this JSON Schema:\n{}",
            schema.text()
        ),
        None => prompt,
    }
}

/// Whether a turn ended cleanly with a whole answer and no error or external stop cause.
fn is_clean_turn(
    failed: Option<&Failure>,
    cause: Option<Cause>,
    ended: Ended,
    whole: &Result<(), Incomplete>,
) -> bool {
    failed.is_none() && cause.is_none() && ended == Ended::Stopped(Stop::EndTurn) && whole.is_ok()
}

/// Drives one turn future to completion, mapping forced signals, run errors, and stop reasons into the verdict tuple.
async fn drive_turn(
    driver: &mut Driver<'_>,
    task: impl Future<Output = Result<RunEnd, RunError>> + Send + 'static,
) -> Result<(Ended, Result<(), Incomplete>, Option<Failure>), PlayError> {
    Ok(match driver.drive(task, Place::Prompt).await? {
        Driven::Forced(exit) => {
            driver.cause = Some(Cause::Signal(exit));
            (
                Ended::Stopped(Stop::Cancelled),
                Err(Incomplete::Stopped(Stop::Cancelled)),
                None,
            )
        }
        Driven::Ended(Err(error)) => {
            let failure = Failure::Play(Box::new(PlayError::Run {
                at: Place::Prompt,
                error,
            }));
            (Ended::Failed, Ok(()), Some(failure))
        }
        Driven::Ended(Ok(end)) => (Ended::Stopped(end.stop), Incomplete::of_end(&end), None),
    })
}

/// Phase 2 of `--output-schema`: validates the final answer text against `schema`, running at most one bounded repair
/// turn on failure. Returns the serialized validated JSON on success, or sets `whole` to [`Incomplete::SchemaMismatch`].
async fn validate_or_repair(
    driver: &mut Driver<'_>,
    session: &Session,
    schema: &JsonSchema,
    ended: &mut Ended,
    whole: &mut Result<(), Incomplete>,
    failed: &mut Option<Failure>,
) -> Result<Option<String>, PlayError> {
    let first_err = match schema.validate_text(driver.tally.text()) {
        Ok(value) => return Ok(Some(value.to_string())),
        Err(error) => error,
    };
    let repair_text = schema.repair_prompt(&first_err);
    let repair = {
        let (session, cancel) = (session.clone(), driver.cancel.clone());
        async move {
            session
                .prompt(UserInput::typed(repair_text).answer_only(), cancel)
                .await
        }
    };
    let (r_ended, r_whole, r_failed) = drive_turn(driver, repair).await?;
    *ended = r_ended;
    *whole = r_whole;
    *failed = r_failed;
    if !is_clean_turn(failed.as_ref(), driver.cause, *ended, whole) {
        return Ok(None);
    }
    match schema.validate_text(driver.tally.text()) {
        Ok(value) => Ok(Some(value.to_string())),
        Err(second_err) => {
            *whole = Err(Incomplete::SchemaMismatch(second_err.summary()));
            Ok(None)
        }
    }
}

/// Fires `session_end` and `notify` (`run_ended`) hooks at the end of a headless run and drains any resulting hook
/// events into `driver`.
async fn finish_session_hooks(
    session: &Session,
    driver: &mut Driver<'_>,
    ended: Ended,
    had_failure: bool,
) -> Result<(), PlayError> {
    let (end_reason, notify_reason) =
        if driver.cause.is_some() || ended == Ended::Stopped(Stop::Cancelled) {
            (SessionEndReason::Cancelled, "cancelled")
        } else if had_failure {
            (SessionEndReason::Error, "failed")
        } else {
            (SessionEndReason::Done, "done")
        };
    // R4 reason: session_end hooks are observe-only; a busy/closed session cannot run them, and any hook failure
    // is already emitted on the session's event stream below.
    drop(
        session
            .end_session(end_reason, CancellationToken::new())
            .await,
    );
    session
        .notify(
            tongs_core::hooks::NotifyKind::RunEnded,
            session.id().to_string(),
            &format!("headless run ended: {notify_reason}"),
            CancellationToken::new(),
        )
        .await;
    while let Some(event) = driver.events.try_next() {
        driver.see(&event)?;
    }
    Ok(())
}

/// What a run's requests are written under: the engine's reasoning rule and the effort settled for it.
#[derive(Clone)]
struct Asks {
    /// Whether a new session sends reasoning back.
    reasoning: ReasoningRule,
    /// What its requests ask of the effort.
    effort: Settled,
}

/// The session the run goes on in: a new one, with the tools' names the harness listed and its requests written under
/// `asks`, or the saved one `-c` or `--session` named, reopened with the folder it was admitted for; what the servers
/// say of a reopened session's tools goes to `notes`.
///
/// # Errors
///
/// What [`chat::new_session`] refuses for a new session, [`Failure::Open`] for a saved one.
async fn open_session(
    harness: &Harness,
    engine_id: &EngineId,
    names: Vec<String>,
    asks: Asks,
    start: Start,
    servers: &Servers,
    notes: &mut Vec<String>,
) -> Result<Session, Failure> {
    match start {
        Start::New(parts, work) => {
            notes.extend(parts.project_notice());
            chat::new_session(
                harness,
                engine_id,
                names,
                asks.reasoning,
                asks.effort,
                &parts,
                work,
            )
            .await
        }
        Start::Reopen(admitted) => {
            let session = harness
                .open_session_with(&admitted.session(), admitted.work().clone())
                .await
                .map_err(Failure::Open)?;
            let tools = InSession::new(
                session.tool_names().map_err(Failure::Open)?,
                session.changed_tools().map_err(Failure::Open)?,
                session.unavailable_tools().map_err(Failure::Open)?,
            );
            notes.extend(servers.session_rows(&tools));
            // A saved session goes on with the effort of its last request, unless this run asked for one.
            effort::apply(&session, &asks.effort)?;
            Ok(session)
        }
    }
}

/// The compaction the policy asks for after a whole answer, as the chat's own: when the window is known (the file's, or the
/// server's), the policy is armed and the last request's prompt reached the share, between turns. Inside the tool loop the
/// run compacts on its own ([`Session::set_upkeep`]). A compaction that gives no summary changes nothing and not the exit;
/// it is said in the result.
///
/// # Errors
///
/// A [`PlayError`] when an output cannot be written or the reader fell behind.
async fn compacted(
    driver: &mut Driver<'_>,
    session: &Session,
    context: Context,
) -> Result<Compaction, PlayError> {
    if !driver
        .tally
        .last_prompt()
        .is_some_and(|tokens| context.due(tokens))
    {
        return Ok(Compaction::NotDue);
    }
    let task = {
        let (session, cancel) = (session.clone(), driver.cancel.clone());
        let limit = context.limit();
        async move { session.compact(limit, cancel).await }
    };
    let finish = match driver.drive(task, Place::Prompt).await? {
        Driven::Ended(result) => Finish::Returned(result),
        Driven::Forced(exit) => {
            driver.cause = Some(Cause::Signal(exit));
            Finish::Dropped
        }
    };
    // What the chat makes of a compaction that did not work is its own to say ([`Unworked`]): "not yet" is no failure.
    Ok(match (Unworked::of(&finish), finish) {
        (None, _) => Compaction::Done,
        (Some(Unworked::NotYet), _) => Compaction::NotDue,
        (Some(Unworked::Unanswered | Unworked::Unusable), Finish::Returned(Err(error))) => {
            Compaction::Failed(error.to_string())
        }
        (Some(Unworked::Unanswered | Unworked::Unusable), Finish::Returned(Ok(end))) => {
            Compaction::Failed(format!(
                "the compaction stopped at {} before it wrote a summary",
                end.stop.name()
            ))
        }
        (Some(Unworked::Unanswered | Unworked::Unusable), Finish::Dropped) => {
            Compaction::Failed("a second signal ended it".to_owned())
        }
    })
}

/// How a run that began is said to have ended: its exit, and the one named line for a failure, a timeout or an answer that
/// is not whole (none for success, a signal, or a finish with refusals, which the summary and the result count).
struct Verdict {
    exit: Exit,
    line: Option<String>,
}

/// The verdict: a failed run is its failure; otherwise [`exit_of`] reads the table, and the line is the named refusal of the
/// two ways a run ends that no signal asked for.
fn verdict(
    failed: Option<&Failure>,
    cause: Option<Cause>,
    whole: &Result<(), Incomplete>,
    refused: u32,
) -> Verdict {
    if let Some(failure) = failed {
        return Verdict {
            exit: failure.exit(),
            line: Some(failure.to_string()),
        };
    }
    let line = match (cause, whole) {
        (Some(Cause::Timeout(seconds)), _) => Some(Failure::TimedOut { seconds }.to_string()),
        (None, Err(incomplete)) => {
            Some(Failure::Play(Box::new(PlayError::Incomplete(incomplete.clone()))).to_string())
        }
        (Some(Cause::Signal(_)), _) | (None, Ok(())) => None,
    };
    Verdict {
        exit: exit_of(cause, whole, refused),
        line,
    }
}

/// Writes what ends the run: the named line for a refusal (on stderr, even with `--quiet`), the final text, and the summary
/// line or the `result`.
fn finish(
    sink: &mut Sink<'_>,
    report: &Report<'_>,
    refusal: Option<&str>,
) -> Result<(), PlayError> {
    if let Some(line) = refusal {
        // R4 reason: the line names why the exit is not 0; a standard error that is gone has nowhere to take it.
        writeln!(sink.err, "tongs: {line}").ok();
    }
    // The partial result is named in words for a person, with `--quiet` too: it is the other half of why the exit is not
    // 0. `--json` says it in the result's `changed`, and its standard error holds refusals only.
    if sink.output != Output::Json
        && let Some(line) = report.partial_line()
    {
        // R4 reason: as above.
        writeln!(sink.err, "tongs: {line}").ok();
    }
    match sink.output {
        Output::Json => sink.stdout_line(&report.result_json())?,
        Output::Human | Output::Quiet => {
            let text = report.text();
            if !text.is_empty() {
                let end = if text.ends_with('\n') { "" } else { "\n" };
                write!(sink.out, "{}{end}", sink.stdout.text(text))
                    .and_then(|()| sink.out.flush())
                    .map_err(PlayError::Output)?;
            }
            for line in report.check_lines() {
                sink.stderr_line(&line)?;
            }
            sink.stderr_line(&report.summary())?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
