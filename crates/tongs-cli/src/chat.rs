mod approver;
mod change;
mod composing;
mod context;
mod controller;
pub(crate) mod editor;
mod engines;
mod facts;
mod keys;
pub(crate) mod letters;
mod listing;
mod map;
mod memory;
mod notes;
mod program_resume;
mod restore;
mod resume;
mod runtime;
mod sandbox;
mod term;
#[cfg(test)]
mod tests;
mod todo;
mod tree;
mod workspace;

use std::fmt;
use std::io::{self, BufRead, IsTerminal as _, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::JoinError;
use tongs_core::clock::SystemClock;
use tongs_core::engine::openai::{OpenAi, Wait};
use tongs_core::engine::{Engine, EngineId};
use tongs_core::facts::EngineFacts;
use tongs_core::hooks::Hooks;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::journal::JournalError;
use tongs_core::memory::Notebook;
use tongs_core::outbox::Outbox;
use tongs_core::probe::EFFORT_ASK_LIMIT;
use tongs_core::run::{
    Harness, HarnessConfig, Limits, STREAM_IDLE, Session, SessionError, SessionSpec, TokioTimer,
    Toolset,
};
use tongs_core::sight::Sight;
use tongs_core::skills::SkillCatalog;
use tongs_core::store::{DirStore, Holder};
use tongs_core::tools::{
    AllPermit, Approver, CheckTable, ForgetTool, FrozenMode, HeldEnv, LocalExecutor, ModeSeat,
    PersonEnv, Protected, RememberTool, Rules, SchemaSubset, ShellConfig, ShellEnv, SkillTool,
    StopChecks, TellTool, TodoTool, Toolbox,
};
use tongs_core::wire::{ReasoningRule, WireProfile};
use tongs_core::workfolder::{Access, OutsideReads, WorkFolder};
use tongs_tui::{
    CommandWrites, Held, Motion, Notify, SandboxShown, Scheme, StartFacts, Theme, parse_theme,
};

pub(crate) use context::{Context, Window, unlisted_row};
pub(crate) use controller::{Finish, Unworked};
pub(crate) use engines::{Placed, Unplaced};
pub(crate) use keys::KEYS;
pub(crate) use map::{Mapper, Now, Running, retry_why, under_home};
pub(crate) use term::is_terminal;

use self::context::info_rows;
pub(crate) use self::engines::Basis;
use self::engines::{Engaged, LastRun};
use self::program_resume::ProgramResume;
use self::resume::{Placement, Resume};
use crate::adddir::AddDir;
use crate::app::current::Current;
use crate::app::project::Project;
use crate::app::{Env, Here, Process, SESSIONS};
use crate::args::{ChatArgs, McpUse, Opening, Placing};
use crate::config::{self, KeyboardProbe, McpServer, Resolved, Setting, TodoListing};
use crate::effort::Settled;
use crate::exit::Exit;
use crate::failure::{Asker, Failure};
use crate::loading;
use crate::mail::Mail;
use crate::mcp::{self, Off, Servers, Shutdown, Started};
use crate::memory::notebook_of;
use crate::printed::{Shell, best_effort_line};
use crate::reach;
use crate::sessions::{self, Admitted};
use crate::signals::Signals;
use crate::situation::{Also, Today};
use crate::state_dir::{self, Os};
use crate::system::{Base, Choice, Listing, Parts};

#[cfg(not(windows))]
const SHELL_VARS: [&str; 7] = ["PATH", "HOME", "LANG", "LC_ALL", "TERM", "TMPDIR", "USER"];

#[cfg(windows)]
const SHELL_VARS: [&str; 7] = [
    "PATH",
    "PATHEXT",
    "SYSTEMROOT",
    "COMSPEC",
    "TEMP",
    "TMP",
    "USERPROFILE",
];

// WHY: without it a toolchain finds no packages (`GOPATH=/go`: `go build` looked in `~/go`). Not here: one that may hold
// a credential (`GOPROXY`), or makes a program load code from the work folder unasked (`PYTHONPATH`, `NODE_PATH`).
pub(crate) const TOOLCHAIN_VARS: [&str; 10] = [
    "GOPATH",
    "GOROOT",
    "GOMODCACHE",
    "GOCACHE",
    "CARGO_HOME",
    "RUSTUP_HOME",
    "JAVA_HOME",
    "ANDROID_HOME",
    "PNPM_HOME",
    "DENO_DIR",
];

const ASKS: usize = 4;

pub(crate) fn end_runtime(runtime: tokio::runtime::Runtime, grace: Duration) {
    runtime.shutdown_timeout(grace);
}

// PIN(2026-12-11): design value, not measured. The history write has had its own wait ([`runtime::HISTORY_FLUSH`]) by
// the time this runs, and the walk stops at its next name when its future is dropped, so this is only for a call that
// never returns.
pub(crate) const BLOCKING_GRACE: Duration = Duration::from_secs(1);

const EDITOR_DIR: &str = "tmp";

#[derive(Debug)]
pub(crate) enum ChatError {
    Terminal(io::Error),
    Input(io::Error),
    Signals(io::Error),
    Task(JoinError),
}

impl ChatError {
    pub(crate) fn is_given_back(&self) -> bool {
        match self {
            Self::Terminal(error) => term::is_given_back(error),
            Self::Input(_) | Self::Signals(_) | Self::Task(_) => false,
        }
    }

    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Terminal(_) | Self::Input(_) => Exit::Output,
            Self::Signals(_) | Self::Task(_) => Exit::Internal,
        }
    }
}

impl fmt::Display for ChatError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Terminal(error) => write!(
                f,
                "terminal_failed: the terminal could not be drawn on: {error} — run `reset` if it looks wrong, then start the chat again with --session ID"
            ),
            Self::Input(error) => write!(
                f,
                "input_failed: the terminal could not be read: {error} — start the chat again with --session ID"
            ),
            Self::Signals(error) => write!(
                f,
                "signals_failed: the command could not listen for ctrl+c and hang-ups: {error} — report this as a tongs defect"
            ),
            Self::Task(error) => write!(
                f,
                "run_task_failed: a run's task failed: {error} — report this as a tongs defect; the journal holds what was written"
            ),
        }
    }
}

impl std::error::Error for ChatError {}

pub(crate) fn theme(given: Option<&Setting>) -> Result<(Theme, Scheme), Failure> {
    match given {
        None => Ok((Theme::Dark, Scheme::Forge)),
        Some(setting) => parse_theme(setting.value.as_str()).ok_or_else(|| Failure::Theme {
            given: setting.value.clone(),
            origin: setting.origin.clone(),
        }),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ShellNames {
    pub(crate) passed: Vec<String>,
    pub(crate) skipped: Vec<String>,
}

impl ShellNames {
    pub(crate) fn row(&self) -> Option<String> {
        if self.skipped.is_empty() {
            return None;
        }
        let (verb, it) = if self.skipped.len() == 1 {
            ("is", "it")
        } else {
            ("are", "them")
        };
        Some(format!(
            "shell_env_not_set: {} {verb} not set (or not text) in tongs's environment, so the shell does not get {it} — export {it} before starting tongs, or drop {it} from --shell-env and the config file's `shell_env`",
            self.skipped.join(", ")
        ))
    }
}

pub(crate) fn shell_env(env: Env<'_>, asked: &[String]) -> (ShellEnv, ShellNames) {
    let text = |name: &str| env(name).and_then(|value| value.into_string().ok());
    let mut vars: Vec<(String, String)> = SHELL_VARS
        .iter()
        .filter_map(|name| text(name).map(|value| ((*name).to_owned(), value)))
        .collect();
    let mut names = ShellNames::default();
    for name in asked {
        if SHELL_VARS.contains(&name.as_str()) || names.passed.contains(name) {
            continue;
        }
        match text(name) {
            Some(value) => {
                vars.push((name.clone(), value));
                names.passed.push(name.clone());
            }
            None => names.skipped.push(name.clone()),
        }
    }
    for name in TOOLCHAIN_VARS {
        if !names.passed.iter().any(|passed| passed == name)
            && let Some(value) = text(name)
        {
            vars.push((name.to_owned(), value));
        }
    }
    (ShellEnv::new(vars), names)
}

pub(crate) fn home_for(os: Os, env: Env<'_>) -> Option<String> {
    let read = |name: &str| {
        env(name)
            .and_then(|home| home.into_string().ok())
            .filter(|home| !home.is_empty())
    };
    match os {
        Os::Unix | Os::Macos => read("HOME"),
        Os::Windows => read("HOME").or_else(|| read("USERPROFILE")),
    }
}

#[derive(Debug)]
pub(crate) enum Chosen {
    Named(WorkFolder),
    Current(WorkFolder),
}

impl Chosen {
    pub(crate) const fn folder(&self) -> &WorkFolder {
        match self {
            Self::Named(work) | Self::Current(work) => work,
        }
    }

    fn named(&self) -> Option<String> {
        match self {
            Self::Named(work) => work.roots().into_iter().next(),
            Self::Current(_) => None,
        }
    }
}

pub(crate) fn work_folder(
    given: Option<&Path>,
    here: Here<'_>,
    adds: &[AddDir],
) -> Result<Chosen, Failure> {
    let chosen = if let Some(path) = given {
        WorkFolder::new([path])
            .map(Chosen::Named)
            .map_err(|error| Failure::Work {
                error,
                asker: Asker::Chat,
            })?
    } else {
        let current = Current::read(here);
        let (_, work) = current.required(Asker::Chat)?;
        Chosen::Current(work.clone())
    };
    let Some(first) = chosen.folder().roots().into_iter().next() else {
        return Ok(chosen);
    };
    if adds.is_empty() {
        return Ok(chosen);
    }
    let beside = adds
        .iter()
        .map(|dir| (dir.place(Path::new(&first)), dir.access));
    let granted = WorkFolder::granting(
        std::iter::once((PathBuf::from(&first), Access::ReadWrite)).chain(beside),
    )
    .map_err(Failure::AddDir)?;
    Ok(match chosen {
        Chosen::Named(_) => Chosen::Named(granted),
        Chosen::Current(_) => Chosen::Current(granted),
    })
}

pub(crate) fn folders_text(work: &WorkFolder) -> Vec<String> {
    work.added()
        .into_iter()
        .map(|added| match added.access {
            Access::ReadWrite => added.path.to_string(),
            Access::ReadOnly => format!("{}:ro", added.path),
        })
        .collect()
}

pub(crate) enum Start {
    New(Parts, WorkFolder),
    Reopen(Admitted),
}

impl Start {
    pub(crate) const fn is_new(&self) -> bool {
        matches!(self, Self::New(..))
    }

    pub(crate) fn with_skills(self, catalog: &SkillCatalog) -> Self {
        match self {
            Self::New(parts, work) => Self::New(
                parts.with_skills(catalog.system_block(), catalog.listed.len()),
                work,
            ),
            Self::Reopen(admitted) => Self::Reopen(admitted),
        }
    }

    pub(crate) fn project_notice(&self) -> Option<String> {
        match self {
            Self::New(parts, _) => parts.project_notice(),
            Self::Reopen(_) => None,
        }
    }

    pub(crate) fn language_notice(&self) -> Option<String> {
        match self {
            Self::New(parts, _) => parts.language_notice(),
            Self::Reopen(_) => None,
        }
    }
}

pub(crate) fn start(
    opening: &Opening,
    choice: Choice<'_>,
    work: &WorkFolder,
    root: &Path,
    journal: &Path,
    holder: Holder,
    runtime: &tokio::runtime::Runtime,
) -> Result<Start, Failure> {
    match opening {
        Opening::New => {
            let base = Base::read(choice.system).map_err(Failure::SystemFile)?;
            let project = Project::read(choice.project, root).map_err(Failure::ProjectFile)?;
            Ok(Start::New(
                Parts::new(base, project, choice.language.cloned()),
                work.clone(),
            ))
        }
        Opening::Resume { id, placing } => {
            let id = id.parse::<SessionId>().map_err(Failure::SessionId)?;
            match placing {
                Placing::HereAnyway => Ok(Start::Reopen(Admitted::anyway(id, work))),
                Placing::OnlyHere => runtime
                    .block_on(sessions::belongs_here(
                        &DirStore::new(journal, holder),
                        id,
                        work,
                    ))
                    .map(Start::Reopen),
            }
        }
        Opening::Continue => {
            let listed = runtime.block_on(sessions::read(journal, holder))?;
            sessions::latest(&listed, work).map(Start::Reopen)
        }
    }
}

impl Start {
    pub(crate) fn left_on(&self, store: &DirStore, runtime: &tokio::runtime::Runtime) -> LastRun {
        match self {
            Self::New(..) => LastRun::default(),
            Self::Reopen(admitted) => {
                runtime.block_on(engines::last_run(store, admitted.session()))
            }
        }
    }

    const fn placing(&self) -> Placing {
        match self {
            Self::New(..) => Placing::OnlyHere,
            Self::Reopen(admitted) => admitted.how(),
        }
    }

    async fn begin(
        self,
        harness: &Harness,
        servers: &Servers,
        engine: &EngineId,
        tools: Vec<String>,
        reasoning: ReasoningRule,
        effort: Settled,
    ) -> Result<(Session, restore::Replay, Began), Failure> {
        match self {
            Self::New(parts, work) => {
                let session =
                    new_session(harness, engine, tools, reasoning, effort, &parts, work).await?;
                Ok((session, restore::Replay::default(), Began::New))
            }
            Self::Reopen(admitted) => {
                let engine_holds = tree::held_by_engine(None, Some(admitted.session()));
                let (session, replay, held) =
                    runtime::open(harness, servers, admitted, engine_holds)
                        .await
                        .map_err(Failure::Open)?;
                crate::effort::apply(&session, &effort)?;
                Ok((session, replay, Began::Reopened(held)))
            }
        }
    }
}

pub(crate) async fn new_session(
    harness: &Harness,
    engine: &EngineId,
    tools: Vec<String>,
    reasoning: ReasoningRule,
    effort: Settled,
    parts: &Parts,
    work: WorkFolder,
) -> Result<Session, Failure> {
    let system = parts.text(Listing::of(&tools));
    let mut spec = SessionSpec::new()
        .engine(engine.clone())
        .tools(tools)
        .work(work)
        .wire(WireProfile {
            reasoning,
            ..WireProfile::default()
        });
    if let Some(system) = system {
        spec = spec.system(system);
    }
    spec = spec
        .reasoning(effort.reasoning.clone())
        .extra_fields(effort.extra_body.clone());
    if let Some(settings) = effort.settings()? {
        spec = spec.settings(settings);
    }
    harness.new_session(spec).await.map_err(new_session_failure)
}

fn new_session_failure(error: SessionError) -> Failure {
    if matches!(
        error,
        SessionError::Journal(JournalError::HeaderTooLarge { .. })
    ) {
        Failure::SessionTooLarge(error)
    } else {
        Failure::Session(error)
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Began {
    New,
    Reopened(Held),
}

struct Prepared {
    holder: Holder,
    theme: (Theme, Scheme),
    state: PathBuf,
    journal: PathBuf,
    placement: Placement,
    work: WorkFolder,
    root: String,
    runtime: tokio::runtime::Runtime,
    start: Start,
    engaged: Engaged,
    today: Today,
    skills: Arc<SkillCatalog>,
    program_resume: Option<ProgramResume>,
}

impl Prepared {
    fn of(
        args: &ChatArgs,
        env: Env<'_>,
        here: Here<'_>,
        process: &Process,
    ) -> Result<Self, Failure> {
        let Process {
            os, holder, today, ..
        } = *process;
        let folder = config::folder_of(args.work.as_deref(), here);
        let flags = config::Flags {
            folder: folder.as_deref(),
            ..args.flags()
        };
        let settings = config::settings(os, args.config.as_deref(), &flags, env)
            .map_err(Failure::ConfigFile)?;
        let theme = theme(settings.theme.as_ref())?;
        let mut basis = Basis::of_owing(settings, &flags, env)?;
        let state =
            state_dir::resolve(os, args.state_dir.as_deref(), env).map_err(Failure::StateDir)?;
        let chosen = work_folder(args.work.as_deref(), here, &basis.settings.add_dirs)?;
        let placement = Placement::new(
            chosen.named(),
            args.config.as_deref(),
            args.state_dir.as_deref(),
        );
        let work = chosen.folder().clone();
        let root = work.roots().into_iter().next().unwrap_or_default();
        let runtime = crate::app::build_runtime()?;
        let journal = state.join(SESSIONS);
        let start = start(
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
        let mut engaged = Engaged::of(basis, last.engine, args, os, env);
        engaged.basis.pay()?;
        let skills = Arc::new(crate::skills::discover(
            engaged.basis.settings.skills,
            &engaged.basis.settings.skills_off,
            args.no_tools,
            Path::new(&root),
            args.project,
            os,
            env,
        ));
        let start = start.with_skills(&skills);
        let program_resume = ProgramResume::of(
            args,
            &engaged.basis.settings,
            &placement,
            start.placing(),
            &process.invoked,
            env,
            here,
        );
        Ok(Self {
            holder,
            theme,
            state,
            journal,
            placement,
            work,
            root,
            runtime,
            start,
            engaged,
            today,
            skills,
            program_resume,
        })
    }
}

pub(crate) fn chat(
    args: &ChatArgs,
    env: Env<'_>,
    here: Here<'_>,
    process: &Process,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<Exit, Failure> {
    let Prepared {
        holder,
        theme,
        state,
        journal,
        placement,
        work,
        root,
        runtime,
        start,
        engaged,
        today,
        skills,
        program_resume,
    } = Prepared::of(args, env, here, process)?;
    let mail = Mail::of(
        args.inbox.as_deref(),
        args.outbox.as_deref(),
        here,
        Asker::Chat,
    )?;
    let settings = &engaged.basis.settings;
    let placed = start.placing();
    let home = home_for(process.os, env);
    let folder = map::under_home(&root, home.as_deref());
    let (theme, scheme) = theme;
    let look = look_of(
        env,
        theme,
        scheme,
        settings.reduced_motion,
        settings.notify,
        settings.keyboard_probe,
    )?;
    #[cfg(debug_assertions)]
    let seam = term::Seam::new(env(term::SEAM_VAR));
    let editing = editing_of(env, &state, holder, &process.person);
    let protected = protected_of(
        &work,
        settings.config_path.as_deref(),
        &state,
        here,
        &settings.frozen,
    )?;
    let (tools, mcp, sandbox, shell_names) = tools_of(
        args.all,
        args.mcp,
        args.no_tools,
        settings,
        env,
        Path::new(&root),
        protected,
    )?;
    let memory = notebook_of(settings.memory, &state, &root, today);
    let tools = tools
        .homed(home.clone())
        .remembering(memory.clone())
        .telling(mail.outbox())
        .with_skills(Some(Arc::clone(&skills)))
        .holding(&process.person)
        .with_frozen_mode(args.frozen_mode);
    let hook_manager = init_chat_hooks(args, settings, (env, &process.person), &root, err)?;
    let hooks = hook_manager.hooks();
    let post = hook_manager.letters().map(letters::Letters::post);
    let hook_start_rows = hook_manager.start_rows();
    let project_hooks_row = hook_manager.invalid_note();
    let started_cols = look.cols;
    let afloat = Afloat {
        sandbox_row: sandbox.row(),
        folder_rows: settings.folder_rows(),
        project_hooks_row,
        hook_start_rows,
        hook_manager,
        hooks,
        shell_names,
        sandbox_shown: sandbox.shown(),
        writes: sandbox.writes(args.no_tools, &work),
        args,
        engaged: &engaged,
        journal,
        holder,
        tools,
        folder,
        home,
        look,
        editing,
        #[cfg(debug_assertions)]
        seam,
        work,
        root,
        start,
        today,
        memory,
        mail,
        skills,
        program_resume,
    };
    let sailed = runtime.block_on(sail(&mcp, afloat, out));
    end_runtime(runtime, BLOCKING_GRACE);
    let chatted = match sailed? {
        Ran::Chatted(chatted) => chatted,
        Ran::Signalled(exit) => return Ok(exit),
    };
    let Sitting {
        first,
        id,
        moved,
        exit,
        history,
    } = chatted.sitting;
    last_lines(err, &history, post.as_ref());
    let resume = Resume::after(id, first, placed, moved.as_deref(), &placement, Shell::HOST);
    let cols = term::size().map_or(started_cols, |(cols, _)| cols);
    let left = chatted.said.and_then(|()| {
        resume
            .rows(cols)
            .iter()
            .try_for_each(|row| writeln!(out, "{row}"))
    });
    settled(exit, chatted.shutdown, left)
}

fn last_lines(err: &mut dyn Write, history: &runtime::Flushed, post: Option<&letters::Post>) {
    if let Some(line) = history.line(runtime::HISTORY_FLUSH) {
        best_effort_line(err, line);
    }
    if post.is_some_and(letters::Post::is_unread) {
        best_effort_line(err, letters::UNREAD);
    }
}

fn init_chat_hooks(
    args: &ChatArgs,
    settings: &Resolved,
    (env, person): (Env<'_>, &HeldEnv),
    root: &str,
    err: &mut dyn Write,
) -> Result<crate::hooks::project::HookManager, Failure> {
    let (hook_shell_env, _) = shell_env(env, &settings.shell_env);
    let stdin = io::stdin();
    let mut stdin_lock = stdin.lock();
    let interactive = stdin_lock.is_terminal().then_some((
        &mut stdin_lock as &mut dyn BufRead,
        &mut *err as &mut dyn Write,
    ));
    crate::hooks::project::HookManager::init_chat(
        settings,
        hook_shell_env,
        PathBuf::from(root),
        root.to_owned(),
        args.trust_project_hooks.as_deref(),
        interactive,
    )
    .map(|manager| manager.with_letters(letters::Letters::of(env, person)))
    .map_err(Failure::Hooks)
}

pub(crate) fn protected_of(
    work: &WorkFolder,
    config: Option<&Path>,
    state: &Path,
    here: Here<'_>,
    frozen: &[String],
) -> Result<Protected, Failure> {
    let absolute = |path: &Path| -> Result<PathBuf, Failure> {
        if path.is_absolute() {
            return Ok(path.to_path_buf());
        }
        let current = here().map_err(|error| Failure::CurrentDir {
            error,
            asker: Asker::Chat,
        })?;
        Ok(current.join(path))
    };
    let config = config.map(absolute).transpose()?;
    let state = absolute(state)?;
    let protected =
        Protected::new(work, config.as_deref(), Some(&state)).map_err(Failure::Protect)?;
    protected
        .with_frozen_globs(frozen)
        .map_err(Failure::FrozenGlob)
}

struct Afloat<'a> {
    args: &'a ChatArgs,
    engaged: &'a Engaged,
    journal: PathBuf,
    holder: Holder,
    tools: Tools,
    sandbox_row: Option<String>,
    folder_rows: Vec<String>,
    project_hooks_row: Option<String>,
    hook_start_rows: Vec<String>,
    hook_manager: crate::hooks::project::HookManager,
    hooks: Arc<dyn Hooks>,
    shell_names: ShellNames,
    sandbox_shown: SandboxShown,
    writes: CommandWrites,
    folder: String,
    home: Option<String>,
    look: runtime::Look,
    editing: editor::Editing,
    #[cfg(debug_assertions)]
    seam: term::Seam,
    work: WorkFolder,
    root: String,
    start: Start,
    today: Today,
    memory: Option<Arc<Notebook>>,
    mail: Mail,
    skills: Arc<SkillCatalog>,
    program_resume: Option<ProgramResume>,
}

struct OpenSession<'a> {
    start: Start,
    mail: &'a Mail,
    harness: &'a Harness,
    servers: &'a Arc<Servers>,
    engine_id: &'a EngineId,
    names: Vec<String>,
    reasoning: ReasoningRule,
    effort: Settled,
}

impl Afloat<'_> {
    fn opening_info(&self, engine: &OpenAi, window: Window) -> Vec<String> {
        let basis = &self.engaged.basis;
        let mut info = info_rows(
            window,
            engine
                .unlisted()
                .map(|why| (&engine.id().served_model, why)),
            Sight::decide(basis.settings.vision, engine.declared_vision()),
        );
        info.extend(self.start.project_notice());
        info.extend(self.start.language_notice());
        info.extend(crate::skills::start_count_row(&self.skills));
        info.extend(self.hook_start_rows.iter().cloned());
        info.extend(reach::row(basis.config.endpoint(), basis.settings.show));
        info
    }

    fn base_notes(&mut self, servers: &Servers) -> Vec<String> {
        let mut notes = Vec::new();
        notes.extend(
            self.sandbox_row
                .take()
                .into_iter()
                .chain(std::mem::take(&mut self.folder_rows)),
        );
        notes.extend(self.project_hooks_row.take());
        notes.extend(self.shell_names.row());
        notes.extend(servers.start_rows());
        notes
    }

    fn finish_notes(
        work: &WorkFolder,
        home: Option<&str>,
        mode: Option<&ModeSeat>,
        base: Vec<String>,
        rule_rows: Vec<String>,
    ) -> Vec<String> {
        notes::wide_folder(work, home, mode)
            .into_iter()
            .chain(base)
            .chain(rule_rows)
            .collect()
    }

    fn start_facts(&self, window: Window) -> StartFacts {
        StartFacts {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            address: self.engaged.basis.config.endpoint().authority().to_owned(),
            window: window.tokens().map(tongs_tui::Tokens),
            mode: None,
            writes: self.writes,
        }
    }

    fn header(&self, engine_id: &EngineId) -> controller::Header {
        controller::Header {
            model: engine_id.served_model.as_str().to_owned(),
            engine: served_by(&engine_id.backend, &self.engaged.basis.endpoint),
            folder: self.folder.clone(),
        }
    }

    async fn open_session(
        open: OpenSession<'_>,
        signals: &mut Signals,
    ) -> Result<Result<(Session, restore::Replay, Began), Exit>, Failure> {
        let opening = async {
            let started = open
                .start
                .begin(
                    open.harness,
                    open.servers,
                    open.engine_id,
                    open.names,
                    open.reasoning,
                    open.effort,
                )
                .await?;
            open.mail.begin(&started.0).await?;
            Ok::<_, Failure>(started)
        };
        match signals.or_exit(opening).await {
            Ok(started) => started.map(Ok),
            Err(exit) => Ok(Err(exit)),
        }
    }

    async fn sit(
        mut self,
        engine: OpenAi,
        servers: &Arc<Servers>,
        signals: &mut Signals,
        out: &mut dyn Write,
    ) -> Result<Result<Sitting, Exit>, Failure> {
        let engine_id = engine.id().clone();
        let window = Window::settle(self.engaged.basis.settings.context, engine.loaded_window());
        let mut info = self.opening_info(&engine, window);
        let base_notes = self.base_notes(servers);
        let header = self.header(&engine_id);
        let facts = self.start_facts(window);
        let asker = crate::effort::handle(&engine);
        let served = Served {
            engine,
            facts: self.engaged.basis.facts.clone(),
            vision: self.engaged.basis.settings.vision,
        };
        let (harness, store, names, asks, mode) = harness_of(
            served,
            &self.journal,
            self.holder,
            self.args.no_tools,
            self.tools,
            self.hooks,
            servers,
        )?;
        let shown = loading::Line::new(out, String::new(), self.look.cols);
        let basis = &self.engaged.basis;
        let asking = basis.effort_shown(&asker, &harness, &engine_id, &self.start, signals, shown);
        let (effort, not_kept) = match asking.await? {
            Ok(learned) => learned,
            Err(exit) => return Ok(Err(exit)),
        };
        info.extend(not_kept);
        let open = OpenSession {
            start: self.start,
            mail: &self.mail,
            harness: &harness,
            servers,
            engine_id: &engine_id,
            names: names.clone(),
            reasoning: self.engaged.basis.settings.reasoning,
            effort: effort.clone(),
        };
        let (session, mut replay, began) = match Self::open_session(open, signals).await? {
            Ok(started) => started,
            Err(exit) => return Ok(Err(exit)),
        };
        let budget = crate::effort::budget_rows(&session, &effort).map_err(Failure::Open)?;
        info.extend(budget.fell_back);
        replay.budget = Some(budget.in_force);
        let first = session.id();
        let rules = if self.args.no_tools {
            Vec::new()
        } else {
            servers.rule_rows(&self.engaged.basis.settings.rules, &names)
        };
        let notes = Self::finish_notes(
            &self.work,
            self.home.as_deref(),
            mode.as_deref(),
            base_notes,
            rules,
        );
        let folders = folders_text(&self.work);
        let live = runtime::Live {
            signals,
            opening: controller::Opening {
                session: session.id(),
                header,
                began,
                home: self.home,
                replay,
                info,
                notes: self.engaged.notes(&engine_id, notes),
                start_mode: self.args.mode,
            },
            session,
            asks,
            look: self.look,
            editing: self.editing,
            program_resume: self.program_resume,
            #[cfg(debug_assertions)]
            seam: self.seam,
            saved: runtime::Saved {
                aim: self.engaged.basis.aim(),
                harness,
                store,
                placed: engines::Placed::started(&self.engaged.basis, engine_id),
                engines: Arc::clone(&self.engaged.engines),
                work: self.work,
                fixed: runtime::Fixed {
                    also: Also {
                        shell_names: self.shell_names.passed,
                        folders,
                    },
                    effort,
                    mail: self.mail,
                    skills: self.skills,
                    hook_manager: Some(self.hook_manager),
                    ..runtime::Fixed::of(
                        self.args,
                        &self.engaged.basis.settings,
                        window,
                        self.root,
                        names,
                        self.today,
                        self.memory,
                    )
                },
                servers: Arc::clone(servers),
                mode,
                sandbox: self.sandbox_shown,
                start: facts,
            },
        };
        let ended = runtime::run(live).await;
        Ok(Ok(Sitting::from_ended(first, ended)))
    }
}

impl Basis {
    async fn effort_shown(
        &self,
        asker: &OpenAi,
        harness: &Harness,
        engine: &EngineId,
        start: &Start,
        signals: &mut Signals,
        mut shown: loading::Line<'_>,
    ) -> Result<Result<(Settled, Option<String>), Exit>, Failure> {
        let mut told = |again| shown.asked_again(&crate::effort::asked_again_words(&again));
        let learning = self.effort_learned(
            asker,
            harness,
            engine,
            start.is_new(),
            EFFORT_ASK_LIMIT,
            &mut told,
        );
        let learned = signals.or_exit(learning).await;
        shown.finish().map_err(Failure::Output)?;
        learned.map_or_else(|exit| Ok(Err(exit)), |learned| learned.map(Ok))
    }
}

async fn sail(mcp: &Mcp, afloat: Afloat<'_>, out: &mut dyn Write) -> Result<Ran, Failure> {
    let cols = afloat.look.cols;
    let mut signals = Signals::new().map_err(|error| Failure::Chat(ChatError::Signals(error)))?;
    let config = afloat.engaged.basis.config.clone();
    let wait = Wait {
        clock: &SystemClock,
        timer: &TokioTimer,
        limit: config.first_byte_limit(),
    };
    let mut line = loading::Line::new(&mut *out, config.endpoint().to_string(), cols);
    let connected = signals
        .or_exit(async {
            let mut notice = |loading| line.notice(loading);
            tokio::select! {
                biased;
                () = loading::ctrl_d() => None,
                connected = OpenAi::connect_ready(config, &wait, &mut notice) => Some(connected),
            }
        })
        .await;
    let line_erased = line.finish();
    let engine = match connected {
        Ok(Some(connected)) => {
            let engine = connected
                .map_err(|error| Failure::connect(error, &afloat.engaged.basis.settings))?;
            line_erased.map_err(Failure::Output)?;
            engine
        }
        Ok(None) => return Ok(Ran::Signalled(Exit::Ok)),
        Err(exit) => return Ok(Ran::Signalled(exit)),
    };
    let Up { started, erased } = started(mcp, cols, &mut signals, out).await?;
    let servers = match started {
        Started::Ready(servers) => Arc::new(servers),
        Started::Ended(exit) => return Ok(Ran::Signalled(exit)),
    };
    let sat = Box::pin(async {
        erased.map_err(Failure::Output)?;
        Box::pin(afloat.sit(engine, &servers, &mut signals, out)).await
    })
    .await;
    let Ending { shutdown, said } = ended(&servers, cols, &mut signals, out).await;
    Ok(match sat? {
        Ok(sitting) => Ran::Chatted(Chatted {
            sitting,
            shutdown,
            said,
        }),
        Err(exit) => Ran::Signalled(exit),
    })
}

fn editing_of(env: Env<'_>, state: &Path, holder: Holder, person: &HeldEnv) -> editor::Editing {
    let editing = editor::Editing {
        editor: editor::Editor::of(env("VISUAL"), env("EDITOR")),
        dir: state.join(EDITOR_DIR),
        holder,
        person: person.clone(),
    };
    editor::sweep(&editing.dir);
    editing
}

pub(crate) struct Served {
    pub(crate) engine: OpenAi,
    pub(crate) facts: EngineFacts,
    pub(crate) vision: Option<bool>,
}

pub(crate) struct Tools {
    shell: ShellConfig,
    shared_temp: Option<PathBuf>,
    checks: CheckTable,
    stop_checks: StopChecks,
    all: AllPermit,
    rules: Rules,
    protected: Protected,
    frozen_mode: FrozenMode,
    memory: Option<Arc<Notebook>>,
    outbox: Option<Arc<Outbox>>,
    todo: TodoListing,
    skills: Option<Arc<SkillCatalog>>,
    home: Option<String>,
}

impl Tools {
    pub(crate) fn telling(self, outbox: Option<Arc<Outbox>>) -> Self {
        Self { outbox, ..self }
    }

    pub(crate) fn with_skills(self, skills: Option<Arc<SkillCatalog>>) -> Self {
        Self { skills, ..self }
    }

    pub(crate) fn homed(self, home: Option<String>) -> Self {
        Self { home, ..self }
    }

    pub(crate) fn remembering(self, memory: Option<Arc<Notebook>>) -> Self {
        Self { memory, ..self }
    }

    pub(crate) fn holding(mut self, person: &HeldEnv) -> Self {
        self.shell.person_env = PersonEnv::Held(person.clone());
        self
    }

    pub(crate) const fn with_frozen_mode(mut self, frozen_mode: FrozenMode) -> Self {
        self.frozen_mode = frozen_mode;
        self
    }
}

pub(crate) fn tools_of(
    all: AllPermit,
    mcp: McpUse,
    no_tools: bool,
    settings: &Resolved,
    env: Env<'_>,
    work: &Path,
    protected: Protected,
) -> Result<(Tools, Mcp, sandbox::Held, ShellNames), Failure> {
    let sandbox = sandbox::Held::open(no_tools, settings, env, &protected)?;
    let (allowed, names) = shell_env(env, &settings.shell_env);
    let shell = ShellConfig {
        env: allowed.clone(),
        ..ShellConfig::under(sandbox.state())
    };
    let tools = Tools {
        shell,
        shared_temp: sandbox.shared_temp(env),
        checks: CheckTable::builtin().overridden_by(&settings.checks),
        stop_checks: settings.stop_checks.clone(),
        all,
        rules: settings.rules.clone(),
        protected,
        frozen_mode: FrozenMode::Restore,
        memory: None,
        outbox: None,
        todo: settings.todo,
        skills: None,
        home: None,
    };
    Ok((
        tools,
        Mcp::of(mcp, no_tools, settings, allowed, work),
        sandbox,
        names,
    ))
}

type Made = (
    Harness,
    Arc<DirStore>,
    Vec<String>,
    mpsc::Receiver<approver::Ask>,
    Option<Arc<ModeSeat>>,
);

const CHAT_TURNS: u32 = u32::MAX;

pub(crate) fn engine_harness(
    served: Served,
    journal: &Path,
    holder: Holder,
) -> Result<(HarnessConfig, Arc<DirStore>), Failure> {
    let Served {
        engine,
        facts,
        vision,
    } = served;
    let engine_id = engine.id().clone();
    let store = Arc::new(DirStore::new(journal, holder));
    let ids = RandomIds::new().map_err(Failure::Ids)?;
    let limits = Limits {
        idle: Some(STREAM_IDLE),
        turns: CHAT_TURNS,
        ..Limits::default()
    };
    let mut config = HarnessConfig::new(Arc::clone(&store) as _, Arc::new(ids))
        .limits(limits)
        .engine(Arc::new(engine))
        .facts(engine_id.clone(), facts)
        .fact_store(Arc::clone(&store) as _)
        .blob_store(Arc::clone(&store) as _);
    if let Some(vision) = vision {
        config = config.vision(engine_id, vision);
    }
    Ok((config, store))
}

fn harness_of(
    served: Served,
    journal: &Path,
    holder: Holder,
    no_tools: bool,
    tools: Tools,
    hooks: Arc<dyn Hooks>,
    servers: &Servers,
) -> Result<Made, Failure> {
    let (harness, store) = engine_harness(served, journal, holder)?;
    let harness = harness.hooks(hooks);
    let (asks_sent, asks) = mpsc::channel(ASKS);
    let (harness, names, mode) = if no_tools {
        (harness, Vec::new(), None)
    } else {
        let approver = Arc::new(approver::TerminalApprover::new(asks_sent));
        let (harness, names, mode) = with_tools(harness, tools, approver, servers)?;
        (harness, names, Some(mode))
    };
    let harness = Harness::new(harness).map_err(Failure::Config)?;
    Ok((harness, store, names, asks, mode))
}

pub(crate) fn with_tools(
    harness: HarnessConfig,
    tools: Tools,
    approver: Arc<dyn Approver>,
    servers: &Servers,
) -> Result<(HarnessConfig, Vec<String>, Arc<ModeSeat>), Failure> {
    let Tools {
        shell,
        shared_temp,
        checks,
        stop_checks,
        all,
        rules,
        protected,
        frozen_mode,
        memory,
        outbox,
        todo,
        skills,
        home,
    } = tools;
    let mut registry =
        Toolbox::builtin_registry_with(SchemaSubset::BLOOMERY, &checks).map_err(Failure::Tools)?;
    if let Some(book) = &memory {
        let remember = RememberTool::new(Arc::clone(book)).map_err(Failure::Tools)?;
        let forget = ForgetTool::new(Arc::clone(book)).map_err(Failure::Tools)?;
        registry
            .register(Arc::new(remember))
            .map_err(Failure::Tools)?;
        registry
            .register(Arc::new(forget))
            .map_err(Failure::Tools)?;
    }
    if let Some(outbox) = &outbox {
        let tell = TellTool::new(Arc::clone(outbox)).map_err(Failure::Tools)?;
        registry.register(Arc::new(tell)).map_err(Failure::Tools)?;
    }
    match todo {
        TodoListing::On => {
            let tool = TodoTool::new().map_err(Failure::Tools)?;
            registry.register(Arc::new(tool)).map_err(Failure::Tools)?;
        }
        TodoListing::Off => {}
    }
    if let Some(catalog) = &skills
        && catalog.has_listed()
    {
        let skill = SkillTool::new(Arc::clone(catalog)).map_err(Failure::Tools)?;
        registry.register(Arc::new(skill)).map_err(Failure::Tools)?;
    }
    for tool in servers.tools() {
        registry
            .register(Arc::clone(tool))
            .map_err(Failure::Tools)?;
    }
    let names = registry
        .specs()
        .map(|spec| spec.name().as_str().to_owned())
        .collect();
    let seat = Arc::new(ModeSeat::new(all));
    let toolset = Toolset::new(registry, approver, Arc::new(LocalExecutor::default()))
        .shell(shell)
        .stop_checks(stop_checks)
        .mode(Arc::clone(&seat))
        .rules(rules)
        .protected(protected)
        .frozen_mode(frozen_mode)
        .outside_reads(OutsideReads::Judged)
        .shared_temp(shared_temp);
    let toolset = match home {
        Some(home) => toolset.home(home),
        None => toolset,
    };
    Ok((harness.tools(toolset), names, seat))
}

pub(crate) enum Mcp {
    Off(Off),
    Listed {
        servers: Vec<McpServer>,
        env: ShellEnv,
        cwd: PathBuf,
        file: Option<PathBuf>,
    },
}

impl Mcp {
    fn of(mcp: McpUse, no_tools: bool, settings: &Resolved, env: ShellEnv, work: &Path) -> Self {
        if mcp == McpUse::Off {
            Self::Off(Off::NoMcp)
        } else if no_tools {
            Self::Off(Off::NoTools)
        } else {
            Self::Listed {
                servers: settings.mcp_servers.clone(),
                env,
                cwd: work.to_path_buf(),
                file: settings.config_path.clone(),
            }
        }
    }

    pub(crate) async fn start_quietly(&self, signals: &mut Signals) -> Result<Started, Failure> {
        match self {
            Self::Off(why) => Ok(Started::Ready(Servers::off(*why))),
            Self::Listed {
                servers,
                env,
                cwd,
                file,
            } => Servers::start_until(servers, env, cwd, file.as_deref(), signals)
                .await
                .map_err(Failure::McpName),
        }
    }
}

enum Ran {
    Signalled(Exit),
    Chatted(Chatted),
}

struct Sitting {
    first: SessionId,
    id: SessionId,
    moved: Option<String>,
    exit: Result<Exit, ChatError>,
    history: runtime::Flushed,
}

impl Sitting {
    fn from_ended(first: SessionId, ended: runtime::Ended) -> Self {
        Self {
            first,
            id: ended.id,
            moved: ended.moved,
            exit: ended.exit,
            history: ended.history,
        }
    }
}

struct Chatted {
    sitting: Sitting,
    shutdown: Shutdown,
    said: io::Result<()>,
}

fn settled(
    exit: Result<Exit, ChatError>,
    shutdown: Shutdown,
    left: io::Result<()>,
) -> Result<Exit, Failure> {
    match (exit, shutdown, left) {
        (Err(error), Shutdown::Finished | Shutdown::Cut(_), _) => Err(Failure::Chat(error)),
        (Ok(_), Shutdown::Cut(signal), _) => Ok(signal),
        (Ok(exit), Shutdown::Finished, Ok(())) => Ok(exit),
        (Ok(exit), Shutdown::Finished, Err(_)) if exit.by_signal() => Ok(exit),
        (Ok(_), Shutdown::Finished, Err(error)) => Err(Failure::Output(error)),
    }
}

struct Up {
    started: Started,
    erased: io::Result<()>,
}

async fn started(
    mcp: &Mcp,
    cols: u16,
    signals: &mut Signals,
    out: &mut dyn Write,
) -> Result<Up, Failure> {
    let (listed, env, cwd, file) = match mcp {
        Mcp::Off(why) => {
            return Ok(Up {
                started: Started::Ready(Servers::off(*why)),
                erased: Ok(()),
            });
        }
        Mcp::Listed {
            servers,
            env,
            cwd,
            file,
        } => (servers, env, cwd, file.as_deref()),
    };
    if listed.is_empty() {
        let started = Servers::start_until(listed, env, cwd, file, signals).await;
        return Ok(Up {
            started: started.map_err(Failure::McpName)?,
            erased: Ok(()),
        });
    }
    let names: Vec<&str> = listed.iter().map(|server| server.name.as_str()).collect();
    write!(out, "{}", mcp::starting_line(&names, cols))
        .and_then(|()| out.flush())
        .map_err(Failure::Output)?;
    let started = Servers::start_until(listed, env, cwd, file, signals).await;
    let erased = write!(out, "{}", mcp::STARTING_ERASED).and_then(|()| out.flush());
    Ok(Up {
        started: started.map_err(Failure::McpName)?,
        erased,
    })
}

struct Ending {
    shutdown: Shutdown,
    said: io::Result<()>,
}

async fn ended(servers: &Servers, cols: u16, signals: &mut Signals, out: &mut dyn Write) -> Ending {
    let mut said: io::Result<()> = Ok(());
    let shutdown = servers
        .shutdown_until(signals, |waiting| {
            let names: Vec<&str> = waiting.iter().map(|name| name.as_str()).collect();
            said = writeln!(out, "{}", mcp::ending_line(&names, cols)).and_then(|()| out.flush());
        })
        .await;
    Ending { shutdown, said }
}

fn look_of(
    env: Env<'_>,
    theme: Theme,
    scheme: Scheme,
    reduced_motion: bool,
    notify: Notify,
    keyboard_probe: KeyboardProbe,
) -> Result<runtime::Look, Failure> {
    if !term::is_terminal() {
        return Err(Failure::NotATerminal);
    }
    let terminal = facts::Facts::read(env);
    if terminal.dumb() {
        return Err(Failure::DumbTerminal {
            term: terminal.term,
        });
    }
    let (cols, rows) = term::size().map_err(|_| Failure::NotATerminal)?;
    Ok(runtime::Look {
        cols,
        rows,
        theme,
        scheme,
        depth: terminal.depth(),
        motion: if reduced_motion {
            Motion::Reduced
        } else {
            Motion::Full
        },
        notify,
        keyboard_probe,
    })
}

fn served_by(backend: &str, endpoint: &str) -> String {
    if backend != "unknown" {
        return backend.to_owned();
    }
    let rest = endpoint
        .split_once("://")
        .map_or(endpoint, |(_, rest)| rest);
    let host = rest.split(['/', ':']).next().unwrap_or(rest);
    if host.is_empty() {
        backend.to_owned()
    } else {
        host.to_owned()
    }
}
