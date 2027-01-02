use std::future::Future;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::select;
use tokio::sync::mpsc;
use tokio::time::timeout;
use tongs_core::clock::{Clock as _, SystemClock};
use tongs_core::engine::CancellationToken;
use tongs_core::events::{EventStream, Refusal};
use tongs_core::hooks::{SessionEndReason, SessionEndVerdict};
use tongs_core::ids::SessionId;
use tongs_core::journal::JournalError;
use tongs_core::memory::{MemoryError, Notebook};
use tongs_core::run::{
    CommandError, CommandOutcome, Harness, HydratedSnapshot, RunEnd, RunError, Session,
    SessionError, Snapshot, UserInput,
};
use tongs_core::skills::SkillCatalog;
use tongs_core::store::{
    Appended, DirStore, HistoryKey, Recalled, Store as _, StoreError, StoreOp,
};
use tongs_core::todo::{Nudge, TodoEdit, TodoList};
use tongs_core::tools::{
    Jobs, ModeSeat, MoveRefused, ToolError, WalkBounds, WorkFiles, list_work_files,
};
use tongs_core::wire::ReasoningRule;
use tongs_core::workfolder::WorkFolder;
use tongs_tui::{
    Config, Depth, HISTORY_LIMIT, Held, HookListing, Keys, Mono, Motion, Notify, SandboxShown,
    Scheme, Show, StartFacts, Theme,
};

use self::grace::{Graced, with_grace};
pub(crate) use self::tasks::Flushed;
use self::tasks::Tasks;
use super::approver::Ask;
use super::context::{Context, Window};
use super::controller::{Action, Controller, Finish, JobsAsk, Opening, Wake};
use super::editor::{self, CommandLine, Editing, Outcome, Spawn, Word};
use super::engines::{self, Connected, Engines, Placed};
use super::letters::Arrivals;
use super::listing::{Listing, listing};
use super::map::Now;
use super::memory::shown;
use super::program_resume::ProgramResume;
use super::restore::{self, Replay};
#[cfg(debug_assertions)]
use super::term::Seam;
use super::term::{self, Handover, Input, Parked, Parting, Read, Stamped, Stopped, Terminal};
use super::tree::{Moved, Refreshed, elsewhere, live_refreshed, refreshed, reopened_held};
use super::workspace::{Branch, Workspace};
use super::{ChatError, Start};
use crate::app::project::{self, Project};
use crate::args::{ChatArgs, ProjectFile};
use crate::config::{
    CacheRelease, History, KeyboardProbe, Listed, Overview, Resolved, TodoNudge, listed,
};
use crate::effort::Settled;
use crate::exit::Exit;
use crate::language::Language;
use crate::mail::{Mail, ReadFrom};
use crate::mcp::{InSession, Servers, SessionTools};
use crate::release;
use crate::sessions::Admitted;
use crate::signals::Signals;
use crate::situation::{self, Also, Attention, Today, Where};
use crate::system::{self, Base, Parts};

// PIN(2026-12-09): design value: a running command's group gets the executor's 2 s grace before its kill, and the
// cancel's `partial` entry is one synced write; 5 s covers both with room.
const QUIT_GRACE: Duration = Duration::from_secs(5);

// PIN(2026-12-09): design value; a paste is one message, so 256 is seconds of the fastest typing.
const INPUT_QUEUE: usize = 256;

// PIN(2026-12-18): design value. `/jobs N` shows a screenful of a log's end, read from its last 16 KiB at most, so a
// server's long log is never read whole.
const JOB_TAIL_LINES: usize = 20;
const JOB_TAIL_BYTES: u64 = 16 * 1024;

struct Clock {
    start: Instant,
    base: Mono,
}

impl Clock {
    fn started() -> Self {
        Self {
            start: Instant::now(),
            base: Mono(0),
        }
    }

    fn now(&self) -> Now {
        Now {
            mono: self.mono_at(Instant::now()),
            unix: unix_now(),
        }
    }

    fn mono_at(&self, at: Instant) -> Mono {
        let elapsed =
            u64::try_from(at.saturating_duration_since(self.start).as_millis()).unwrap_or(u64::MAX);
        Mono(self.base.0.saturating_add(elapsed))
    }
}

fn unix_now() -> u64 {
    SystemClock.now().get()
}

#[derive(Clone)]
pub(crate) struct Saved {
    pub(crate) aim: crate::server::Aim,
    pub(crate) harness: Harness,
    pub(crate) store: Arc<DirStore>,
    pub(crate) placed: Placed,
    pub(crate) engines: Arc<Engines>,
    pub(crate) work: WorkFolder,
    pub(crate) fixed: Fixed,
    pub(crate) servers: Arc<Servers>,
    pub(crate) mode: Option<Arc<ModeSeat>>,
    pub(crate) sandbox: SandboxShown,
    pub(crate) start: StartFacts,
}

#[derive(Clone)]
pub(crate) struct Fixed {
    pub(crate) project: ProjectFile,
    pub(crate) system: system::Source,
    pub(crate) root: String,
    pub(crate) today: Today,
    pub(crate) language: Option<Language>,
    pub(crate) tools: Vec<String>,
    pub(crate) engines: Vec<String>,
    pub(crate) context: Context,
    pub(crate) reasoning: ReasoningRule,
    pub(crate) effort: Settled,
    pub(crate) cache_release: CacheRelease,
    pub(crate) history: History,
    pub(crate) memory: Option<Arc<Notebook>>,
    pub(crate) overview: Overview,
    pub(crate) todo_nudge: TodoNudge,
    pub(crate) show: Show,
    pub(crate) entries: Vec<Listed>,
    pub(crate) also: Also,
    pub(crate) mail: Mail,
    pub(crate) skills: Arc<SkillCatalog>,
    pub(crate) skills_off: Option<String>,
    pub(crate) hooks: HookListing,
    pub(crate) hook_manager: Option<crate::hooks::project::HookManager>,
}

impl Fixed {
    pub(super) fn of(
        args: &ChatArgs,
        settings: &Resolved,
        window: Window,
        root: String,
        names: Vec<String>,
        today: Today,
        memory: Option<Arc<Notebook>>,
    ) -> Self {
        Self {
            project: args.project,
            system: settings.system_source(),
            language: settings.language().cloned(),
            root,
            today,
            tools: names,
            engines: settings.engines.clone(),
            context: Context::of(window.tokens(), settings.compact_at),
            reasoning: settings.reasoning,
            effort: Settled::default(),
            cache_release: settings.cache_release,
            history: settings.history,
            memory,
            overview: settings.overview,
            todo_nudge: settings.todo_nudge,
            show: settings.show,
            entries: listed(settings),
            also: Also::default(),
            mail: Mail::default(),
            skills: Arc::new(SkillCatalog::default()),
            skills_off: crate::skills::off_reason(args.skills, settings.skills, args.no_tools),
            hooks: crate::hooks::listing(settings),
            hook_manager: None,
        }
    }
}

impl Saved {
    fn place(&self) -> Where {
        Where {
            folder: self.fixed.root.clone(),
            today: self.fixed.today,
            listing: system::Listing::of(&self.fixed.tools),
            memory: self.fixed.memory.clone(),
            also: self.fixed.also.clone(),
            overview: match (self.fixed.overview, system::Listing::of(&self.fixed.tools)) {
                (Overview::On, system::Listing::Tools | system::Listing::Telling) => {
                    Some(self.work.clone())
                }
                (Overview::On, system::Listing::NoTools) | (Overview::Off, _) => None,
            },
        }
    }

    fn history_key(&self) -> HistoryKey {
        HistoryKey::of_folder(&self.fixed.root)
    }

    fn moved_by(&mut self, finish: Finish<Connected>) -> Finish<Connected> {
        if let Finish::Returned(Connected::Moved(moved)) = &finish {
            self.placed.moved_to(moved);
            if let Some(aim) = self.engines.aim(&moved.name) {
                self.aim = aim;
            }
            self.fixed.reasoning = moved.reasoning;
            self.fixed.effort = moved.effort.clone();
            self.fixed.cache_release = moved.cache_release;
        }
        finish
    }

    async fn list(
        &self,
        current: SessionId,
        sent: Option<SessionId>,
    ) -> Result<Listing, SessionError> {
        let facts = self.harness.facts(self.placed.engine()).await?;
        let ids = self.store.list().await.map_err(JournalError::from)?;
        let mut read = Vec::with_capacity(ids.len());
        for id in ids.into_iter().filter(|id| *id != current) {
            read.push(self.harness.view_session(&id).await);
        }
        Ok(listing(
            read,
            sent,
            &self.work,
            self.placed.engine(),
            &facts,
            unix_now(),
        ))
    }
}

pub(crate) async fn open(
    harness: &Harness,
    servers: &Servers,
    admitted: Admitted,
    engine_holds: bool,
) -> Result<(Session, Replay, Held), SessionError> {
    let session = harness
        .open_session_with(&admitted.session(), admitted.work().clone())
        .await?;
    let mut replay = restore::replay(session.tree().await?.tree());
    let tools = InSession::new(
        session.tool_names()?,
        session.changed_tools()?,
        session.unavailable_tools()?,
    );
    replay.say(&servers.session_rows(&tools));
    replay.tools = SessionTools::Saved(Box::new(tools));
    let held = reopened_held(&session, engine_holds).await?;
    Ok((session, replay, held))
}

async fn open_in_chat(
    saved: &Saved,
    admitted: Admitted,
    engine_holds: bool,
) -> Result<(Session, Replay, Held), SessionError> {
    let (session, mut replay, held) =
        open(&saved.harness, &saved.servers, admitted, engine_holds).await?;
    saved.fixed.mail.attach(&session, ReadFrom::End).await?;
    if let Some(row) = crate::effort::carry(&session, &saved.fixed.effort)? {
        replay.say(&[row]);
    }
    replay.budget = Some(crate::effort::budget_rows(&session, &saved.fixed.effort)?.in_force);
    if let Some(row) = saved.fixed.mail.tell_row(&session) {
        replay.say(&[row]);
    }
    Ok((session, replay, held))
}

async fn make(saved: &Saved) -> Result<(Session, Replay), Refusal> {
    let Fixed {
        project,
        system,
        language,
        root,
        today: _,
        tools,
        engines: _,
        context: _,
        reasoning,
        effort,
        history: _,
        memory: _,
        overview: _,
        todo_nudge: _,
        show: _,
        entries: _,
        also: _,
        mail,
        skills,
        skills_off: _,
        hooks: _,
        hook_manager: _,
        cache_release: _,
    } = &saved.fixed;
    let (project, system, language, root, tools, reasoning, effort) = (
        *project,
        system.clone(),
        language.clone(),
        root.clone(),
        tools.clone(),
        *reasoning,
        effort.clone(),
    );
    let read = run_blocking(move || {
        let base = Base::read(&system).map_err(|error| error.says());
        let project =
            Project::read(project, Path::new(&root)).map_err(|error| error.says(project::Asker::OpenChat));
        (base, project)
    })
    .await
    .ok_or_else(|| {
        Refusal::of(
            &"new_session_failed: reading the system text's files did not finish — the open session stays as it is; report this as a tongs defect",
        )
    })?;
    let (base, project) = match read {
        (Ok(base), Ok(project)) => (base, project),
        (Err(says), _) | (Ok(_), Err(says)) => return Err(Refusal::of(&says)),
    };
    let parts =
        Parts::new(base, project, language).with_skills(skills.system_block(), skills.listed.len());
    let notice = parts.project_notice();
    let (session, mut replay, _) = Start::New(parts, saved.work.clone())
        .begin(
            &saved.harness,
            &saved.servers,
            saved.placed.engine(),
            tools,
            reasoning,
            effort,
        )
        .await
        .map_err(|failure| Refusal::of(&failure))?;
    replay.inform(notice);
    let budget = crate::effort::budget_rows(&session, &saved.fixed.effort)
        .map_err(|error| Refusal::of(&error.to_string()))?;
    replay.budget = Some(budget.in_force);
    mail.attach(&session, ReadFrom::End)
        .await
        .map_err(|error| Refusal::of(&error.to_string()))?;
    Ok((session, replay))
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Look {
    pub(crate) cols: u16,
    pub(crate) rows: u16,
    pub(crate) theme: Theme,
    pub(crate) scheme: Scheme,
    pub(crate) depth: Depth,
    pub(crate) motion: Motion,
    pub(crate) notify: Notify,
    pub(crate) keyboard_probe: KeyboardProbe,
}

impl Look {
    pub(crate) const fn config(self, keys: Keys) -> Config {
        Config {
            cols: self.cols,
            rows: self.rows,
            theme: self.theme,
            depth: self.depth,
            motion: self.motion,
            keys,
        }
    }
}

// PIN(2026-12-11): design value. A write is one bounded line under a lock held for that line alone, so the wait is
// the disk's; two seconds is the longest a quit waits for one that does not answer.
pub(crate) const HISTORY_FLUSH: Duration = Duration::from_secs(2);

pub(crate) struct Live<'a> {
    pub(crate) signals: &'a mut Signals,
    pub(crate) session: Session,
    pub(crate) asks: mpsc::Receiver<Ask>,
    pub(crate) look: Look,
    pub(crate) editing: Editing,
    pub(crate) program_resume: Option<ProgramResume>,
    #[cfg(debug_assertions)]
    pub(crate) seam: Seam,
    pub(crate) opening: Opening,
    pub(crate) saved: Saved,
}

enum Done {
    Run(Graced<Result<RunEnd, RunError>>),
    Shell(Graced<Result<CommandOutcome, CommandError>>),
    Connected(Graced<Connected>),
    Move(Graced<Result<(), SessionError>>),
    Refresh(Result<Box<Refreshed>, SessionError>),
    Listed(Result<Listing, SessionError>),
    Files(Result<WorkFiles, ToolError>),
    Memory(Result<String, MemoryError>),
    Server(String),
    Said(String),
    Tail(u64, Vec<String>),
    Todo(Result<(TodoEdit, TodoList), SessionError>),
    Branch(Branch),
    History(Result<Recalled, StoreError>),
    Remembered(Result<usize, StoreError>),
    Opened(Result<(Session, Replay, Held), SessionError>),
    Made(Result<(Session, Replay), Refusal>),
    Edited(Outcome),
}

struct Pending {
    given: String,
    line: CommandLine,
    erase: Vec<u8>,
}

enum Hand {
    None,
    Parking(Pending),
    Out(mpsc::UnboundedSender<Word>),
}

impl Hand {
    fn ask(&mut self, pending: Pending) {
        if matches!(self, Hand::None) {
            *self = Hand::Parking(pending);
        }
    }
}

struct Lend<'a> {
    input: &'a Input,
    hand: &'a mut Hand,
}

fn refresh_hydrated(
    hydrated: &HydratedSnapshot,
    moved: Option<&Moved>,
    card: bool,
    held: bool,
) -> Result<Refreshed, SessionError> {
    let view = hydrated.tree().map_err(JournalError::from)?;
    let mut prices = hydrated.prices();
    if !held {
        for (_, price) in &mut prices {
            *price = elsewhere(*price);
        }
    }
    Ok(refreshed(&view, &prices, moved, card))
}

async fn run_blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    spawn_erased_blocking(Box::new(move || {
        // WHY: the caller may have cancelled and dropped `rx` while the blocking closure ran.
        drop(tx.send(work()));
    }));
    rx.await.ok()
}

#[inline(never)]
fn spawn_erased_blocking(work: Box<dyn FnOnce() + Send + 'static>) {
    drop(tokio::task::spawn_blocking(work));
}

async fn refresh_full(
    snapshot: Snapshot,
    moved: Option<Moved>,
    card: bool,
    held: bool,
) -> Result<Refreshed, SessionError> {
    let hydrated = snapshot.hydrate().await?;
    run_blocking(move || refresh_hydrated(&hydrated, moved.as_ref(), card, held))
        .await
        .ok_or(SessionError::Journal(JournalError::Store(
            StoreError::ShutDown { op: StoreOp::Read },
        )))?
}

#[cfg_attr(not(test), expect(dead_code, reason = "pinned by runtime tests"))]
fn tree_read(
    session: &Session,
    moved: Option<Moved>,
    card: bool,
    held: bool,
) -> Result<impl Future<Output = Result<Refreshed, SessionError>> + Send + use<>, SessionError> {
    let snapshot = session.snapshot()?;
    Ok(async move { refresh_full(snapshot, moved, card, held).await })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asks {
    Open,
    Closed,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Inputs {
    Open,
    Closed,
}

fn drain(events: &mut EventStream, controller: &mut Controller, now: Now) {
    while let Some(event) = events.try_next() {
        controller.wake(Wake::Core(event), now);
    }
}

pub(crate) struct Ended {
    pub(crate) id: SessionId,
    pub(crate) moved: Option<String>,
    pub(crate) exit: Result<Exit, ChatError>,
    pub(crate) history: Flushed,
}

pub(crate) async fn run(live: Live<'_>) -> Ended {
    let Live {
        signals,
        session,
        asks,
        look,
        #[cfg(debug_assertions)]
        seam,
        opening,
        mut saved,
        editing,
        program_resume,
    } = live;
    let letters = saved
        .fixed
        .hook_manager
        .as_ref()
        .and_then(|manager| manager.letters())
        .map(super::letters::Letters::listen);
    let mut sources = Sources {
        signals,
        session,
        asks,
        program_resume,
        letters,
    };
    #[cfg(debug_assertions)]
    let (exit, history) = chat(&mut sources, look, seam, opening, &mut saved, &editing).await;
    #[cfg(not(debug_assertions))]
    let (exit, history) = chat(&mut sources, look, opening, &mut saved, &editing).await;
    Ended {
        id: sources.session.id(),
        moved: saved.placed.moved().map(str::to_owned),
        exit,
        history,
    }
}

struct Sources<'a> {
    signals: &'a mut Signals,
    session: Session,
    asks: mpsc::Receiver<Ask>,
    program_resume: Option<ProgramResume>,
    letters: Option<Arrivals>,
}

fn controller_for(
    look: Look,
    keys: Keys,
    saved: &Saved,
    editing: &Editing,
    opening: Opening,
    workspace: &Workspace,
) -> Controller {
    let mut controller = Controller::new(look.config(keys));
    if look.scheme != Scheme::Forge {
        controller.scheme(look.scheme);
    }
    controller.work_folder(&saved.fixed.root);
    controller.workspace(workspace.clone());
    controller.engines(
        saved.engines.listed(&saved.fixed.engines),
        saved.placed.chosen().map(str::to_owned),
    );
    controller.editor(editing.editor.clone());
    controller.servers(Arc::clone(&saved.servers));
    controller.skills(
        crate::skills::commands(&saved.fixed.skills),
        crate::skills::listing(&saved.fixed.skills, saved.fixed.skills_off.clone()),
    );
    if let Some(manager) = saved.fixed.hook_manager.clone() {
        controller.hook_manager(manager);
    } else {
        controller.hooks(saved.fixed.hooks.clone());
    }
    controller.notify(look.notify);
    controller.todo(&saved.fixed.tools);
    controller.context(saved.fixed.context);
    controller.history(saved.fixed.history);
    controller.shown(saved.fixed.show, saved.fixed.entries.clone());
    if let Some(seat) = &saved.mode {
        controller.modes(Arc::clone(seat));
    }
    controller.sandbox(saved.sandbox.clone());
    controller.start_facts(saved.start.clone());
    controller.open(opening);
    controller
}

async fn workspace_of(saved: &Saved, mut opening: Opening) -> (Workspace, Opening) {
    let workspace = Workspace::read(Path::new(&saved.fixed.root), saved.fixed.project).await;
    opening.notes.extend(workspace.notes());
    (workspace, opening)
}

fn write_terminal(
    terminal: &mut Terminal,
    bytes: &[u8],
    controller: &mut Controller,
    reading: &mut Inputs,
    now: Now,
) -> Result<(), ChatError> {
    match terminal.write(bytes) {
        Ok(()) => Ok(()),
        Err(_) if controller.leaving_by_signal() => Ok(()),
        Err(_) if term::input_ended() => {
            *reading = Inputs::Closed;
            controller.wake(Wake::Signal(Exit::HungUp), now);
            Ok(())
        }
        Err(error) => Err(ChatError::Terminal(error)),
    }
}

fn settle_give_back(
    ended: Result<Exit, ChatError>,
    given: Result<(), ChatError>,
) -> Result<Exit, ChatError> {
    match (ended, given) {
        (Ok(exit), Err(_)) if exit.by_signal() => Ok(exit),
        (Ok(exit), Ok(())) => Ok(exit),
        (Ok(_), Err(error)) | (Err(error), _) => Err(error),
    }
}

fn handle_read(
    read: Option<Read>,
    reading: &mut Inputs,
    controller: &mut Controller,
    clock: &Clock,
) -> Result<(), ChatError> {
    match read {
        Some(Read::Event(Stamped { message, at })) => {
            controller.wake(
                Wake::Input {
                    message,
                    at: clock.mono_at(at),
                },
                clock.now(),
            );
            Ok(())
        }
        Some(Read::Closed) => {
            *reading = Inputs::Closed;
            controller.wake(Wake::Signal(Exit::HungUp), clock.now());
            Ok(())
        }
        Some(Read::Error(error)) => Err(ChatError::Input(error)),
        None => Err(ChatError::Input(std::io::Error::other(
            "the input thread ended",
        ))),
    }
}

fn handle_ask(ask: Option<Ask>, controller: &mut Controller, now: Now) -> Asks {
    match ask {
        Some(ask) => {
            controller.wake(Wake::Ask(ask), now);
            Asks::Open
        }
        None => Asks::Closed,
    }
}

async fn chat(
    sources: &mut Sources<'_>,
    look: Look,
    #[cfg(debug_assertions)] seam: Seam,
    opening: Opening,
    saved: &mut Saved,
    editing: &Editing,
) -> (Result<Exit, ChatError>, Flushed) {
    let Sources {
        signals,
        session,
        asks,
        program_resume,
        letters,
    } = sources;
    let mut events = session.events();
    let (workspace, opening) = match signals.or_exit(workspace_of(saved, opening)).await {
        Ok(got) => got,
        Err(exit) => return (Ok(exit), Flushed::Saved),
    };
    let (mut terminal, typeahead) = match Terminal::take(look.keyboard_probe) {
        Ok(taken) => taken,
        Err(error) => return (Err(ChatError::Terminal(error)), Flushed::Saved),
    };
    #[cfg(debug_assertions)]
    terminal.arm(seam);
    let mut controller = controller_for(look, terminal.keys(), saved, editing, opening, &workspace);
    let clock = Clock::started();
    let (sent, mut keys) = mpsc::channel::<Read>(INPUT_QUEUE);
    let input = Input::start(sent, typeahead);
    let mut tasks = Tasks::new();
    let mut asking = Asks::Open;
    let mut reading = Inputs::Open;
    let mut hand = Hand::None;
    let ended = loop {
        let mut lend = Lend {
            input: &input,
            hand: &mut hand,
        };
        let now = clock.now();
        if let Err(error) = act(
            &mut controller,
            &mut terminal,
            &mut lend,
            &mut reading,
            now,
            &mut tasks,
            session,
            saved,
        ) {
            break Err(error);
        }
        let now = clock.now();
        if let Err(error) = draw(
            &mut controller,
            &mut terminal,
            &mut reading,
            &hand,
            program_resume.as_mut(),
            (session.id(), saved.placed.chosen()),
            now,
        ) {
            break Err(error);
        }
        if let Some(exit) = controller.ending() {
            break Ok(exit);
        }
        let wait = controller.wait(now.mono).map(Duration::from_millis);
        select! {
            biased;
            exit = signals.next() => controller.wake(Wake::Signal(exit), clock.now()),
            read = keys.recv(), if reading == Inputs::Open => {
                if let Err(error) = handle_read(read, &mut reading, &mut controller, &clock) {
                    break Err(error);
                }
            },
            event = events.next() => {
                if let Some(event) = event {
                    let now = clock.now();
                    controller.wake(Wake::Core(event), now);
                    drain(&mut events, &mut controller, now);
                }
            },
            ask = asks.recv(), if asking == Asks::Open => asking = handle_ask(ask, &mut controller, clock.now()),
            arrival = Arrivals::next(letters) => controller.wake(arrival.into(), clock.now()),
            joined = tasks.join_next(), if !tasks.is_empty() => {
                let now = clock.now();
                drain(&mut events, &mut controller, now);
                if let Err(error) = joined_done(
                    joined,
                    session,
                    &mut events,
                    &mut controller,
                    &mut hand,
                    &mut terminal,
                    &input,
                    saved,
                    &clock,
                    now,
                )
                .await
                {
                    break Err(error);
                }
            },
            parked = input.parked(), if matches!(hand, Hand::Parking(_)) => {
                if let Err(error) = parked_for_editor(parked, &mut hand, &mut terminal, &mut tasks, editing) {
                    break Err(error);
                }
            },
            () = waited(wait, session) => controller.wake(Wake::Timer, clock.now()),
        }
    };
    finish_chat(
        (ended, saved.fixed.cache_release),
        tasks,
        session,
        &mut events,
        &mut controller,
        &clock,
        (terminal, program_resume.as_ref()),
        keys,
        input,
    )
    .await
}

fn draw(
    controller: &mut Controller,
    terminal: &mut Terminal,
    reading: &mut Inputs,
    hand: &Hand,
    program_resume: Option<&mut ProgramResume>,
    (open, engine): (SessionId, Option<&str>),
    now: Now,
) -> Result<(), ChatError> {
    let mut bytes = controller.frame(now.mono).unwrap_or_default();
    // WHY: while an editor has the terminal, what the chat writes lands in the editor's screen.
    if let (Hand::None, Some(resume)) = (hand, program_resume) {
        bytes.extend(resume.changed(open, engine, now.unix).unwrap_or_default());
    }
    if bytes.is_empty() {
        return Ok(());
    }
    write_terminal(terminal, &bytes, controller, reading, now)
}

#[expect(
    clippy::too_many_arguments,
    reason = "teardown consumes the chat loop's local handles once after the loop breaks"
)]
async fn finish_chat(
    (ended, release): (Result<Exit, ChatError>, CacheRelease),
    mut tasks: Tasks,
    session: &Session,
    events: &mut EventStream,
    controller: &mut Controller,
    clock: &Clock,
    (terminal, program_resume): (Terminal, Option<&ProgramResume>),
    mut keys: mpsc::Receiver<Read>,
    input: Input,
) -> (Result<Exit, ChatError>, Flushed) {
    let history = tasks.writes_done(HISTORY_FLUSH).await;
    let ended = first_cause(ended, &mut tasks);
    drop(tasks);
    end_and_drain(
        session,
        (SessionEndReason::Exit, release),
        events,
        controller,
        clock.now(),
    )
    .await;
    let mut last = controller.finish();
    if let (Ok(exit), Some(resume)) = (&ended, program_resume)
        && !exit.by_signal()
    {
        last.extend(resume.cleared(clock.now().unix));
    }
    let given = terminal.give_back(&last).map_err(ChatError::Terminal);
    keys.close();
    input.stop();
    (settle_give_back(ended, given), history)
}

#[expect(
    clippy::too_many_arguments,
    reason = "handles one finished background task against the chat loop's local handles"
)]
async fn joined_done(
    joined: Option<Result<Done, tokio::task::JoinError>>,
    session: &mut Session,
    events: &mut EventStream,
    controller: &mut Controller,
    hand: &mut Hand,
    terminal: &mut Terminal,
    input: &Input,
    saved: &mut Saved,
    clock: &Clock,
    now: Now,
) -> Result<(), ChatError> {
    match joined {
        Some(Ok(Done::Opened(result))) => {
            let release = saved.fixed.cache_release;
            let mapped =
                map_opened((result, release), session, events, controller, clock.now()).await;
            controller.wake(Wake::Opened(mapped), now);
        }
        Some(Ok(Done::Made(result))) => {
            let release = saved.fixed.cache_release;
            let mapped =
                map_made((result, release), session, events, controller, clock.now()).await;
            controller.wake(Wake::Made(mapped), now);
        }
        Some(Ok(Done::Edited(outcome))) => {
            *hand = Hand::None;
            if let Err(error) = take_back(terminal, input, &outcome)
                && !controller.leaving_by_signal()
            {
                return Err(error);
            }
            controller.wake(
                Wake::Edited {
                    outcome,
                    size: term::size().ok(),
                },
                now,
            );
        }
        Some(Ok(other)) => wake_task(other, saved, controller, now),
        Some(Err(error)) => return Err(ChatError::Task(error)),
        None => {}
    }
    Ok(())
}

fn wake_task(done: Done, saved: &mut Saved, controller: &mut Controller, now: Now) {
    match done {
        Done::Run(graced) => controller.wake(Wake::Run(graced.into_finish()), now),
        Done::Shell(graced) => controller.wake(Wake::Shell(graced.into_finish()), now),
        Done::Connected(graced) => {
            controller.wake(Wake::Connected(saved.moved_by(graced.into_finish())), now);
        }
        Done::Move(graced) => controller.wake(Wake::Move(graced.into_finish()), now),
        Done::Refresh(result) => {
            controller.wake(Wake::Refreshed(result), now);
        }
        Done::Listed(result) => controller.wake(Wake::Listed(result), now),
        Done::Files(result) => controller.wake(Wake::Files(result), now),
        Done::Memory(result) => controller.wake(Wake::Memory(result), now),
        Done::Server(text) => controller.wake(Wake::Server(text), now),
        Done::Said(text) => controller.wake(Wake::Said(text), now),
        Done::Tail(number, lines) => controller.wake(Wake::Tail { number, lines }, now),
        Done::Todo(edited) => controller.wake(Wake::Todo(edited), now),
        Done::Branch(branch) => controller.wake(Wake::Branch(branch), now),
        Done::History(result) => controller.wake(Wake::History(result), now),
        Done::Remembered(result) => controller.wake(Wake::Remembered(result), now),
        Done::Opened(_) | Done::Made(_) | Done::Edited(_) => {}
    }
}

fn adopt(session: &mut Session, taken: Session) -> EventStream {
    *session = taken;
    session.events()
}

async fn map_opened(
    (result, release): (Result<(Session, Replay, Held), SessionError>, CacheRelease),
    session: &mut Session,
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) -> Result<(SessionId, Replay, Held), SessionError> {
    let (opened, replay, held) = result?;
    Ok((
        switch_to(session, (opened, release), events, controller, now).await,
        replay,
        held,
    ))
}

async fn map_made(
    (result, release): (Result<(Session, Replay), Refusal>, CacheRelease),
    session: &mut Session,
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) -> Result<(SessionId, Replay), Refusal> {
    let (made, replay) = result?;
    Ok((
        switch_to(session, (made, release), events, controller, now).await,
        replay,
    ))
}

async fn end_and_drain(
    session: &Session,
    (reason, release): (SessionEndReason, CacheRelease),
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) {
    if end_session_bounded(session, reason).await == SessionEndVerdict::Cut {
        controller.wake(Wake::Said(END_HOOKS_CUT.to_owned()), now);
    }
    if release.at_end() {
        let row = match release::at_end(session).await {
            Ok(released) => release::released_row(&released),
            Err(error) => release::failed_row(&error),
        };
        if let Some(row) = row {
            controller.wake(Wake::Said(row), now);
        }
    }
    drain(events, controller, now);
}

async fn switch_to(
    session: &mut Session,
    (taken, release): (Session, CacheRelease),
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) -> SessionId {
    end_and_drain(
        session,
        (SessionEndReason::Switched, release),
        events,
        controller,
        now,
    )
    .await;
    *events = adopt(session, taken);
    session.id()
}

const END_HOOKS_CUT: &str = "the chat waits 5 s for session_end hooks: one that still ran was ended, and any after it did not run";

async fn end_session_bounded(session: &Session, reason: SessionEndReason) -> SessionEndVerdict {
    let cancel = CancellationToken::new();
    // WHY: session_end hooks are observe-only; a busy/closed session cannot run them, and any hook failure
    // is emitted on the session's event stream.
    let ending = session.end_session(reason, cancel.clone());
    tokio::pin!(ending);
    let (_, hooked) = if let Ok(ended) = timeout(QUIT_GRACE, &mut ending).await {
        ended
    } else {
        cancel.cancel();
        ending.await
    };
    hooked.unwrap_or(SessionEndVerdict::Ended)
}

fn first_cause(ended: Result<Exit, ChatError>, tasks: &mut Tasks) -> Result<Exit, ChatError> {
    match ended {
        Err(error) if error.is_given_back() => Err(tasks.panicked().map_or(error, ChatError::Task)),
        other => other,
    }
}

async fn ready(
    placed: &Placed,
    session: &Session,
    context: Context,
    nudge: Nudge,
) -> Result<(), RunError> {
    placed.keep(session).await?;
    context.bound(session)?;
    session.wakes_on_jobs();
    session.set_todo_nudge(nudge)
}

async fn waited(wait: Option<Duration>, session: &Session) {
    let jobs = session.jobs().unwrap_or_default();
    // WHY: no wait asked is no timer: only a job's change wakes the loop then.
    timeout(wait.unwrap_or(Duration::MAX), jobs.changed().notified())
        .await
        .ok();
}

fn jobs_asked(tasks: &mut Tasks, session: &Session, ask: JobsAsk) {
    let which = match ask {
        JobsAsk::Stop(which) => which,
        JobsAsk::Log(log) => return job_log(tasks, log),
        JobsAsk::Tail { number, log } => {
            tasks.spawn_blocking(move || Done::Tail(number, log_tail(&log).unwrap_or_default()));
            return;
        }
        JobsAsk::Move => {
            let moved = session.jobs().map_or(Err(MoveRefused::NoCall), |jobs| {
                jobs.move_running(session.id())
            });
            if let Err(refused) = moved {
                tasks.spawn(async move { Done::Said(refused.said()) });
            }
            return;
        }
    };
    let (jobs, id) = (session.jobs().unwrap_or_default(), session.id());
    tasks.spawn(async move {
        let stopped = jobs.stop(id, which, true).await;
        Done::Said(
            Jobs::said_stopped(&stopped)
                .unwrap_or_else(|| String::from("no running job to stop (no_job)")),
        )
    });
}

fn job_log(tasks: &mut Tasks, log: String) {
    tasks.spawn_blocking(move || {
        Done::Said(match log_tail(&log) {
            Ok(lines) => format!("the end of {log}:\n{}", lines.join("\n")),
            Err(error) => format!("the log could not be read: {error} (no_job_log)"),
        })
    });
}

fn log_tail(log: &str) -> std::io::Result<Vec<String>> {
    use std::io::{Read as _, Seek as _, SeekFrom};
    let mut file = std::fs::File::open(log)?;
    let len = file.metadata()?.len();
    file.seek(SeekFrom::Start(len.saturating_sub(JOB_TAIL_BYTES)))?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<&str> = text.lines().collect();
    let tail = lines
        .get(lines.len().saturating_sub(JOB_TAIL_LINES)..)
        .unwrap_or_default();
    Ok(tail.iter().map(|line| (*line).to_owned()).collect())
}

fn woke(controller: &mut Controller, session: &Session) {
    controller.letter_due();
    let Some(jobs) = session.jobs() else {
        return;
    };
    controller.jobs_now(jobs.list(session.id()));
    controller.job_ended(jobs.news(session.id()));
}

async fn resumed(
    session: &Session,
    woken: bool,
    cancel: CancellationToken,
) -> Result<RunEnd, RunError> {
    if woken && let Some(end) = session.wake(cancel.clone()).await {
        return end;
    }
    session.resume_run(cancel).await
}

#[expect(
    clippy::too_many_arguments,
    reason = "act dispatches controller actions against the runtime handles in one place"
)]
fn act(
    controller: &mut Controller,
    terminal: &mut Terminal,
    lend: &mut Lend<'_>,
    reading: &mut Inputs,
    now: Now,
    tasks: &mut Tasks,
    session: &Session,
    saved: &Saved,
) -> Result<(), ChatError> {
    let context = controller.planned();
    let nudge = saved.fixed.todo_nudge.nudge();
    woke(controller, session);
    for action in controller.actions() {
        match action {
            Action::Prompt { text, cancel } => {
                let (session, placed) = (session.clone(), saved.placed.clone());
                let here = saved.place();
                tasks.spawn(async move {
                    let run = async {
                        ready(&placed, &session, context, nudge).await?;
                        let notes = situation::notes(&session, &here, Attention::Attended).await?;
                        session
                            .prompt(UserInput::typed(text).noted(notes), cancel.clone())
                            .await
                    };
                    Done::Run(Box::pin(with_grace(run, cancel.clone())).await)
                });
            }
            Action::Resume { cancel, woken } => {
                let (session, placed) = (session.clone(), saved.placed.clone());
                tasks.spawn(async move {
                    let run = async {
                        ready(&placed, &session, context, nudge).await?;
                        resumed(&session, woken, cancel.clone()).await
                    };
                    Done::Run(Box::pin(with_grace(run, cancel.clone())).await)
                });
            }
            Action::Shell { command, cancel } => {
                let session = session.clone();
                tasks.spawn(async move {
                    let run = session.run_command_outcome(&command, cancel.clone());
                    Done::Shell(with_grace(run, cancel).await)
                });
            }
            Action::Connect { engine, cancel } => {
                spawn_connect(tasks, session, saved, engine, cancel);
            }
            Action::Compact { cancel, limit } => {
                spawn_compact(tasks, session, saved, limit, cancel);
            }
            Action::Branch { at, name, leave } => {
                let session = session.clone();
                tasks.spawn(async move {
                    Done::Move(with_grace(session.branch(at, name), leave).await)
                });
            }
            Action::Switch { head, leave } => {
                let session = session.clone();
                tasks.spawn(
                    async move { Done::Move(with_grace(session.switch(&head), leave).await) },
                );
            }
            Action::RecordMode { mode, leave } => {
                let session = session.clone();
                tasks.spawn(async move {
                    Done::Move(with_grace(session.record_mode(mode), leave).await)
                });
            }
            Action::Refresh {
                moved,
                card,
                held,
                full,
            } => spawn_refresh(
                tasks,
                session,
                RefreshAsk {
                    moved,
                    card,
                    held,
                    full,
                },
            ),
            Action::List { current, sent } => {
                let saved = saved.clone();
                tasks.spawn(async move { Done::Listed(saved.list(current, sent).await) });
            }
            Action::Files => read_files(tasks, saved),
            Action::Memory => read_memory(tasks, saved),
            Action::Server { after_miss } => read_server(tasks, saved, after_miss),
            Action::EditTodo { edit } => edit_todo(tasks, session, edit),
            Action::ReadBranch => read_branch(tasks, saved),
            Action::ReadHistory => {
                let (store, key) = (Arc::clone(&saved.store), saved.history_key());
                tasks.spawn(
                    async move { Done::History(store.read_history(&key, HISTORY_LIMIT).await) },
                );
            }
            Action::Remember { lines } => {
                let (store, key) = (Arc::clone(&saved.store), saved.history_key());
                tasks.spawn_write(async move { keep(&store, &key, &lines).await });
            }
            Action::Open {
                session: admitted,
                engine_holds,
            } => {
                let saved = saved.clone();
                tasks.spawn(async move {
                    Done::Opened(open_in_chat(&saved, admitted, engine_holds).await)
                });
            }
            Action::New => {
                let saved = saved.clone();
                tasks.spawn(async move { Done::Made(make(&saved).await) });
            }
            Action::Bytes(written) => {
                write_terminal(terminal, written.bytes(), controller, reading, now)?;
            }
            Action::Tell(word) => tell(lend, tasks, word),
            Action::Jobs(ask) => jobs_asked(tasks, session, ask),
            Action::Edit { given, line, erase } => {
                lend.input.ask();
                lend.hand.ask(Pending { given, line, erase });
            }
        }
    }
    fire_notifies(controller, session);
    Ok(())
}

fn fire_notifies(controller: &mut Controller, session: &Session) {
    for (kind, session_name, reason) in controller.take_notifies() {
        session.notify_detached(kind, session_name, &reason);
    }
}

fn spawn_compact(
    tasks: &mut Tasks,
    session: &Session,
    saved: &Saved,
    limit: Option<tongs_core::units::Tokens>,
    cancel: CancellationToken,
) {
    let (session, placed) = (session.clone(), saved.placed.clone());
    tasks.spawn(async move {
        let run = async {
            placed.keep(&session).await?;
            session.compact(limit, cancel.clone()).await
        };
        Done::Run(with_grace(run, cancel.clone()).await)
    });
}

fn read_files(tasks: &mut Tasks, saved: &Saved) {
    let work = saved.work.clone();
    tasks.spawn(async move {
        Done::Files(list_work_files(&work, WalkBounds::MENTION, &CancellationToken::new()).await)
    });
}

struct RefreshAsk {
    moved: Option<Moved>,
    card: bool,
    held: bool,
    full: bool,
}

fn spawn_refresh(tasks: &mut Tasks, session: &Session, ask: RefreshAsk) {
    match session.snapshot() {
        Ok(snapshot) => {
            if !ask.full && ask.moved.is_none() && !ask.card && !snapshot.is_hydrated() {
                let result = live_refreshed(&snapshot);
                tasks.spawn(async move { Done::Refresh(Ok(Box::new(result))) });
            } else {
                tasks.spawn(async move {
                    Done::Refresh(
                        refresh_full(snapshot, ask.moved, ask.card, ask.held)
                            .await
                            .map(Box::new),
                    )
                });
            }
        }
        Err(error) => tasks.spawn(async move { Done::Refresh(Err(error)) }),
    }
}

fn spawn_connect(
    tasks: &mut Tasks,
    session: &Session,
    saved: &Saved,
    engine: String,
    cancel: CancellationToken,
) {
    let session = session.clone();
    let saved = saved.clone();
    tasks.spawn(async move {
        let still_on = saved.placed.chosen().unwrap_or("the engine it started on");
        let run = engines::switch(
            &saved.engines,
            &saved.harness,
            &session,
            &engine,
            still_on,
            &cancel,
        );
        Done::Connected(Box::pin(with_grace(run, cancel.clone())).await)
    });
}

fn edit_todo(tasks: &mut Tasks, session: &Session, edit: TodoEdit) {
    let session = session.clone();
    tasks.spawn(async move {
        let edited = session.edit_todo(edit.clone()).await;
        Done::Todo(edited.map(|list| (edit, list)))
    });
}

fn read_memory(tasks: &mut Tasks, saved: &Saved) {
    let notebook = saved.fixed.memory.clone();
    tasks.spawn_blocking(move || Done::Memory(shown(notebook.as_deref())));
}

fn read_server(tasks: &mut Tasks, saved: &Saved, missed: bool) {
    let aim = saved.aim.clone();
    tasks.spawn(async move { Done::Server(crate::server::rows_after(&aim, missed).await) });
}

fn read_branch(tasks: &mut Tasks, saved: &Saved) {
    let root = PathBuf::from(&saved.fixed.root);
    tasks.spawn(async move { Done::Branch(Branch::read(&root).await) });
}

async fn keep(store: &DirStore, key: &HistoryKey, lines: &[String]) -> Result<usize, StoreError> {
    let mut too_long = 0;
    for line in lines {
        match store.append_history(key, line).await? {
            Appended::Written => {}
            Appended::TooLong { .. } => too_long += 1,
        }
    }
    Ok(too_long)
}

fn tell(lend: &mut Lend<'_>, tasks: &mut Tasks, word: Word) {
    match &*lend.hand {
        Hand::Out(words) => {
            // WHY: the run of the editor ended, and a word for it is what its end already answers.
            words.send(word).ok();
        }
        Hand::Parking(_) => {
            *lend.hand = Hand::None;
            lend.input.withdraw();
            let outcome = Outcome::Unavailable {
                reason: "the chat was asked to end before the terminal was handed over".to_owned(),
            };
            tasks.spawn(async move { Done::Edited(outcome) });
        }
        Hand::None => {}
    }
}

const fn parting(outcome: &Outcome) -> Parting {
    match outcome {
        Outcome::Killed { .. } => Parting::Abrupt,
        Outcome::Replaced(_)
        | Outcome::Unchanged
        | Outcome::Empty
        | Outcome::TooLarge { .. }
        | Outcome::NotText
        | Outcome::Failed { .. }
        | Outcome::NotStarted { .. }
        | Outcome::File { .. }
        | Outcome::Unavailable { .. } => Parting::Clean,
    }
}

fn parked_for_editor(
    answer: Parked,
    hand: &mut Hand,
    terminal: &mut Terminal,
    tasks: &mut Tasks,
    editing: &Editing,
) -> Result<(), ChatError> {
    match answer {
        Parked::Yes(stopped) => {
            if let Hand::Parking(pending) = mem::replace(hand, Hand::None) {
                *hand = hand_over(terminal, tasks, editing, pending, stopped)?;
            }
            Ok(())
        }
        Parked::Ended => Err(ChatError::Input(std::io::Error::other(
            "the input thread ended",
        ))),
    }
}

fn take_back(terminal: &mut Terminal, input: &Input, outcome: &Outcome) -> Result<(), ChatError> {
    let back = terminal
        .take_back(parting(outcome))
        .map_err(ChatError::Terminal)?;
    input.resume(back);
    Ok(())
}

fn hand_over(
    terminal: &mut Terminal,
    tasks: &mut Tasks,
    editing: &Editing,
    pending: Pending,
    stopped: Stopped,
) -> Result<Hand, ChatError> {
    let Pending { given, line, erase } = pending;
    match terminal.hand_over(stopped, &erase) {
        Ok(()) => {}
        Err(Handover::Terminal(error)) => return Err(ChatError::Terminal(error)),
        Err(refused @ (Handover::NotHeld | Handover::NotHandedOver | Handover::OnAltScreen)) => {
            let outcome = Outcome::Unavailable {
                reason: refused.to_string(),
            };
            tasks.spawn(async move { Done::Edited(outcome) });
            return Ok(Hand::None);
        }
    }
    #[expect(
        clippy::disallowed_methods,
        reason = "a person's key presses, a few a second: the chat's key loop must never wait on a running editor (R20)"
    )]
    let (words, mut heard) = mpsc::unbounded_channel();
    let (dir, holder) = (editing.dir.clone(), editing.holder);
    let spawn = Spawn {
        person: editing.person.clone(),
    };
    tasks.spawn(async move {
        Done::Edited(editor::session(&spawn, &line, dir, holder, given, &mut heard).await)
    });
    Ok(Hand::Out(words))
}

mod grace;
mod tasks;
#[cfg(test)]
mod tests;
