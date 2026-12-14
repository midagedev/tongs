//! The chat without its I/O: the UI, the frame pacer, the event mapping, and what is out ([`job::Out`]), with the
//! rules that join them. The runtime ([`super::runtime`]) feeds it what arrives (a key, a core event, a question from
//! the approver, a job's end, a signal) and carries out what it asks (start a prompt, write bytes, draw a frame);
//! everything that decides is here, where a test drives it without a terminal.
//!
//! - **What is out** is one value ([`job::Out`]): the live session's three lanes (the job that acts on it: a run, an
//!   edit waiting for the tree, a move, or none; the tree read; the list's read), a session opening in its place, or
//!   the chat's end once it is quit with no run on. Every change is one of the transitions below, matched on those
//!   enums with every variant named.
//! - **Keys** go to the UI, which owns the composer, the prompt's three answers, the queue and the stop; the chat
//!   keeps three of its own ([`super::keys::route`]): `r` in the tree, a second Ctrl-C while a cancel lands, and Ctrl-T
//!   when the session's first tree read failed. While a session opens or a move is drawn, what the terminal sends
//!   waits for it and is handed to the UI after.
//! - **A question** is shown by the core's `ApprovalRequested` event and answered through the approver's one-shot
//!   reply; the two arrive on different channels, so a decision made before the reply is there waits for it. The
//!   question is the run's: it goes with it.
//! - **One end a run.** The UI's turn is the run: each request's end is a `Usage`, and the run's end is the one
//!   `TurnEnded` (or a refusal row) its events send. The run's own end says so again, which draws nothing on a UI
//!   whose turn has ended; but once the person sent something after the run's turn ended on screen (a queued line, or
//!   a new one: a message, an edit, `/compact`, a `!` line, `/model NAME`), the UI runs that one's turn, and the run's
//!   end starts it instead ([`job::Shows`]): the session is the run's until its task returns, so what was sent waits for
//!   it, in order, and Esc drops it unsent and a quit says it was never sent. A refusal row the run outlives (an
//!   unreadable call, lost events) ends the UI's turn, so the turn is shown again after it: the run stays stoppable
//!   and a message sent meanwhile is queued, not sent beside it.
//! - **Quitting** fires the run's token and ends the chat only when the run has ended, so the journal is whole; a
//!   move out is waited for too, within the grace a run gets, so the exit knows whether it happened. With neither on
//!   (or a run asked that the runtime has not taken, which is withdrawn), the chat ends at once and reads nothing
//!   more. Whatever the UI echoed that the quit leaves unsent (the withdrawn run's request, a message or an edit
//!   waiting behind a run or for the tree, an edit whose move is out) gets a row that says it was never sent. A quit
//!   key is judged against the screen as it stands, unless input that changes the composer's text is held: then it
//!   waits behind that input and is judged once it is on screen (Ctrl-C clears the text it would have cleared).
//! - **A request means what the screen showed when its key was pressed.** Enter or `r` in the tree, or Enter on a
//!   card, is bound at the press to what the screen showed ([`job::Want`]: the move a node's Enter goes, the retry's
//!   branch point, the card's session); Enter on the node the conversation is at asks nothing. The UI says whether
//!   the person moved the tree's selection: `r` on a node they chose is that answer's retry, and `r` on the selection
//!   left where the tree opened is the answer where the conversation is, bound to that node when it starts (a run's
//!   read landing after the key moves both, as it would have had it landed first). One asked while
//!   something is out that it must not start beside (a tree read, a run whose end is drawn and whose future has not
//!   returned) waits in the hold ([`job::Hold`], the one place that says input is held) and goes once nothing is
//!   out, only checked: its target is still in the tree and still somewhere else; else the bell. What the terminal
//!   sends after it waits with it. The UI's tree and the chat's are one fact: an opening clears both, so no key
//!   reaches the tree of a session being left.
//! - **Refused, nothing typed behind it is sent.** When a request is refused at its turn, a move or an opening is
//!   refused, what the person typed while it waited goes back to the composer as a draft, as a stopped turn gives its
//!   queue back; nothing goes down the path they were leaving. A draft gives back only what edits the composer's text
//!   (and the cursor keys within it): quit keys, and the keys meant for the tree a held Ctrl-T would have opened, are
//!   not replayed ([`job::drafted`]).
//! - **Frames**: every message marks the screen dirty, and a frame is drawn at most once per [`FRAME_MS`]: a burst of
//!   deltas or keys costs one frame.
//! - **The tree** is read again after every run and after a move that stands somewhere (a refresh, off the loop's
//!   thread: prices are a walk of the whole journal); one read is out at a time, and one asked for meanwhile follows
//!   it; one asked while a run or a move holds the session is owed to its end, so a read never races a move for the
//!   session (an edit sent behind a run branches first, and the read follows the branch). A move (switch, branch)
//!   starts only with nothing out. An edit runs at once on the head its move made; a retry sends its request again
//!   there, and a switch or a branch waits for the read that draws it (the UI's switch line, then the path it went to
//!   past where it parts from the one on screen). What the terminal sends while a switch, a branch or a retry is out
//!   waits until it is drawn, so a message typed meanwhile is drawn below it. Until the session's first read lands
//!   the overlay says the tree is being read; when that read fails, an empty overlay closes so the row that says why
//!   is seen, and Ctrl-T shows that row again instead of opening.
//! - **Other sessions** (Ctrl-O): the list is read at once, beside whatever is out (it reads only other sessions),
//!   and opens when it lands unless a key that types or sends (or Esc) came after the Ctrl-O: until the list is on
//!   screen the text is the composer's. ↑ ↓ Page Up, Page Down, Home, End pressed meanwhile wait for the list and
//!   move in it once it shows (with its error row instead, they go with it). Enter opens the chosen session in place
//!   of this one once nothing is out (its header, transcript and resume card, as `--session` draws them), and a
//!   refusal leaves this one as it was, with what was typed meanwhile back in the composer, unsent. What the terminal
//!   sends while it opens waits for it, so a message typed meanwhile follows the opened transcript and goes to the
//!   opened session. The chat remembers whose request it sent the engine last: once that is another session's, the
//!   open session's floors are gone ([`super::tree::elsewhere`]).
//! - **The clock**: the UI's instants are the runtime's plus a shift that grows by each replayed transcript's span, so
//!   a transcript played into the live UI keeps its own durations and the clock never goes back. Everything that wakes
//!   the loop comes in through [`Controller::wake`] with its instant (a task's end, a question, a signal and a
//!   session's event as the loop took it; a key, a paste, a resize as the input thread read it), and the clock moves
//!   there first: a turn begins when the person sent it, a glow after a slow refresh lasts its whole length, and a key
//!   typed before an approval card armed is not a decision however late the loop applies it. A tick that changed what
//!   the screen shows wants a frame, the last frame of a movement too.
//! - **What a move cost**: a move that is done (a switch, a branch, an edit, a retry) or a session opened again with
//!   its resume card owes one row: the next request's re-read from its own counts, beside the bound the screen quoted
//!   for the move (the switch line's, the resume card's; none for a fork rule). The next request's end pays it, with
//!   counts or without.
//! - **The composer's files and history** are the UI's, and the controller carries them to the core: the UI asks for
//!   the work folder's files when an `@` begins a word (one walk out at a time, off the loop's thread) and keeps each
//!   prompt it sent; the controller drains those at every pass of the loop into appends to the project's history file,
//!   one write out at a time in the order they were sent (the runtime chains them), and tells the UI what came back
//!   ([`super::composing`]). With `history` off nothing is read or written.

mod job;
mod lending;

use std::fmt::Display;
use std::mem;
use std::sync::Arc;

use tongs_core::compaction::Upkeep;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::HeadName;
use tongs_core::events::{CallOutcome, Event, HookOutcome, Refusal, RunStart, TurnEnd};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::memory::MemoryError;
use tongs_core::outcome::Reused;
use tongs_core::run::{
    CommandError, CommandOutcome, RunEnd, RunError, SessionError, Stop as CoreStop,
};
use tongs_core::speed::{Ledger, Requested};
use tongs_core::store::{Recalled, StoreError};
use tongs_core::todo::{TodoEdit, TodoList};
use tongs_core::tools::{
    ApprovalMode, Decision, ModeSeat, Recorded, STOPPED_BACKGROUND_NOTICE, ToolError, WorkFiles,
};
use tongs_core::units::Tokens as CoreTokens;
use tongs_tui::title;
use tongs_tui::{
    Config, Decision as UiDecision, Effect, Engine, Held, HookListing, Key, KeyCode, Mono,
    MoveKind, Msg, NodeId, Notice, Notify, Pacer, Row, SandboxShown, Scheme, SessionId as CardId,
    Show, ShowKey, SkillCommand, SkillListing, State, Stop, TodoChange, TodoSwitch, Tokens, Ui,
    UiEvent, copy_to_clipboard, opens_editor,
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
use super::listing::Listing;
use super::map::{
    Chat, Mapper, Now, Running, core_mode, mode_not_recorded, mode_refused, mode_reopened,
    move_read_event, refusal_of, ui_mode,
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

/// The shortest time between two frames: about 60 a second (design §11.4).
// PIN(2026-12-09): design value, design §11.4 ("capped near 60 a second"); the same cap as tongs-tui's demo runtime.
pub(crate) const FRAME_MS: u64 = 16;

/// The reason a rejected call's `tool` entry gives the model.
const REJECTED: &str = "the person at the terminal rejected it";

/// Why a switch of the permission mode owed when the chat ends is not in the journal: a tree read was out, and a read
/// has no grace to wait behind.
const READ_OUT: &str =
    "a tree read was still out when the chat ended, and the chat does not wait for a read";

/// Why a switch may not be in the journal when the chat ends: the move the chat waited behind (the record, or one that
/// held the session while the switch was made) did not end within its grace and was dropped.
const DROPPED: &str =
    "the move the chat waited behind did not end within its grace after the quit and was dropped";

/// What the runtime must do.
#[derive(Debug)]
pub(crate) enum Action {
    /// Run this prompt; the token cancels it.
    Prompt {
        /// The prompt, as typed.
        text: String,
        /// The run's token.
        cancel: CancellationToken,
    },
    /// Send the active path's last request again (`Session::resume_run`); the token cancels it.
    Resume {
        /// The run's token.
        cancel: CancellationToken,
    },
    /// Ask the engine for a summary of the conversation and write the compaction (`Session::compact`); the token cancels
    /// it.
    Compact {
        /// The run's token.
        cancel: CancellationToken,
        /// The most tokens the summary may take: an eighth of the window, when the window is known.
        limit: Option<CoreTokens>,
    },
    /// Connect to engine `engine` of the config file and move the session onto it (`/model NAME`); the token stops the
    /// connection.
    Connect {
        /// The engine's name in the config file.
        engine: String,
        /// The connection's token.
        cancel: CancellationToken,
    },
    /// Run this shell line the person typed (`Session::run_command`); the token stops it.
    Shell {
        /// The command line, without the `!`.
        command: String,
        /// The command's token.
        cancel: CancellationToken,
    },
    /// Make head `name` at `at`, active (`Session::branch`).
    Branch {
        /// Where.
        at: EntryId,
        /// Its name.
        name: HeadName,
        /// Fired when the chat is quit while the move is out: its grace starts then.
        leave: CancellationToken,
    },
    /// Make `head` active (`Session::switch`).
    Switch {
        /// The head.
        head: HeadName,
        /// Fired when the chat is quit while the move is out: its grace starts then.
        leave: CancellationToken,
    },
    /// Write the permission mode the person switched to into the session's journal (`Session::record_mode`).
    RecordMode {
        /// The mode in force now.
        mode: ApprovalMode,
        /// Fired when the chat is quit while the record is out: its grace starts then.
        leave: CancellationToken,
    },
    /// Read the tree and its prices again, off the loop's thread (or from the live window alone when `full` is false
    /// and older entries are shed).
    Refresh {
        /// The move to draw from the tree read.
        moved: Option<Moved>,
        /// Whether the resume card is wanted.
        card: bool,
        /// Whether the engine may still hold what the journal says (else every floor is gone).
        held: bool,
        /// Whether shed entries must be hydrated from the journal for a full tree and prices.
        full: bool,
    },
    /// Read the saved sessions but `current` for the list.
    List {
        /// The session open now, which the list leaves out.
        current: SessionId,
        /// The session whose request the chat sent the engine last, if any.
        sent: Option<SessionId>,
    },
    /// Open `session` in place of the one open now (`Harness::open_session_with`), with its transcript and what the
    /// engine holds of it.
    Open {
        /// The session, admitted to this folder: no opening takes a bare id.
        session: Admitted,
        /// Whether the engine may still hold what the session's journal says ([`held_by_engine`]): false once the
        /// chat sent the engine another session's request, when the opened one's floor is gone. Decided here, where
        /// the tests pin it; the runtime carries it into the opening's picture.
        engine_holds: bool,
    },
    /// Make a new session in this folder in place of the one open now (`/new`), with the project file read as a new chat
    /// reads it; its transcript is empty.
    New,
    /// Walk the work folder's files for the `@` mention, off the loop's thread; its end is [`Wake::Files`].
    Files,
    /// Read the two notes files for `/memory`, off the loop's thread; its end is [`Wake::Memory`].
    Memory,
    /// Record the person's change of the todo list (`Session::edit_todo`); its end is [`Wake::Todo`].
    EditTodo {
        /// The change, in the core's words.
        edit: TodoEdit,
    },
    /// Read the work folder's git branch again, after a run or a shell line ended, off the loop's thread; its end is
    /// [`Wake::Branch`].
    ReadBranch,
    /// Read the project's prompt history, once, at the chat's start; its end is [`Wake::History`].
    ReadHistory,
    /// Append these prompts to the project's history file, in the order they were sent, each after the write asked
    /// before it has ended; the end is [`Wake::Remembered`].
    Remember {
        /// The prompts, oldest first.
        lines: Vec<String>,
    },
    /// Write these bytes outside a frame: the bell, a clipboard copy. Never made while the editor has the terminal
    /// ([`Written`]).
    Bytes(Written),
    /// Tell the editor that has the terminal what the chat was asked: pass on the signal, or kill it.
    Tell(Word),
    /// Hand the terminal to the person's editor on `given`: write `erase` (the live region taken off the screen), undo the
    /// terminal's modes, and run `line` on a file holding `given`, once the input thread has stopped reading; its end is
    /// [`Wake::Edited`].
    Edit {
        /// What the composer held: the file's text.
        given: String,
        /// The editor.
        line: CommandLine,
        /// The bytes that take the live region off the screen, from the UI.
        erase: Vec<u8>,
    },
}

impl Action {
    /// Whether this starts a run or a shell line: what a quit withdraws when the runtime has not taken it yet.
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
            | Action::EditTodo { .. }
            | Action::ReadBranch
            | Action::ReadHistory
            | Action::Remember { .. }
            | Action::Bytes(_)
            | Action::Tell(_)
            | Action::Edit { .. } => false,
        }
    }
}

/// How a run's or a move's task ended.
#[derive(Debug)]
pub(crate) enum Finish<T> {
    /// Its future returned this, with every event it sent read before this.
    Returned(T),
    /// It had not ended its grace after its token fired, and its future was dropped (the next open repairs the
    /// journal).
    Dropped,
}

/// What a move asks of the session.
enum Moving {
    /// Make this head active.
    Switch(HeadName),
    /// Make head `name` at `at`, active.
    Branch {
        /// Where.
        at: EntryId,
        /// Its name.
        name: HeadName,
    },
}

/// How a run begins.
enum Begin {
    /// A prompt of this text, which the UI echoed.
    Message(String),
    /// The active path's last request, sent again (a retry): the UI is told a turn started, as nothing was echoed.
    Again,
    /// The compaction of the conversation, asked by the person or by the policy: the UI already shows its turn (the
    /// caller told it), as for a message it echoed.
    Compaction(By),
}

/// What a quit does next, by what was out on the session when it came.
enum Quit {
    /// A run or a move is out, and the chat ends when it returns.
    Waits,
    /// Nothing is out on the session: the chat leaves now, writing a switch it still owes first
    /// ([`Controller::leave`]).
    Leaves,
    /// The chat ends at once: an opening has no session to write to.
    Ends,
}

/// What becomes of an edit that waited for a tree read once it lands.
#[derive(Clone, Copy)]
enum Edits {
    /// It goes on: its branch starts, or it waits again for a read asked again.
    Go,
    /// The read failed and its refusal row ended the edit's turn on screen: it is dropped, unsent.
    Drop,
}

/// Where what the terminal sends goes now.
enum Inbox<'a> {
    /// To the key router and the UI.
    Now,
    /// It waits for a job to draw.
    Waits(&'a mut Waiting),
    /// Nowhere: the chat has ended.
    Shut,
}

/// What serves the session, as the header names it.
#[derive(Clone, Debug)]
pub(crate) struct Header {
    /// The model served.
    pub(crate) model: String,
    /// What serves it.
    pub(crate) engine: String,
    /// The work folder.
    pub(crate) folder: String,
}

/// Which opening a session is drawn for: the one the chat starts with, or one opened inside the running chat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Entry {
    /// The session the chat starts with: it is put back in the mode it was left in.
    First,
    /// A session chosen in the list, or made by `/new`: the chat's mode goes on.
    Later,
}

impl Header {
    /// The header of a chat that moved to the engine `moved` says: the model and what serves it are one fact of the
    /// engine, made together, and the work folder is the one it had.
    fn moved_to(self, moved: &super::engines::Moved) -> Self {
        Self {
            model: moved.engine.served_model.as_str().to_owned(),
            engine: moved.served_by.clone(),
            folder: self.folder,
        }
    }
}

/// What the chat opens with.
#[derive(Debug)]
pub(crate) struct Opening {
    /// The session.
    pub(crate) session: SessionId,
    /// The header: the model, the engine, the work folder.
    pub(crate) header: Header,
    /// How the session came to be open: a new one holds nothing, and a reopened one holds what its own price says, the
    /// one its resume card says.
    pub(crate) began: Began,
    /// The person's home folder, which folders on approval cards are written under as `~`.
    pub(crate) home: Option<String>,
    /// A reopened session's transcript; empty for a new one.
    pub(crate) replay: Replay,
    /// What the person is told before the first prompt as information, each a sentence: where the engine's window came
    /// from, what a server without a model list left unknown. Drawn before `notes`.
    pub(crate) info: Vec<String>,
    /// Named rows the chat says before the first prompt, each as `<name>: <what> — <next step>`: the MCP servers that
    /// could not start.
    pub(crate) notes: Vec<String>,
}

/// What belongs to the session open now: made whole when one opens, so nothing of the one it replaces stays.
#[derive(Debug)]
struct Here {
    /// What the session's events become on screen.
    mapper: Mapper,
    /// The tree the overlay shows, and what its nodes do.
    shown: Shown,
    /// The tip of the path on screen, as the last refresh read it: where a move starts from.
    tip: Option<EntryId>,
    /// The row a done move owes: the next request's end draws it.
    paying: Option<Owed>,
    /// The session of each card of the last list, by card id, admitted to this folder by the list's own check.
    listed: Vec<Admitted>,
    /// Whether a tree was read in this session.
    read: TreeRead,
    /// How the MCP tools of the session stand: what its header lists when it was saved before, for `/mcp`; a session
    /// made now has every tool this process offers.
    tools: SessionTools,
    /// The last request's prompt on the path on screen, as the engine counted it: the meter's figure and the policy's
    /// input. `None` before a request reported one, and after a compaction until the next does. [`Controller::measured`]
    /// is its one writer.
    prompt: Option<CoreTokens>,
    /// The images the next request on the path on screen carries, and how many of them no counted answer follows: the
    /// meter's `+N images` and the policy's second input. Read from the path at each refresh; a call of the run on screen
    /// that returned images adds to it, and an answer that reported a count holds them.
    images: PathImages,
    /// The answered requests of the path on screen with what each measured: `/stats` reads it. Updated live on each
    /// answered turn and replaced on full refreshes (reopen, branch switch, `/tree`).
    speeds: Ledger,
    /// Current run number for live speed records pushed between full refreshes.
    speed_run: u32,
    /// Whether `shown` covers only the live projection window because older entries remain shed; opening `/tree` then
    /// triggers a full hydrated refresh on demand.
    tree_shed: bool,
    /// Whether this session has said that the server answers with another model than the one asked for.
    served: ServedAs,
}

/// Whether a tree was read in the session on screen: before one is, the overlay has nothing to show.
#[derive(Debug, Default)]
enum TreeRead {
    /// None yet: the first read is out or owed.
    #[default]
    Not,
    /// None yet, and the last read failed with this row.
    Failed(UiEvent),
    /// One is: the overlay shows the last read.
    Read,
}

impl Here {
    /// A session nothing of which is on screen yet; folders on its approval cards are written under `home` as `~`.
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
            speed_run: 0,
            tree_shed: false,
            served: ServedAs::default(),
        }
    }
}

/// What woke the loop, with what it brought. [`Controller::wake`] is the one way in: every variant is read at an
/// instant, so none can be handled at the clock the last wake left.
#[derive(Debug)]
pub(crate) enum Wake {
    /// A signal asked the chat to end with this exit.
    Signal(Exit),
    /// The terminal sent a key, a paste, a resize or a focus change, which the input thread read at `at`.
    Input {
        /// What it sent.
        message: Msg,
        /// When it was read, on the runtime's clock.
        at: Mono,
    },
    /// An event of the session.
    Core(Event),
    /// The approver's question.
    Ask(Ask),
    /// The run's task ended: it returned, or was dropped at the end of its grace.
    Run(Finish<Result<RunEnd, RunError>>),
    /// A shell line's task ended: its outcome (the entry, and whether a job it left was stopped) returned, or was dropped
    /// at the end of its grace.
    Shell(Finish<Result<CommandOutcome, CommandError>>),
    /// A switch's task ended: it returned how it went, or was dropped at the end of its grace.
    Connected(Finish<Connected>),
    /// A move's task ended: it returned, or was dropped at the end of its grace after a quit.
    Move(Finish<Result<(), SessionError>>),
    /// A tree read ended.
    Refreshed(Result<Box<Refreshed>, SessionError>),
    /// The list's read ended.
    Listed(Result<Listing, SessionError>),
    /// An opening ended: the session's id, its transcript and what the engine holds of it.
    Opened(Result<(SessionId, Replay, Held), SessionError>),
    /// A new session's making ended: its id and its (empty) transcript, or why none was made and the open one stays.
    Made(Result<(SessionId, Replay), Refusal>),
    /// The walk of the work folder's files ended.
    Files(Result<WorkFiles, ToolError>),
    /// The read of the notes files for `/memory` ended: the text to show, or why a file could not be read.
    Memory(Result<String, MemoryError>),
    /// The person's change of the todo list: the change and the list after it, or why it was not made.
    Todo(Result<(TodoEdit, TodoList), SessionError>),
    /// The read of the project's prompt history ended.
    History(Result<Recalled, StoreError>),
    /// A write of prompts to the history ended: how many were not kept for their length, or why the write failed.
    Remembered(Result<usize, StoreError>),
    /// The person's editor ended, and the terminal is the chat's again: how it ended, and the terminal's size now (it may
    /// have changed while the editor had the screen).
    Edited {
        /// What the session came back with.
        outcome: Outcome,
        /// The size now, columns then rows; `None` when it cannot be read.
        size: Option<(u16, u16)>,
    },
    /// The work folder's branch was read again, after a run or a shell line ended.
    Branch(Branch),
    /// Nothing came: a frame or a tick fell due and the loop slept as long as it was told.
    Timer,
}

impl Wake {
    /// The instant this wake is handled at: a message of the terminal's own (the one it was read at), any other the
    /// moment the loop took it.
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
            | Wake::Todo(_)
            | Wake::History(_)
            | Wake::Remembered(_)
            | Wake::Edited { .. }
            | Wake::Branch(_)
            | Wake::Timer => now.mono,
        }
    }
}

/// The chat's state and rules.
#[derive(Debug)]
pub(crate) struct Controller {
    ui: Ui,
    pacer: Pacer,
    /// What belongs to the session open now.
    here: Here,
    /// What is out: the live session's lanes, an opening, or the chat's end.
    out: Out,
    /// What the runtime must do.
    actions: Vec<Action>,
    /// The UI events of the event being mapped; kept to reuse its room.
    scratch: Vec<UiEvent>,
    /// Added to the runtime's instants (see the module's docs).
    shift: u64,
    /// The runtime's last instant.
    last: Mono,
    /// The header the chat opened with, drawn again above a session opened from the list.
    header: Option<Header>,
    /// The person's home folder, which folders on approval cards are written under as `~`.
    home: Option<String>,
    /// The session open now.
    current: Option<SessionId>,
    /// The session whose request the chat sent the engine last: the engine holds no other session's floor.
    sent: Option<SessionId>,
    /// Whom the terminal belongs to.
    terminal: Lending,
    /// The person's editor, from their environment.
    editor: Editor,
    /// How the person wants to be called back to the window.
    notify: Notify,
    /// Whether this process lists the `todo` tool in the sessions it makes ([`Controller::todo`]).
    todo: TodoSwitch,
    /// The notices to write with the next frame, in the order they happened.
    notices: Vec<Notice>,
    /// Detached `notify` hooks queued for the runtime to fire without delaying the chat loop.
    pending_notifies: Vec<(tongs_core::hooks::NotifyKind, String, String)>,
    /// The MCP servers of this process, which `/mcp` reads as they stand when it is typed.
    servers: Arc<Servers>,
    /// The Agent Skills listing for `/skills`.
    skills: SkillListing,
    /// The lifecycle hooks listing for `/hooks` (tracks `failed_last_run` across runs).
    hooks: HookListing,
    /// Stateful hooks manager for `/hooks trust` and `/hooks untrust` live-swapping.
    hook_manager: Option<crate::hooks::project::HookManager>,
    /// What the file says of the engine's context window and when to compact, and where the policy stands (armed, or
    /// stopped by an automatic compaction the model answered unusably): the one place the policy is held. A new session
    /// arms it again ([`Controller::enter`]); so does a compaction run that worked, at its end ([`Controller::run_done`]).
    context: Context,
    /// Whether the prompts sent are kept in the project's history file.
    history: History,
    /// The permission mode in force, which every session's gate reads; none for a chat with no tools, where the UI shows
    /// no mode and a key or a command that asks for one is refused.
    mode: Option<Arc<ModeSeat>>,
    /// What this chat shows now: the file's `show`, with the choices `/set` made.
    chosen: Show,
    /// The choices `/set` made in this chat: their source in `/config` is this chat.
    chosen_here: Vec<ShowKey>,
    /// The settings in force when the chat started, as `/config` lists them.
    entries: Vec<Listed>,
    /// What was last read of the work folder: the branch and the project file the UI was last told.
    workspace: Workspace,
    /// The terminal's title as the last frame left it (`None`: not written), and the first prompt's title until the core
    /// names the session.
    titled: Titled,
}

/// The terminal's title the chat has written, and what names the session before the core does.
#[derive(Debug, Default)]
struct Titled {
    /// The text written last; `None` before the first write and after the editor's return, which writes it anew.
    written: Option<String>,
    /// The session's title taken from its first prompt when it was sent: the tree read that gives the core's title
    /// follows the run, and the tab should not wait for it.
    first: Option<String>,
}

impl Controller {
    /// A chat on a terminal of `config`'s size that has shown nothing yet.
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
            workspace: Workspace::unread(),
            titled: Titled::default(),
        }
    }

    /// Tells the controller the colour scheme chosen by `--theme` or the config file.
    pub(crate) fn scheme(&mut self, scheme: Scheme) {
        self.show(UiEvent::SchemeIs { scheme });
    }

    /// Tells the controller the loaded Agent Skills for `/<name>` and the catalog for `/skills`.
    pub(crate) fn skills(&mut self, commands: Vec<SkillCommand>, listing: SkillListing) {
        self.skills = listing;
        self.show(UiEvent::Skills { skills: commands });
    }

    /// Tells the controller the configured lifecycle hooks listing for `/hooks`.
    pub(crate) fn hooks(&mut self, listing: HookListing) {
        self.hooks = listing;
    }

    /// Installs the live hooks manager for `/hooks`, `/hooks trust`, and `/hooks untrust`.
    pub(crate) fn hook_manager(&mut self, manager: crate::hooks::project::HookManager) {
        self.hooks = manager.listing();
        self.hook_manager = Some(manager);
    }

    /// Applies `/hooks trust` (`trust = true`) or `/hooks untrust` (`trust = false`) and updates the listing.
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

    /// Tells the controller what was read of the work folder at start-up. The UI is told only what there is to name; what
    /// could not be read is said by the opening's notes ([`Workspace::notes`]).
    pub(crate) fn workspace(&mut self, read: Workspace) {
        self.told_workspace(read);
    }

    /// The work folder's branch was read again, after a run or a shell line ended. The UI is told when the names differ
    /// from what it was told last, so a read that finds nothing new is no event and a branch that went away is told as
    /// none; a head that could not be read now, and could be before, is said once by its row.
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

    /// Takes `read` as the last read, telling the UI its names when they changed.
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

    /// Tells the controller what the chat shows and the settings `/config` lists. Said once, before the chat opens: the UI
    /// is told first, so its opening is drawn as chosen.
    pub(crate) fn shown(&mut self, show: Show, entries: Vec<Listed>) {
        self.chosen = show;
        self.entries = entries;
        self.show(UiEvent::ShowIs { show });
    }

    /// `/set KEY VALUE`: a choice of what the chat shows, for this chat only, or the refusal by name.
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

    /// Tells the controller whether the prompts sent are kept in the project's history file. On, the file is read at the
    /// chat's start (the first pass of the loop takes the ask) and each prompt sent is appended; off, no file is read or
    /// written and the history is this chat's alone. Said once, before the chat opens.
    pub(crate) fn history(&mut self, history: History) {
        self.history = history;
        match history {
            History::On => {
                self.actions.push(Action::ReadHistory);
                // The screen says the earlier prompts are being read to an Up that finds none yet.
                self.show(UiEvent::HistoryReading);
            }
            History::Off => {}
        }
    }

    /// Tells the controller which seat holds the permission mode: the UI shows it from the next session's opening on,
    /// Shift-Tab and `/mode` change it, and a reopened session's recorded mode is put in it.
    pub(crate) fn modes(&mut self, seat: Arc<ModeSeat>) {
        self.mode = Some(seat);
    }

    /// Tells the controller which MCP servers this process holds, for `/mcp`.
    pub(crate) fn servers(&mut self, servers: Arc<Servers>) {
        self.servers = servers;
    }

    /// Tells the controller which editor the person has: the key that opens it answers by name when there is none.
    pub(crate) fn editor(&mut self, editor: Editor) {
        self.editor = editor;
    }

    /// Tells the controller how the person wants to be called back to the window.
    pub(crate) fn notify(&mut self, notify: Notify) {
        self.notify = notify;
    }

    /// Tells the controller whether this process lists the `todo` tool in the sessions it makes (`names`, the frozen
    /// list): a session that lists it gets its list drawn.
    pub(crate) fn todo(&mut self, names: &[String]) {
        self.todo = if names.iter().any(|name| todo::is_todo(name)) {
            TodoSwitch::On
        } else {
            TodoSwitch::Off
        };
    }

    /// Whether a run begun now compacts its own tool loop: the policy as it stands ([`Context::upkeep`]).
    pub(crate) fn upkeep(&self) -> Upkeep {
        self.context.upkeep()
    }

    /// Tells the controller what the file says of the engine's context window: the meter's share, when the chat compacts
    /// on its own, and how long a summary may be.
    pub(crate) fn context(&mut self, context: Context) {
        self.context = context;
    }

    /// Tells the UI what holds the `shell` tool's commands to the work folder, once: the status rule says so, by name,
    /// when this machine could not give the sandbox, and says nothing while it works or was asked off. It draws nothing
    /// itself.
    pub(crate) fn sandbox(&mut self, shown: SandboxShown) {
        self.show(UiEvent::SandboxIs { shown });
    }

    /// Tells the UI which engines the config file names, once: `/model` lists them when there are several, says which
    /// the chat is on (`chosen`), and `/model NAME` knows which names are engines. It draws nothing.
    pub(crate) fn engines(&mut self, names: Vec<String>, chosen: Option<String>) {
        let engines = names.into_iter().map(|name| Engine { name }).collect();
        self.show(UiEvent::Engines { engines, chosen });
    }

    /// Opens the chat: the header, a reopened session's transcript, and the tree asked for (with the resume card for
    /// a reopened session).
    pub(crate) fn open(&mut self, opening: Opening) {
        self.home = opening.home;
        self.header = Some(opening.header);
        self.enter(
            opening.session,
            opening.replay,
            opening.began,
            Mono(0),
            Entry::First,
        );
        for text in opening.info {
            self.show(UiEvent::Info { text });
        }
        for row in &opening.notes {
            self.show(refusal_of(&Refusal::of(row)));
        }
    }

    /// Draws `session` as open: the header, its transcript played at `at`, and its tree asked for (with the resume
    /// card for a reopened one). The one way in for the session the chat starts with and one chosen in the list.
    /// The tree is one fact on both sides: what belonged to the session left goes here, and the header's `Opened`
    /// clears the UI's tree, so until the new one is read neither shows a tree, and no key reaches the old one.
    ///
    /// The header's Gleed is in the pose `began` names: what the engine holds of the session, read when it was opened (never
    /// the list card's, which was read at Ctrl-O), as the resume card of this opening says it.
    fn enter(
        &mut self,
        session: SessionId,
        mut replay: Replay,
        began: Began,
        at: Mono,
        entry: Entry,
    ) {
        // A new session holds nothing and shows no card; a reopened one shows its card and holds what it was read to.
        let (held, resumed) = match began {
            Began::New => (Held::Empty, false),
            Began::Reopened(held) => (held, true),
        };
        self.current = Some(session);
        self.titled.first = None;
        self.here = Here::new(self.home.clone());
        // Another session is another history: what stopped the policy in the last one says nothing of this one.
        self.context = self.context.armed();
        self.here.tools = std::mem::take(&mut replay.tools);
        let recorded = replay.mode;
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
        // Before the transcript: its todo rows are drawn only when the session has the tool.
        let todo = match &self.here.tools {
            SessionTools::Made => self.todo,
            SessionTools::Saved(saved) if saved.offers(tongs_core::todo::TOOL) => self.todo,
            SessionTools::Saved(_) => TodoSwitch::Off,
        };
        self.show(UiEvent::Todo {
            change: TodoChange::Is { switch: todo },
        });
        self.play(replay, at);
        self.mode_opened(recorded, entry);
        self.refresh(Request::plain(resumed, resumed));
    }

    /// The mode on screen for the session just drawn as open. The session the chat starts with ([`Entry::First`]) is put
    /// back in the mode its journal says it was left in (`recorded`), and a row says so when that is not `ask`: the same
    /// mode, except `all` in a chat that does not allow it, which is `ask` and gets its own row. A session opened later,
    /// from the list or by `/new` ([`Entry::Later`]), goes on in the mode the chat is in: what the person chose is not
    /// taken back by the session they open, and the session gets its record before its first judged call. The status
    /// line is told the mode either way.
    fn mode_opened(&mut self, recorded: Recorded, entry: Entry) {
        let Some(seat) = self.mode.clone() else {
            return;
        };
        if let (Entry::First, Recorded::Was(recorded)) = (entry, recorded)
            && let Some(row) = mode_reopened(seat.reopen(recorded))
        {
            self.show(row);
        }
        self.show(UiEvent::ModeIs {
            mode: ui_mode(seat.get()),
        });
    }

    /// Shift-Tab: the next mode of the cycle, which the status line shows. The UI asks only a chat it was told a mode by.
    fn cycle_mode(&mut self) {
        let Some(seat) = self.mode.clone() else {
            self.bell();
            return;
        };
        let mode = seat.cycle();
        self.show(UiEvent::ModeIs {
            mode: ui_mode(mode),
        });
        self.owe_mode();
    }

    /// `/mode NAME`: the mode the person named, or a row saying why the seat did not take it.
    fn set_mode(&mut self, mode: ApprovalMode) {
        let Some(seat) = self.mode.clone() else {
            self.bell();
            return;
        };
        match seat.set(mode) {
            Ok(()) => {
                self.show(UiEvent::ModeIs {
                    mode: ui_mode(seat.get()),
                });
                self.owe_mode();
            }
            Err(error) => self.show(mode_refused(error)),
        }
    }

    /// Plays a transcript into the UI at `at` (an instant of the runtime's): its rows become scrollback, the sends and
    /// bells its replay makes are not acted on (no run is on while one plays, and what the terminal sent meanwhile
    /// waits, so the UI holds no queued message to send), and the clock moves on by its span.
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

    /// The screen's todo list is `list`, the one the journal holds where the rows about to play start
    /// ([`Replay::todo`]): it draws nothing, and the rows set it as they were committed.
    fn list_starts(&mut self, list: tongs_tui::TodoList) {
        self.show(UiEvent::Todo {
            change: TodoChange::Now { list },
        });
    }

    /// The UI's instant of the runtime's `at`.
    const fn local(&self, at: Mono) -> Mono {
        Mono(at.0.saturating_add(self.shift))
    }

    /// What the key router knows now.
    pub(crate) fn facts(&self) -> Facts {
        let tree = match (self.ui.tree_selection(), self.ui.state().tree_chosen()) {
            (Some(_), Some(chosen)) => Some(Picked::Chosen(chosen)),
            (Some(here), None) => Some(Picked::Here(here)),
            (None, Some(_) | None) => None,
        };
        let unread = match (&self.here.read, &self.out) {
            // Only with the composer at the keys and no turn on screen: a row shown then would end that turn, and
            // the tree is read again after it.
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

    /// What woke the loop, taken at `now` (the instant its clock was read): the one way into the controller, so no wake
    /// can leave the UI's clock where the last one left it. The clock moves to the wake's instant first, whatever
    /// the wake is, and then the wake is handled: whatever it starts (a turn, a glow, a card) is stamped with the time
    /// it starts, and a refresh that took two seconds does not take them off the glow that follows it. A message the
    /// terminal sent is read at the instant the input thread stamped it ([`Typed`]).
    pub(crate) fn wake(&mut self, wake: Wake, now: Now) {
        self.clock(wake.at(now));
        match wake {
            Wake::Input { message, at } => self.apply(Typed { message, at }),
            Wake::Signal(exit) => self.signal(exit),
            Wake::Timer => {}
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
            Wake::Todo(edited) => self.told([todo::edited_event(edited)]),
            Wake::History(result) => self.told(history_events(result)),
            Wake::Remembered(result) => self.told(kept_event(result)),
            Wake::Branch(branch) => self.branch_read(branch),
            Wake::Edited { outcome, size } => self.edited(outcome, size),
        }
    }

    /// A signal asked the chat to end. While the editor has the terminal an interrupt is the editor's (the terminal sent
    /// it to the whole foreground group, the editor included), so it ends nothing here; any other signal is asked of
    /// the chat itself, and the chat ends once the editor has ([`Controller::ending`]). The editor is told, so that it
    /// does: the first such signal is passed on to it, and the next one, while it is still out, kills it. No clock
    /// decides when a person's second signal comes.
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

    /// Tells the editor what the chat was asked to end by (`exit`), as far as `told` says it was told: the signal
    /// itself the first time, a kill after. An exit that is no signal to pass on tells nothing.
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

    /// The editor the composer was lent to ended ([`Action::Edit`]): the terminal is the chat's again, and the UI is told
    /// what came back: the new text, the old text and why it stays, or that nothing changed. The size is applied first,
    /// so what is drawn next fits the terminal as it is. Everything the input thread read before the editor started was
    /// taken while the terminal was lent, so none of it is waiting: the loop takes the keys' queue before the tasks' end
    /// (a biased select), and the thread reads nothing between its park and the return.
    fn edited(&mut self, outcome: Outcome, size: Option<(u16, u16)>) {
        self.terminal = Lending::Ours;
        if let Some((cols, rows)) = size {
            drop(self.ui.apply(Msg::Resize { cols, rows }));
        }
        self.show(UiEvent::Edited {
            edited: outcome.edited(),
        });
        // The hand-over gave the terminal's title back: this chat's is written again.
        self.titled.written = None;
        self.pacer.mark_dirty();
    }

    /// The UI asked for the editor with `text`. With none set, or one that cannot be read, the person is told by name
    /// and the composer keeps its text; else the terminal is lent: the UI's region is taken off the screen, and the
    /// runtime hands the terminal over and runs the editor.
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

    /// Whether `typed` is a key or a paste of the editor's time: taken while the editor has the terminal (what the input
    /// thread sent before it was parked, and the keys that were typed after the one that asked for the editor). It is not
    /// the person's to the chat, and is dropped.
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

    /// Moves the UI's clock to `now` (never back), so whatever the next messages start is stamped with the time it
    /// starts. A frame is wanted when the tick changed what the screen shows, the last frame of a movement included.
    fn clock(&mut self, now: Mono) {
        self.last = self.last.max(now);
        let now = self.local(now);
        self.pacer.clock(&mut self.ui, now);
    }

    /// Where what the terminal sends goes now: it waits while a session opens and while the live session's hold says
    /// so (a move being drawn, a request waiting to start); after the chat's end it goes nowhere.
    fn inbox(&mut self) -> Inbox<'_> {
        match &mut self.out {
            Out::Live(lanes) => match &mut lanes.hold {
                Hold::Nothing => Inbox::Now,
                Hold::Drawn(waiting) | Hold::Asked { waiting, .. } => Inbox::Waits(waiting),
            },
            Out::Open(waiting) => Inbox::Waits(waiting),
            Out::Ended(_) => Inbox::Shut,
        }
    }

    /// A message from the terminal: a key, a paste, a resize or a focus change. A quit is judged against the screen
    /// as it stands (which shows none of what waits) and ends the chat as a signal does, unless what waits changes the
    /// composer's text: then it waits behind it, to be judged once that is on screen. Until a list asked for is on
    /// screen, a key that types withdraws it and a key that moves in it waits for it. The message is applied at the
    /// instant it was read ([`Pacer::input`]): a turn it starts begins then, not at the last tick before a pause, and a
    /// key typed before an approval card armed is not a decision however late it is applied. What waited is handed on
    /// with the instants it was read at.
    fn apply(&mut self, typed: Typed) {
        if self.is_editors(&typed) {
            return;
        }
        let quits = self.quits(&typed.message);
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

    /// Does what `route` says with `typed`: the one place a routed message goes, whether a key came from the terminal
    /// or the UI asked for it ([`Controller::tree_asked`]).
    fn routed(&mut self, typed: Typed, route: Route) {
        let was_open = self.ui.state().tree_open();
        match route {
            Route::Ui => {
                let at = self.local(typed.at);
                let effects = self.pacer.input(&mut self.ui, typed.message, at);
                self.effects(effects);
            }
            Route::Retry(picked) => {
                // The tree is open (the route read its selection): Esc closes it and decides nothing.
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
            self.refresh(Request::full());
        }
        self.pacer.mark_dirty();
    }

    /// `/tree`: the person asked for the tree in words. It is asked of the router as Ctrl-T is, so the one decision
    /// serves both: a tree that could not be read shows why and opens nothing, and any other is opened by the key,
    /// which reaches the UI as if it had been pressed now.
    fn tree_asked(&mut self) {
        let key = Key::ctrl('t');
        let route = keys::route(key, self.facts());
        let typed = Typed {
            message: Msg::Key(key),
            at: self.last,
        };
        self.routed(typed, route);
    }

    /// Whether `message` ends the chat as it comes: a second Ctrl-C while a cancel lands, or a key the UI quits on as
    /// the screen stands (Ctrl-D, or Ctrl-C, on the empty composer it shows).
    fn quits(&self, message: &Msg) -> bool {
        match message {
            Msg::Key(key) => {
                keys::route(*key, self.facts()) == Route::Quit || self.ui.state().quits(*key)
            }
            Msg::Event(_)
            | Msg::Paste { .. }
            | Msg::Resize { .. }
            | Msg::Tick { .. }
            | Msg::Focus { .. } => false,
        }
    }

    /// What `message` is to a list asked for and not yet on screen, and whether it waits for it: a paste, a key that
    /// types or sends, and Esc withdraw it; ↑ ↓ Page Up, Page Down, Home, End wait for it while the composer has the
    /// keys (with an overlay up they are that overlay's); anything else goes on.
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

    /// What `key` is to a list asked for and not yet on screen.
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

    /// Hands what the terminal sent while it waited to the UI, in order, as if it came now. An Enter that would run a
    /// command line is not handed on: the person pressed it before they saw the screen it would run on (a session
    /// opened, a move drawn), and a command is run only by an Enter pressed on the screen they saw. From that Enter on
    /// what was held is a draft ([`Controller::draft`]): the line stays in the composer, what follows it is typed after
    /// it, and no later Enter sends the two as one message. What came before it is replayed as it came. A held Ctrl-G is
    /// not handed on either (an editor is opened only from a screen the person saw). Whatever of this is dropped without
    /// an effect rings the bell, once.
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

    /// A held Enter that must not send or run what the composer holds: a new line where more text follows it, else
    /// nothing, so what was typed stays in the composer. Whether it went nowhere.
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

    /// A held Esc or Ctrl-C for the composer: it stops the turn that runs by the time it is replayed, as the person
    /// typed it to, and is dropped when nothing runs (see [`Drafted::Interrupt`]). Held keys never interrupt a turn that
    /// ended before: a key is judged against the screen as it stands at its replay, in order, so a turn that an earlier
    /// held Enter started is one it can stop.
    fn held_interrupt(&mut self, typed: Typed) {
        if let Msg::Key(key) = typed.message
            && self.ui.state().interrupts(key)
        {
            self.apply(typed);
        }
    }

    /// Gives what the terminal sent behind something that did not happen (a request wrong at its turn, a move or an
    /// opening refused) back to the person as a draft, sending and asking nothing: each message is read as the
    /// composer or the tree a held Ctrl-T opened would have read it ([`drafted`]), and only what edits the composer's
    /// text, moves its cursor or is the terminal's own state is handed on, in order, with an Esc or Ctrl-C that stops
    /// a turn that runs. A key that would send the text makes a new line where more text follows it and goes where none
    /// does, so what was typed stays in the composer, as a stopped turn's queue does; an Enter that goes so rings the
    /// bell, once, unless `rang` says the bell was rung for this hold already, so a held Enter never vanishes without a
    /// sign; a held Ctrl-G, which opens no editor from a screen the person did not see, rings it the same way. Quit keys and every key meant for the tree are not replayed.
    fn draft(&mut self, waiting: Waiting, rang: bool) {
        let mut place = Place::Composer;
        let held: Vec<(Typed, Drafted)> = waiting
            .into_typed()
            .into_iter()
            .map(|typed| {
                let (drafted, next) = drafted(&typed.message, place);
                place = next;
                (typed, drafted)
            })
            .collect();
        // Whether text follows each message, read from the last one back.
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
                // A held Ctrl-G is dropped as it is when the hold is released ([`Controller::release`]): with a sign.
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

    /// Hands on the input held for the move that is out to be drawn, now that it is.
    fn release_drawn(&mut self) {
        if let Some(waiting) = self.take_drawn() {
            self.release(waiting);
        }
    }

    /// Takes the input held for the move that is out to be drawn; `None` when the hold is not that (nothing is held,
    /// or a request the person asked since holds it, which goes once the session is free).
    fn take_drawn(&mut self) -> Option<Waiting> {
        let Out::Live(lanes) = &mut self.out else {
            return None;
        };
        match mem::take(&mut lanes.hold) {
            Hold::Drawn(waiting) => Some(waiting),
            hold @ (Hold::Nothing | Hold::Asked { .. }) => {
                lanes.hold = hold;
                None
            }
        }
    }

    /// Tells the UI what the composer's files or history brought, and wants a frame for it: no key changed the screen.
    fn told(&mut self, events: impl IntoIterator<Item = UiEvent>) {
        for event in events {
            self.show(event);
        }
        self.pacer.mark_dirty();
    }

    /// Applies one UI event and acts on what it asks.
    fn show(&mut self, event: UiEvent) {
        let effects = self.ui.apply(Msg::Event(event));
        self.effects(effects);
    }

    /// Updates per-run counters and `/hooks` failure flags from core events.
    fn note_run_and_hooks(&mut self, event: &Event) {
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

    /// An event of the session, read at `now` (the clock is already there: [`Controller::wake`]).
    fn core(&mut self, event: &Event, now: Now) {
        let now = Now {
            mono: self.local(now.mono),
            ..now
        };
        self.note_run_and_hooks(event);
        if let Event::TurnEnded {
            end: TurnEnd::Answered { .. },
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
        // The core sends a move's event only between runs, from the move's job; with no move out it has nothing to
        // tell.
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
        // The first request's end after a move pays its row, from that request's own counts or with none. Lost events
        // may have held that end: a later request never stands in for it.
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
        // A refusal row ends the UI's turn, but an unreadable call or lost events do not end the core's run: it asks
        // the model again. The turn goes on on screen too, so Esc still stops it and Enter still queues.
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
            self.show(UiEvent::TurnStarted);
        }
        self.scratch = mapped;
        // The server answers as another model than the one the header names: one row for the session, never an error.
        if let Event::TurnEnded { model, .. } = event
            && let Some(header) = &self.header
            && let Some(text) = self.here.served.note(&header.model, model.as_ref())
        {
            self.show(UiEvent::Info { text });
        }
        // Each request's end is the last one's, until the next: its prompt is what the meter and the policy read.
        if let Event::TurnEnded { usage, .. } = event {
            // A reported count holds every image the request carried: none stands uncounted until a call returns more.
            if let Reused::Reported { .. } = usage.reused {
                self.here.images = self.here.images.counted();
            }
            self.measured(match usage.reused {
                Reused::Reported { prompt, .. } => Some(prompt),
                Reused::NotReported => None,
            });
        }
        // The images a call returns join the next request, and no count holds them: the meter says how many, and the policy
        // counts them.
        if let Event::CallFinished {
            outcome: CallOutcome::Output { images, .. },
            ..
        } = event
            && !images.is_empty()
        {
            self.here.images = self.here.images.grown(images.len());
            self.show_context();
        }
        // What is sent now is the summary and the kept turn: no request has counted that yet, so the meter's figure goes by
        // its one path ([`Controller::measured`]), which also tells the UI to clear the figures it showed.
        if let Event::Compacted { .. } = event {
            self.measured(None);
        }
        self.pacer.mark_dirty();
    }

    /// The approver's question has arrived: answered now if the person already has. With no run on, the gate that
    /// asked is gone with it, and the reply is dropped unanswered.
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

    /// The person decided the open question. With no run on there is no gate to answer: its card went with its turn.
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

    /// The run is over and every event it sent has been read: its future returned, or it was dropped at the end of
    /// its grace. The UI's turn ends, or what the person sent after it starts; the tree is read again once nothing
    /// holds the session (after the edit's branch, or the next message's run), and then what waited for it goes.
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
                    // The runtime reports a run's end only for the run it started, and the job leaves `Run` only
                    // here.
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        let stop = cancel.stop();
        // How the core ended the run, when it did: a model turn that ended on its own answer is the only one the policy
        // reads.
        let ended = match &finish {
            Finish::Returned(Ok(end)) => Some(end.stop),
            Finish::Returned(Err(_)) | Finish::Dropped => None,
        };
        // What became of a compaction run: who asked, and what it wrote or why not (see [`Unworked`]).
        let compaction = match doing {
            Doing::Compaction(by) => Some((by, Unworked::of(&finish))),
            Doing::Turn => None,
        };
        // A quit waited for this end: the chat leaves now, writing a switch it still owes first, and what the rows below ask
        // starts nothing.
        let leaving = match cancel {
            Cancel::Leaving(exit) => {
                self.leave(exit);
                Some(exit)
            }
            Cancel::Armed(_) | Cancel::Fired => None,
        };
        match (finish, start) {
            // Refused before the run began (busy, a journal that cannot be read): no event says so. (The runtime
            // reports the end of a run it took, so one still asked is one it spawned.) An automatic compaction with
            // nothing yet to summarize is not a refusal: the person asked for nothing, and the next turn's end asks again.
            (Finish::Returned(Err(error)), Start::Asked | Start::Spawned) => {
                // `RunError::PromptBlocked` already emitted one plain-English `Event::Hooked { outcome: Blocked }`
                // row on the event stream, so showing a second `prompt_blocked:` refusal would duplicate it with an
                // internal identifier.
                if compaction != Some((By::Policy, Some(Unworked::NotYet)))
                    && !matches!(error, RunError::PromptBlocked { .. })
                {
                    self.show(refusal_of(&Refusal::of(&error)));
                }
            }
            (Finish::Returned(Ok(_)), Start::Asked | Start::Spawned | Start::Started)
            | (Finish::Returned(Err(_)), Start::Started) => {}
            (Finish::Dropped, Start::Asked | Start::Spawned | Start::Started) => {
                self.show(UiEvent::Refusal {
                    reason: "dropped: the run did not end after its cancel and was dropped"
                        .to_owned(),
                    next_step: "the session's next message repairs its journal first".to_owned(),
                });
            }
        }
        // The policy changes here and nowhere else, at a compaction run's end. One that worked, by hand or not, arms it.
        // An automatic one the model answered unusably, or that was stopped, stops it: the same request would end the same
        // way at every turn's end, so only `/compact` compacts until one has worked. One that got no answer, or had
        // nothing to summarize yet, leaves it armed, and the person's own failing leaves it as it was.
        match compaction {
            Some((_, None)) => self.context = self.context.armed(),
            Some((By::Policy, Some(Unworked::Unusable))) => self.context = self.context.stopped(),
            Some(
                (By::Policy, Some(Unworked::NotYet | Unworked::Unanswered))
                | (By::Person, Some(Unworked::NotYet | Unworked::Unanswered | Unworked::Unusable)),
            )
            | None => {}
        }
        let own_end = matches!(shows, Shows::Run);
        match (leaving, shows) {
            // The run's end: a UI whose turn its events ended already draws nothing.
            (Some(_) | None, Shows::Run) => self.show(UiEvent::TurnEnded { stop }),
            // The UI shows the next one's turn: the chat ends before it is sent, and the row says so.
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
            // The job is none now: asked again, they start as they would have with nothing out.
            (None, Shows::Shell(command)) => self.shell(command),
            (None, Shows::Connect(engine)) => self.switch_engine(engine),
        }
        if leaving.is_none() {
            if own_end && doing == Doing::Turn && ended == Some(CoreStop::EndTurn) {
                self.compact_when_due();
            }
            self.refresh(Request::plain(false, self.ui.state().tree_open()));
            self.actions.push(Action::ReadBranch);
            self.settle();
        }
        self.pacer.mark_dirty();
    }

    /// The move is over: its `head` entry is synced (`Ok`), or it was refused and nothing was written. A move the chat
    /// was quit behind ends the chat now, its refusal on screen if it was refused.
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
                // A switch made since is written before the chat ends, behind the same grace.
                self.leave(exit);
                self.pacer.mark_dirty();
                return;
            }
            // The runtime reports a move's end only for the move it started, and the job leaves `Move` and `Leaving`
            // only here and in `move_dropped`.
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
            // The mode's record moved nothing: what the terminal sent while it was out goes on.
            (Ok(()), Then::Recorded) => self.release_drawn(),
            (Err(error), Then::Recorded) => {
                self.show_not_recorded(&error, Chat::GoesOn);
                self.release_drawn();
            }
            // For an edit still to be sent the row also ends the turn the UI showed for its text.
            (Err(error), Then::Send(_)) => self.refused_move(&error),
            // What was typed while a switch, a branch or a retry was out goes back to the composer: it was typed for
            // the place the move did not reach.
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

    /// A refused move's rows: the tree as it is back on screen (a breadcrumb that went ahead to an edit's branch comes
    /// back, whether the edit is still to be sent or was stopped since), then the refusal.
    fn refused_move(&mut self, error: &SessionError) {
        self.show(UiEvent::TreeChanged {
            tree: self.here.shown.snapshot.clone(),
        });
        self.show(refusal_of(&Refusal::of(error)));
    }

    /// The move the chat was quit behind did not return within its grace, and its future was dropped: whether it
    /// happened is not known here (the core's move is cancel safe; the next open repairs the journal and shows the
    /// active head). A row says so (for the record of a mode switch, the row that says the switch may not be in the
    /// journal), and the chat ends with the quit's exit, with nothing more asked of that journal: a switch made since is
    /// said, not written. The runtime gives a move up only once its token fired, and only the quit fires it, making the
    /// job [`Job::Leaving`].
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
                reason:
                    "dropped: the move did not end within its grace after the quit and was dropped"
                        .to_owned(),
                next_step: "the session's next open shows which head is active".to_owned(),
            }),
            Behind::Record => self.show_not_recorded(&DROPPED, Chat::Ends),
        }
        self.end_without_writing(exit, &DROPPED);
        self.pacer.mark_dirty();
    }

    /// Says the permission mode in force is not in the session's journal, for `why`. Only a chat that has a mode (a seat)
    /// is owed a record, so only such a chat gets the row.
    fn show_not_recorded(&mut self, why: &dyn Display, chat: Chat) {
        if let Some(seat) = self.mode.clone() {
            self.show(mode_not_recorded(seat.get(), why, chat));
        }
    }

    /// The tree is read again: the overlay takes the tree, and what the move does on screen is drawn, then what the
    /// terminal sent while it waited for that. A read refused busy is asked again (once whatever holds the session
    /// ends); an edit that waited for the read goes on, unless the read failed otherwise: the refusal row ended the
    /// edit's turn on screen, and the edit goes with it, unsent. Then what waited for the session to be free goes.
    fn refreshed(&mut self, result: Result<Refreshed, SessionError>) {
        let (request, then) = match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.reads) {
                Reads::Out { request, then } => (request, then),
                // The runtime reports a read's end only for the read it started, and the lane leaves `Out` only here.
                reads @ (Reads::Idle | Reads::Owed(_)) => {
                    lanes.reads = reads;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        // Whether this read drew a move: what was held for it is handed on once it has, with or without the tree.
        let drew = request.draws.is_some();
        let (then, drawn, edits) = match result {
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
                    // The overlay has no tree to show: an open one says it is read, which it is no longer, and would
                    // hide the row that says why. It closes, and Ctrl-T shows the row again until a read lands.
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
        // An edit that waited for the read goes on: it waits again if the read was asked again, else its move starts.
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
        self.settle();
        self.pacer.mark_dirty();
    }

    /// The saved sessions are read: the list opens with them when no key that types came since the Ctrl-O that asked
    /// it (a journal that could not be read is counted on a row), and the keys that move in it pressed since move in
    /// it; after a key that types, the composer had the keys, and the list, or why it could not be read, is not shown.
    /// A list that could not be read shows why, and the keys that waited for it go with it.
    fn listed(&mut self, result: Result<Listing, SessionError>) {
        let list = match &mut self.out {
            Out::Live(lanes) => mem::take(&mut lanes.list),
            // An opening starts with the list's lane idle, and the end reads nothing.
            Out::Open(_) | Out::Ended(_) => return,
        };
        match (list, result) {
            // The runtime reports the list's read only for the read it started, and the lane leaves `Asked` and
            // `Withdrawn` only here.
            (List::Idle | List::Withdrawn, Ok(_) | Err(_)) => {}
            (List::Asked(keys), Ok(listing)) => {
                if listing.unreadable > 0 {
                    self.show(UiEvent::Refusal {
                        reason: format!(
                            "unreadable_sessions: {} saved {} could not be read",
                            listing.unreadable,
                            if listing.unreadable == 1 {
                                "session"
                            } else {
                                "sessions"
                            }
                        ),
                        next_step: "`tongs sessions list` names each and why".to_owned(),
                    });
                }
                self.here.listed = listing.ids;
                let effects = self.ui.apply(Msg::Event(UiEvent::SessionsListed {
                    sessions: listing.cards,
                    left_out: listing.left_out,
                }));
                // A card waiting for the person keeps the keys: the bell says the list did not open, and the keys that
                // waited for it go with it.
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

    /// The session chosen in the list is open (`Ok`: its id and transcript; the runtime holds it now), or it was
    /// refused and the one open stays as it was. What belonged to the session left goes: its tree, the row its last
    /// move owed. Then what the terminal sent while it opened.
    fn opened(&mut self, result: Result<(SessionId, Replay, Held), SessionError>) {
        self.entered(
            result
                .map(|(session, replay, held)| (session, replay, Began::Reopened(held)))
                .map_err(|error| Refusal::of(&error)),
        );
    }

    /// The new session `/new` asked for is open (`Ok`: its id and its empty transcript; the runtime holds it now), or it
    /// was refused (the project file, the journal) and the one open stays as it was. The rest is an opening's.
    fn made(&mut self, result: Result<(SessionId, Replay), Refusal>) {
        self.entered(result.map(|(session, replay)| (session, replay, Began::New)));
    }

    /// An opening ended, whichever way it began ([`Controller::opened`], [`Controller::made`]): the session is drawn
    /// as open and what the terminal sent meanwhile is handed on, or the refusal is shown and what was typed for the
    /// session that did not open goes back to the composer, unsent.
    fn entered(&mut self, result: Result<(SessionId, Replay, Began), Refusal>) {
        // Taken, an opening leaves the lanes idle: the session (this one, or the opened one) has nothing out.
        let waiting = match mem::take(&mut self.out) {
            Out::Open(waiting) => waiting,
            out @ (Out::Live(_) | Out::Ended(_)) => {
                // The runtime reports an opening only for the one it started, and the chat leaves `Open` only here.
                self.out = out;
                return;
            }
        };
        match result {
            Ok((session, replay, began)) => {
                self.enter(session, replay, began, self.last, Entry::Later);
                self.release(waiting);
            }
            Err(refusal) => {
                self.show(refusal_of(&refusal));
                self.draft(waiting, false);
            }
        }
    }

    /// Puts a refresh's tree on screen: the resume card first (it starts the UI's tree, title and context afresh),
    /// the tree (on a switch or a branch, the UI's switch line), the path a switch went to, then the title and the
    /// context.
    fn take_tree(&mut self, refreshed: Refreshed) {
        if let Some(card) = refreshed.card {
            // A reopened session owes the row too, beside the bound its card printed (none when it printed
            // "engine state unknown").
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

    /// The last request's prompt on the path on screen is `prompt`, as the engine counted it: the meter shows it (and its
    /// share, where the file names the window), and the policy reads it. `None` is no count: the meter shows none (it
    /// would be another path's or an older request's) and nothing is due.
    fn measured(&mut self, prompt: Option<CoreTokens>) {
        self.here.prompt = prompt;
        self.show_context();
    }

    /// The status line's context: the last count with the images no count holds, or none when no request counted.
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

    /// Whether a move or an opening may start: no job is out and no tree read is out or owed.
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

    /// Whether the engine may still hold what the open session's journal says ([`held_by_engine`]).
    fn held(&self) -> bool {
        held_by_engine(self.sent, self.current)
    }

    /// Asks for a tree read: after the read that is out, or owed until no job holds the session (a read beside a run
    /// is refused busy, one beside a move races it), which is now when none does. A read asked earlier and not yet
    /// sent goes with it.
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
            // An opening asks its session's first read once it lands, and the end reads nothing.
            Out::Open(_) | Out::Ended(_) => {}
        }
        self.start_owed();
    }

    /// Starts the owed tree read once no job holds the session.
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

    /// Writes the permission mode the person switched to into the session's journal, once nothing is out on the session
    /// (a run, a move and a tree read each use its door, which is never queued): the record is a move that draws
    /// nothing ([`Then::Recorded`]), and what the terminal sends meanwhile waits for it. With a job out the switch stays
    /// owed to the job's end.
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

    /// The person switched the mode: it is owed to the session's journal, and goes there at once when nothing is out.
    fn owe_mode(&mut self) {
        if let Out::Live(lanes) = &mut self.out {
            lanes.mode = Recording::Owed;
        }
        self.settle();
    }

    /// What a job's or a read's end lets go: the owed read once no job holds the session, the owed mode record, then,
    /// once nothing is out, the request that waited for it.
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
            hold @ (Hold::Nothing | Hold::Drawn(_)) => lanes.hold = hold,
        }
    }

    /// Enter on `node` in the tree the screen shows (which is `here.shown`: the two are one fact), bound now: on the
    /// node the conversation is at it asks nothing; elsewhere it asks to go where the node's Enter goes.
    fn go_to(&mut self, node: NodeId) {
        if node == self.here.shown.snapshot.active {
            return;
        }
        match self.here.shown.choices.get(&node) {
            Some(choice) => self.ask_for(Want::Go(choice.target.clone())),
            // Not a node of the tree on screen: there is nowhere to go.
            None => self.bell(),
        }
    }

    /// `r` in the tree the screen shows. On a node the person chose, it is bound now to where that node's retry
    /// branches (on a node that is not an answer there is nothing to retry). On the selection left where the tree
    /// opened, it means the answer where the conversation is, and is bound to that node when the retry starts: a run's
    /// read that lands after the key moves where the conversation is, and the selection with it, as it would have
    /// had it landed first.
    fn retry_at(&mut self, picked: Picked) {
        match picked {
            Picked::Chosen(node) => match self.retry_of(node) {
                Some((at, from_turn)) => self.ask_for(Want::Retry { at, from_turn }),
                None => self.bell(),
            },
            Picked::Here(_) => self.ask_for(Want::RetryHere),
        }
    }

    /// Where the retry of `node`'s answer branches, and the turn it ended in, in the tree the screen shows; `None` on
    /// a node that is not an answer.
    fn retry_of(&self, node: NodeId) -> Option<(EntryId, u32)> {
        self.here
            .shown
            .choices
            .get(&node)
            .and_then(|choice| choice.retry)
    }

    /// A request the person asked, bound to what the screen showed: with a turn running on screen, the bell (the
    /// screen says what holds the session); with nothing out, it starts; else it waits in the hold until nothing is,
    /// and what the terminal sends meanwhile waits with it.
    fn ask_for(&mut self, want: Want) {
        if self.ui.state().is_running() {
            self.bell();
            return;
        }
        if self.free() {
            self.start(want, Waiting::default());
            return;
        }
        match &mut self.out {
            // Asked by a key that came while nothing held the input (else it would be held): the hold was empty.
            Out::Live(lanes) => {
                lanes.hold = Hold::Asked {
                    want,
                    waiting: Waiting::default(),
                }
            }
            // What the terminal sends waits while a session opens, and goes nowhere after the end.
            Out::Open(_) | Out::Ended(_) => {}
        }
    }

    /// Starts what the person asked, with nothing out, after checking it still means something in the tree as it is
    /// now (the bell, and what was typed since given back as a draft, where it does not); what the terminal sent since
    /// it was asked then waits for the move to be drawn, or for the opening.
    fn start(&mut self, want: Want, waiting: Waiting) {
        match want {
            Want::Go(target) => self.go(target, waiting),
            Want::Retry { at, from_turn } => self.retry(at, from_turn, waiting),
            // Bound now, to the answer where the conversation is, which the tree on screen has read last.
            Want::RetryHere => match self.retry_of(self.here.shown.snapshot.active) {
                Some((at, from_turn)) => self.retry(at, from_turn, waiting),
                None => self.refuse(waiting),
            },
            // The press bound a session by its id; an opening takes only one of the admitted list, found again as it is
            // now (as a node is for `Want::Go`): one the list no longer holds means nothing now.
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
            // A new session needs nothing of the tree or the list: it is made in this folder, and the one open stays
            // saved as it is (a switch to another session leaves it the same way).
            Want::New => match &self.out {
                Out::Live(_) => {
                    self.actions.push(Action::New);
                    self.out = Out::Open(waiting);
                }
                Out::Open(_) | Out::Ended(_) => {}
            },
        }
    }

    /// Starts a move from no job: the runtime is asked for it, and the job remembers what follows it, the row it owes
    /// and the token that starts its grace if the chat is quit.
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

    /// Starts a move whose drawing what the terminal sends waits for (a switch, a branch, a retry), with `waiting`,
    /// what it sent since the request was asked. With nothing out, nothing is held but `waiting`: a request asked now
    /// came as a key (the hold was empty), and one that waited was taken out of the hold with what it held.
    fn start_drawn(&mut self, moving: Moving, then: Then, owed: Owed, waiting: Waiting) {
        self.start_move(moving, then, owed);
        if let Out::Live(lanes) = &mut self.out {
            lanes.hold = Hold::Drawn(waiting);
        }
    }

    /// Asks the runtime to write `bytes` to the terminal outside a frame, unless the editor has it ([`Lending::write`]):
    /// the one place [`Action::Bytes`] is made.
    fn write(&mut self, bytes: Vec<u8>) {
        if let Some(written) = self.terminal.write(bytes) {
            self.actions.push(Action::Bytes(written));
        }
    }

    /// Rings the bell: a key the chat cannot act on now. While the editor has the terminal there is none to ring.
    fn bell(&mut self) {
        self.write(b"\x07".to_vec());
    }

    /// A request that means nothing at its turn: the bell, and what was typed behind it back as a draft.
    fn refuse(&mut self, waiting: Waiting) {
        self.bell();
        self.draft(waiting, true);
    }

    /// Goes where a node's Enter went when it was pressed, with nothing out: the node is found again by that target
    /// in the tree as it is now. Gone, now where the conversation is, or a branch with no head name free: it means
    /// nothing now.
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

    /// The bound the switch line will quote for a move to `node`: its price in the tree on screen, which the UI's line
    /// reads too. `None` where no line is drawn (a node one step past where the conversation is) or it quotes none.
    fn quoted(&self, node: NodeId) -> Option<Tokens> {
        let tree = &self.here.shown.snapshot;
        tree.nodes
            .iter()
            .find(|candidate| candidate.id == node)
            .filter(|to| to.parent != Some(tree.active))
            .and_then(|to| to.price.reread)
    }

    /// The person sent `text`: the UI echoed it and shows its turn running. It starts a run, or waits for the run
    /// that is on. The UI sends only with no turn of its own running, so a turn the chat owed a waiting edit is over
    /// on screen, and the message takes its place.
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
            // The chat has ended: nothing more starts.
            Out::Ended(_) => {}
        }
    }

    /// The person typed `/compact` with no turn on screen: the UI shows its turn running, and the engine is asked for the
    /// summary, now or once the run whose turn ended on screen has returned. A move or an opening that is out holds what the
    /// terminal sends, so only a turn ended by something else gets here, and the turn ends with a row that says nothing was
    /// compacted.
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
            // The chat has ended: nothing more starts.
            Out::Ended(_) => {}
        }
    }

    /// Between turns, with nothing else out: a compaction starts on its own when the last request's prompt reached the share
    /// the file names for the window, unless the policy is off or stopped (`Context::due`). The UI shows its turn running, as
    /// for `/compact`. Never in a tool loop: the caller calls this only at a model turn's own end.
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
            self.show(UiEvent::TurnStarted);
            self.begin(Begin::Compaction(By::Policy));
        }
    }

    /// `/compact` came while a move or an opening was out, which hold what the terminal sends: the turn the UI showed for it
    /// ends with a row that says it was not started.
    fn compaction_not_started(&mut self) {
        self.show(UiEvent::Refusal {
            reason: "compaction_not_started: a move or an opening was out".to_owned(),
            next_step: "nothing was changed; send /compact again".to_owned(),
        });
    }

    /// An edit of `node`'s prompt to `edit.text`: a new head where the turn's messages began, and the text sent there.
    /// The UI drew the fork rule and the text and shows the turn running; with a run on, or a tree read out, it waits
    /// for it; with nowhere to branch the turn ends with a refusal row.
    fn edit(&mut self, edit: Edit) {
        match &mut self.out {
            Out::Live(lanes) => match (&mut lanes.job, &lanes.reads) {
                (Job::Run(run), Reads::Idle | Reads::Out { .. } | Reads::Owed(_)) => {
                    run.shows = Shows::Edit(edit);
                }
                (Job::Idle | Job::Edit(_), Reads::Out { .. }) => lanes.job = Job::Edit(edit),
                // A waiting edit the person replaced, or one whose read came back, or one sent behind a run whose read
                // is owed: this one goes now, and an owed read follows its branch.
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
            // The chat has ended: nothing more starts.
            Out::Ended(_) => {}
        }
    }

    /// Starts an edit's move with nothing out, or refuses it where the turn cannot be branched.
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
                reason: "no_branch: the turn cannot be branched before its message".to_owned(),
                next_step: "send the text as a new message".to_owned(),
            }),
        }
    }

    /// A message the UI started a turn for while a move or an opening is out: what the terminal sends then waits for
    /// it, so only a turn ended by something else gets here. The turn ends with a row that says it was not sent.
    fn not_sent(&mut self) {
        self.show(UiEvent::Refusal {
            reason: "not_sent: the message came while a move or an opening was out".to_owned(),
            next_step: "send it again".to_owned(),
        });
    }

    /// A shell line the UI started a run for while a session opens, which holds what the terminal sends: the run ends with a
    /// row that says the command was not run.
    fn command_not_run(&mut self) {
        self.show(UiEvent::Refusal {
            reason: "command_not_run: an opening was out".to_owned(),
            next_step: "the command was not run: send it again once the session is open".to_owned(),
        });
    }

    /// `/model NAME` the UI started its phase for while a session opens: the phase ends with a row that says nothing was
    /// connected, and the chat stays on its engine.
    fn switch_not_started(&mut self) {
        self.show(UiEvent::Refusal {
            reason: "switch_not_started: an opening was out".to_owned(),
            next_step: "the chat stays on its engine: run /model again once the session is open"
                .to_owned(),
        });
    }

    /// Retries the answer whose retry branches at `at` after turn `from_turn`, as `r` bound it, with nothing out: that
    /// retry must still be one a node of the tree offers now, and a head name must be free.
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

    /// Takes any detached `notify` hook payloads queued since the last pass (e.g. unfocused turn end).
    pub(crate) fn take_notifies(&mut self) -> Vec<(tongs_core::hooks::NotifyKind, String, String)> {
        mem::take(&mut self.pending_notifies)
    }

    /// The bytes of a frame, when one is due at `now` and the screen changed.
    pub(crate) fn frame(&mut self, now: Mono) -> Option<Vec<u8>> {
        // The editor has the screen: nothing is drawn, and what the UI holds (lines committed, a streaming tail) is drawn
        // by the first frame after its return.
        if self.terminal.is_lent() {
            return None;
        }
        let now = self.local(now);
        if !self.pacer.frame_due(now) {
            return None;
        }
        let mut bytes = self.pacer.frame(&mut self.ui, now).unwrap_or_default();
        bytes.extend(self.title_bytes());
        // The notices go in the frame's one write, after the frame, in the order they happened.
        for notice in mem::take(&mut self.notices) {
            bytes.extend(self.notify.bytes(notice));
        }
        (!bytes.is_empty()).then_some(bytes)
    }

    /// The bytes that bring the terminal's title to what the chat is now, when it is not there: empty while it is, so a
    /// token or a tick writes nothing. The first write saves the terminal's own title (`CSI 22 ; 2 t`), which giving the
    /// terminal back puts back; `show.title` off writes nothing at all, and turned off in the chat puts the saved title
    /// back at once.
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

    /// Milliseconds until a frame or a tick is due; `None` waits for input alone.
    pub(crate) fn wait(&self, now: Mono) -> Option<u64> {
        match self.terminal {
            Lending::Lent(_) => None,
            Lending::Ours => self.pacer.wait(self.local(now), self.ui.tick_interval()),
        }
    }

    /// What the runtime must do, in order; each is returned once. A run asked is the runtime's from here on.
    pub(crate) fn actions(&mut self) -> Vec<Action> {
        // The prompts the UI kept since the last pass go to the history file, in the order they were sent; with the
        // history off they are dropped here, and the UI holds them for this chat alone.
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

    /// The exit the chat ends with, once it is asked to end and no run is on.
    pub(crate) fn ending(&self) -> Option<Exit> {
        match self.terminal {
            // The editor is the person's foreground program: the chat ends when it has, with the exit it was asked to.
            Lending::Lent(_) => None,
            Lending::Ours => self.out.ending(),
        }
    }

    /// The last bytes: the frame of what changed since the last one, then the UI's own end (the cursor below the
    /// live region, the region cleared).
    pub(crate) fn finish(&mut self) -> Vec<u8> {
        self.ui.finish()
    }

    /// Acts on what the UI asked for.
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
                        reason: "todo_no_such_item: items count from 1".to_owned(),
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
                Effect::ListConfig => self.show(UiEvent::ConfigListed {
                    text: chat_text(&self.entries, self.chosen, &self.chosen_here),
                }),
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
                // The loop draws on the changes it already marks; a recorded tick's asks for the same.
                Effect::Redraw => self.pacer.mark_dirty(),
            }
        }
    }

    /// Ctrl-O: the saved sessions are read for the list, beside whatever is out (the read touches only other
    /// sessions); a read already out serves.
    fn list(&mut self) {
        let sent = self.sent;
        match (&mut self.out, self.current) {
            (Out::Live(lanes), Some(current)) => {
                lanes.list = match mem::take(&mut lanes.list) {
                    List::Idle => {
                        self.actions.push(Action::List { current, sent });
                        List::Asked(Vec::new())
                    }
                    // The keys held for the list asked stay for it.
                    List::Asked(keys) => List::Asked(keys),
                    List::Withdrawn => List::Asked(Vec::new()),
                };
            }
            // Free is live; the current session is known from `open` on.
            (Out::Live(_), None) | (Out::Open(_) | Out::Ended(_), Some(_) | None) => self.bell(),
        }
    }

    /// Enter on a card of the list: its session is opened in place of this one, once nothing is out.
    fn resume(&mut self, card: CardId) {
        let chosen = usize::try_from(card.0)
            .ok()
            .and_then(|place| self.here.listed.get(place).map(Admitted::session));
        match chosen {
            Some(session) => self.ask_for(Want::Open(session)),
            None => self.bell(),
        }
    }

    /// Starts a run from no job: a prompt of the text the UI echoed, or the active path's last request sent again
    /// (the UI is told a turn started, as nothing was echoed). Its requests go to the engine: it holds this session's.
    fn begin(&mut self, how: Begin) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            // The chat has ended or opens another session: nothing starts.
            Out::Open(_) | Out::Ended(_) => return,
        };
        let cancel = CancellationToken::new();
        let doing = match &how {
            Begin::Message(_) | Begin::Again => Doing::Turn,
            Begin::Compaction(by) => Doing::Compaction(*by),
        };
        lanes.job = Job::Run(Run::new(cancel.clone(), doing));
        self.sent = self.current;
        let action = match how {
            Begin::Message(text) => Action::Prompt { text, cancel },
            Begin::Again => {
                self.show(UiEvent::TurnStarted);
                Action::Resume { cancel }
            }
            Begin::Compaction(_) => Action::Compact {
                cancel,
                limit: self.context.limit(),
            },
        };
        self.actions.push(action);
    }

    /// The person typed a shell line (`!cmd`), or the queue sent one: the UI shows its run. With nothing out it starts, as
    /// a run does, holding the session until it returns. With a run still out (the UI's turn for it ended on screen with
    /// the run's last event, before its task returned) it waits for the run, as a message does ([`Shows::Shell`]), and
    /// starts when [`Controller::run_done`] asks it again. Where another command, a connection, an edit or a move is out
    /// the UI sends nothing (its turn is still on screen, and a line typed meanwhile is queued or held); one that came
    /// is refused by name, and the refusal ends the UI's run. A session that is opening holds what the terminal sends, and
    /// a line that comes then is refused by name too ([`Controller::command_not_run`]).
    fn shell(&mut self, command: String) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            // A session opens and holds what the terminal sends, so the UI's run for this line has no job to end it: the
            // row ends it.
            Out::Open(_) => return self.command_not_run(),
            // The chat has ended: nothing more starts.
            Out::Ended(_) => return,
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
                    reason: "busy: a command, a connection, a move or an edit is still out"
                        .to_owned(),
                    next_step: "the command was not run: send it again once that has ended"
                        .to_owned(),
                });
            }
        }
    }

    /// The person typed `/model NAME` with an engine of the config named: the runtime connects to it and moves the
    /// session onto it. With nothing out it starts, as a run does. With a run still out (the UI's turn for it ended on
    /// screen before its task returned) it waits for the run ([`Shows::Connect`]) and starts when
    /// [`Controller::run_done`] asks it again. With a command, a connection, an edit or a move out (the UI refuses the
    /// line while its turn runs, so none comes) it is refused by name, which ends the UI's phase of the switch, and the
    /// chat stays on its engine; so it is with a session opening ([`Controller::switch_not_started`]).
    fn switch_engine(&mut self, engine: String) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            // A session opens and holds what the terminal sends, so the UI's phase of the switch has no job to end it: the
            // row ends it.
            Out::Open(_) => return self.switch_not_started(),
            // The chat has ended: nothing more starts.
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
                    reason: "busy: a command, a connection, a move or an edit is still out"
                        .to_owned(),
                    next_step: "the chat stays on its engine: run /model again once that has ended"
                        .to_owned(),
                });
            }
        }
    }

    /// The switch's task is over: the session is on the engine, the person stopped it, or the move did not happen. The UI
    /// is told which (the row for a move, the stop mark, or the refusal row), and its phase ends there. The tree is read
    /// again, for what the new engine holds of it. A quit waited for this end: the chat leaves now, writing a switch of the
    /// permission mode it still owes first ([`Controller::leave`]).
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
                    // The runtime reports a switch's end only for the one it started, and the job leaves `Switch` only
                    // here.
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        // A quit waited for this end: the chat leaves now, writing a switch it still owes first, and what is drawn below
        // starts nothing.
        let leaving = match cancel {
            Cancel::Leaving(exit) => {
                self.leave(exit);
                true
            }
            Cancel::Armed(_) | Cancel::Fired => false,
        };
        match finish {
            Finish::Returned(Connected::Moved(moved)) => {
                // What a session opened from here draws above itself is the engine the chat is on now, and the new
                // engine holds the floor of no session: what the chat sent the engine before was sent to another.
                self.header = self.header.take().map(|header| header.moved_to(&moved));
                self.sent = None;
                // The window and the share belong to the engine's entry in the file: the meter and the policy read the
                // new engine's from here on (the tree read this ends with draws the meter again).
                self.context = moved.context;
                self.show(UiEvent::EngineSwitched {
                    name: moved.name,
                    model: moved.engine.served_model.as_str().to_owned(),
                    engine: moved.served_by,
                });
                // Information beside the turn: a refusal here would end the move's turn, and the line queued behind it
                // would go back to the composer.
                for text in moved.info {
                    self.show(UiEvent::Info { text });
                }
                // Whether it is drawn is this chat's choice now: `/set show.endpoint` may have changed it since the start.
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
                reason: "dropped: the switch did not end after its cancel and was dropped".to_owned(),
                next_step: "the session's next call repairs its journal first; /model shows the engine in use"
                    .to_owned(),
            }),
        }
        if !leaving {
            self.refresh(Request::plain(false, self.ui.state().tree_open()));
            self.settle();
        }
        self.pacer.mark_dirty();
    }

    /// The shell line's task is over: its entry is in the journal (and whether a job it left in its background was
    /// stopped with it), or it ran nothing. The UI draws the command (its line, its output, how it ended) and its run
    /// ends there; a command that did not run is a refusal row, which ends it too. The tree is read again, for the entry
    /// it added. A quit waited for this end: the chat leaves now, writing a switch of the permission mode it still owes
    /// first ([`Controller::leave`]).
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
                    // The runtime reports a shell line's end only for the one it started, and the job leaves `Shell`
                    // only here.
                    lanes.job = job;
                    return;
                }
            },
            Out::Open(_) | Out::Ended(_) => return,
        };
        // A quit waited for this end: the chat leaves now, writing a switch it still owes first, and what is drawn below
        // starts nothing.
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
                // 2026-12-13 (issue #19): a job the line left in its background was stopped with the command, as a
                // model's call's is, and the person was told nothing (the model's result alone had the line). The row
                // goes before the run's end, which draws the line that says the run is over.
                if outcome.stopped_background {
                    self.show(UiEvent::Noted {
                        text: STOPPED_BACKGROUND_NOTICE.to_owned(),
                    });
                }
                self.show(UiEvent::TurnEnded { stop: Stop::Done });
            }
            // The command ran and the journal could not hold it: what it printed is still shown (above the row), the row
            // says it ran and that the model will not read it, and the refusal ends the run as it ends any other.
            Finish::Returned(Err(CommandError::NotRecorded { entry, error })) => {
                self.show(shell_ran_event(&entry));
                self.show(UiEvent::Refusal {
                    reason: format!(
                        "command_not_recorded: it ran; its output is above; the journal could not be written: {error}"
                    ),
                    next_step: "the model will not read it: say what it printed in your next message, or run it again"
                        .to_owned(),
                });
            }
            Finish::Returned(Err(error)) => self.show(refusal_of(&Refusal::of(&error))),
            Finish::Dropped => self.show(UiEvent::Refusal {
                reason: "dropped: the command did not end after its cancel and was dropped"
                    .to_owned(),
                next_step: "its process group was ended; the session's next message repairs its journal first"
                    .to_owned(),
            }),
        }
        if !leaving {
            self.refresh(Request::plain(false, self.ui.state().tree_open()));
            self.actions.push(Action::ReadBranch);
            self.settle();
        }
        self.pacer.mark_dirty();
    }

    /// The person asked to stop the turn on screen: a line that waits for the run to return (a message, an edit, a
    /// `/compact`, a `!` line, a `/model NAME`) is dropped and its turn ends as stopped (it was never sent); else the
    /// run's token fires; else an edit whose move is out runs nothing when the move lands, which then stands where it
    /// went.
    fn interrupt(&mut self) {
        let lanes = match &mut self.out {
            Out::Live(lanes) => lanes,
            Out::Open(_) | Out::Ended(_) => return,
        };
        let stopped = match mem::take(&mut lanes.job) {
            Job::Run(mut run) => {
                let stopped = match mem::replace(&mut run.shows, Shows::Run) {
                    Shows::Prompt(_)
                    | Shows::Edit(_)
                    | Shows::Compaction
                    | Shows::Shell(_)
                    | Shows::Connect(_) => true,
                    Shows::Run => {
                        run.cancel = run.cancel.fire();
                        false
                    }
                };
                lanes.job = Job::Run(run);
                stopped
            }
            // The command's token fires: its process group ends, and its task returns the entry that says so.
            Job::Shell(mut errand) => {
                errand.cancel = errand.cancel.fire();
                lanes.job = Job::Shell(errand);
                false
            }
            // The connection's token fires: its task returns that it was stopped, and the chat stays on its engine.
            Job::Connect(mut errand) => {
                errand.cancel = errand.cancel.fire();
                lanes.job = Job::Connect(errand);
                false
            }
            // The edit is dropped before its move starts: the job stays idle.
            Job::Edit(_) => true,
            // The edit's move stands where it went: what the terminal sends from now waits for it to be drawn.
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
                // The stop came as a key: what the terminal sends went to the UI, so nothing is held.
                lanes.hold = Hold::Drawn(Waiting::default());
                true
            }
            // What the terminal sends waits while these are out, so no stop reaches them.
            out @ Job::Move(Move {
                then: Then::Stand | Then::Resume { .. } | Then::Recorded,
                ..
            }) => {
                lanes.job = out;
                false
            }
            // A move the chat is quit behind has nothing to stop.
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
    }

    /// Asks the chat to end with `exit` (the first reason given stands): with a run on, its token fires and the chat
    /// ends once it has returned; with a move out, its grace starts and the chat ends once it has returned (or the
    /// grace has ended); else at once. What the UI echoed and the chat will now never send gets a row that says so: a
    /// run asked that the runtime has not taken (withdrawn), an edit waiting for the tree read, an edit's move out
    /// (and a message or an edit waiting behind a run, once the run has returned).
    fn quit(&mut self, exit: Exit) {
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
                // The first reason given stands.
                leaving @ Job::Leaving(_) => {
                    lanes.job = leaving;
                    (false, Quit::Waits)
                }
                Job::Edit(_) => (true, Quit::Leaves),
                Job::Idle => (false, Quit::Leaves),
            },
            // An opening has no lanes, so no switch is owed: it starts only with nothing out ([`Controller::free`]), and
            // a switch owed then would have been written first ([`Controller::settle`]).
            Out::Open(_) => (false, Quit::Ends),
            // The first reason given stands.
            Out::Ended(_) => return,
        };
        if unsent {
            self.unsent_at_quit();
        }
        match then {
            Quit::Waits => {}
            Quit::Leaves => self.leave(exit),
            Quit::Ends => self.out = Out::Ended(exit),
        }
    }

    /// The chat ends with `exit` and has no job to wait for: the run or the move it waited behind has returned, or none
    /// was out. A switch of the permission mode still owed to the journal is written first, with a move's grace: the
    /// record is started and the chat leaves behind it ([`Move::quit`]), ending when it returns. Where it cannot be
    /// started because a tree read is out (a read cannot be cancelled and has no grace to wait behind, so the chat does
    /// not wait for it) the switch is said by name and the chat ends ([`Controller::end_without_writing`]).
    fn leave(&mut self, exit: Exit) {
        if let Out::Live(lanes) = &mut self.out
            && let Reads::Owed(_) = lanes.reads
        {
            // A read that was only owed to a job never starts: the chat reads nothing more.
            lanes.reads = Reads::Idle;
        }
        self.start_record();
        match &mut self.out {
            Out::Live(lanes) => match mem::take(&mut lanes.job) {
                // The record is the one move that `start_record` starts from no job.
                Job::Move(record) => lanes.job = record.quit(exit),
                Job::Idle | Job::Edit(_) => self.end_without_writing(exit, &READ_OUT),
                // Called with no job out: if one is, the chat ends when it returns, as it was asked to.
                job @ (Job::Run(_) | Job::Shell(_) | Job::Connect(_) | Job::Leaving(_)) => {
                    lanes.job = job;
                }
            },
            Out::Open(_) => self.out = Out::Ended(exit),
            // The first reason given stands.
            Out::Ended(_) => {}
        }
    }

    /// The chat ends with `exit` and nothing more is written to the session's journal. A switch of the permission mode
    /// still owed is said by name (`mode_not_recorded`, for `why`): a reopen of the session may start in the mode before
    /// it.
    fn end_without_writing(&mut self, exit: Exit, why: &dyn Display) {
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

    /// The row for what the UI echoed (a message, an edit, a retried request) that the quit leaves unsent: it ends
    /// that turn on screen, which shows it was never sent.
    fn unsent_at_quit(&mut self) {
        self.show(UiEvent::Refusal {
            reason: "not_sent: the chat ended before the request was sent".to_owned(),
            next_step: "open the session again and send it".to_owned(),
        });
    }
}

#[cfg(test)]
mod tests;
