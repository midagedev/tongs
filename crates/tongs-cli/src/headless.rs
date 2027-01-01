mod changed;
mod report;
mod tally;
mod unattended;

use std::future::Future;
use std::io::{self, Write};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::select;
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until};
use tongs_core::clock::{Clock, SystemClock};
use tongs_core::engine::openai::{OpenAi, OpenAiConfig, Wait as LoadingWait};
use tongs_core::engine::{CancellationToken, Engine, EngineId};
use tongs_core::entry::EngineEntry;
use tongs_core::events::{Event, EventStream, HookOutcome, Wait, counted_text, let_go_text};
use tongs_core::hooks::{Hooks, SessionEndReason};
use tongs_core::memory::Notebook;
use tongs_core::probe::{AskAgain, EFFORT_ASK_LIMIT};
use tongs_core::run::{
    Deadline, Harness, Limits, RunEnd, RunError, STREAM_IDLE, Session, Stop, TokioTimer, UserInput,
};
use tongs_core::schema::{JsonSchema, MAX_SCHEMA_BYTES, SchemaError};
use tongs_core::sight::Sight;
use tongs_core::skills::SkillCatalog;
use tongs_core::store::{DirStore, Holder};
use tongs_core::todo::Nudge;
use tongs_core::tools::{AllPermit, ApprovalMode, JobsLeft, Reopened};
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
use crate::capped;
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
use crate::printed::{self, Stdout, best_effort_line};
use crate::reach;
use crate::release;
use crate::script::Place;
use crate::served::ServedAs;
use crate::signals::Signals;
use crate::situation::{self, Also, Attention, Today, Where};
use crate::system::{self, Choice, Listing};
use crate::{eventlog, state_dir};

// PIN(2026-12-11): design value [d], not measured: wide enough for a path and a short command, narrow enough that a row is
// one line in a CI log; a reader that wants a command whole has `--json` and the journal.
const ROW_WIDTH: u16 = 100;

fn prompt_of(said: &Said, input: Input<'_>) -> Result<Prompt, Failure> {
    match said {
        Said::Text(text) => Prompt::compose(text, Input::Terminal),
        Said::Stdin => Prompt::compose("", input),
    }
    .map_err(Failure::Prompt)
}

#[derive(Clone, Copy, Debug)]
struct Timed {
    deadline: Deadline,
    stop_at: Instant,
    seconds: NonZeroU64,
}

const FAR: Duration = Duration::from_secs(60 * 60 * 24 * 365 * 30);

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

fn window_of(settings: &Resolved, engine: &OpenAi) -> Window {
    Window::settle(settings.context, engine.loaded_window())
}

pub(crate) fn context_of(settings: &Resolved, engine: &OpenAi) -> Context {
    Context::of(window_of(settings, engine).tokens(), settings.compact_at)
}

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
    let folder = config::folder_of(args.work.as_deref(), here);
    let flags = config::Flags {
        folder: folder.as_deref(),
        ..args.flags()
    };
    let settings =
        config::settings(os, args.config.as_deref(), &flags, env).map_err(Failure::ConfigFile)?;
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
    let mut basis = Basis::of_owing(settings, &flags, env)?;
    let state =
        state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
    let protected = chat::protected_of(
        &work,
        basis.settings.config_path.as_deref(),
        &state,
        here,
        &basis.settings.frozen,
    )?;
    let runtime = crate::app::build_runtime()?;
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
    let last = start.left_on(&DirStore::new(&journal, holder), &runtime);
    basis.goes_on_from(&last);
    if let Some(unplaced) = basis.continue_on_last(
        last.engine.as_ref(),
        args.config.as_deref(),
        &flags,
        os,
        env,
    ) {
        return Err(Failure::SessionEngine(unplaced));
    }
    basis.pay()?;
    let skills = discover_skills(&basis.settings, args, Path::new(&root), os, env);
    let start = start.with_skills(&skills);
    let (tools, mcp, sandbox, shell_names) = chat::tools_of(
        permit_for(args.mode),
        args.tooling.mcp(),
        args.tooling.no_tools(),
        &basis.settings,
        env,
        Path::new(&root),
        protected,
    )?;
    let memory = notebook_of(basis.settings.memory, &state, &root, today);
    let tools = tools
        .homed(chat::home_for(os, env))
        .remembering(memory.clone())
        .telling(mail.outbox())
        .with_skills(Some(Arc::clone(&skills)))
        .with_frozen_mode(args.frozen_mode);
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
        last: last.engine,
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

const fn permit_for(mode: ApprovalMode) -> AllPermit {
    match mode {
        ApprovalMode::All => AllPermit::Granted,
        ApprovalMode::Ask | ApprovalMode::Edits | ApprovalMode::Plan => AllPermit::Withheld,
    }
}

fn bounds_of(limits: &Limits, settings: &config::Resolved) -> Bounds {
    Bounds {
        max_turns: limits.turns,
        timeout: settings.timeout.as_ref().map(|given| given.value),
        repeats: limits.repeats,
        slips: limits.slips,
    }
}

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

fn load_optional_output_schema(
    path: Option<&Path>,
    here: Here<'_>,
) -> Result<Option<JsonSchema>, Failure> {
    path.map(|path| load_output_schema(path, here)).transpose()
}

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
    let mut file = std::fs::File::open(&resolved).map_err(|error| Failure::OutputSchemaRead {
        path: resolved.clone(),
        error,
    })?;
    let read = capped::read(&mut file, MAX_SCHEMA_BYTES.get()).map_err(|error| {
        Failure::OutputSchemaRead {
            path: resolved.clone(),
            error,
        }
    })?;
    let Some(bytes) = read else {
        return Err(Failure::OutputSchema {
            path: resolved,
            error: SchemaError::TooLarge {
                bytes: Bytes::new(MAX_SCHEMA_BYTES.get().saturating_add(1)),
                limit: MAX_SCHEMA_BYTES,
            },
        });
    };
    let text = String::from_utf8(bytes).map_err(|_| Failure::OutputSchemaRead {
        path: resolved.clone(),
        error: io::Error::new(io::ErrorKind::InvalidData, "file is not valid UTF-8"),
    })?;
    JsonSchema::parse(&text).map_err(|error| Failure::OutputSchema {
        path: resolved,
        error,
    })
}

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

fn discover_skills(
    settings: &Resolved,
    args: &Agent,
    work_root: &Path,
    os: crate::state_dir::Os,
    env: Env<'_>,
) -> Arc<tongs_core::skills::SkillCatalog> {
    Arc::new(crate::skills::discover(
        settings.skills,
        &settings.skills_off,
        args.tooling.no_tools(),
        work_root,
        args.project,
        os,
        env,
    ))
}

struct Afloat<'a> {
    agent: &'a Agent,
    basis: &'a Basis,
    journal: PathBuf,
    holder: Holder,
    start: Start,
    last: Option<EngineEntry>,
    prompt: String,
    sandbox: Sandboxing,
    sandbox_row: Option<String>,
    project_hooks_row: Option<String>,
    hooks: Arc<dyn Hooks>,
    shell_row: Option<String>,
    place: Where,
    mail: Mail,
    skills: Arc<SkillCatalog>,
    bounds: Bounds,
    limits: Limits,
    stdout: Stdout,
    output_schema: Option<JsonSchema>,
}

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
    let output = afloat.agent.output;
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
                best_effort_line(err, loading::once(&server, limit.wait));
            }
        }))
        .await;
    let engine = match connected {
        Ok(connected) => connected.map_err(|error| {
            limit.ended(error, |error| {
                Failure::connect(error, &afloat.basis.settings)
            })
        })?,
        Err(exit) => return afloat.not_started(exit, out),
    };
    let servers = match mcp.start_quietly(&mut signals).await? {
        Started::Ready(servers) => servers,
        Started::Ended(exit) => return afloat.not_started(exit, out),
    };
    let ran = Box::pin(afloat.go(tools, engine, &servers, &mut signals, out, err)).await;
    let quiet = output == Output::Quiet;
    let shutdown = servers
        .shutdown_until(&mut signals, |waiting| {
            let names: Vec<&str> = waiting.iter().map(|name| name.as_str()).collect();
            if !quiet {
                best_effort_line(err, crate::mcp::ending_line(&names, ROW_WIDTH));
            }
        })
        .await;
    match (ran?, shutdown) {
        (_, Shutdown::Cut(signal)) => Ok(signal),
        (exit, Shutdown::Finished) => Ok(exit),
    }
}

enum Driven {
    Ended(Result<RunEnd, RunError>),
    Forced(Exit),
}

struct Held {
    reasoning: bool,
    text: String,
}

impl Held {
    fn line(self) -> String {
        let text = Arc::<str>::from(self.text);
        eventlog::line(&if self.reasoning {
            Event::ThoughtDelta { text }
        } else {
            Event::TextDelta { text }
        })
    }
}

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
    deltas: JsonDeltas,
    held: Option<Held>,
    asked: String,
    served: ServedAs,
    mapper: Mapper,
    open: Vec<OpenTool>,
    stdout: Stdout,
}

impl<'a> Sink<'a> {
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
    fn stdout_line(&mut self, line: &str) -> Result<(), PlayError> {
        if let Some(held) = self.held.take() {
            self.write_line(&held.line())?;
        }
        self.write_line(line)
    }

    fn write_line(&mut self, line: &str) -> Result<(), PlayError> {
        writeln!(self.out, "{}", self.stdout.json_line(line))
            .and_then(|()| self.out.flush())
            .map_err(PlayError::Output)
    }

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

    fn stderr_line(&mut self, line: &str) -> Result<(), PlayError> {
        match self.output {
            Output::Quiet => Ok(()),
            Output::Human | Output::Json => self.stderr_always(line),
        }
    }

    fn stderr_always(&mut self, line: &str) -> Result<(), PlayError> {
        writeln!(self.err, "{line}")
            .and_then(|()| self.err.flush())
            .map_err(PlayError::Output)
    }

    fn event(&mut self, event: &Event, refusal: Option<Refusal>) -> Result<(), PlayError> {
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

    fn mail_row(&mut self, event: &Event) -> Result<(), PlayError> {
        if let Event::Received { from, text, .. } = event {
            return self.stderr_line(&mail::row(&format!("message from {from}: "), text));
        }
        if let Event::InboxRefused { refusal, .. } = event {
            return self.stderr_line(&mail::row("", refusal.text()));
        }
        if let Event::CompactionStopped { refusal } = event {
            return self.stderr_line(&printed::inert(refusal.text()));
        }
        if let Event::ImagesLetGo { count, carried } = event {
            return self.stderr_line(&let_go_text(*count, *carried));
        }
        if let Event::ContextOverflow { overflow } = event {
            return self.stderr_line(&printed::inert(&overflow.text()));
        }
        if let Event::ContextCounted { counted } = event
            && let Some(text) = counted_text(counted)
        {
            return self.stderr_line(&printed::inert(&text));
        }
        if let Event::TurnEnded {
            verdict,
            cache_break: Some(cache_break),
            ..
        } = event
        {
            return self.stderr_line(&printed::inert(&cache_break.line(verdict)));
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

    fn rows(&mut self, event: &Event, refusal: Option<Refusal>) -> Result<(), PlayError> {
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
            } else if let UiEvent::Note {
                id,
                reason,
                next_step,
            } = &ui
            {
                // WHY: the machine's line leads with the name (`empty_answer: …`); the chat draws it last.
                let said = id
                    .as_ref()
                    .map_or_else(|| reason.clone(), |id| format!("{id}: {reason}"));
                self.stderr_line(&format!("{said} — {next_step}"))?;
            } else if let UiEvent::ToolFinished {
                id,
                outcome,
                took_ms,
                images,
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

struct Driver<'a> {
    events: EventStream,
    tally: Tally,
    sink: Sink<'a>,
    signals: &'a mut Signals,
    cancel: CancellationToken,
    deadline: Option<Timed>,
    cause: Option<Cause>,
}

fn bound(
    session: &Session,
    context: Context,
    timed: Option<Timed>,
    nudge: Nudge,
) -> Result<(), RunError> {
    context.bound(session)?;
    session.set_todo_nudge(nudge)?;
    session.nudge_jobs()?;
    session.set_deadline(timed.map(|timed| timed.deadline))
}

impl Driver<'_> {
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
        while let Some(event) = self.events.try_next() {
            self.see(&event)?;
        }
        joined
            .ok_or(PlayError::RunVanished { at: place })?
            .map(Driven::Ended)
            .map_err(PlayError::Task)
    }

    fn see(&mut self, event: &Event) -> Result<(), PlayError> {
        if let Event::Lagged { dropped } = event {
            return Err(PlayError::Lagged { dropped: *dropped });
        }
        let refusal = self.tally.see(event);
        self.sink.event(event, refusal)
    }
}

impl Afloat<'_> {
    fn not_started(&self, exit: Exit, out: &mut dyn Write) -> Result<Exit, Failure> {
        let tally = Tally::default();
        let report = Report {
            session: None,
            ended: Ended::NotStarted,
            cause: Some(Cause::Signal(exit)),
            exit,
            bounds: self.bounds,
            compaction: Compaction::NotDue,
            error: None,
            sandbox: &self.sandbox,
            tally: &tally,
            show: self.basis.settings.show,
            validated_json: None,
            jobs: JobsLeft::default(),
            released: None,
        };
        match self.agent.output {
            Output::Json => writeln!(out, "{}", report.result_json()).map_err(Failure::Output)?,
            Output::Human | Output::Quiet => {}
        }
        Ok(exit)
    }

    // WHY: only a start that an unsettled answer would end waits for a busy server, so only there the limit counts it.
    fn timed_from_the_question(&self) -> Option<Timed> {
        let settings = &self.basis.settings;
        if !effort::Ask::of(settings).ends_if_unsettled() {
            return None;
        }
        deadline_of(settings)
    }

    async fn effort_by(
        &self,
        timed: Option<Timed>,
        asker: &OpenAi,
        harness: &Harness,
        engine: &EngineId,
        err: &mut dyn Write,
    ) -> Result<(Settled, Option<String>), Failure> {
        let human = self.agent.output == Output::Human;
        let mut told = |again: AskAgain| {
            if human {
                best_effort_line(err, effort::asked_again_words(&again));
            }
        };
        let limit = timed.as_ref().map_or(EFFORT_ASK_LIMIT, |timed| {
            EFFORT_ASK_LIMIT.min(timed.deadline.left(SystemClock.now()))
        });
        let fresh = self.start.is_new();
        let learning = self
            .basis
            .effort_learned(asker, harness, engine, fresh, limit, &mut told);
        let Some(timed) = timed else {
            return learning.await;
        };
        select! {
            biased;
            () = sleep_until(timed.stop_at) => Err(Failure::AskingTimedOut { seconds: timed.seconds }),
            learned = learning => learned,
        }
    }

    fn harness(
        &self,
        tools: Tools,
        engine: OpenAi,
        servers: &Servers,
    ) -> Result<(Harness, Vec<String>, EngineId), Failure> {
        let agent = self.agent;
        let engine_id = engine.id().clone();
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

    fn unlisted_row(&self, engine: &OpenAi) -> Option<String> {
        engine.unlisted().map(|why| {
            unlisted_row(
                &engine.id().served_model,
                why,
                window_of(&self.basis.settings, engine),
                Sight::decide(self.basis.settings.vision, engine.declared_vision()),
            )
        })
    }

    fn opening_notes(
        &self,
        warning: Option<String>,
        unlisted: Option<String>,
        servers: &Servers,
        names: &[String],
    ) -> Vec<String> {
        let mut notes: Vec<String> = warning.into_iter().collect();
        notes.extend(unlisted);
        notes.extend(reach::row(
            self.basis.config.endpoint(),
            self.basis.settings.show,
        ));
        notes.extend(self.basis.settings.folder_rows());
        notes.extend(crate::skills::skipped_rows(&self.skills));
        notes.extend(servers.start_rows());
        if !self.agent.tooling.no_tools() {
            notes.extend(servers.rule_rows(&self.basis.settings.rules, names));
        }
        notes
    }

    fn language_row(&self) -> Option<String> {
        match &self.start {
            Start::New(parts, _) => parts.language_ignored(),
            Start::Reopen(_) => self.agent.language.as_ref().map(system::reopened_row),
        }
    }

    async fn go(
        self,
        tools: Tools,
        engine: OpenAi,
        servers: &Servers,
        signals: &mut Signals,
        out: &mut dyn Write,
        err: &mut dyn Write,
    ) -> Result<Exit, Failure> {
        let unlisted = self.unlisted_row(&engine);
        let warning = window_of(&self.basis.settings, &engine).warning();
        let context = context_of(&self.basis.settings, &engine);
        let asker = effort::handle(&engine);
        let (harness, names, engine_id) = self.harness(tools, engine, servers)?;
        if let Some(unplaced) = self
            .basis
            .engine_left_for_another(self.last.as_ref(), &engine_id)
        {
            return Err(Failure::SessionEngine(unplaced));
        }
        let mut notes = self.opening_notes(warning, unlisted, servers, &names);
        notes.extend(self.language_row());
        let placed = Placed::started(self.basis, engine_id.clone());
        let timed = self.timed_from_the_question();
        let learning = self.effort_by(timed, &asker, &harness, &engine_id, err);
        let (effort, not_kept) = match signals.or_exit(learning).await {
            Ok(learned) => learned?,
            Err(exit) => return self.not_started(exit, out),
        };
        notes.extend(not_kept);
        let asks = Asks {
            reasoning: self.basis.settings.reasoning,
            effort: effort.clone(),
        };
        let ready = Ready {
            harness,
            names,
            asks,
            effort,
            notes,
            placed,
            timed,
            context,
            engine_id,
        };
        let mut left = Left::default();
        let ran = self
            .drive(ready, servers, signals, (out, err), &mut left)
            .await;
        // WHY: a run that fails once its session exists still frees the server's cache, as one that ends does.
        if let Some(session) = left.session.filter(|_| ran.is_err() && !left.asked) {
            release::of_run(&session, signals).await;
        }
        ran
    }

    async fn drive(
        self,
        ready: Ready,
        servers: &Servers,
        signals: &mut Signals,
        (out, err): (&mut dyn Write, &mut dyn Write),
        left: &mut Left,
    ) -> Result<Exit, Failure> {
        let agent = self.agent;
        let Ready {
            harness,
            names,
            asks,
            effort,
            mut notes,
            placed,
            timed,
            context,
            engine_id,
        } = ready;
        let session = open_session(
            &harness, &engine_id, names, asks, self.start, servers, &mut notes,
        )
        .await?;
        left.session = Some(session.clone());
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
            deadline: timed.or_else(|| deadline_of(&self.basis.settings)),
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
            async move {
                placed.keep(&session).await?;
                bound(&session, context, timed, nudge)?;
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
        let (jobs, hurried) =
            finish_session_hooks(&session, &mut driver, ended, failed.is_some()).await?;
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
            jobs,
            released: {
                left.asked = true;
                if hurried {
                    None
                } else {
                    release::of_run(&session, driver.signals).await
                }
            },
        };
        finish(&mut driver.sink, &report, line.as_deref()).map_err(play)?;
        Ok(exit)
    }
}

struct Ready {
    harness: Harness,
    names: Vec<String>,
    asks: Asks,
    effort: Settled,
    notes: Vec<String>,
    placed: Placed,
    timed: Option<Timed>,
    context: Context,
    engine_id: EngineId,
}

#[derive(Default)]
struct Left {
    session: Option<Session>,
    asked: bool,
}

fn schema_prompt(prompt: String, schema: Option<&JsonSchema>) -> String {
    match schema {
        Some(schema) => format!(
            "{prompt}\n\nWhen you finish, format your final answer as JSON matching this JSON Schema:\n{}",
            schema.text()
        ),
        None => prompt,
    }
}

fn is_clean_turn(
    failed: Option<&Failure>,
    cause: Option<Cause>,
    ended: Ended,
    whole: &Result<(), Incomplete>,
) -> bool {
    failed.is_none() && cause.is_none() && ended == Ended::Stopped(Stop::EndTurn) && whole.is_ok()
}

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
        Driven::Ended(Ok(end)) => {
            if end.lost.is_some() {
                driver.sink.stderr_always(PROMPT_UNHEARD)?;
            }
            (Ended::Stopped(end.stop), Incomplete::of_end(&end), None)
        }
    })
}

async fn validate_or_repair(
    driver: &mut Driver<'_>,
    session: &Session,
    schema: &JsonSchema,
    ended: &mut Ended,
    whole: &mut Result<(), Incomplete>,
    failed: &mut Option<Failure>,
) -> Result<Option<String>, PlayError> {
    let first_err = match schema.validate_text(driver.tally.last_text()) {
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
    match schema.validate_text(driver.tally.last_text()) {
        Ok(value) => Ok(Some(value.to_string())),
        Err(second_err) => {
            *whole = Err(Incomplete::SchemaMismatch(second_err.summary()));
            Ok(None)
        }
    }
}

const PROMPT_UNHEARD: &str = "the run was stopped before the prompt was in the session: a run that goes on with it does not read that prompt";

const HOOKS_HURRIED: &str = "a signal came after the run had ended: any session_end or notify hook still to finish was cut short, and the result stands";

async fn finish_session_hooks(
    session: &Session,
    driver: &mut Driver<'_>,
    ended: Ended,
    had_failure: bool,
) -> Result<(JobsLeft, bool), Failure> {
    let (end_reason, notify_reason) =
        if driver.cause.is_some() || ended == Ended::Stopped(Stop::Cancelled) {
            (SessionEndReason::Cancelled, "cancelled")
        } else if had_failure {
            (SessionEndReason::Error, "failed")
        } else {
            (SessionEndReason::Done, "done")
        };
    // WHY: session_end hooks are observe-only; a busy/closed session cannot run them, and any hook failure
    // is already emitted on the session's event stream below. Its jobs are stopped either way.
    let cancel = CancellationToken::new();
    let hooks = async {
        let (jobs, hooked) = session.end_session(end_reason, cancel.clone()).await;
        drop(hooked);
        session
            .notify(
                tongs_core::hooks::NotifyKind::RunEnded,
                session.id().to_string(),
                &format!("headless run ended: {notify_reason}"),
                cancel.clone(),
            )
            .await;
        jobs
    };
    tokio::pin!(hooks);
    let jobs = loop {
        select! {
            biased;
            _exit = driver.signals.next() => cancel.cancel(),
            jobs = &mut hooks => break jobs,
        }
    };
    while let Some(event) = driver.events.try_next() {
        driver
            .see(&event)
            .map_err(|error| Failure::Play(Box::new(error)))?;
    }
    if cancel.is_cancelled() {
        driver
            .sink
            .stderr_line(HOOKS_HURRIED)
            .map_err(|error| Failure::Play(Box::new(error)))?;
    }
    Ok((jobs, cancel.is_cancelled()))
}

#[derive(Clone)]
struct Asks {
    reasoning: ReasoningRule,
    effort: Settled,
}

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
            effort::apply(&session, &asks.effort)?;
            Ok(session)
        }
    }
}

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

struct Verdict {
    exit: Exit,
    line: Option<String>,
}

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

fn finish(
    sink: &mut Sink<'_>,
    report: &Report<'_>,
    refusal: Option<&str>,
) -> Result<(), PlayError> {
    if let Some(line) = refusal {
        best_effort_line(sink.err, format_args!("tongs: {line}"));
    }
    if sink.output != Output::Json
        && let Some(line) = report.partial_line()
    {
        best_effort_line(sink.err, format_args!("tongs: {line}"));
    }
    match sink.output {
        Output::Json => sink.stdout_line(&report.result_json())?,
        Output::Human | Output::Quiet => {
            let text = report.text();
            if !text.is_empty() {
                let end = if text.ends_with('\n') { "" } else { "\n" };
                write!(sink.out, "{}{end}", sink.stdout.text(&text))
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
