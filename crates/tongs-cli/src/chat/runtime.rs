//! The chat's loop: the one place with the terminal, the clock and the run's task. It waits on whichever comes first
//! (a signal, a key, a core event, the approver's question, the run's end, a frame or tick falling due), hands it to
//! the [`Controller`], carries out the actions it returns and draws at most one frame a turn of the loop.
//!
//! ```text
//!   input thread ──Msg──▶┐                         ┌─▶ Session::prompt / resume_run (JoinSet task, its token)
//!   session events ─────▶│                         ├─▶ Session::branch / switch (JoinSet task)
//!   approver's asks ────▶├─▶ Controller ─actions──▶┼─▶ Session::tree + prices (JoinSet blocking task)
//!   tasks' ends ────────▶│     (no I/O)            ├─▶ the saved sessions read, one opened or made (JoinSet task)
//!   signals, timers ────▶┘                         └─▶ bytes ─▶ Terminal (one write a frame)
//! ```
//!
//! A session opened from the list, or made by `/new`, takes the open one's place: the loop reads its events from then on, and the one it
//! left is dropped with its lock. Who can hold that lock is a matter of types and of one rule. A job (a run, a resume,
//! a branch, a switch) is the only task that holds a [`Session`] handle, and [`Controller`] opens nothing while a job
//! is out. A read of the session (the tree, its prices, the card) works on a [`Snapshot`], an owned copy of one state
//! of the journal with no handle on the session, so no read, finished or not, keeps a dropped session locked.
//!
//! The run is a task beside the loop on the runtime's one thread: the loop reads its events as they come and fires
//! its token, and nothing the loop does waits on the network. Every event the run sent before its future returned is
//! read before its end is handled, so the last row is on screen before the turn is called over. A run that has not
//! ended [`QUIT_GRACE`] after its token fired is dropped by its own task ([`with_grace`]), so its end is the run's and
//! no other task's, and nothing else the loop sees moves that grace. A move out when the chat is quit gets the same
//! grace from the quit. The loop's task set ([`Tasks`]) has no way to abort a task: each ends by itself.
//!
//! The person's editor takes the terminal in a fixed order, one step per event of the loop, none of them a wait the loop
//! sits in. **Out:** the controller asks ([`Action::Edit`]) and the loop asks the input thread to stop reading
//! ([`Input::ask`]), the screen staying as it is; when the thread answers ([`Input::parked`]; it has by then read and dropped
//! everything the terminal had delivered) the terminal is handed over ([`Terminal::hand_over`]) and the editor is
//! started on its own task. A thread that cannot answer (blocked in a read of a sequence the terminal cut in two) keeps
//! the loop waiting for its answer, not for the thread: signals, the run and the clock go on, and a signal that ends
//! the chat withdraws the request, and the editor is never started. **Back:** the editor's task ends, the terminal is
//! taken back ([`Terminal::take_back`]), and only then is the input thread resumed ([`Input::resume`]), so nothing the
//! thread reads is read in the editor's terminal. While the editor is out the loop tells it what the chat is asked
//! ([`Action::Tell`]): a signal that ends the chat is passed on to the editor's process, and a second one kills it.

use std::future::Future;
use std::mem;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::select;
use tokio::sync::mpsc;
use tokio::time::sleep;
use tongs_core::compaction::Upkeep;
use tongs_core::engine::CancellationToken;
use tongs_core::events::{EventStream, Refusal};
use tongs_core::hooks::SessionEndReason;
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
use tongs_core::tools::{ModeSeat, ToolError, WalkBounds, WorkFiles, list_work_files};
use tongs_core::wire::ReasoningRule;
use tongs_core::workfolder::WorkFolder;
use tongs_tui::{
    Config, Depth, HISTORY_LIMIT, Held, HookListing, Keys, Mono, Motion, Notify, SandboxShown,
    Scheme, Show, Theme,
};

use self::grace::{Graced, with_grace};
pub(crate) use self::tasks::Flushed;
use self::tasks::Tasks;
use super::approver::Ask;
use super::context::{Context, Window};
use super::controller::{Action, Controller, Finish, Opening, Wake};
use super::editor::{self, CommandLine, Editing, Outcome, Spawn, Word};
use super::engines::{self, Connected, Engines, Placed};
use super::listing::{Listing, listing};
use super::map::Now;
use super::memory::shown;
use super::restore::{self, Replay};
#[cfg(debug_assertions)]
use super::term::Seam;
use super::term::{self, Handover, Input, Parked, Parting, Read, Stamped, Stopped, Terminal};
use super::tree::{Moved, Refreshed, elsewhere, live_refreshed, refreshed, reopened_held};
use super::workspace::{Branch, Workspace};
use super::{ChatError, Start};
use crate::app::project::{self, Project};
use crate::args::{ChatArgs, ProjectFile};
use crate::config::{History, KeyboardProbe, Listed, Overview, Resolved, TodoNudge, listed};
use crate::effort::Settled;
use crate::exit::Exit;
use crate::language::Language;
use crate::mail::{Mail, ReadFrom};
use crate::mcp::{InSession, Servers, SessionTools};
use crate::sessions::Admitted;
use crate::signals::Signals;
use crate::situation::{self, Also, Attention, Today, Where};
use crate::system::{self, Base, Parts};

/// How long a run whose token fired (a stop, a quit) may take to end before its future is dropped (the journal is
/// repaired at the next open, design §6.2).
// PIN(2026-12-09): design value: a running command's group gets the executor's 2 s grace before its kill, and the
// cancel's `partial` entry is one synced write; 5 s covers both with room.
const QUIT_GRACE: Duration = Duration::from_secs(5);

/// How many terminal messages may wait for the loop: the input thread blocks when the loop falls this far behind.
// PIN(2026-12-09): design value; a paste is one message, so 256 is seconds of the fastest typing.
const INPUT_QUEUE: usize = 256;

/// The chat's two clocks: the UI's, counted from `base` at the loop's start, and the wall clock.
struct Clock {
    start: Instant,
    base: Mono,
}

impl Clock {
    /// The clocks at the loop's start: the UI's instant 0 is now.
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

    /// The UI's instant of `at`, which the input thread read on the same monotonic clock.
    fn mono_at(&self, at: Instant) -> Mono {
        let elapsed =
            u64::try_from(at.saturating_duration_since(self.start).as_millis()).unwrap_or(u64::MAX);
        Mono(self.base.0.saturating_add(elapsed))
    }
}

/// Milliseconds since the epoch by the wall clock.
#[expect(
    clippy::disallowed_methods,
    reason = "the stamp of a wait the chat shows; no journal entry depends on it (R18)"
)]
fn unix_now() -> u64 {
    // R4 reason: a wall clock before the epoch is a broken machine; its waits are then stamped as at the epoch.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The saved sessions: what lists them and opens one.
#[derive(Clone)]
pub(crate) struct Saved {
    /// The harness the chat's sessions are opened through.
    pub(crate) harness: Harness,
    /// The journals' store.
    pub(crate) store: Arc<DirStore>,
    /// Where the chat stands on its engines: the engine the list's prices are against, the name `/model` says it is on,
    /// and what the line the chat ends with repeats. A request sent in any session is preceded by putting the session on
    /// this engine ([`Placed::keep`]).
    pub(crate) placed: Placed,
    /// The engines of the config file a move can go to, each resolved as the chat started.
    pub(crate) engines: Arc<Engines>,
    /// The folders the list admits sessions to: it offers only the sessions started in the first, and each is admitted
    /// to these, so a session chosen in it is opened with these granted.
    pub(crate) work: WorkFolder,
    /// What the chat settled before it took the terminal and a new session in this folder needs again.
    pub(crate) fixed: Fixed,
    /// The MCP servers of this process: their tools are in `fixed.tools` and the harness's registry, frozen; this is
    /// what says how each started, to `/mcp` and to the row about a reopened session's tools that are not here.
    pub(crate) servers: Arc<Servers>,
    /// The seat of the permission mode, which every session's gate reads; none when the chat has no tools.
    pub(crate) mode: Option<Arc<ModeSeat>>,
    /// What the status rule says of the sandbox: nothing while it works or was asked off, the named reason when the
    /// machine could not give it.
    pub(crate) sandbox: SandboxShown,
}

/// What the chat settled before it took the terminal: how a new session in this folder is made as the first was, and
/// the engines the config names.
#[derive(Clone)]
pub(crate) struct Fixed {
    /// Whether a new session reads the folder's project file.
    pub(crate) project: ProjectFile,
    /// What chooses a new session's system text: the flag or the file's `system`, else the default.
    pub(crate) system: system::Source,
    /// The work folder's root, where the project file is looked for, and the place note's folder.
    pub(crate) root: String,
    /// Where the date of a new session's place note comes from.
    pub(crate) today: Today,
    /// The reply language a new session is told, as the start's flag or the file said it.
    pub(crate) language: Option<Language>,
    /// The names of the tools a new session is granted.
    pub(crate) tools: Vec<String>,
    /// The engines the config file names, for `/model`.
    pub(crate) engines: Vec<String>,
    /// What the file says of the engine's context window and when to compact.
    pub(crate) context: Context,
    /// Whether a new session sends reasoning back: the rule of the engine the chat is on, which a move brings with it.
    pub(crate) reasoning: ReasoningRule,
    /// The reasoning effort a new session asks for: the start's flag or the file's, then each move's own engine entry's.
    pub(crate) effort: Settled,
    /// Whether the prompts sent are kept in the project's history file.
    pub(crate) history: History,
    /// The notes files, when memory is on: a new session's first message reads them into a note.
    pub(crate) memory: Option<Arc<Notebook>>,
    /// Whether a new session's place note shows the work folder's top level.
    pub(crate) overview: Overview,
    /// Whether a run the model ends with todo items left asks it once more.
    pub(crate) todo_nudge: TodoNudge,
    /// What the chat shows: `show` of the file, or everything.
    pub(crate) show: Show,
    /// The settings in force as `/config` lists them, with where each came from.
    pub(crate) entries: Vec<Listed>,
    /// What the tools are given beyond the defaults, which a new session's place note names.
    pub(crate) also: Also,
    /// The inbox and the outbox the flags named: a session the chat opens later reads the inbox from its end.
    pub(crate) mail: Mail,
    /// The Agent Skills discovered at chat start, matching the frozen `skill` tool registered on the harness.
    pub(crate) skills: Arc<SkillCatalog>,
    /// Why skills are off for this chat, or `None` when enabled (for `/skills`).
    pub(crate) skills_off: Option<String>,
    /// The lifecycle hooks listing for `/hooks`.
    pub(crate) hooks: HookListing,
    /// Stateful hook manager for `/hooks trust` and `/hooks untrust` live-swapping.
    pub(crate) hook_manager: Option<crate::hooks::project::HookManager>,
}

impl Fixed {
    /// What the chat settled from `args` and the config file, with the tools' `names` (the frozen list) and the folder's
    /// `root`.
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
    /// What the notes of a new session's first message are made from: the folder, the day, whether there are tools, and the
    /// notes files when memory is on.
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

    /// Whose prompt history this chat keeps: the work folder's root, as the chat names it.
    fn history_key(&self) -> HistoryKey {
        HistoryKey::of_folder(&self.fixed.root)
    }

    /// The engine in force is the host's fact before it is the screen's: when `finish` says the chat moved, the list's
    /// prices, the next session and the line the chat ends with read the engine it moved to from here. `finish` is given
    /// back, for the controller.
    fn moved_by(&mut self, finish: Finish<Connected>) -> Finish<Connected> {
        if let Finish::Returned(Connected::Moved(moved)) = &finish {
            self.placed.moved_to(moved);
            self.fixed.reasoning = moved.reasoning;
            self.fixed.effort = moved.effort.clone();
        }
        finish
    }

    /// Every saved session but `current`, each read once, as the list shows them; `sent` as [`listing`] takes it.
    ///
    /// # Errors
    ///
    /// [`SessionError::Journal`] when the store cannot list its sessions or the engine's facts cannot be read; a
    /// journal that cannot be read is counted, not an error.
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

/// Opens the admitted session with the folders it was admitted to granted, and the transcript it replays: the same for
/// `--session` and for a session chosen in the list. It takes no bare id and no folder of its own: the admission is the
/// folder check and the folder that check was made against, so the two cannot differ. `servers` says how the MCP tools
/// the session's header lists stand against the ones here now. `engine_holds` is whether the
/// engine may still hold what the session's journal says; the caller decides it
/// ([`held_by_engine`](super::tree::held_by_engine)) and this only carries it into the opening's picture. Opening writes
/// nothing: the session's journal is made to say which engine it runs on before its first request ([`Placed::keep`]).
///
/// # Errors
///
/// What [`Harness::open_session_with`] refuses: [`SessionError::Locked`] while another client has it open,
/// [`SessionError::HeldHere`] while this process does, its journal's errors.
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
    // The header is the session's tool list and is never made again: an MCP tool it lists that this process has no tool
    // for stays in it, and a call to it fails as `unknown_tool`; an MCP tool this process has that it does not list is
    // never offered to the model in it; one whose description or schema is not the header's is called as it is now. The
    // person is told which, by server, after the transcript, and `/mcp` reads the same facts.
    let tools = InSession::new(
        session.tool_names()?,
        session.changed_tools()?,
        session.unavailable_tools()?,
    );
    replay.say(&servers.session_rows(&tools));
    replay.tools = SessionTools::Saved(Box::new(tools));
    // The opening's picture and its resume card read one price: what the engine holds of this session now, with its
    // floor gone once the chat sent the engine another session's request.
    let held = reopened_held(&session, engine_holds).await?;
    Ok((session, replay, held))
}

/// [`open`] for a session opened inside the running chat: it then reads the inbox the chat reads, from where the session's
/// journal left off when it read that file, else from the file's end (a session made without `tell` under `--outbox` is
/// said so in a row, since its model cannot use it); and it asks what the engine the chat is on is declared to take
/// ([`crate::effort::carry`]), and a row after the transcript says when it cannot ask for what the session carried.
///
/// # Errors
///
/// What [`open`] and [`Mail::attach`] refuse, and [`SessionError::Busy`] where a call of the session is running, which one
/// just opened has none.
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
    if let Some(row) = saved.fixed.mail.tell_row(&session) {
        replay.say(&[row]);
    }
    Ok((session, replay, held))
}

/// A new session in this folder, made as the chat's first was: the project file is read now (the new session's header
/// takes its text, and the file may have changed since the chat began) and the session made on `saved`'s harness.
///
/// # Errors
///
/// A [`Refusal`] naming the project file that cannot be used or the session that cannot be made; nothing was made, and
/// the session open stays as it is.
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
    // The files are read on the blocking pool: the loop's one thread does not wait on the disk. The setting's file is read
    // again, as the project file is: a new session starts from what they hold now.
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
    // Which file the new session's text came from is said as the first screen of a chat says it: the file may have
    // changed since the chat began.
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
    // A new session in a chat that reads an inbox starts at the file's end: what was written before it opened was for the
    // sessions that were open then.
    mail.attach(&session, ReadFrom::End)
        .await
        .map_err(|error| Refusal::of(&error.to_string()))?;
    Ok((session, replay))
}

/// What the UI looks like, as far as it is known before the terminal is taken: the terminal's size and the person's
/// settings. The UI's [`Config`] also needs how the terminal reports keys, which only the taken terminal can say, so
/// the one way from a `Look` to a `Config` ([`Look::config`]) takes it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Look {
    /// Terminal width in columns.
    pub(crate) cols: u16,
    /// Terminal height in rows.
    pub(crate) rows: u16,
    /// The colour theme.
    pub(crate) theme: Theme,
    /// The colour scheme.
    pub(crate) scheme: Scheme,
    /// How many colours the terminal has.
    pub(crate) depth: Depth,
    /// Whether things move.
    pub(crate) motion: Motion,
    /// How the person wants to be called back to the window.
    pub(crate) notify: Notify,
    /// Whether the terminal is asked about the keyboard protocol at start, and for how long.
    pub(crate) keyboard_probe: KeyboardProbe,
}

impl Look {
    /// The UI's configuration on a terminal that reports keys as `keys`.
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

/// The longest the chat's end waits for the history write that is out.
// PIN(2026-12-11): design value. A write is one bounded line under a lock held for that line alone, so the wait is
// the disk's; two seconds is the longest a quit waits for one that does not answer.
pub(crate) const HISTORY_FLUSH: Duration = Duration::from_secs(2);

/// What the loop runs on.
pub(crate) struct Live<'a> {
    /// The signals that end the chat, listened for since before the engine was connected, so none falls between. The
    /// host lends them: it listens on after the loop, while the MCP servers are ended.
    pub(crate) signals: &'a mut Signals,
    /// The session the prompts run in.
    pub(crate) session: Session,
    /// The approver's questions.
    pub(crate) asks: mpsc::Receiver<Ask>,
    /// The UI's size, theme, colours and motion.
    pub(crate) look: Look,
    /// The person's editor and where its file goes.
    pub(crate) editing: Editing,
    /// The debug build's seam for the panic hook's pty test.
    #[cfg(debug_assertions)]
    pub(crate) seam: Seam,
    /// What the chat opens with.
    pub(crate) opening: Opening,
    /// The saved sessions, for the list.
    pub(crate) saved: Saved,
}

/// A task's end.
enum Done {
    /// A run's: it returned, or was dropped at the end of its grace after its token fired.
    Run(Graced<Result<RunEnd, RunError>>),
    /// A shell line's: the entry and whether a job it left in its background was stopped, or dropped at the end of its
    /// grace after its token fired.
    Shell(Graced<Result<CommandOutcome, CommandError>>),
    /// A switch's: how it went, or dropped at the end of its grace after its token fired.
    Connected(Graced<Connected>),
    /// A move's: it returned, or was dropped at the end of its grace after a quit.
    Move(Graced<Result<(), SessionError>>),
    /// A refresh's.
    Refresh(Result<Box<Refreshed>, SessionError>),
    /// The list's read.
    Listed(Result<Listing, SessionError>),
    /// The work folder's files, walked for the `@` mention.
    Files(Result<WorkFiles, ToolError>),
    /// The notes files, read for `/memory`.
    Memory(Result<String, MemoryError>),
    /// The person's change of the todo list: the change and the list after it, or why it was not made.
    Todo(Result<(TodoEdit, TodoList), SessionError>),
    /// The work folder's branch, read again after a run or a shell line.
    Branch(Branch),
    /// The project's prompt history, read.
    History(Result<Recalled, StoreError>),
    /// A write of prompts to the project's history ended: how many were over the bound and not written.
    Remembered(Result<usize, StoreError>),
    /// An opening's: the session and its transcript.
    Opened(Result<(Session, Replay, Held), SessionError>),
    /// A new session's making: the session and its (empty) transcript, or why none was made.
    Made(Result<(Session, Replay), Refusal>),
    /// The person's editor session: what the file came back with. The terminal is still handed over; the loop takes it
    /// back.
    Edited(Outcome),
}

/// The editor that was asked for, before the input thread has stopped reading.
struct Pending {
    /// What the composer held: the file's text.
    given: String,
    /// The editor.
    line: CommandLine,
    /// The bytes that take the UI's live region off the screen.
    erase: Vec<u8>,
}

/// Where the person's editor stands. One at a time: the composer is lent while one is asked for or out, and takes no
/// second request.
enum Hand {
    /// No editor is asked for or out.
    None,
    /// The editor was asked for and the input thread was asked to stop reading: the terminal is still the chat's, and
    /// the loop waits for the thread's answer ([`Input::parked`]) like for any other event.
    Parking(Pending),
    /// The editor runs on the terminal: this is where the chat tells it what it was asked ([`Word`]).
    Out(mpsc::UnboundedSender<Word>),
}

impl Hand {
    /// The editor `pending` is asked for. Taken only when none is: the controller asks for one while the composer is
    /// not lent, so a second request finds the first, which keeps the terminal.
    fn ask(&mut self, pending: Pending) {
        if matches!(self, Hand::None) {
            *self = Hand::Parking(pending);
        }
    }
}

/// What the loop knows of the editor beside the terminal and the tasks.
struct Lend<'a> {
    /// The input thread, which stops reading while the editor has the terminal.
    input: &'a Input,
    /// Where the editor stands.
    hand: &'a mut Hand,
}

/// What the screen gets from one hydrated state of the journal: the tree, its prices and the card, all read off
/// `hydrated` (without `held`, every floor is gone). Pure, and it holds no session, so it runs on the blocking pool.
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

/// Runs `work` on tokio's blocking pool through a single type-erased `spawn_blocking` harness (R43).
async fn run_blocking<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    spawn_erased_blocking(Box::new(move || {
        // R4 reason: the caller may have cancelled and dropped `rx` while the blocking closure ran.
        drop(tx.send(work()));
    }));
    rx.await.ok()
}

#[inline(never)]
fn spawn_erased_blocking(work: Box<dyn FnOnce() + Send + 'static>) {
    drop(tokio::task::spawn_blocking(work));
}

/// Hydrates `snapshot` on demand (reloading any shed entries from the journal), then computes the full tree view and
/// switch prices on the blocking pool.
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

/// A tree read asked now, to be done later: `session`'s journal copied as one state, and the work of hydrating and
/// drawing it as a future that owns the copy and nothing of the session.
///
/// # Errors
///
/// [`SessionError::Busy`] while a run is on.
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

/// Whether the approver can still ask.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asks {
    /// Its sender is alive.
    Open,
    /// Every sender is gone: no question will come.
    Closed,
}

/// Reads every event already in the ring into the controller, as one wake taken at `now`.
fn drain(events: &mut EventStream, controller: &mut Controller, now: Now) {
    while let Some(event) = events.try_next() {
        controller.wake(Wake::Core(event), now);
    }
}

/// How a chat ended: the session open at the end (one chosen in the list may have taken the first's place), the engine of
/// the config file it moved to, how the loop ended, and whether the prompts it sent reached the history file.
pub(crate) struct Ended {
    /// The session open at the end.
    pub(crate) id: SessionId,
    /// The engine of the config file the chat moved to and ended on, when it moved.
    pub(crate) moved: Option<String>,
    /// How the loop ended.
    pub(crate) exit: Result<Exit, ChatError>,
    /// How the history writes the loop had not read came to ([`Flushed`]): said once the terminal is given back.
    pub(crate) history: Flushed,
}

/// Runs the chat until it is quit or a signal ends it; the terminal is given back on every way out. Returns how it
/// ended ([`Ended`]).
///
/// # Errors
///
/// The `exit` of the result is [`ChatError::Terminal`] when the terminal cannot be taken, written or given back;
/// [`ChatError::Input`] when it cannot be read; [`ChatError::Signals`]; [`ChatError::Task`] when a run's task failed
/// inside.
///
/// # Cancel safety
///
/// Not meant to be dropped: `main` blocks on it. Dropped, the terminal and the input thread are given back by their
/// guards and a run's future is dropped with its task set (the journal is repaired at the next open).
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
    } = live;
    let mut sources = Sources {
        signals,
        session,
        asks,
    };
    // The seam is a parameter of the debug build only, so the call is written for each build.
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

/// What the loop reads from and acts on: the signals that end the chat, the session open (one chosen in the list takes
/// its place), and the approver's questions.
struct Sources<'a> {
    signals: &'a mut Signals,
    session: Session,
    asks: mpsc::Receiver<Ask>,
}

/// The controller of a chat with what the host settled before the terminal was taken, open on `opening`.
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
    controller.workspace(workspace.clone());
    controller.engines(
        saved.fixed.engines.clone(),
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
    controller.open(opening);
    controller
}

/// What the work folder holds for the status line, and `opening` with a row for each part of it that could not be read.
async fn workspace_of(saved: &Saved, mut opening: Opening) -> (Workspace, Opening) {
    let workspace = Workspace::read(Path::new(&saved.fixed.root), saved.fixed.project).await;
    opening.notes.extend(workspace.notes());
    (workspace, opening)
}

/// The loop of [`run`], on the session of `sources` until one chosen in the list takes its place: how it ended and how
/// the history writes it had not read came to. A chat whose terminal could not be taken wrote nothing.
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
    } = sources;
    let mut events = session.events();
    let (workspace, opening) = workspace_of(saved, opening).await;
    // The terminal is taken before the controller is built: its answer to the keyboard question is a fact the UI's
    // configuration holds (the hint row names the key that adds a line from it). The clock starts after the question,
    // so the opening's first frame is at 0.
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
    let mut hand = Hand::None;
    let ended = loop {
        // First in the pass, so what the controller asked before the first wake (the tree's first read, and with it a
        // reopened session's card) does not wait for a key.
        let mut lend = Lend {
            input: &input,
            hand: &mut hand,
        };
        if let Err(error) = act(
            &mut controller,
            &mut terminal,
            &mut lend,
            &mut tasks,
            session,
            saved,
        ) {
            break Err(error);
        }
        let now = clock.now();
        if let Some(bytes) = controller.frame(now.mono)
            && let Err(error) = terminal.write(&bytes)
        {
            break Err(ChatError::Terminal(error));
        }
        if let Some(exit) = controller.ending() {
            break Ok(exit);
        }
        let wait = controller.wait(now.mono).map(Duration::from_millis);
        // Each arm reads the clock once, at the point the wake is taken, and hands it to the controller with the wake.
        select! {
            biased;
            exit = signals.next() => controller.wake(Wake::Signal(exit), clock.now()),
            read = keys.recv() => match read {
                Some(Ok(Stamped { message, at })) => {
                    controller.wake(Wake::Input { message, at: clock.mono_at(at) }, clock.now());
                }
                Some(Err(error)) => break Err(ChatError::Input(error)),
                None => break Err(ChatError::Input(std::io::Error::other("the input thread ended"))),
            },
            event = events.next() => {
                if let Some(event) = event {
                    let now = clock.now();
                    controller.wake(Wake::Core(event), now);
                    drain(&mut events, &mut controller, now);
                }
            },
            ask = asks.recv(), if asking == Asks::Open => match ask {
                Some(ask) => controller.wake(Wake::Ask(ask), clock.now()),
                None => asking = Asks::Closed,
            },
            joined = tasks.join_next(), if !tasks.is_empty() => {
                let now = clock.now();
                // The core sends a move's `Branched` or `HeadSwitched` before the move returns, so this drain hands it
                // to the controller before `move_done` reads it.
                drain(&mut events, &mut controller, now);
                match joined {
                    Some(Ok(Done::Opened(result))) => {
                        let mapped =
                            map_opened(result, session, &mut events, &mut controller, clock.now())
                                .await;
                        controller.wake(Wake::Opened(mapped), now);
                    }
                    Some(Ok(Done::Made(result))) => {
                        let mapped =
                            map_made(result, session, &mut events, &mut controller, clock.now())
                                .await;
                        controller.wake(Wake::Made(mapped), now);
                    }
                    Some(Ok(Done::Edited(outcome))) => {
                        // The terminal first, the input thread after: what the thread reads from here is read in the chat's
                        // terminal, and the terminal's answers to the modes just set are among it.
                        hand = Hand::None;
                        if let Err(error) = take_back(&mut terminal, &input, &outcome) {
                            break Err(error);
                        }
                        controller.wake(Wake::Edited { outcome, size: term::size().ok() }, now);
                    }
                    Some(Ok(other)) => wake_task(other, saved, &mut controller, now),
                    // Nothing aborts a task while the loop runs: a join error is a task that failed inside.
                    Some(Err(error)) => break Err(ChatError::Task(error)),
                    None => {}
                }
            },
            parked = input.parked(), if matches!(hand, Hand::Parking(_)) => {
                if let Err(error) = parked_for_editor(parked, &mut hand, &mut terminal, &mut tasks, editing) {
                    break Err(error);
                }
            },
            () = sleep(wait.unwrap_or_default()), if wait.is_some() => controller.wake(Wake::Timer, clock.now()),
        }
    };
    // The prompts the chat sent are on the disk before it ends: the write that is out, and each chained behind it, is
    // waited for, so a command typed and a quit pressed at once does not lose the line. How they came to is said by the
    // host once the terminal is given back ([`Flushed::line`]).
    let history = tasks.writes_done(HISTORY_FLUSH).await;
    let ended = first_cause(ended, &mut tasks);
    // Tasks go first: an editor still running (the chat ends on an error while it has the terminal) is killed before the
    // UI's last bytes are written to a terminal it is not drawing on.
    drop(tasks);
    end_and_drain(
        session,
        SessionEndReason::Exit,
        &mut events,
        &mut controller,
        clock.now(),
    )
    .await;
    let last = controller.finish();
    let given = terminal.give_back(&last).map_err(ChatError::Terminal);
    // Closed first, so the input thread is never left blocked on a full queue when it is stopped.
    keys.close();
    input.stop();
    (ended.and_then(|exit| given.map(|()| exit)), history)
}

/// Delivers a finished background task that needs no session switch or terminal hand-back into `controller`.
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
        Done::Todo(edited) => controller.wake(Wake::Todo(edited), now),
        Done::Branch(branch) => controller.wake(Wake::Branch(branch), now),
        Done::History(result) => controller.wake(Wake::History(result), now),
        Done::Remembered(result) => controller.wake(Wake::Remembered(result), now),
        Done::Opened(_) | Done::Made(_) | Done::Edited(_) => {}
    }
}

/// Puts `taken` (the session a move opened or made) in the chat's place, and gives the stream of its events, which the loop
/// reads from now on.
fn adopt(session: &mut Session, taken: Session) -> EventStream {
    *session = taken;
    session.events()
}

/// Handles a finished session-open task: runs `session_end` on the old session, adopts the new one, and maps the result.
async fn map_opened(
    result: Result<(Session, Replay, Held), SessionError>,
    session: &mut Session,
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) -> Result<(SessionId, Replay, Held), SessionError> {
    let (opened, replay, held) = result?;
    Ok((
        switch_to(session, opened, events, controller, now).await,
        replay,
        held,
    ))
}

/// Handles a finished `/new` session task: runs `session_end` on the old session, adopts the new one, and maps the result.
async fn map_made(
    result: Result<(Session, Replay), Refusal>,
    session: &mut Session,
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) -> Result<(SessionId, Replay), Refusal> {
    let (made, replay) = result?;
    Ok((
        switch_to(session, made, events, controller, now).await,
        replay,
    ))
}

/// Fires `session_end` hooks on `session` (bounded) and drains any resulting hook events into `controller`.
async fn end_and_drain(
    session: &Session,
    reason: SessionEndReason,
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) {
    end_session_bounded(session, reason).await;
    drain(events, controller, now);
}

/// Fires `session_end` (`Switched`) on the current session, drains any resulting hook events, adopts `taken`, and
/// returns the adopted session's id.
async fn switch_to(
    session: &mut Session,
    taken: Session,
    events: &mut EventStream,
    controller: &mut Controller,
    now: Now,
) -> SessionId {
    end_and_drain(session, SessionEndReason::Switched, events, controller, now).await;
    *events = adopt(session, taken);
    session.id()
}

/// Fires `session_end` hooks on `session` bounded by [`QUIT_GRACE`] so quitting or switching sessions never hangs.
async fn end_session_bounded(session: &Session, reason: SessionEndReason) {
    let cancel = CancellationToken::new();
    let timer = cancel.clone();
    let stopper = tokio::spawn(async move {
        sleep(QUIT_GRACE).await;
        timer.cancel();
    });
    // R4 reason: session_end hooks are observe-only; a busy/closed session cannot run them, and any hook failure
    // is emitted on the session's event stream.
    drop(session.end_session(reason, cancel).await);
    stopper.abort();
}

/// The error the chat ends with: `ended`, unless it is only the consequence of a panic. A panic gives the terminal back
/// from its hook, so the loop's next write is refused ([`ChatError::is_given_back`]); that refusal can come before the
/// loop has read the panicked task's end, and it would then be printed in place of the cause. When a task has panicked,
/// its end is the first cause and is the one returned; when none has (the panic was on another thread, or no task's),
/// the refusal stands, and it names a panic.
fn first_cause(ended: Result<Exit, ChatError>, tasks: &mut Tasks) -> Result<Exit, ChatError> {
    match ended {
        Err(error) if error.is_given_back() => Err(tasks.panicked().map_or(error, ChatError::Task)),
        other => other,
    }
}

/// Readies `session` for a run: on the engine the chat is on, compacting its own tool loop as the chat's policy says
/// when the run begins (design §8, "Inside a run"), and asking the model once more about todo items left as the file's
/// `todo_nudge` says.
async fn ready(
    placed: &Placed,
    session: &Session,
    upkeep: Upkeep,
    nudge: Nudge,
) -> Result<(), RunError> {
    placed.keep(session).await?;
    session.set_upkeep(upkeep)?;
    session.set_todo_nudge(nudge)
}

/// Carries out the controller's actions.
fn act(
    controller: &mut Controller,
    terminal: &mut Terminal,
    lend: &mut Lend<'_>,
    tasks: &mut Tasks,
    session: &Session,
    saved: &Saved,
) -> Result<(), ChatError> {
    let upkeep = controller.upkeep();
    let nudge = saved.fixed.todo_nudge.nudge();
    for action in controller.actions() {
        match action {
            // Every request is preceded by the one rule that keeps the journal's last `engine` entry true: the session is
            // put on the engine the chat is on, which writes an entry when its last one does not say so. The summary
            // request of a compaction is one of them: the engine that wrote the summary is the one the journal names.
            Action::Prompt { text, cancel } => {
                let (session, placed) = (session.clone(), saved.placed.clone());
                let here = saved.place();
                tasks.spawn(async move {
                    let run = async {
                        ready(&placed, &session, upkeep, nudge).await?;
                        // The notes the path is owed go before the message, written in the same run: the first message of
                        // a new session carries its place, and a message after an unattended run says a person is back.
                        let notes = situation::notes(&session, &here, Attention::Attended).await?;
                        session
                            .prompt(UserInput::typed(text).noted(notes), cancel.clone())
                            .await
                    };
                    // The prompt's future holds the whole run's state, the images of a request with it: 16 480 B at the
                    // 2026-12-12 merge of the image input, 96 B over the lint's 16 384 B (`clippy::large_futures`), so it
                    // is boxed here, once a turn, where it is spawned.
                    Done::Run(Box::pin(with_grace(run, cancel.clone())).await)
                });
            }
            Action::Resume { cancel } => {
                let (session, placed) = (session.clone(), saved.placed.clone());
                tasks.spawn(async move {
                    let run = async {
                        ready(&placed, &session, upkeep, nudge).await?;
                        session.resume_run(cancel.clone()).await
                    };
                    // As the prompt's: the run's state is 16 600 B at the 2026-12-12 merge of the turn limit, over the lint's
                    // 16 384 B (`clippy::large_futures`), so it is boxed once a resume, where it is spawned.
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
            Action::Bytes(written) => terminal
                .write(written.bytes())
                .map_err(ChatError::Terminal)?,
            Action::Tell(word) => tell(lend, tasks, word),
            Action::Edit { given, line, erase } => {
                // The input thread stops reading first; the terminal is handed over when it has.
                lend.input.ask();
                lend.hand.ask(Pending { given, line, erase });
            }
        }
    }
    fire_notifies(controller, session);
    Ok(())
}

/// Fires any detached `notify` hooks queued by `controller` without delaying the chat loop.
fn fire_notifies(controller: &mut Controller, session: &Session) {
    for (kind, session_name, reason) in controller.take_notifies() {
        session.notify_detached(kind, session_name, &reason);
    }
}

/// Spawns a compaction run on `session`, ensuring the journal names the current engine first.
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

/// Lists work-folder files for `@` mentions beside the loop.
fn read_files(tasks: &mut Tasks, saved: &Saved) {
    let work = saved.work.clone();
    tasks.spawn(async move {
        // The token is never fired: the walk ends when it has, or with the loop's end, when its future is
        // dropped and the walk's own flag is set.
        Done::Files(list_work_files(&work, WalkBounds::MENTION, &CancellationToken::new()).await)
    });
}

/// Parameters for one tree refresh task spawned from [`act`].
struct RefreshAsk {
    moved: Option<Moved>,
    card: bool,
    held: bool,
    full: bool,
}

/// Spawns a bounded in-memory live-window refresh when `/tree` is closed on a shed session, else a full hydrated
/// refresh on the blocking pool.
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

/// The move to another engine of the config file (`/model NAME`) as a task: the connect, the harness holding the engine,
/// and the session moved onto it, with the grace of a cancel.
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

/// Records the person's change of the todo list in the session's journal; the end is [`Done::Todo`].
fn edit_todo(tasks: &mut Tasks, session: &Session, edit: TodoEdit) {
    let session = session.clone();
    tasks.spawn(async move {
        let edited = session.edit_todo(edit.clone()).await;
        Done::Todo(edited.map(|list| (edit, list)))
    });
}

/// Reads the notes files for `/memory` on the blocking pool; the end is [`Done::Memory`].
fn read_memory(tasks: &mut Tasks, saved: &Saved) {
    let notebook = saved.fixed.memory.clone();
    tasks.spawn_blocking(move || Done::Memory(shown(notebook.as_deref())));
}

/// Reads the work folder's git branch again beside the loop: a turn may have changed it (a checkout the model ran, a
/// shell line), and the status line names it. One small file; the end is [`Done::Branch`].
fn read_branch(tasks: &mut Tasks, saved: &Saved) {
    let root = PathBuf::from(&saved.fixed.root);
    tasks.spawn(async move { Done::Branch(Branch::read(&root).await) });
}

/// Appends `lines` to the history of `key`, oldest first, stopping at the first write that fails; how many were over the
/// bound and so not written.
///
/// # Errors
///
/// The [`StoreError`] of the first append that failed: the lines after it were not tried.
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

/// Tells the editor `word`. With the editor out it is sent to the task that runs it (a word for an editor that ended
/// already is what the word wanted). With the editor only asked for and the input thread not yet stopped, the request is
/// withdrawn: the thread reads again, the editor is never started, and its end is an editor session that came back at
/// once.
fn tell(lend: &mut Lend<'_>, tasks: &mut Tasks, word: Word) {
    match &*lend.hand {
        Hand::Out(words) => {
            // R4 reason: the run of the editor ended, and a word for it is what its end already answers.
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

/// How the editor that ended with `outcome` parted from the terminal: by itself unless a signal ended it or its end is
/// not known.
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

/// The input thread answered the request to stop reading: the terminal is handed over and the editor started. A thread
/// that ended instead (its reader failed) is the chat's end.
///
/// # Errors
///
/// [`ChatError::Input`] when the thread ended; [`ChatError::Terminal`] as [`hand_over`] has it.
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

/// The editor ended with `outcome`: the terminal is taken back, then the input thread resumed. A terminal that was not
/// handed over (the hand-over was refused or withdrawn) has nothing to take back.
///
/// # Errors
///
/// [`ChatError::Terminal`] when the terminal failed, which has given it back.
fn take_back(terminal: &mut Terminal, input: &Input, outcome: &Outcome) -> Result<(), ChatError> {
    let back = terminal
        .take_back(parting(outcome))
        .map_err(ChatError::Terminal)?;
    input.resume(back);
    Ok(())
}

/// Hands the terminal over for the editor, the input thread having stopped reading: the UI's region is taken off the
/// screen, the modes are undone and raw mode left ([`Terminal::hand_over`]), and the editor is started on its own task,
/// where the chat's words reach it. A hand-over the terminal refuses by name (not held, on the alternate screen) is not
/// the chat's end: it is an editor session that came back at once, `Unavailable` (`edit_unavailable`), and the
/// controller says so.
///
/// # Errors
///
/// [`ChatError::Terminal`] when the terminal failed, which has given it back.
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
