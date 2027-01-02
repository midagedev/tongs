mod job;
mod lending;

use std::fmt::{Display, Write as _};
use std::mem;
use std::sync::Arc;
use std::time::Duration;

use tongs_core::engine::CancellationToken;
use tongs_core::entry::HeadName;
use tongs_core::events::{CallOutcome, Event, HookOutcome, Refusal, RunStart, TurnEnd};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::memory::MemoryError;
use tongs_core::run::{
    CommandError, CommandOutcome, RunEnd, RunError, SessionError, Stop as CoreStop,
};
use tongs_core::speed::{Ledger, Requested};
use tongs_core::store::{Recalled, StoreError};
use tongs_core::todo::{TodoEdit, TodoList};
use tongs_core::tools::{
    AllPermit, ApprovalMode, Decision, JobEnd, JobView, ModeSeat, Recorded,
    STOPPED_BACKGROUND_NOTICE, ToolError, Which, WorkFiles,
};
use tongs_core::units::Tokens as CoreTokens;
use tongs_tui::program_status::ProgramStatus;
use tongs_tui::title;
use tongs_tui::{
    Config, Decision as UiDecision, Effect, Engine, Held, HookListing, JobLine, JobLineEnd, Key,
    KeyCode, Mono, MoveKind, Msg, NodeId, Notice, Notify, Pacer, Row, SandboxShown, Scheme,
    SessionId as CardId, Show, ShowKey, SkillCommand, SkillListing, StartFacts, State, Stop,
    TodoChange, TodoSwitch, Tokens, Ui, UiEvent, copy_to_clipboard, opens_editor,
};

pub(crate) use self::job::Unworked;
use self::job::{
    Behind, By, Cancel, Doing, Draw, Edit, Errand, ForList, Hold, Job, Keyed, Leaving, List, Move,
    Out, Owed, Question, Reads, Recording, Request, Run, Shows, Start, Taking, Then, Waiting, Want,
};
use self::job::{Drafted, Place, Typed, drafted};
pub(crate) use self::lending::Written;
use self::lending::{Lending, Told};
use super::Began;
use super::approver::Ask;
use super::composing::{files_event, history_events, kept_event};
use super::context::Context;
use super::editor::{CommandLine, Editor, Outcome, Passed, Word};
use super::engines::Connected;
use super::keys::{self, Facts, Picked, Route, TreeKey};
use super::letters::{Letters, Post};
use super::listing::Listing;
use super::map::{
    Chat, Mapper, Now, Running, StopOf, core_mode, mode_not_recorded, mode_refused, mode_reopened,
    move_read_event, named_last, near, refusal_of, refusal_texts, start_note, ui_mode,
};

use super::memory::memory_event;
use super::restore::{Replay, shell_ran_event};
use super::todo;
use super::tree::{Moved, PathImages, Refreshed, Shown, Target, elsewhere, held_by_engine, kept};
use super::workspace::{Branch, Workspace};
use crate::config::{History, Listed, chat_text, settable, show_key};
use crate::exit::Exit;
use crate::mcp::{Off, Servers, SessionTools};
use crate::served::ServedAs;
use crate::sessions::Admitted;
use crate::speed;

// PIN(2026-12-09): design value, design §11.4 ("capped near 60 a second"); the same cap as tongs-tui's demo runtime.
pub(crate) const FRAME_MS: u64 = 16;

const REJECTED: &str = "the person at the terminal rejected it";

const NEW_SESSION: &str = "new session · the old one stays in /sessions";

fn mode_is(seat: &ModeSeat, mode: ApprovalMode) -> UiEvent {
    UiEvent::ModeIs {
        mode: ui_mode(mode),
        all_allowed: seat.permit() == AllPermit::Granted,
    }
}

const READ_OUT: &str =
    "a tree read was still out when the chat ended, and the chat does not wait for a read";

const DROPPED: &str =
    "the move the chat waited behind did not end within its grace after the quit and was dropped";

#[derive(Debug)]
pub(crate) enum JobsAsk {
    Stop(Which),
    Log(String),
    Tail { number: u64, log: String },
    Move,
}

#[derive(Debug)]
pub(crate) enum Action {
    Prompt {
        text: String,
        cancel: CancellationToken,
    },
    Resume {
        cancel: CancellationToken,
        woken: bool,
    },
    Compact {
        cancel: CancellationToken,
        limit: Option<CoreTokens>,
    },
    Connect {
        engine: String,
        cancel: CancellationToken,
    },
    Shell {
        command: String,
        cancel: CancellationToken,
    },
    Branch {
        at: EntryId,
        name: HeadName,
        leave: CancellationToken,
    },
    Switch {
        head: HeadName,
        leave: CancellationToken,
    },
    RecordMode {
        mode: ApprovalMode,
        leave: CancellationToken,
    },
    Refresh {
        moved: Option<Moved>,
        card: bool,
        held: bool,
        full: bool,
    },
    List {
        current: SessionId,
        sent: Option<SessionId>,
    },
    Open {
        session: Admitted,
        engine_holds: bool,
    },
    New,
    Files,
    Memory,
    Server {
        after_miss: bool,
    },
    EditTodo {
        edit: TodoEdit,
    },
    ReadBranch,
    ReadHistory,
    Remember {
        lines: Vec<String>,
    },
    Bytes(Written),
    Tell(Word),
    Jobs(JobsAsk),
    Edit {
        given: String,
        line: CommandLine,
        erase: Vec<u8>,
    },
}

impl Action {
    const fn runs(&self) -> bool {
        match self {
            Action::Prompt { .. }
            | Action::Resume { .. }
            | Action::Compact { .. }
            | Action::Shell { .. }
            | Action::Connect { .. } => true,
            Action::Branch { .. }
            | Action::Switch { .. }
            | Action::RecordMode { .. }
            | Action::Refresh { .. }
            | Action::List { .. }
            | Action::Open { .. }
            | Action::New
            | Action::Files
            | Action::Memory
            | Action::Server { .. }
            | Action::EditTodo { .. }
            | Action::ReadBranch
            | Action::ReadHistory
            | Action::Remember { .. }
            | Action::Bytes(_)
            | Action::Tell(_)
            | Action::Jobs(_)
            | Action::Edit { .. } => false,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Finish<T> {
    Returned(T),
    Dropped,
}

enum Moving {
    Switch(HeadName),
    Branch { at: EntryId, name: HeadName },
}

enum Begin {
    Message(String),
    Again,
    Woken,
    Compaction(By),
}

enum Quit {
    Waits,
    Leaves,
    Ends,
}

#[derive(Clone, Copy)]
enum Edits {
    Go,
    Drop,
}

enum Inbox<'a> {
    Now,
    Waits(&'a mut Waiting),
    Shut,
}

#[derive(Clone, Debug)]
pub(crate) struct Header {
    pub(crate) model: String,
    pub(crate) engine: String,
    pub(crate) folder: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    First(Option<ApprovalMode>),
    Later,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModeKept {
    Same,
    Owed,
}

impl Header {
    fn moved_to(self, moved: &super::engines::Moved) -> Self {
        Self {
            model: moved.engine.served_model.as_str().to_owned(),
            engine: moved.served_by.clone(),
            folder: self.folder,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Opening {
    pub(crate) session: SessionId,
    pub(crate) header: Header,
    pub(crate) began: Began,
    pub(crate) home: Option<String>,
    pub(crate) replay: Replay,
    pub(crate) info: Vec<String>,
    pub(crate) notes: Vec<String>,
    pub(crate) start_mode: Option<ApprovalMode>,
}

#[derive(Debug)]
struct Here {
    mapper: Mapper,
    shown: Shown,
    tip: Option<EntryId>,
    paying: Option<Owed>,
    listed: Vec<Admitted>,
    read: TreeRead,
    tools: SessionTools,
    prompt: Option<CoreTokens>,
    images: PathImages,
    speeds: Ledger,
    last_missed: bool,
    speed_run: u32,
    tree_shed: bool,
    served: ServedAs,
}

#[derive(Debug, Default)]
enum TreeRead {
    #[default]
    Not,
    Failed(UiEvent),
    Read,
}

impl Here {
    fn new(home: Option<String>) -> Self {
        Self {
            mapper: Mapper::new(home).with_todo(todo::TodoCalls::Listed),
            shown: Shown::default(),
            tip: None,
            paying: None,
            listed: Vec::new(),
            read: TreeRead::Not,
            tools: SessionTools::Made,
            prompt: None,
            images: PathImages::default(),
            speeds: Ledger::new(),
            last_missed: false,
            speed_run: 0,
            tree_shed: false,
            served: ServedAs::default(),
        }
    }
}

#[derive(Debug)]
pub(crate) enum Wake {
    Signal(Exit),
    Input {
        message: Msg,
        at: Mono,
    },
    Core(Event),
    Ask(Ask),
    Run(Finish<Result<RunEnd, RunError>>),
    Shell(Finish<Result<CommandOutcome, CommandError>>),
    Connected(Finish<Connected>),
    Move(Finish<Result<(), SessionError>>),
    Refreshed(Result<Box<Refreshed>, SessionError>),
    Listed(Result<Listing, SessionError>),
    Opened(Result<(SessionId, Replay, Held), SessionError>),
    Made(Result<(SessionId, Replay), Refusal>),
    Files(Result<WorkFiles, ToolError>),
    Memory(Result<String, MemoryError>),
    Server(String),
    Said(String),
    Letter,
    Tail {
        number: u64,
        lines: Vec<String>,
    },
    Todo(Result<(TodoEdit, TodoList), SessionError>),
    History(Result<Recalled, StoreError>),
    Remembered(Result<usize, StoreError>),
    Edited {
        outcome: Outcome,
        size: Option<(u16, u16)>,
    },
    Branch(Branch),
    Timer,
}

impl Wake {
    const fn at(&self, now: Now) -> Mono {
        match self {
            Wake::Input { at, .. } => *at,
            Wake::Signal(_)
            | Wake::Core(_)
            | Wake::Ask(_)
            | Wake::Run(_)
            | Wake::Shell(_)
            | Wake::Connected(_)
            | Wake::Move(_)
            | Wake::Refreshed(_)
            | Wake::Listed(_)
            | Wake::Opened(_)
            | Wake::Made(_)
            | Wake::Files(_)
            | Wake::Memory(_)
            | Wake::Server(_)
            | Wake::Said(_)
            | Wake::Letter
            | Wake::Tail { .. }
            | Wake::Todo(_)
            | Wake::History(_)
            | Wake::Remembered(_)
            | Wake::Edited { .. }
            | Wake::Branch(_)
            | Wake::Timer => now.mono,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Controller {
    ui: Ui,
    pacer: Pacer,
    here: Here,
    out: Out,
    actions: Vec<Action>,
    scratch: Vec<UiEvent>,
    shift: u64,
    last: Mono,
    header: Option<Header>,
    start: Option<StartFacts>,
    home: Option<String>,
    current: Option<SessionId>,
    sent: Option<SessionId>,
    terminal: Lending,
    editor: Editor,
    notify: Notify,
    todo: TodoSwitch,
    notices: Vec<Notice>,
    pending_notifies: Vec<(tongs_core::hooks::NotifyKind, String, String)>,
    servers: Arc<Servers>,
    skills: SkillListing,
    hooks: HookListing,
    hook_manager: Option<crate::hooks::project::HookManager>,
    context: Context,
    history: History,
    mode: Option<Arc<ModeSeat>>,
    chosen: Show,
    chosen_here: Vec<ShowKey>,
    entries: Vec<Listed>,
    budget: Option<String>,
    workspace: Workspace,
    titled: Titled,
    reported: Option<ProgramStatus>,
    jobs: Vec<JobView>,
    jobs_shown: Vec<JobLine>,
    jobs_told: bool,
    woken_for: u64,
    post: Post,
}

#[derive(Debug, Default)]
struct Titled {
    written: Option<String>,
    first: Option<String>,
}

impl Controller {
    pub(crate) fn new(config: Config) -> Self {
        Self {
            ui: Ui::new(config),
            pacer: Pacer::new(FRAME_MS),
            here: Here::new(None),
            out: Out::default(),
            actions: Vec::new(),
            scratch: Vec::new(),
            shift: 0,
            last: Mono(0),
            header: None,
            start: None,
            home: None,
            current: None,
            sent: None,
            terminal: Lending::Ours,
            editor: Editor::Unset,
            notify: Notify::default(),
            todo: TodoSwitch::Off,
            notices: Vec::new(),
            pending_notifies: Vec::new(),
            servers: Arc::new(Servers::off(Off::NoMcp)),
            skills: SkillListing::default(),
            hooks: HookListing::default(),
            hook_manager: None,
            context: Context::Unknown,
            history: History::Off,
            mode: None,
            chosen: Show::default(),
            chosen_here: Vec::new(),
            entries: Vec::new(),
            budget: None,
            workspace: Workspace::unread(),
            titled: Titled::default(),
            reported: None,
            jobs: Vec::new(),
            jobs_shown: Vec::new(),
            jobs_told: false,
            woken_for: 0,
            post: Post::default(),
        }
    }

    pub(crate) fn scheme(&mut self, scheme: Scheme) {
        self.show(UiEvent::SchemeIs { scheme });
    }

    pub(crate) fn skills(&mut self, commands: Vec<SkillCommand>, listing: SkillListing) {
        self.skills = listing;
        self.show(UiEvent::Skills { skills: commands });
    }

    pub(crate) fn hooks(&mut self, listing: HookListing) {
        self.hooks = listing;
    }

    pub(crate) fn hook_manager(&mut self, manager: crate::hooks::project::HookManager) {
        self.hooks = manager.listing();
        self.post = manager.letters().map(Letters::post).unwrap_or_default();
        self.hook_manager = Some(manager);
    }

    fn manage_project_hooks(&mut self, trust: bool, confirm_hash: Option<&str>) {
        let Some(manager) = &mut self.hook_manager else {
            self.show(UiEvent::Info {
                text: "no repository hooks manager is active in this chat".to_owned(),
            });
            return;
        };
        let outcome = if trust {
            manager.trust_project(confirm_hash)
        } else {
            manager.untrust_project()
        };
        match outcome {
            Ok(lines) => {
                self.hooks = manager.listing();
                for text in lines {
                    self.show(UiEvent::Info { text });
                }
            }
            Err(why) => {
                self.show(UiEvent::Info {
                    text: format!("hooks: {why}"),
                });
            }
        }
    }

    pub(crate) fn work_folder(&mut self, root: &str) {
        self.ui.work_folder(root);
    }

    pub(crate) fn workspace(&mut self, read: Workspace) {
        self.told_workspace(read);
    }

    fn branch_read(&mut self, branch: Branch) {
        let read = Workspace {
            branch,
            project: self.workspace.project.clone(),
        };
        if read.branch != self.workspace.branch
            && let Some(row) = read.branch.note()
        {
            self.told([refusal_of(&Refusal::of(&row))]);
        }
        self.told_workspace(read);
    }

    fn told_workspace(&mut self, read: Workspace) {
        let names = read.names();
        if names != self.workspace.names() {
            self.told([UiEvent::WorkspaceInfo {
                git_branch: names.branch,
                project_file: names.project_file,
            }]);
        }
        self.workspace = read;
    }

    pub(crate) fn shown(&mut self, show: Show, entries: Vec<Listed>) {
        self.chosen = show;
        self.entries = entries;
        self.show(UiEvent::ShowIs { show });
    }

    fn set(&mut self, key: &str, value: &str) {
        let choice = match settable(key) {
            Ok(choice) => choice,
            Err((reason, next_step)) => {
                self.show(UiEvent::SetRefused { reason, next_step });
                return;
            }
        };
        let path = show_key(choice);
        let made = match self.chosen.set(choice, value) {
            Ok(made) => made,
            Err(why) => {
                self.show(UiEvent::SetRefused {
                    reason: format!("`{value}` is not a value of `{path}`"),
                    next_step: why.to_owned(),
                });
                return;
            }
        };
        self.chosen = made;
        if !self.chosen_here.contains(&choice) {
            self.chosen_here.push(choice);
        }
        let now = made.value(choice);
        self.show(UiEvent::ShowIs { show: made });
        self.show(UiEvent::SetDone {
            text: format!(
                "{path} is {now} in this chat only; the file is not written (`tongs config set {path} {now}` writes it)"
            ),
        });
    }

    pub(crate) fn history(&mut self, history: History) {
        self.history = history;
        match history {
            History::On => {
                self.actions.push(Action::ReadHistory);
                self.show(UiEvent::HistoryReading);
            }
            History::Off => {}
        }
    }

    pub(crate) fn modes(&mut self, seat: Arc<ModeSeat>) {
        self.mode = Some(seat);
    }

    pub(crate) fn servers(&mut self, servers: Arc<Servers>) {
        self.servers = servers;
    }

    pub(crate) fn editor(&mut self, editor: Editor) {
        self.editor = editor;
    }

    pub(crate) fn notify(&mut self, notify: Notify) {
        self.notify = notify;
    }

    pub(crate) fn todo(&mut self, names: &[String]) {
        self.todo = if names.iter().any(|name| todo::is_todo(name)) {
            TodoSwitch::On
        } else {
            TodoSwitch::Off
        };
    }

    pub(crate) const fn planned(&self) -> Context {
        self.context
    }

    pub(crate) fn context(&mut self, context: Context) {
        self.context = context;
    }

    pub(crate) fn sandbox(&mut self, shown: SandboxShown) {
        self.show(UiEvent::SandboxIs { shown });
    }

    pub(crate) fn start_facts(&mut self, facts: StartFacts) {
        self.start = Some(facts);
    }

    pub(crate) fn engines(&mut self, engines: Vec<Engine>, chosen: Option<String>) {
        self.show(UiEvent::Engines { engines, chosen });
    }

    pub(crate) fn open(&mut self, opening: Opening) {
        self.home = opening.home;
        self.header = Some(opening.header);
        self.enter(
            opening.session,
            opening.replay,
            opening.began,
            Mono(0),
            Entry::First(opening.start_mode),
        );
        for text in opening.info {
            self.show(UiEvent::Info { text });
        }
        for row in &opening.notes {
            self.show(start_note(row));
        }
    }

    fn enter(
        &mut self,
        session: SessionId,
        mut replay: Replay,
        began: Began,
        at: Mono,
        entry: Entry,
    ) {
        let (held, resumed) = match began {
            Began::New => (Held::Empty, false),
            Began::Reopened(held) => (held, true),
        };
        self.current = Some(session);
        self.titled.first = None;
        self.here = Here::new(self.home.clone());
        self.context = self.context.armed();
        self.here.tools = std::mem::take(&mut replay.tools);
        self.budget = replay.budget.take();
        let (mode_rows, mode_kept) = self.mode_opened(replay.mode, entry);
        if let Some(facts) = &self.start {
            let facts = StartFacts {
                mode: self.mode.as_ref().map(|seat| ui_mode(seat.get())),
                ..facts.clone()
            };
            self.show(UiEvent::StartsWith { facts });
        }
        if let Some(Header {
            model,
            engine,
            folder,
        }) = self.header.clone()
        {
            self.show(UiEvent::Opened {
                model,
                engine,
                folder,
                held,
            });
        }
        let todo = match &self.here.tools {
            SessionTools::Made => self.todo,
            SessionTools::Saved(saved) if saved.offers(tongs_core::todo::TOOL) => self.todo,
            SessionTools::Saved(_) => TodoSwitch::Off,
        };
        self.show(UiEvent::Todo {
            change: TodoChange::Is { switch: todo },
        });
        self.play(replay, at);
        for row in mode_rows {
            self.show(row);
        }
        if mode_kept == ModeKept::Owed {
            self.owe_mode();
        }
        self.refresh(Request::plain(resumed, resumed));
    }

    fn mode_opened(&self, recorded: Recorded, entry: Entry) -> (Vec<UiEvent>, ModeKept) {
        let Some(seat) = &self.mode else {
            return (Vec::new(), ModeKept::Same);
        };
        let mut rows = Vec::new();
        let mut kept = ModeKept::Same;
        match entry {
            Entry::First(Some(mode)) => match seat.set(mode) {
                Ok(()) => {
                    if recorded.mode() != mode {
                        kept = ModeKept::Owed;
                    }
                }
                Err(error) => rows.push(mode_refused(error)),
            },
            Entry::First(None) => {
                if let Recorded::Was(recorded) = recorded {
                    rows.extend(mode_reopened(seat.reopen(recorded)));
                }
            }
            Entry::Later => {}
        }
        rows.push(mode_is(seat, seat.get()));
        (rows, kept)
    }

    fn cycle_mode(&mut self) {
        let Some(seat) = self.mode.clone() else {
            self.bell();
            return;
        };
        let mode = seat.cycle();
        self.show(mode_is(&seat, mode));
        self.owe_mode();
    }

    fn set_mode(&mut self, mode: ApprovalMode) {
        let Some(seat) = self.mode.clone() else {
            self.bell();
            return;
        };
        match seat.set(mode) {
            Ok(()) => {
                self.show(mode_is(&seat, seat.get()));
                self.owe_mode();
            }
            Err(error) => self.show(mode_refused(error)),
        }
    }

    fn play(&mut self, replay: Replay, at: Mono) {
        self.list_starts(replay.todo.clone());
        let base = self.local(at).0;
        for message in replay.messages {
            let message = if let Msg::Tick { at } = message {
                Msg::Tick {
                    at: Mono(base.saturating_add(at.0)),
                }
            } else {
                message
            };
            drop(self.pacer.replay(&mut self.ui, message));
        }
        self.shift = self.shift.saturating_add(replay.end.0.saturating_add(1));
        self.pacer.mark_dirty();
    }

    fn list_starts(&mut self, list: tongs_tui::TodoList) {
        self.show(UiEvent::Todo {
            change: TodoChange::Now { list },
        });
    }

    const fn local(&self, at: Mono) -> Mono {
        Mono(at.0.saturating_add(self.shift))
    }

    pub(crate) fn facts(&self) -> Facts {
        let tree = match (self.ui.tree_selection(), self.ui.state().tree_chosen()) {
            (Some(_), Some(chosen)) => Some(Picked::Chosen(chosen)),
            (Some(here), None) => Some(Picked::Here(here)),
            (None, Some(_) | None) => None,
        };
        let unread = match (&self.here.read, &self.out) {
            (TreeRead::Failed(_), Out::Live(lanes)) => match lanes.reads {
                Reads::Idle => !self.ui.holds_keys() && !self.ui.state().is_running(),
                Reads::Out { .. } | Reads::Owed(_) => false,
            },
            (TreeRead::Not | TreeRead::Read, Out::Live(_))
            | (
                TreeRead::Not | TreeRead::Failed(_) | TreeRead::Read,
                Out::Open(_) | Out::Ended(_),
            ) => false,
        };
        Facts {
            tree,
            turn: self.out.turn(),
            tree_key: if unread {
                TreeKey::Unread
            } else {
                TreeKey::Opens
            },
        }
    }

    pub(crate) fn wake(&mut self, wake: Wake, now: Now) {
        self.clock(wake.at(now));
        match wake {
            Wake::Input { message, at } => self.apply(Typed { message, at }),
            Wake::Signal(exit) => self.signal(exit),
            Wake::Timer | Wake::Letter => {}
            Wake::Core(event) => self.core(&event, now),
            Wake::Ask(ask) => self.ask(ask),
            Wake::Run(finish) => self.run_done(finish),
            Wake::Shell(finish) => self.shell_done(finish),
            Wake::Connected(finish) => self.connected(finish),
            Wake::Move(Finish::Returned(result)) => self.move_done(result),
            Wake::Move(Finish::Dropped) => self.move_dropped(),
            Wake::Refreshed(result) => self.refreshed(result.map(|refreshed| *refreshed)),
            Wake::Listed(result) => self.listed(result),
            Wake::Opened(result) => self.opened(result),
            Wake::Made(result) => self.made(result),
            Wake::Files(result) => self.told([files_event(result)]),
            Wake::Memory(result) => self.told([memory_event(result)]),
            Wake::Server(text) => self.show(UiEvent::ConfigListed { text }),
            Wake::Said(text) => self.show(UiEvent::SetDone { text }),
            Wake::Tail { number, lines } => self.show(UiEvent::JobTail { number, lines }),
            Wake::Todo(edited) => self.told([todo::edited_event(edited)]),
            Wake::History(result) => self.told(history_events(result)),
            Wake::Remembered(result) => self.told(kept_event(result)),
            Wake::Branch(branch) => self.branch_read(branch),
            Wake::Edited { outcome, size } => self.edited(outcome, size),
        }
    }

    fn signal(&mut self, exit: Exit) {
        match (self.terminal, exit) {
            (Lending::Lent(_), Exit::Interrupted) => {}
            (Lending::Lent(told), exit) => {
                self.quit(exit);
                self.tell(told, exit);
            }
            (Lending::Ours, exit) => self.quit(exit),
        }
    }

    fn tell(&mut self, told: Told, exit: Exit) {
        let word = match (told, Passed::of(exit)) {
            (Told::Nothing, Some(passed)) => {
                self.terminal = Lending::Lent(Told::Passed);
                Word::Pass(passed)
            }
            (Told::Passed, Some(_)) => Word::Kill,
            (Told::Nothing | Told::Passed, None) => return,
        };
        self.actions.push(Action::Tell(word));
    }

    fn edited(&mut self, outcome: Outcome, size: Option<(u16, u16)>) {
        self.terminal = Lending::Ours;
        if let Some((cols, rows)) = size {
            drop(self.ui.apply(Msg::Resize { cols, rows }));
        }
        self.show(UiEvent::Edited {
            edited: outcome.edited(),
        });
        self.titled.written = None;
        self.reported = None;
        self.pacer.mark_dirty();
    }

    fn open_editor(&mut self, text: String) {
        match self.editor.line() {
            Ok(line) => {
                let line = line.clone();
                let erase = self.ui.suspend();
                self.terminal = Lending::Lent(Told::Nothing);
                self.actions.push(Action::Edit {
                    given: text,
                    line,
                    erase,
                });
            }
            Err(edited) => self.show(UiEvent::Edited { edited }),
        }
    }

    fn is_editors(&self, typed: &Typed) -> bool {
        match (&typed.message, self.terminal) {
            (Msg::Key(_) | Msg::Paste { .. }, Lending::Lent(_)) => true,
            (
                Msg::Key(_)
                | Msg::Paste { .. }
                | Msg::Event(_)
                | Msg::Resize { .. }
                | Msg::Tick { .. }
                | Msg::Focus { .. },
                Lending::Ours,
            )
            | (
                Msg::Event(_) | Msg::Resize { .. } | Msg::Tick { .. } | Msg::Focus { .. },
                Lending::Lent(_),
            ) => false,
        }
    }

    fn clock(&mut self, now: Mono) {
        self.last = self.last.max(now);
        let now = self.local(now);
        self.pacer.clock(&mut self.ui, now);
        let due = self.ui.due();
        self.effects(due);
    }

    fn inbox(&mut self) -> Inbox<'_> {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.hold {
                Hold::Nothing => Inbox::Now,
                Hold::Drawn(waiting) | Hold::Tree(waiting) | Hold::Asked { waiting, .. } => {
                    Inbox::Waits(waiting)
                }
            },
            Out::Open(waiting) => Inbox::Waits(waiting),
            Out::Ended(_) => Inbox::Shut,
        }
    }

    fn apply(&mut self, typed: Typed) {
        if self.is_editors(&typed) {
            return;
        }
        let quits = self.quits(&typed);
        match (self.inbox(), quits) {
            (Inbox::Now, false | true) => {}
            (Inbox::Waits(waiting), false) => {
                waiting.push(typed);
                return;
            }
            (Inbox::Waits(waiting), true) if waiting.edits() => {
                waiting.push(typed);
                return;
            }
            (Inbox::Waits(_), true) => {
                self.quit(Exit::Ok);
                self.pacer.mark_dirty();
                return;
            }
            (Inbox::Shut, false | true) => return,
        }
        match self.for_list(&typed) {
            Keyed::Passes => {}
            Keyed::Held => return,
        }
        let route = match &typed.message {
            Msg::Key(key) => keys::route(*key, self.facts()),
            Msg::Paste { .. }
            | Msg::Event(_)
            | Msg::Resize { .. }
            | Msg::Tick { .. }
            | Msg::Focus { .. } => Route::Ui,
        };
        self.routed(typed, route);
    }

    fn routed(&mut self, typed: Typed, route: Route) {
        let was_open = self.ui.state().tree_open();
        let asked_at = typed.at;
        match route {
            Route::Ui => {
                let at = self.local(typed.at);
                let effects = self.pacer.input(&mut self.ui, typed.message, at);
                self.effects(effects);
            }
            Route::Retry(picked) => {
                drop(self.ui.apply(Msg::Key(Key::plain(KeyCode::Esc))));
                self.retry_at(picked);
            }
            Route::Quit => self.quit(Exit::Ok),
            Route::Unread => {
                if let TreeRead::Failed(row) = &self.here.read {
                    self.show(row.clone());
                }
            }
        }
        if !was_open && self.ui.state().tree_open() && self.here.tree_shed {
            self.open_once_whole(asked_at);
        }
        self.pacer.mark_dirty();
    }

    fn open_once_whole(&mut self, at: Mono) {
        let reading = match &mut self.out {
            Out::Live(lanes) if !lanes.job.holds() => {
                let mut waiting = Waiting::default();
                waiting.push(Typed {
                    message: Msg::Key(Key::ctrl('t')),
                    at,
                });
                lanes.hold = Hold::Tree(waiting);
                matches!(lanes.reads, Reads::Out { .. })
            }
            Out::Live(_) | Out::Open(_) | Out::Ended(_) => {
                self.refresh(Request::full());
                return;
            }
        };
        drop(self.ui.apply(Msg::Key(Key::plain(KeyCode::Esc))));
        if !reading {
            self.refresh(Request::full());
        }
    }

    fn hold_open_tree(&mut self) -> bool {
        if !self.ui.state().tree_open() {
            return false;
        }
        let Out::Live(lanes) = &mut self.out else {
            return false;
        };
        if lanes.job.holds() {
            return false;
        }
        match &lanes.hold {
            Hold::Nothing => {
                lanes.hold = Hold::Tree(Waiting::default());
                true
            }
            Hold::Tree(_) => true,
            Hold::Drawn(_) | Hold::Asked { .. } => false,
        }
    }

    fn refresh_after_job(&mut self) {
        self.refresh(Request::plain(false, self.ui.state().tree_open()));
        if self.here.tree_shed {
            self.hold_open_tree();
        }
    }

    fn tree_asked(&mut self) {
        let key = Key::ctrl('t');
        let route = keys::route(key, self.facts());
        let typed = Typed {
            message: Msg::Key(key),
            at: self.last,
        };
        self.routed(typed, route);
    }

    fn quits(&self, typed: &Typed) -> bool {
        match &typed.message {
            Msg::Key(key) => {
                keys::route(*key, self.facts()) == Route::Quit
                    || self.ui.state().quits_at(*key, typed.at)
            }
            Msg::Event(_)
            | Msg::Paste { .. }
            | Msg::Resize { .. }
            | Msg::Tick { .. }
            | Msg::Focus { .. } => false,
        }
    }

    fn for_list(&mut self, typed: &Typed) -> Keyed {
        let what = match &typed.message {
            Msg::Paste { .. } => ForList::Withdraws,
            Msg::Key(key) => self.list_reads(*key),
            Msg::Event(_) | Msg::Resize { .. } | Msg::Tick { .. } | Msg::Focus { .. } => {
                return Keyed::Passes;
            }
        };
        match &mut self.out {
            Out::Live(lanes) => {
                let (list, keyed) = mem::take(&mut lanes.list).key(what, typed.at);
                lanes.list = list;
                keyed
            }
            Out::Open(_) | Out::Ended(_) => Keyed::Passes,
        }
    }

    fn list_reads(&self, key: Key) -> ForList {
        if State::edits(key) {
            return ForList::Withdraws;
        }
        let browses = match key.code {
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End => true,
            KeyCode::Esc => return ForList::Withdraws,
            KeyCode::Char(_)
            | KeyCode::Enter
            | KeyCode::Backspace
            | KeyCode::Delete
            | KeyCode::Tab
            | KeyCode::Left
            | KeyCode::Right => false,
        };
        if browses && !self.ui.state().holds_keys() {
            ForList::Browses(key)
        } else {
            ForList::Passes
        }
    }

    fn release(&mut self, waiting: Waiting) {
        let mut held = waiting.into_typed();
        held.reverse();
        let mut rang = false;
        while let Some(typed) = held.pop() {
            match typed.message {
                Msg::Key(key) if self.ui.state().runs_command(key) => {
                    let mut kept = Waiting::default();
                    kept.push(typed);
                    while let Some(later) = held.pop() {
                        kept.push(later);
                    }
                    self.draft(kept, rang);
                    break;
                }
                Msg::Key(key) if opens_editor(key) => {
                    if !mem::replace(&mut rang, true) {
                        self.bell();
                    }
                }
                Msg::Key(_)
                | Msg::Paste { .. }
                | Msg::Event(_)
                | Msg::Resize { .. }
                | Msg::Tick { .. }
                | Msg::Focus { .. } => self.apply(typed),
            }
        }
        self.pacer.mark_dirty();
    }

    fn held_enter(&mut self, typed: &Typed, text_after: bool) -> bool {
        let Msg::Key(key) = typed.message else {
            return false;
        };
        if !text_after {
            return true;
        }
        if self.ui.state().sends(key) {
            self.apply(Typed {
                message: Msg::Key(Key::ctrl('j')),
                at: typed.at,
            });
        }
        false
    }

    fn held_interrupt(&mut self, typed: Typed) {
        if let Msg::Key(key) = typed.message
            && self.ui.state().interrupts(key)
        {
            self.apply(typed);
        }
    }

    fn draft(&mut self, waiting: Waiting, rang: bool) {
        self.draft_from(Place::Composer, waiting, rang);
    }

    fn draft_from(&mut self, mut place: Place, waiting: Waiting, rang: bool) {
        let held: Vec<(Typed, Drafted)> = waiting
            .into_typed()
            .into_iter()
            .map(|typed| {
                let (drafted, next) = drafted(&typed.message, place);
                place = next;
                (typed, drafted)
            })
            .collect();
        let mut follows = false;
        let mut text_after: Vec<bool> = held
            .iter()
            .rev()
            .map(|(_, drafted)| {
                let after = follows;
                follows = follows || *drafted == Drafted::Text;
                after
            })
            .collect();
        text_after.reverse();
        let mut vanished = false;
        for ((typed, drafted), text_after) in held.into_iter().zip(text_after) {
            match drafted {
                Drafted::Text | Drafted::Cursor | Drafted::Terminal => self.apply(typed),
                Drafted::Send => vanished |= self.held_enter(&typed, text_after),
                Drafted::Interrupt => self.held_interrupt(typed),
                Drafted::Dropped => {
                    vanished |= matches!(typed.message, Msg::Key(key) if opens_editor(key));
                }
            }
        }
        if vanished && !rang {
            self.bell();
        }
        self.pacer.mark_dirty();
    }

    fn release_drawn(&mut self) {
        if let Some(waiting) = self.take_drawn() {
            self.release(waiting);
        }
    }

    fn take_drawn(&mut self) -> Option<Waiting> {
        let Out::Live(lanes) = &mut self.out else {
            return None;
        };
        match mem::take(&mut lanes.hold) {
            Hold::Drawn(waiting) => Some(waiting),
            hold @ (Hold::Nothing | Hold::Tree(_) | Hold::Asked { .. }) => {
                lanes.hold = hold;
                None
            }
        }
    }

    fn take_for_tree(&mut self) -> Option<Waiting> {
        let Out::Live(lanes) = &mut self.out else {
            return None;
        };
        match mem::take(&mut lanes.hold) {
            Hold::Tree(waiting) => Some(waiting),
            hold @ (Hold::Nothing | Hold::Drawn(_) | Hold::Asked { .. }) => {
                lanes.hold = hold;
                None
            }
        }
    }

    fn told(&mut self, events: impl IntoIterator<Item = UiEvent>) {
        for event in events {
            self.show(event);
        }
    }

    fn show(&mut self, event: UiEvent) {
        let effects = self.pacer.replay(&mut self.ui, Msg::Event(event));
        self.effects(effects);
    }

    fn note_run_and_hooks(&mut self, event: &Event) {
        if let Event::TurnEnded {
            verdict: tongs_core::outcome::Verdict::Missed { .. },
            ..
        } = event
        {
            self.here.last_missed = true;
        } else if matches!(event, Event::TurnEnded { .. } | Event::RunStarted { .. }) {
            self.here.last_missed = false;
        }
        if matches!(
            event,
            Event::RunStarted {
                how: RunStart::Prompt,
                ..
            }
        ) {
            self.here.speed_run = self.here.speed_run.saturating_add(1);
            for hook in &mut self.hooks.hooks {
                hook.failed_last_run = false;
            }
        }
        if let Event::Hooked {
            event: hook_event,
            hook,
            origin,
            outcome: HookOutcome::Failed { .. },
            ..
        } = event
        {
            let when = crate::hooks::event_words(*hook_event);
            let is_proj = origin.is_project();
            for row in &mut self.hooks.hooks {
                if row.name == *hook && row.project == is_proj && row.event == when {
                    row.failed_last_run = true;
                }
            }
        }
    }

    fn core(&mut self, event: &Event, now: Now) {
        let now = Now {
            mono: self.local(now.mono),
            ..now
        };
        self.note_run_and_hooks(event);
        self.post.told(event);
        if let Event::TurnEnded {
            end: TurnEnd::Answered { .. } | TurnEnd::Empty { kept: true, .. },
            usage,
            speed: Some(speed),
            ..
        } = event
        {
            self.here.speeds.push(Requested {
                run: self.here.speed_run,
                usage: *usage,
                speed: *speed,
            });
        }
        if let (Event::RunStarted { .. }, Out::Live(lanes)) = (event, &mut self.out)
            && let Job::Run(run) = &mut lanes.job
        {
            run.start = Start::Started;
        }
        let held = self.held();
        if let (Some(moved), Out::Live(lanes)) = (Moved::of(event, self.here.tip), &mut self.out)
            && let Job::Move(out) = &mut lanes.job
        {
            out.moved = Some(match moved {
                Moved::Branched { price, from } if !held => Moved::Branched {
                    price: elsewhere(price),
                    from,
                },
                moved @ (Moved::Branched { .. } | Moved::Switched { .. }) => moved,
            });
        }
        if matches!(event, Event::Lagged { .. }) {
            self.here.paying = None;
        }
        let read = if let Event::TurnEnded { usage, .. } = event {
            self.here
                .paying
                .take()
                .and_then(|owed| move_read_event(owed.what, owed.quoted, usage))
        } else {
            None
        };
        let running = match &self.out {
            Out::Live(lanes) => match &lanes.job {
                Job::Run(run) => run.doing.running(),
                Job::Idle
                | Job::Shell(_)
                | Job::Connect(_)
                | Job::Edit(_)
                | Job::Move(_)
                | Job::Leaving(_) => Running::Turns,
            },
            Out::Open(_) | Out::Ended(_) => Running::Turns,
        };
        let mut mapped = mem::take(&mut self.scratch);
        self.here.mapper.map(event, running, now, &mut mapped);
        mapped.extend(read);
        let ends_run = matches!(event, Event::RunEnded { .. } | Event::RunFailed { .. });
        let refused = mapped
            .iter()
            .any(|ui_event| matches!(ui_event, UiEvent::Refusal { .. }));
        let survives = match &self.out {
            Out::Live(lanes) => match lanes.job {
                Job::Run(_) => refused && !ends_run,
                Job::Idle
                | Job::Shell(_)
                | Job::Connect(_)
                | Job::Edit(_)
                | Job::Move(_)
                | Job::Leaving(_) => false,
            },
            Out::Open(_) | Out::Ended(_) => false,
        };
        for ui_event in mapped.drain(..) {
            self.show(ui_event);
        }
        if survives {
            self.show(if self.in_upkeep() {
                UiEvent::UpkeepStarted
            } else {
                UiEvent::TurnStarted
            });
        }
        self.scratch = mapped;
        if let Event::TurnEnded { model, .. } = event
            && let Some(header) = &self.header
            && let Some(text) = self.here.served.note(&header.model, model.as_ref())
        {
            self.show(UiEvent::Info { text });
        }
        if let Event::TurnEnded { usage, .. } = event {
            if usage.reused.prompt().is_some() {
                self.here.images = self.here.images.counted();
            }
            self.measured(usage.reused.prompt());
        }
        if let Event::CallFinished {
            outcome: CallOutcome::Output { images, .. },
            ..
        } = event
            && !images.is_empty()
        {
            self.here.images = self.here.images.grown(images.len());
            self.show_context();
        }
        if let Event::ImagesLetGo { carried, .. } = event {
            self.here.images = self.here.images.carrying(*carried);
        }
        if let Event::Compacted { .. } = event {
            self.measured(None);
        }
        self.pacer.mark_dirty();
    }

    fn ask(&mut self, ask: Ask) {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => {
                    run.question = mem::replace(&mut run.question, Question::Closed).ask(ask.reply);
                }
                Job::Idle
                | Job::Shell(_)
                | Job::Connect(_)
                | Job::Edit(_)
                | Job::Move(_)
                | Job::Leaving(_) => {
                    drop(ask);
                }
            },
            Out::Open(_) | Out::Ended(_) => drop(ask),
        }
    }

    fn decide(&mut self, decision: Decision) {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => {
                    run.question =
                        mem::replace(&mut run.question, Question::Closed).decide(decision);
                }
                Job::Idle
                | Job::Shell(_)
                | Job::Connect(_)
                | Job::Edit(_)
                | Job::Move(_)
                | Job::Leaving(_) => {}
            },
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    fn run_done(&mut self, finish: Finish<Result<RunEnd, RunError>>) {
        let Run {
            doing,
            start,
            cancel,
            question: _,
            shows,
        } = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Run(run) => run,
                job @ (Job::Idle
                | Job::Shell(_)
                | Job::Connect(_)
                | Job::Edit(_)
                | Job::Move(_)
                | Job::Leaving(_)) => {
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        let stop = cancel.stop();
        let ended = match &finish {
            Finish::Returned(Ok(end)) => Some(end.stop),
            Finish::Returned(Err(_)) | Finish::Dropped => None,
        };
        let was_letter = self.post.run_ended(matches!(
            &finish,
            Finish::Returned(Err(RunError::PromptBlocked { .. }))
        ));
        // WHY: a letter that a stop kept out of the session waits and goes again by itself.
        let unheard =
            !was_letter && matches!(&finish, Finish::Returned(Ok(end)) if end.lost.is_some());
        let compaction = match doing {
            Doing::Compaction(by) => Some((by, Unworked::of(&finish))),
            Doing::Turn => None,
        };
        let leaving = match cancel {
            Cancel::Leaving(exit) => {
                self.leave(exit);
                Some(exit)
            }
            Cancel::Armed(_) | Cancel::Fired => None,
        };
        let own_end = matches!(shows, Shows::Run);
        match (finish, start) {
            (Finish::Returned(Err(error)), Start::Asked | Start::Spawned) => {
                if compaction != Some((By::Policy, Some(Unworked::NotYet)))
                    && !matches!(error, RunError::PromptBlocked { .. })
                {
                    self.show_end(refusal_texts(&Refusal::of(&error)), own_end);
                }
            }
            (Finish::Returned(Ok(_)), Start::Asked | Start::Spawned | Start::Started)
            | (Finish::Returned(Err(_)), Start::Started) => {}
            (Finish::Dropped, Start::Asked | Start::Spawned | Start::Started) => {
                let reason = named_last(
                    "the run did not end after its cancel and was dropped",
                    "dropped",
                );
                let next = "the session's next message repairs its journal first".to_owned();
                self.show_end((reason, next), own_end);
            }
        }
        match compaction {
            Some((_, None)) => self.context = self.context.armed(),
            Some((By::Policy, Some(Unworked::Unusable))) => self.context = self.context.stopped(),
            Some(
                (By::Policy, Some(Unworked::NotYet | Unworked::Unanswered))
                | (By::Person, Some(Unworked::NotYet | Unworked::Unanswered | Unworked::Unusable)),
            )
            | None => {}
        }
        if own_end {
            self.show(UiEvent::TurnEnded { stop });
        }
        if unheard {
            match leaving {
                Some(_) => self.unsent_at_quit(),
                None => self.show(stopped_unheard()),
            }
        }
        match (leaving, shows) {
            (Some(_) | None, Shows::Run) => {}
            (
                Some(_),
                Shows::Prompt(_)
                | Shows::Edit(_)
                | Shows::Compaction
                | Shows::Shell(_)
                | Shows::Connect(_),
            ) => {
                self.unsent_at_quit();
            }
            (None, Shows::Prompt(text)) => self.begin(Begin::Message(text)),
            (None, Shows::Edit(edit)) => self.edit(edit),
            (None, Shows::Compaction) => self.begin(Begin::Compaction(By::Person)),
            (None, Shows::Shell(command)) => self.shell(command),
            (None, Shows::Connect(engine)) => self.switch_engine(engine),
        }
        if leaving.is_none() {
            if own_end && doing == Doing::Turn && ended == Some(CoreStop::EndTurn) {
                self.compact_when_due();
            }
            self.refresh_after_job();
            self.actions.push(Action::ReadBranch);
            self.settle();
        }
        self.pacer.mark_dirty();
    }

    // WHY: a refusal ends the turn on the screen, and there the next one may have begun before this run returned.
    fn show_end(&mut self, (reason, next_step): (String, String), own_end: bool) {
        self.show(if own_end {
            UiEvent::Refusal { reason, next_step }
        } else {
            UiEvent::ModeRefused { reason, next_step }
        });
    }

    fn move_done(&mut self, result: Result<(), SessionError>) {
        let Out::Live(lanes) = &mut self.out else {
            return;
        };
        let Move {
            then,
            owed,
            moved,
            leave: _,
        } = match mem::take(&mut lanes.job) {
            Job::Move(out) => out,
            Job::Leaving(Leaving { exit, behind }) => {
                if let Err(error) = &result {
                    match behind {
                        Behind::Move => self.show(refusal_of(&Refusal::of(error))),
                        Behind::Record => self.show_not_recorded(error, Chat::Ends),
                    }
                }
                self.leave(exit);
                self.pacer.mark_dirty();
                return;
            }
            job @ (Job::Idle | Job::Run(_) | Job::Shell(_) | Job::Connect(_) | Job::Edit(_)) => {
                lanes.job = job;
                return;
            }
        };
        match (result, then) {
            (Ok(()), Then::Stand) => {
                self.here.paying = owed;
                self.refresh(Request {
                    draws: Some(Draw { moved }),
                    card: false,
                    full: true,
                });
            }
            (Ok(()), Then::Send(text)) => {
                self.here.paying = owed;
                self.begin(Begin::Message(text));
            }
            (Ok(()), Then::Resume { from_turn }) => {
                self.here.paying = owed;
                let kept_tokens = match &moved {
                    Some(Moved::Branched { price, .. }) => kept(price),
                    Some(Moved::Switched { .. }) | None => None,
                };
                self.show(UiEvent::Forked {
                    from_turn,
                    kept_tokens,
                });
                self.begin(Begin::Again);
                self.release_drawn();
            }
            (Ok(()), Then::Recorded) => self.release_drawn(),
            (Err(error), Then::Recorded) => {
                self.show_not_recorded(&error, Chat::GoesOn);
                self.release_drawn();
            }
            (Err(error), Then::Send(_)) => {
                self.refused_move(&error);
                self.show(unsent_edit());
            }
            (Err(error), Then::Stand | Then::Resume { .. }) => {
                self.refused_move(&error);
                if let Some(waiting) = self.take_drawn() {
                    self.draft(waiting, false);
                }
            }
        }
        self.settle();
        self.pacer.mark_dirty();
    }

    fn refused_move(&mut self, error: &SessionError) {
        self.show(UiEvent::TreeChanged {
            tree: self.here.shown.snapshot.clone(),
        });
        self.show(refusal_of(&Refusal::of(error)));
    }

    fn move_dropped(&mut self) {
        let Out::Live(lanes) = &mut self.out else {
            return;
        };
        let Leaving { exit, behind } = match mem::take(&mut lanes.job) {
            Job::Leaving(leaving) => leaving,
            job @ (Job::Idle
            | Job::Run(_)
            | Job::Shell(_)
            | Job::Connect(_)
            | Job::Edit(_)
            | Job::Move(_)) => {
                lanes.job = job;
                return;
            }
        };
        match behind {
            Behind::Move => self.show(UiEvent::Refusal {
                reason: named_last(
                    "the move did not end within its grace after the quit and was dropped",
                    "dropped",
                ),
                next_step: "the session's next open shows which head is active".to_owned(),
            }),
            Behind::Record => self.show_not_recorded(&DROPPED, Chat::Ends),
        }
        self.end_without_writing(exit, &DROPPED);
        self.pacer.mark_dirty();
    }

    fn show_not_recorded(&mut self, why: &dyn Display, chat: Chat) {
        if let Some(seat) = self.mode.clone() {
            self.show(mode_not_recorded(seat.get(), why, chat));
        }
    }

    fn refreshed(&mut self, result: Result<Refreshed, SessionError>) {
        let (request, then) = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.reads) {
                Reads::Out { request, then } => (request, then),
                reads @ (Reads::Idle | Reads::Owed(_)) => {
                    lanes.reads = reads;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        let drew = request.draws.is_some();
        let place = if self.ui.state().tree_open() {
            Place::Tree
        } else {
            Place::Composer
        };
        let left_out = matches!(&result, Ok(refreshed) if refreshed.shed) && self.hold_open_tree();
        let ended = !left_out && !matches!(result, Err(SessionError::Busy { .. }));
        let (then, drawn, edits) = match result {
            Ok(_) if left_out => {
                self.here.tree_shed = true;
                (Some(Request::full().after(then)), false, Edits::Go)
            }
            Ok(refreshed) => {
                self.take_tree(refreshed);
                (then, drew, Edits::Go)
            }
            Err(SessionError::Busy { .. }) => {
                let again = match then {
                    Some(then) => request.merge(then),
                    None => request,
                };
                (Some(again), false, Edits::Go)
            }
            Err(error) => {
                let row = refusal_of(&Refusal::of(&error));
                match self.here.read {
                    TreeRead::Not | TreeRead::Failed(_) => {
                        if self.ui.state().tree_open() {
                            drop(self.ui.apply(Msg::Key(Key::plain(KeyCode::Esc))));
                        }
                        self.here.read = TreeRead::Failed(row.clone());
                    }
                    TreeRead::Read => {
                        if request.full && self.ui.state().tree_open() {
                            drop(self.ui.apply(Msg::Key(Key::plain(KeyCode::Esc))));
                        }
                    }
                }
                self.show(row);
                (then, drew, Edits::Drop)
            }
        };
        if let Some(then) = then {
            self.refresh(then);
        }
        let edit = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Edit(edit) => Some(edit),
                job @ (Job::Idle
                | Job::Run(_)
                | Job::Shell(_)
                | Job::Connect(_)
                | Job::Move(_)
                | Job::Leaving(_)) => {
                    lanes.job = job;
                    None
                }
            },
            Out::Open(_) | Out::Ended(_) => None,
        };
        match (edit, edits) {
            (Some(edit), Edits::Go) => self.edit(edit),
            (Some(_), Edits::Drop) | (None, Edits::Go | Edits::Drop) => {}
        }
        if drawn {
            self.release_drawn();
        }
        if ended && let Some(waiting) = self.take_for_tree() {
            match edits {
                Edits::Go => self.release(waiting),
                Edits::Drop => self.draft_from(place, waiting, false),
            }
        }
        self.settle();
        self.pacer.mark_dirty();
    }

    fn listed(&mut self, result: Result<Listing, SessionError>) {
        let list = match &mut self.out {
            Out::Live(lanes) => mem::take(&mut lanes.list),
            Out::Open(_) | Out::Ended(_) => return,
        };
        match (list, result) {
            (List::Idle | List::Withdrawn, Ok(_) | Err(_)) => {}
            (List::Asked(keys), Ok(listing)) => {
                if listing.unreadable > 0 {
                    self.show(UiEvent::Refusal {
                        reason: named_last(
                            &format!(
                                "{} saved {} could not be read",
                                listing.unreadable,
                                if listing.unreadable == 1 {
                                    "session"
                                } else {
                                    "sessions"
                                }
                            ),
                            "unreadable_sessions",
                        ),
                        next_step: "`tongs sessions list` names each and why".to_owned(),
                    });
                }
                self.here.listed = listing.ids;
                let effects = self.ui.apply(Msg::Event(UiEvent::SessionsListed {
                    sessions: listing.cards,
                    left_out: listing.left_out,
                }));
                let opened = !effects.contains(&Effect::Bell);
                self.effects(effects);
                if opened {
                    for typed in keys {
                        let at = self.local(typed.at);
                        let effects = self.pacer.input(&mut self.ui, typed.message, at);
                        self.effects(effects);
                    }
                }
            }
            (List::Asked(_), Err(error)) => self.show(refusal_of(&Refusal::of(&error))),
        }
        self.pacer.mark_dirty();
    }

    fn opened(&mut self, result: Result<(SessionId, Replay, Held), SessionError>) {
        self.entered(
            result
                .map(|(session, replay, held)| (session, replay, Began::Reopened(held)))
                .map_err(|error| Refusal::of(&error)),
        );
    }

    fn made(&mut self, result: Result<(SessionId, Replay), Refusal>) {
        self.entered(result.map(|(session, replay)| (session, replay, Began::New)));
    }

    fn entered(&mut self, result: Result<(SessionId, Replay, Began), Refusal>) {
        let waiting = match mem::take(&mut self.out) {
            Out::Open(waiting) => waiting,
            out @ (Out::Live(_) | Out::Ended(_)) => {
                self.out = out;
                return;
            }
        };
        match result {
            Ok((session, replay, began)) => {
                if matches!(began, Began::New) {
                    self.show(UiEvent::Info {
                        text: NEW_SESSION.to_owned(),
                    });
                }
                self.enter(session, replay, began, self.last, Entry::Later);
                self.release(waiting);
            }
            Err(refusal) => {
                self.show(refusal_of(&refusal));
                self.draft(waiting, false);
            }
        }
    }

    fn take_tree(&mut self, refreshed: Refreshed) {
        if let Some(card) = refreshed.card {
            if let UiEvent::Resumed {
                warm, will_reread, ..
            } = &card
            {
                self.here.paying = Some(Owed {
                    what: MoveKind::Resume,
                    quoted: warm.and(*will_reread),
                });
            }
            self.show(card);
        }
        self.show(UiEvent::TreeChanged {
            tree: refreshed.shown.snapshot.clone(),
        });
        self.here.read = TreeRead::Read;
        if let Some(replay) = refreshed.replay {
            if replay.messages.is_empty() {
                self.list_starts(replay.todo);
            } else {
                self.play(replay, self.last);
            }
        }
        if !refreshed.title.is_empty() {
            self.show(UiEvent::SessionTitled {
                title: refreshed.title,
            });
        }
        self.here.images = refreshed.images;
        self.here.tree_shed = refreshed.shed;
        if let Some(speeds) = refreshed.speeds {
            self.here.speed_run = speeds.requests().last().map_or(0, |request| request.run);
            self.here.speeds = speeds;
        }
        self.measured(refreshed.used.map(|used| CoreTokens::new(used.0)));
        self.here.shown = refreshed.shown;
        self.here.tip = refreshed.tip;
    }

    fn measured(&mut self, prompt: Option<CoreTokens>) {
        self.here.prompt = prompt;
        self.show_context();
    }

    fn show_context(&mut self) {
        let images = u32::try_from(self.here.images.uncounted).unwrap_or(u32::MAX);
        self.show(match self.here.prompt {
            Some(used) => UiEvent::Context {
                used: Tokens(used.get()),
                window: self.context.window().map(|window| Tokens(window.get())),
                images,
            },
            None => UiEvent::ContextUnknown,
        });
    }

    fn free(&self) -> bool {
        match &self.out {
            Out::Live(lanes) => match (&lanes.job, &lanes.reads) {
                (Job::Idle, Reads::Idle) => true,
                (Job::Idle, Reads::Out { .. } | Reads::Owed(_))
                | (
                    Job::Run(_)
                    | Job::Shell(_)
                    | Job::Connect(_)
                    | Job::Edit(_)
                    | Job::Move(_)
                    | Job::Leaving(_),
                    Reads::Idle | Reads::Out { .. } | Reads::Owed(_),
                ) => false,
            },
            Out::Open(_) | Out::Ended(_) => false,
        }
    }

    fn held(&self) -> bool {
        held_by_engine(self.sent, self.current)
    }

    fn refresh(&mut self, request: Request) {
        match &mut self.out {
            Out::Live(lanes) => {
                lanes.reads = match mem::take(&mut lanes.reads) {
                    Reads::Out { request: out, then } => Reads::Out {
                        request: out,
                        then: Some(request.after(then)),
                    },
                    Reads::Owed(owed) => Reads::Owed(request.after(Some(owed))),
                    Reads::Idle => Reads::Owed(request),
                };
            }
            Out::Open(_) | Out::Ended(_) => {}
        }
        self.start_owed();
    }

    fn start_owed(&mut self) {
        let held = self.held();
        match &mut self.out {
            Out::Live(lanes) => match (lanes.job.holds(), mem::take(&mut lanes.reads)) {
                (false, Reads::Owed(request)) => {
                    self.actions.push(Action::Refresh {
                        moved: request.draws.as_ref().and_then(|draw| draw.moved.clone()),
                        card: request.card,
                        held,
                        full: request.full,
                    });
                    lanes.reads = Reads::Out {
                        request,
                        then: None,
                    };
                }
                (true, reads) | (false, reads @ (Reads::Idle | Reads::Out { .. })) => {
                    lanes.reads = reads;
                }
            },
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    fn start_record(&mut self) {
        if !self.free() {
            return;
        }
        let Some(seat) = self.mode.clone() else {
            return;
        };
        let Out::Live(lanes) = &mut self.out else {
            return;
        };
        if mem::take(&mut lanes.mode) == Recording::Settled {
            return;
        }
        let leave = CancellationToken::new();
        self.actions.push(Action::RecordMode {
            mode: seat.get(),
            leave: leave.clone(),
        });
        lanes.job = Job::Move(Move {
            then: Then::Recorded,
            owed: None,
            moved: None,
            leave,
        });
        if matches!(lanes.hold, Hold::Nothing) {
            lanes.hold = Hold::Drawn(Waiting::default());
        }
    }

    fn owe_mode(&mut self) {
        if let Out::Live(lanes) = &mut self.out {
            lanes.mode = Recording::Owed;
        }
        self.settle();
    }

    pub(crate) fn jobs_now(&mut self, jobs: Vec<JobView>) {
        for job in &jobs {
            let was = self
                .jobs
                .iter()
                .find(|old| old.number == job.number)
                .map(|old| old.end);
            // WHY: a model's call says its job under its own card; a `!` line has no card, so its job gets the row.
            if was.is_none() && job.end.is_none() && job.person {
                let kept = if job.kept {
                    " · stays after tongs"
                } else {
                    ""
                };
                let text = format!(
                    "[{}] running · pid {} · {}{kept}",
                    job.number,
                    job.pgid,
                    near(&job.log)
                );
                self.show(UiEvent::Info { text });
            }
            if let (None | Some(None), Some(end)) = (was, job.end) {
                let (words, failed) = end_words(end);
                let reason = format!("[{}] {words} after {}", job.number, ran_words(job.ran));
                // WHY: a failure is a note a search finds by its name; a job that ended well is one calm row.
                self.show(if failed {
                    UiEvent::Note {
                        id: Some("job_ended".to_owned()),
                        reason,
                        next_step: String::new(),
                    }
                } else {
                    UiEvent::Info { text: reason }
                });
                self.pacer.mark_dirty();
            }
        }
        let lines: Vec<JobLine> = jobs.iter().map(job_line).collect();
        // WHY: a running job's time grows on every look; the screen counts it from the start it was told, so only
        // another change is news.
        let still = |line: &JobLine| JobLine {
            ran_ms: if line.end.is_none() { 0 } else { line.ran_ms },
            ..line.clone()
        };
        if !lines
            .iter()
            .map(still)
            .eq(self.jobs_shown.iter().map(still))
        {
            self.jobs_shown.clone_from(&lines);
            self.show(UiEvent::Jobs { jobs: lines });
            self.pacer.mark_dirty();
        }
        let to_stop = jobs
            .iter()
            .map(|job| StopOf {
                number: job.number,
                nothing_because: match (job.end, job.person, job.kept) {
                    (Some(_), _, _) => Some("the job has ended"),
                    (None, true, _) => Some("the job is yours"),
                    (None, false, true) => Some("the job is a kept one"),
                    (None, false, false) => None,
                },
            })
            .collect();
        self.here.mapper.jobs_to_stop(to_stop);
        self.jobs = jobs;
    }

    fn jobs_command(&mut self, words: &str) {
        let parts: Vec<&str> = words.split_whitespace().collect();
        let number = |at: usize| {
            parts
                .get(at)
                .and_then(|word| word.trim_start_matches('%').parse::<u64>().ok())
        };
        let log = number(0).and_then(|number| self.jobs.iter().find(|job| job.number == number));
        match (parts.as_slice(), number(1), log) {
            // WHY: with jobs to list the screen opens its list and asks nothing; this is the session with none.
            ([], _, _) => self.show(UiEvent::SetDone {
                text: "no jobs in this session (no_jobs)".to_owned(),
            }),
            (["kill", "all"], _, _) => self.actions.push(Action::Jobs(JobsAsk::Stop(Which::All))),
            (["kill", _], Some(number), _) => {
                self.actions
                    .push(Action::Jobs(JobsAsk::Stop(Which::One(number))));
            }
            ([_], _, Some(job)) => self
                .actions
                .push(Action::Jobs(JobsAsk::Log(job.log.clone()))),
            _ => self.show(UiEvent::Note {
                id: Some("unknown_jobs_action".to_owned()),
                reason: format!("`/jobs {words}` names no job here"),
                next_step: "use /jobs, /jobs N, /jobs kill N or /jobs kill all".to_owned(),
            }),
        }
        self.pacer.mark_dirty();
    }

    fn jobs_running(&mut self, next_step: &str) -> bool {
        let mut running = String::new();
        for job in self.jobs.iter().filter(|job| job.end.is_none()) {
            let command = job.command.lines().next().unwrap_or_default();
            let cut = command
                .get(..command.floor_char_boundary(40))
                .unwrap_or_default();
            let stays = if job.kept { " (stays)" } else { "" };
            write!(running, ", [{}] {cut}{stays}", job.number).ok();
        }
        if running.is_empty() || mem::replace(&mut self.jobs_told, true) {
            return false;
        }
        self.show(UiEvent::Note {
            id: Some("jobs_running".to_owned()),
            reason: format!(
                "there are running jobs: {}",
                running.trim_start_matches(", ")
            ),
            next_step: next_step.to_owned(),
        });
        true
    }

    pub(crate) fn letter_due(&mut self) {
        if self.free()
            && !self.terminal.is_lent()
            && self.ui.state().takes_letters()
            && let Some(text) = self.post.next()
        {
            self.show(UiEvent::Letter { text });
        }
    }

    // WHY: one woken turn for each piece of news: a turn that failed before it told the note does not start again.
    pub(crate) fn job_ended(&mut self, news: u64) {
        if news <= self.woken_for {
            self.woken_for = news;
        } else if self.free() && self.ui.state().untouched() {
            self.woken_for = news;
            self.begin(Begin::Woken);
        }
    }

    fn settle(&mut self) {
        self.start_owed();
        self.start_record();
        if !self.free() {
            return;
        }
        let Out::Live(lanes) = &mut self.out else {
            return;
        };
        match mem::take(&mut lanes.hold) {
            Hold::Asked { want, waiting } => self.start(want, waiting),
            hold @ (Hold::Nothing | Hold::Drawn(_) | Hold::Tree(_)) => lanes.hold = hold,
        }
    }

    fn go_to(&mut self, node: NodeId) {
        if node == self.here.shown.snapshot.active {
            return;
        }
        match self.here.shown.choices.get(&node) {
            Some(choice) => self.ask_for(Want::Go(choice.target.clone())),
            None => self.bell(),
        }
    }

    fn retry_at(&mut self, picked: Picked) {
        match picked {
            Picked::Chosen(node) => match self.retry_of(node) {
                Some((at, from_turn)) => self.ask_for(Want::Retry { at, from_turn }),
                None => self.bell(),
            },
            Picked::Here(_) => self.ask_for(Want::RetryHere),
        }
    }

    fn retry_of(&self, node: NodeId) -> Option<(EntryId, u32)> {
        self.here
            .shown
            .choices
            .get(&node)
            .and_then(|choice| choice.retry)
    }

    fn ask_for(&mut self, want: Want) {
        if self.ui.state().is_running() {
            self.bell();
            return;
        }
        if matches!(want, Want::New | Want::Open(_))
            && self.jobs_running("ask again to stop them and leave this session")
        {
            return;
        }
        if self.free() {
            self.start(want, Waiting::default());
            return;
        }
        match &mut self.out {
            Out::Live(lanes) => {
                lanes.hold = Hold::Asked {
                    want,
                    waiting: Waiting::default(),
                }
            }
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    fn start(&mut self, want: Want, waiting: Waiting) {
        match want {
            Want::Go(target) => self.go(target, waiting),
            Want::Retry { at, from_turn } => self.retry(at, from_turn, waiting),
            Want::RetryHere => match self.retry_of(self.here.shown.snapshot.active) {
                Some((at, from_turn)) => self.retry(at, from_turn, waiting),
                None => self.refuse(waiting),
            },
            Want::Open(session) => {
                let admitted = self
                    .here
                    .listed
                    .iter()
                    .find(|admitted| admitted.session() == session)
                    .cloned();
                match (&self.out, admitted) {
                    (Out::Live(_), Some(admitted)) => {
                        let engine_holds = held_by_engine(self.sent, Some(admitted.session()));
                        self.actions.push(Action::Open {
                            session: admitted,
                            engine_holds,
                        });
                        self.out = Out::Open(waiting);
                    }
                    (Out::Live(_), None) => self.refuse(waiting),
                    (Out::Open(_) | Out::Ended(_), Some(_) | None) => {}
                }
            }
            Want::New => match &self.out {
                Out::Live(_) => {
                    self.actions.push(Action::New);
                    self.out = Out::Open(waiting);
                }
                Out::Open(_) | Out::Ended(_) => {}
            },
        }
    }

    fn start_move(&mut self, moving: Moving, then: Then, owed: Owed) {
        let Out::Live(lanes) = &mut self.out else {
            return;
        };
        let leave = CancellationToken::new();
        self.actions.push(match moving {
            Moving::Switch(head) => Action::Switch {
                head,
                leave: leave.clone(),
            },
            Moving::Branch { at, name } => Action::Branch {
                at,
                name,
                leave: leave.clone(),
            },
        });
        lanes.job = Job::Move(Move {
            then,
            owed: Some(owed),
            moved: None,
            leave,
        });
    }

    fn start_drawn(&mut self, moving: Moving, then: Then, owed: Owed, waiting: Waiting) {
        self.start_move(moving, then, owed);
        if let Out::Live(lanes) = &mut self.out {
            lanes.hold = Hold::Drawn(waiting);
        }
    }

    fn write(&mut self, bytes: Vec<u8>) {
        if let Some(written) = self.terminal.write(bytes) {
            self.actions.push(Action::Bytes(written));
        }
    }

    fn bell(&mut self) {
        self.write(b"\x07".to_vec());
    }

    fn refuse(&mut self, waiting: Waiting) {
        self.bell();
        self.draft(waiting, true);
    }

    fn go(&mut self, target: Target, waiting: Waiting) {
        let shown = &self.here.shown;
        let node = shown
            .choices
            .iter()
            .find(|(_, choice)| choice.target == target)
            .map(|(node, _)| *node)
            .filter(|node| *node != shown.snapshot.active);
        let (node, moving, what) = match (node, target, shown.unused.clone()) {
            (Some(node), Target::Switch(head), _) => (node, Moving::Switch(head), MoveKind::Switch),
            (Some(node), Target::Branch(at), Some(name)) => {
                (node, Moving::Branch { at, name }, MoveKind::Branch)
            }
            (Some(_), Target::Branch(_), None)
            | (None, Target::Switch(_) | Target::Branch(_), _) => {
                self.refuse(waiting);
                return;
            }
        };
        let owed = Owed {
            what,
            quoted: self.quoted(node),
        };
        self.start_drawn(moving, Then::Stand, owed, waiting);
    }

    fn quoted(&self, node: NodeId) -> Option<Tokens> {
        let tree = &self.here.shown.snapshot;
        tree.nodes
            .iter()
            .find(|candidate| candidate.id == node)
            .filter(|to| to.parent != Some(tree.active))
            .and_then(|to| to.price.reread)
    }

    fn submit(&mut self, text: String) {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => run.shows = Shows::Prompt(text),
                Job::Idle | Job::Edit(_) => {
                    if self.titled.first.is_none() && self.ui.state().session_title().is_none() {
                        self.titled.first = Some(tongs_core::tree::title_of(&text));
                    }
                    self.begin(Begin::Message(text));
                }
                Job::Shell(_) | Job::Connect(_) | Job::Move(_) | Job::Leaving(_) => self.not_sent(),
            },
            Out::Open(_) => self.not_sent(),
            Out::Ended(_) => self.unsent_at_quit(),
        }
    }

    fn compact(&mut self) {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => {
                    run.shows = Shows::Compaction;
                    self.show(UiEvent::TurnStarted);
                }
                Job::Idle | Job::Edit(_) => {
                    self.show(UiEvent::TurnStarted);
                    self.begin(Begin::Compaction(By::Person));
                }
                Job::Shell(_) | Job::Connect(_) | Job::Move(_) | Job::Leaving(_) => {
                    self.compaction_not_started();
                }
            },
            Out::Open(_) => self.compaction_not_started(),
            Out::Ended(_) => {}
        }
    }

    fn in_upkeep(&self) -> bool {
        matches!(
            &self.out,
            Out::Live(lanes)
                if matches!(&lanes.job, Job::Run(run) if run.doing == Doing::Compaction(By::Policy))
        )
    }

    fn compact_when_due(&mut self) {
        let due = self
            .here
            .prompt
            .is_some_and(|prompt| self.context.due(prompt))
            || self.context.due_by_images(self.here.images.sent);
        let idle = matches!(
            &self.out,
            Out::Live(lanes) if matches!((&lanes.job, &lanes.hold), (Job::Idle, Hold::Nothing))
        );
        if due && idle {
            self.show(UiEvent::UpkeepStarted);
            self.begin(Begin::Compaction(By::Policy));
        }
    }

    fn compaction_not_started(&mut self) {
        self.show(UiEvent::Refusal {
            reason: named_last(
                "compaction did not start: a move or an opening was out",
                "compaction_not_started",
            ),
            next_step: "nothing was changed; send /compact again".to_owned(),
        });
    }

    fn edit(&mut self, edit: Edit) {
        match &mut self.out {
            Out::Live(lanes) => match (&mut lanes.job, &lanes.reads) {
                (Job::Run(run), Reads::Idle | Reads::Out { .. } | Reads::Owed(_)) => {
                    run.shows = Shows::Edit(edit);
                }
                (Job::Idle | Job::Edit(_), Reads::Out { .. }) => lanes.job = Job::Edit(edit),
                (Job::Idle | Job::Edit(_), Reads::Idle | Reads::Owed(_)) => {
                    lanes.job = Job::Idle;
                    self.branch_for(edit);
                }
                (
                    Job::Shell(_) | Job::Connect(_) | Job::Move(_) | Job::Leaving(_),
                    Reads::Idle | Reads::Out { .. } | Reads::Owed(_),
                ) => {
                    self.not_sent();
                }
            },
            Out::Open(_) => self.not_sent(),
            Out::Ended(_) => self.unsent_at_quit(),
        }
    }

    fn branch_for(&mut self, edit: Edit) {
        let at = self
            .here
            .shown
            .choices
            .get(&edit.node)
            .and_then(|choice| choice.edit);
        match (at, self.here.shown.unused.clone()) {
            (Some(at), Some(name)) => {
                let owed = Owed {
                    what: MoveKind::Branch,
                    quoted: None,
                };
                self.start_move(Moving::Branch { at, name }, Then::Send(edit.text), owed);
            }
            (None, _) | (_, None) => self.show(UiEvent::Refusal {
                reason: named_last(
                    "the turn cannot be branched before its message",
                    "no_branch",
                ),
                next_step: "send the text as a new message".to_owned(),
            }),
        }
    }

    fn not_sent(&mut self) {
        self.show(UiEvent::Refusal {
            reason: named_last(
                "the message was not sent: it came while a move or an opening was out",
                "not_sent",
            ),
            next_step: "send it again".to_owned(),
        });
    }

    fn command_not_run(&mut self) {
        self.show(UiEvent::Refusal {
            reason: named_last(
                "the command did not run: an opening was out",
                "command_not_run",
            ),
            next_step: "the command was not run: send it again once the session is open".to_owned(),
        });
    }

    fn switch_not_started(&mut self) {
        self.show(UiEvent::Refusal {
            reason: named_last(
                "the switch did not start: an opening was out",
                "switch_not_started",
            ),
            next_step: "the chat stays on its engine: run /model again once the session is open"
                .to_owned(),
        });
    }

    fn retry(&mut self, at: EntryId, from_turn: u32, waiting: Waiting) {
        let offered = self
            .here
            .shown
            .choices
            .values()
            .any(|choice| choice.retry == Some((at, from_turn)));
        match (offered, self.here.shown.unused.clone()) {
            (true, Some(name)) => {
                let owed = Owed {
                    what: MoveKind::Retry,
                    quoted: None,
                };
                self.start_drawn(
                    Moving::Branch { at, name },
                    Then::Resume { from_turn },
                    owed,
                    waiting,
                );
            }
            (false, Some(_) | None) | (true, None) => self.refuse(waiting),
        }
    }

    pub(crate) fn take_notifies(&mut self) -> Vec<(tongs_core::hooks::NotifyKind, String, String)> {
        mem::take(&mut self.pending_notifies)
    }

    pub(crate) fn frame(&mut self, now: Mono) -> Option<Vec<u8>> {
        if self.terminal.is_lent() {
            return None;
        }
        let now = self.local(now);
        if !self.pacer.frame_due(now) {
            return None;
        }
        let mut bytes = self.pacer.frame(&mut self.ui, now).unwrap_or_default();
        bytes.extend(self.title_bytes());
        bytes.extend(self.status_bytes());
        for notice in mem::take(&mut self.notices) {
            bytes.extend(self.notify.bytes(notice));
        }
        (!bytes.is_empty()).then_some(bytes)
    }

    fn title_bytes(&mut self) -> Vec<u8> {
        if self.chosen.row(ShowKey::Title) == Row::Hidden {
            return match self.titled.written.take() {
                Some(_) => title::POP.to_vec(),
                None => Vec::new(),
            };
        }
        let state = self.ui.state();
        let folder = self
            .header
            .as_ref()
            .map_or("", |header| title::folder_name(&header.folder));
        let session = state.session_title().or(self.titled.first.as_deref());
        let want = title::text(folder, session, state.attention());
        if self.titled.written.as_deref() == Some(want.as_str()) {
            return Vec::new();
        }
        let mut bytes = Vec::new();
        if self.titled.written.is_none() {
            bytes.extend_from_slice(title::PUSH);
        }
        bytes.extend(title::set(&want));
        self.titled.written = Some(want);
        bytes
    }

    fn status_bytes(&mut self) -> Vec<u8> {
        let worked = self.ui.take_worked().then_some(ProgramStatus::Working);
        let now = self.ui.state().program_status();
        let mut bytes = Vec::new();
        for status in worked.into_iter().chain([now]) {
            if self.reported.as_ref() != Some(&status) {
                bytes.extend(status.report());
                self.reported = Some(status);
            }
        }
        bytes
    }

    pub(crate) fn wait(&self, now: Mono) -> Option<u64> {
        match self.terminal {
            Lending::Lent(_) => None,
            Lending::Ours => self.pacer.wait(self.local(now), self.ui.tick_interval()),
        }
    }

    pub(crate) fn actions(&mut self) -> Vec<Action> {
        let sent = self.ui.take_remembered();
        if !sent.is_empty() {
            match self.history {
                History::On => self.actions.push(Action::Remember { lines: sent }),
                History::Off => {}
            }
        }
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.job {
                Job::Run(run) => run.start = run.start.taken(),
                Job::Shell(errand) | Job::Connect(errand) => errand.start = errand.start.taken(),
                Job::Idle | Job::Edit(_) | Job::Move(_) | Job::Leaving(_) => {}
            },
            Out::Open(_) | Out::Ended(_) => {}
        }
        mem::take(&mut self.actions)
    }

    pub(crate) fn ending(&self) -> Option<Exit> {
        match self.terminal {
            Lending::Lent(_) => None,
            Lending::Ours => self.out.ending(),
        }
    }

    pub(crate) fn leaving_by_signal(&self) -> bool {
        self.out.leaving_by_signal()
    }

    pub(crate) fn finish(&mut self) -> Vec<u8> {
        if self.ui.leave() {
            self.show(UiEvent::Note {
                id: Some("not_sent".to_owned()),
                reason: "the text below was not sent".to_owned(),
                next_step: "open the session again and send it".to_owned(),
            });
        }
        self.ui.finish()
    }

    fn effects(&mut self, effects: Vec<Effect>) {
        for effect in effects {
            match effect {
                Effect::Submit { text } => self.submit(text),
                Effect::Edit { node, text } => self.edit(Edit { node, text }),
                Effect::Shell { command } => self.shell(command),
                Effect::SwitchEngine { name } => self.switch_engine(name),
                Effect::Interrupt => self.interrupt(),
                Effect::Decide { decision, .. } => self.decide(match decision {
                    UiDecision::AllowOnce => Decision::AllowOnce,
                    UiDecision::AllowAlways => Decision::AllowAlways,
                    UiDecision::Reject => Decision::RejectOnce {
                        why: REJECTED.to_owned(),
                    },
                }),
                Effect::SwitchTo { node } => self.go_to(node),
                Effect::ListSessions => self.list(),
                Effect::ListFiles => self.actions.push(Action::Files),
                Effect::ListMemory => self.actions.push(Action::Memory),
                Effect::EditTodo { edit } => match todo::core_edit(&edit) {
                    Some(edit) => self.actions.push(Action::EditTodo { edit }),
                    None => self.show(UiEvent::TodoRefused {
                        reason: named_last("no such item: items count from 1", "todo_no_such_item"),
                        next_step: "type /todo to see the list and its numbers".to_owned(),
                    }),
                },
                Effect::ListSkills => self.show(UiEvent::SkillsListed {
                    listing: self.skills.clone(),
                }),
                Effect::ListHooks => self.show(UiEvent::HooksListed {
                    listing: self.hooks.clone(),
                }),
                Effect::TrustProjectHooks { confirm_hash } => {
                    self.manage_project_hooks(true, confirm_hash.as_deref());
                }
                Effect::UntrustProjectHooks => self.manage_project_hooks(false, None),
                Effect::ListMcp => self.show(UiEvent::McpListed {
                    listing: self.servers.listing(&self.here.tools),
                }),
                Effect::ListStats => self.show(UiEvent::StatsListed {
                    card: speed::card(&self.here.speeds),
                }),
                Effect::Jobs { words } => self.jobs_command(&words),
                Effect::Background => self.actions.push(Action::Jobs(JobsAsk::Move)),
                Effect::JobTail { number } => {
                    if let Some(job) = self.jobs.iter().find(|job| job.number == number) {
                        let log = job.log.clone();
                        self.actions
                            .push(Action::Jobs(JobsAsk::Tail { number, log }));
                    }
                }
                Effect::ListServer => self.actions.push(Action::Server {
                    after_miss: self.here.last_missed,
                }),
                Effect::ListConfig => {
                    let mut text = chat_text(&self.entries, self.chosen, &self.chosen_here);
                    if let Some(budget) = &self.budget {
                        text.push_str(budget);
                        text.push('\n');
                    }
                    self.show(UiEvent::ConfigListed { text });
                }
                Effect::Set { key, value } => self.set(&key, &value),
                Effect::OpenTree => self.tree_asked(),
                Effect::NewSession => self.ask_for(Want::New),
                Effect::Compact => self.compact(),
                Effect::Resume { session } => self.resume(session),
                Effect::Copy { text } => self.write(copy_to_clipboard(&text)),
                Effect::CycleMode => self.cycle_mode(),
                Effect::SetMode { mode } => self.set_mode(core_mode(mode)),
                Effect::Bell => self.bell(),
                Effect::Notice(notice) => {
                    self.notices.push(notice);
                    if notice == Notice::TurnEnded {
                        let session_name =
                            self.current.map(|id| id.to_string()).unwrap_or_default();
                        self.pending_notifies.push((
                            tongs_core::hooks::NotifyKind::TurnEnded,
                            session_name,
                            "turn ended".to_owned(),
                        ));
                    }
                    self.pacer.mark_dirty();
                }
                Effect::OpenEditor { text } => self.open_editor(text),
                Effect::Quit => self.quit(Exit::Ok),
                Effect::Redraw => self.pacer.mark_dirty(),
            }
        }
    }

    fn list(&mut self) {
        let sent = self.sent;
        match (&mut self.out, self.current) {
            (Out::Live(lanes), Some(current)) => {
                lanes.list = match mem::take(&mut lanes.list) {
                    List::Idle => {
                        self.actions.push(Action::List { current, sent });
                        List::Asked(Vec::new())
                    }
                    List::Asked(keys) => List::Asked(keys),
                    List::Withdrawn => List::Asked(Vec::new()),
                };
            }
            (Out::Live(_), None) | (Out::Open(_) | Out::Ended(_), Some(_) | None) => self.bell(),
        }
    }

    fn resume(&mut self, card: CardId) {
        let chosen = usize::try_from(card.0)
            .ok()
            .and_then(|place| self.here.listed.get(place).map(Admitted::session));
        match chosen {
            Some(session) => self.ask_for(Want::Open(session)),
            None => self.bell(),
        }
    }

    fn begin(&mut self, how: Begin) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            Out::Open(_) | Out::Ended(_) => return,
        };
        self.jobs_told = false;
        let cancel = CancellationToken::new();
        let doing = match &how {
            Begin::Message(_) | Begin::Again | Begin::Woken => Doing::Turn,
            Begin::Compaction(by) => Doing::Compaction(*by),
        };
        lanes.job = Job::Run(Run::new(cancel.clone(), doing));
        self.sent = self.current;
        let action = match how {
            Begin::Message(text) => Action::Prompt { text, cancel },
            Begin::Again | Begin::Woken => {
                self.show(UiEvent::TurnStarted);
                let woken = matches!(how, Begin::Woken);
                Action::Resume { cancel, woken }
            }
            Begin::Compaction(_) => Action::Compact {
                cancel,
                limit: self.context.limit(),
            },
        };
        self.actions.push(action);
    }

    fn shell(&mut self, command: String) {
        self.jobs_told = false;
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            Out::Open(_) => return self.command_not_run(),
            Out::Ended(_) => return self.unsent_at_quit(),
        };
        match &mut lanes.job {
            Job::Idle => {
                let cancel = CancellationToken::new();
                lanes.job = Job::Shell(Errand::new(cancel.clone()));
                self.actions.push(Action::Shell { command, cancel });
            }
            Job::Run(run) => run.shows = Shows::Shell(command),
            Job::Shell(_) | Job::Connect(_) | Job::Edit(_) | Job::Move(_) | Job::Leaving(_) => {
                self.show(UiEvent::Refusal {
                    reason: named_last(
                        "a command, a connection, a move or an edit is still out",
                        "busy",
                    ),
                    next_step: "the command was not run: send it again once that has ended"
                        .to_owned(),
                });
            }
        }
    }

    fn switch_engine(&mut self, engine: String) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            Out::Open(_) => return self.switch_not_started(),
            Out::Ended(_) => return,
        };
        match &mut lanes.job {
            Job::Idle => {
                let cancel = CancellationToken::new();
                lanes.job = Job::Connect(Errand::new(cancel.clone()));
                self.actions.push(Action::Connect { engine, cancel });
            }
            Job::Run(run) => run.shows = Shows::Connect(engine),
            Job::Shell(_) | Job::Connect(_) | Job::Edit(_) | Job::Move(_) | Job::Leaving(_) => {
                self.show(UiEvent::Refusal {
                    reason: named_last(
                        "a command, a connection, a move or an edit is still out",
                        "busy",
                    ),
                    next_step: "the chat stays on its engine: run /model again once that has ended"
                        .to_owned(),
                });
            }
        }
    }

    fn connected(&mut self, finish: Finish<Connected>) {
        let cancel = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Connect(Errand { start: _, cancel }) => cancel,
                job @ (Job::Idle
                | Job::Run(_)
                | Job::Shell(_)
                | Job::Edit(_)
                | Job::Move(_)
                | Job::Leaving(_)) => {
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        let leaving = match cancel {
            Cancel::Leaving(exit) => {
                self.leave(exit);
                true
            }
            Cancel::Armed(_) | Cancel::Fired => false,
        };
        match finish {
            Finish::Returned(Connected::Moved(moved)) => {
                self.header = self.header.take().map(|header| header.moved_to(&moved));
                self.sent = None;
                self.context = moved.context;
                if let Some(start) = &mut self.start {
                    start.address = moved.address;
                    start.window = moved.window;
                }
                self.budget = Some(crate::effort::sends_line(
                    &moved.effort,
                    &moved.effort.reasoning,
                ));
                self.show(UiEvent::EngineSwitched {
                    name: moved.name,
                    model: moved.engine.served_model.as_str().to_owned(),
                    engine: moved.served_by,
                });
                for text in moved.info {
                    self.show(UiEvent::Info { text });
                }
                if self.chosen.row(ShowKey::Endpoint) == Row::Shown
                    && let Some(text) = moved.reach
                {
                    self.show(UiEvent::Info { text });
                }
                self.show(UiEvent::TurnEnded { stop: Stop::Done });
            }
            Finish::Returned(Connected::Stopped) => self.show(UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            }),
            Finish::Returned(Connected::Failed(refusal)) => self.show(refusal_of(&refusal)),
            Finish::Dropped => self.show(UiEvent::Refusal {
                reason: named_last(
                    "the switch did not end after its cancel and was dropped",
                    "dropped",
                ),
                next_step: "the session's next call repairs its journal first; /model shows the engine in use"
                    .to_owned(),
            }),
        }
        if !leaving {
            self.refresh_after_job();
            self.settle();
        }
        self.pacer.mark_dirty();
    }

    fn shell_done(&mut self, finish: Finish<Result<CommandOutcome, CommandError>>) {
        let cancel = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Shell(Errand { start: _, cancel }) => cancel,
                job @ (Job::Idle
                | Job::Run(_)
                | Job::Connect(_)
                | Job::Edit(_)
                | Job::Move(_)
                | Job::Leaving(_)) => {
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        let leaving = match cancel {
            Cancel::Leaving(exit) => {
                self.leave(exit);
                true
            }
            Cancel::Armed(_) | Cancel::Fired => false,
        };
        match finish {
            Finish::Returned(Ok(outcome)) => {
                self.show(shell_ran_event(&outcome.entry));
                if outcome.stopped_background {
                    self.show(UiEvent::Noted {
                        text: STOPPED_BACKGROUND_NOTICE.to_owned(),
                    });
                }
                self.show(UiEvent::TurnEnded { stop: Stop::Done });
            }
            Finish::Returned(Err(CommandError::NotRecorded { entry, error })) => {
                self.show(shell_ran_event(&entry));
                self.show(UiEvent::Refusal {
                    reason: named_last(
                        &format!(
                            "it ran; its output is above; the journal could not be written: {error}"
                        ),
                        "command_not_recorded",
                    ),
                    next_step: "the model will not read it: say what it printed in your next message, or run it again"
                        .to_owned(),
                });
            }
            Finish::Returned(Err(error)) => self.show(refusal_of(&Refusal::of(&error))),
            Finish::Dropped => self.show(UiEvent::Refusal {
                reason: named_last(
                    "the command did not end after its cancel and was dropped",
                    "dropped",
                ),
                next_step: "its process group was ended; the session's next message repairs its journal first"
                    .to_owned(),
            }),
        }
        if !leaving {
            self.refresh_after_job();
            self.actions.push(Action::ReadBranch);
            self.settle();
        }
        self.pacer.mark_dirty();
    }

    fn interrupt(&mut self) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            Out::Open(_) | Out::Ended(_) => return,
        };
        let mut unheard = None;
        let stopped = match mem::take(&mut lanes.job) {
            Job::Run(mut run) => {
                let stopped = match mem::replace(&mut run.shows, Shows::Run) {
                    Shows::Prompt(_) | Shows::Edit(_) => {
                        unheard = Some(stopped_unheard());
                        true
                    }
                    Shows::Shell(_) => {
                        unheard = Some(stopped_unrun());
                        true
                    }
                    Shows::Compaction | Shows::Connect(_) => true,
                    Shows::Run => {
                        run.cancel = run.cancel.fire();
                        false
                    }
                };
                lanes.job = Job::Run(run);
                stopped
            }
            Job::Shell(mut errand) => {
                errand.cancel = errand.cancel.fire();
                lanes.job = Job::Shell(errand);
                false
            }
            Job::Connect(mut errand) => {
                errand.cancel = errand.cancel.fire();
                lanes.job = Job::Connect(errand);
                false
            }
            Job::Edit(_) => {
                unheard = Some(stopped_unheard());
                true
            }
            Job::Move(Move {
                then: Then::Send(_),
                owed,
                moved,
                leave,
            }) => {
                lanes.job = Job::Move(Move {
                    then: Then::Stand,
                    owed,
                    moved,
                    leave,
                });
                lanes.hold = Hold::Drawn(Waiting::default());
                unheard = Some(stopped_unheard());
                true
            }
            out @ Job::Move(Move {
                then: Then::Stand | Then::Resume { .. } | Then::Recorded,
                ..
            }) => {
                lanes.job = out;
                false
            }
            leaving @ Job::Leaving(_) => {
                lanes.job = leaving;
                false
            }
            Job::Idle => false,
        };
        if stopped {
            self.show(UiEvent::TurnEnded {
                stop: Stop::Cancelled,
            });
        }
        if let Some(unheard) = unheard {
            self.show(unheard);
        }
    }

    fn quit(&mut self, exit: Exit) {
        if exit == Exit::Ok && self.jobs_running("quit again to stop them and leave") {
            return;
        }
        let (unsent, then) = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Run(mut run) => match run.start {
                    Start::Asked => {
                        self.actions.retain(|action| !action.runs());
                        (true, Quit::Leaves)
                    }
                    Start::Spawned | Start::Started => {
                        run.cancel = run.cancel.leave(exit);
                        lanes.job = Job::Run(run);
                        (false, Quit::Waits)
                    }
                },
                Job::Shell(mut errand) => match errand.start {
                    Taking::Asked => {
                        self.actions.retain(|action| !action.runs());
                        (true, Quit::Leaves)
                    }
                    Taking::Taken => {
                        errand.cancel = errand.cancel.leave(exit);
                        lanes.job = Job::Shell(errand);
                        (false, Quit::Waits)
                    }
                },
                Job::Connect(mut errand) => match errand.start {
                    Taking::Asked => {
                        self.actions.retain(|action| !action.runs());
                        (true, Quit::Leaves)
                    }
                    Taking::Taken => {
                        errand.cancel = errand.cancel.leave(exit);
                        lanes.job = Job::Connect(errand);
                        (false, Quit::Waits)
                    }
                },
                Job::Move(out) => {
                    let sends = match &out.then {
                        Then::Send(_) => true,
                        Then::Stand | Then::Resume { .. } | Then::Recorded => false,
                    };
                    lanes.job = out.quit(exit);
                    (sends, Quit::Waits)
                }
                leaving @ Job::Leaving(_) => {
                    lanes.job = leaving;
                    (false, Quit::Waits)
                }
                Job::Edit(_) => (true, Quit::Leaves),
                Job::Idle => (false, Quit::Leaves),
            },
            Out::Open(_) => (false, Quit::Ends),
            Out::Ended(_) => return,
        };
        if unsent {
            self.unsent_at_quit();
        }
        match then {
            Quit::Waits => {}
            Quit::Leaves => self.leave(exit),
            Quit::Ends => self.end_while_opening(exit),
        }
    }

    fn leave(&mut self, exit: Exit) {
        if let Out::Live(lanes) = &mut self.out
            && let Reads::Owed(_) = lanes.reads
        {
            lanes.reads = Reads::Idle;
        }
        self.draft_what_is_held();
        self.start_record();
        match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                Job::Move(record) => lanes.job = record.quit(exit),
                Job::Idle | Job::Edit(_) => self.end_without_writing(exit, &READ_OUT),
                job @ (Job::Run(_) | Job::Shell(_) | Job::Connect(_) | Job::Leaving(_)) => {
                    lanes.job = job;
                }
            },
            Out::Open(_) => self.end_while_opening(exit),
            Out::Ended(_) => {}
        }
    }

    fn draft_what_is_held(&mut self) {
        let Out::Live(lanes) = &mut self.out else {
            return;
        };
        match mem::take(&mut lanes.hold) {
            Hold::Drawn(waiting) | Hold::Asked { waiting, .. } => self.draft(waiting, false),
            hold @ (Hold::Nothing | Hold::Tree(_)) => lanes.hold = hold,
        }
    }

    fn end_while_opening(&mut self, exit: Exit) {
        if let Out::Open(waiting) = mem::take(&mut self.out) {
            self.draft(waiting, false);
        }
        self.out = Out::Ended(exit);
    }

    fn end_without_writing(&mut self, exit: Exit, why: &dyn Display) {
        self.draft_what_is_held();
        let owed = match &mut self.out {
            Out::Live(lanes) => mem::take(&mut lanes.mode),
            Out::Open(_) | Out::Ended(_) => Recording::Settled,
        };
        match owed {
            Recording::Owed => self.show_not_recorded(why, Chat::Ends),
            Recording::Settled => {}
        }
        self.out = Out::Ended(exit);
    }

    fn unsent_at_quit(&mut self) {
        self.show(UiEvent::Refusal {
            reason: named_last("the chat ended before the request was sent", "not_sent"),
            next_step: "open the session again and send it".to_owned(),
        });
    }
}

// WHY: a note and not a refusal: a refusal ends the turn on the screen, and the next message may have begun there.
fn stopped_unheard() -> UiEvent {
    UiEvent::Note {
        id: Some("not_sent".to_owned()),
        reason: "the message you stopped is not in the session: the model does not read it"
            .to_owned(),
        next_step: "↑ goes back to it, to send it again".to_owned(),
    }
}

fn unsent_edit() -> UiEvent {
    UiEvent::Note {
        id: Some("not_sent".to_owned()),
        reason: "the edited message was not sent".to_owned(),
        next_step: "↑ goes back to its text".to_owned(),
    }
}

fn stopped_unrun() -> UiEvent {
    UiEvent::Note {
        id: Some("not_sent".to_owned()),
        reason: "the command you stopped was not run".to_owned(),
        next_step: "↑ goes back to it, to run it".to_owned(),
    }
}

fn end_words(end: JobEnd) -> (String, bool) {
    match end {
        JobEnd::Exited(0) => ("done · exit 0".to_owned(), false),
        JobEnd::Exited(code) => (format!("failed · exit {code}"), true),
        JobEnd::Signaled(signal) => (format!("killed by signal {signal}"), true),
        JobEnd::Stopped => ("stopped".to_owned(), false),
        JobEnd::Left => ("ended".to_owned(), false),
        JobEnd::Failed => ("lost".to_owned(), true),
    }
}

// WHY: the end row says the time a job ran as the model's note does (`40s`, then `2m 3s`), so the two rows that tell of
// one end agree; the live row and `/jobs` count in the status bar's clock (`1m12s`).
fn ran_words(ran: Duration) -> String {
    let seconds = ran.as_secs();
    if seconds < 60 {
        format!("{seconds}s")
    } else {
        format!("{}m {}s", seconds / 60, seconds % 60)
    }
}

fn job_line(job: &JobView) -> JobLine {
    JobLine {
        number: job.number,
        command: job.command.clone(),
        pid: job.pgid,
        log: near(&job.log).to_owned(),
        kept: job.kept,
        ran_ms: u64::try_from(job.ran.as_millis()).unwrap_or(u64::MAX),
        last: job.last.clone(),
        end: job.end.map(|end| {
            let (words, failed) = end_words(end);
            JobLineEnd { words, failed }
        }),
    }
}

#[cfg(test)]
mod tests;
