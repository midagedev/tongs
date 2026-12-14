//! What goes into the UI's `reduce` and what comes out of it.

use crate::event::{Mono, NodeId, SessionId, UiEvent};
use crate::permission::ApprovalMode;
use crate::todo::TodoEdit;
use serde::{Deserialize, Serialize};

/// A key, without the modifiers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCode {
    /// A character (the shifted character when shift is held).
    Char(char),
    /// Enter.
    Enter,
    /// Tab.
    Tab,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Escape.
    Esc,
}

/// The modifier keys held with a key.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mods {
    /// Shift.
    pub shift: bool,
    /// Control.
    pub ctrl: bool,
    /// Alt (Option).
    pub alt: bool,
}

/// A key press.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    /// The key.
    pub code: KeyCode,
    /// The modifiers.
    pub mods: Mods,
}

impl Key {
    /// A plain key press.
    #[must_use]
    pub const fn plain(code: KeyCode) -> Key {
        Key {
            code,
            mods: Mods {
                shift: false,
                ctrl: false,
                alt: false,
            },
        }
    }

    /// A key press with control held.
    #[must_use]
    pub const fn ctrl(c: char) -> Key {
        Key {
            code: KeyCode::Char(c),
            mods: Mods {
                shift: false,
                ctrl: true,
                alt: false,
            },
        }
    }

    /// A plain character.
    #[must_use]
    pub const fn char(c: char) -> Key {
        Key::plain(KeyCode::Char(c))
    }
}

/// One input of the UI. Time enters only as [`Msg::Tick`]; the runtime sends ticks while something moves.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum Msg {
    /// The core says something.
    Event(UiEvent),
    /// A key.
    Key(Key),
    /// A bracketed paste: the whole pasted text, in one message.
    Paste {
        /// The pasted text.
        text: String,
    },
    /// The terminal changed size.
    Resize {
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
    },
    /// The clock moved. All motion is a function of the latest tick.
    Tick {
        /// The time now.
        at: Mono,
    },
    /// The terminal window gained or lost focus.
    Focus {
        /// Whether it has focus now.
        focused: bool,
    },
}

/// The person's answer to an approval request; it maps one to one onto the core's decision (a rejection's reason is
/// the host's to write).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Run this call.
    AllowOnce,
    /// Run this call and every later one the request's "always" covers.
    AllowAlways,
    /// Do not run this call.
    Reject,
}

/// Why the person is called back to the window: the two things that need them, said in fixed words (a host never puts
/// model or tool text into a notification).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    /// A turn ended.
    TurnEnded,
    /// An approval card is waiting for a decision.
    ApprovalNeeded,
}

/// How the person wants to be called back to the window (the `notify` setting).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Notify {
    /// The terminal's bell: one BEL.
    #[default]
    Bell,
    /// A desktop notification by the terminal's OSC 9 (`ESC ] 9 ; <text> BEL`) with fixed, inert text: what happened, in
    /// words of the chat's own, never model or tool text.
    Osc9,
    /// Nothing.
    Off,
}

impl Notify {
    /// The words the setting is written in, in the order the help lists them.
    pub const WORDS: [&'static str; 3] = ["bell", "osc9", "off"];

    /// The setting a word names, when it names one.
    #[must_use]
    pub fn word(word: &str) -> Option<Notify> {
        match word {
            "bell" => Some(Notify::Bell),
            "osc9" => Some(Notify::Osc9),
            "off" => Some(Notify::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`Notify::word`].
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Notify::Bell => "bell",
            Notify::Osc9 => "osc9",
            Notify::Off => "off",
        }
    }

    /// The bytes a host writes for `notice`: they go in the frame's one write.
    #[must_use]
    pub fn bytes(self, notice: Notice) -> Vec<u8> {
        match self {
            Notify::Bell => b"\x07".to_vec(),
            Notify::Osc9 => {
                let text = match notice {
                    Notice::TurnEnded => "tongs: turn ended",
                    Notice::ApprovalNeeded => "tongs: approval needed",
                };
                let mut out = b"\x1b]9;".to_vec();
                out.extend_from_slice(text.as_bytes());
                out.push(0x07);
                out
            }
            Notify::Off => Vec::new(),
        }
    }
}

/// What the runtime must do after a `reduce`: the UI never acts on the world itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The person sent this text as a prompt: on Enter when no turn runs, or, for a message queued while one ran,
    /// from the `TurnEnded` that ends it.
    Submit {
        /// The prompt.
        text: String,
    },
    /// The person typed a shell line (`!cmd`): run `command` in the work folder, without the model and without an approval
    /// card, and tell the UI how it ended ([`crate::UiEvent::ShellRan`]). On Enter when nothing runs, or, for a line queued
    /// while a turn ran, from the `TurnEnded` that ends it.
    Shell {
        /// The command line, without the `!`.
        command: String,
    },
    /// The person typed `/model NAME` with an engine of the config file named: connect to it and move the session onto it
    /// ([`crate::UiEvent::EngineSwitched`] when it did, a refusal row when it could not; `TurnEnded` ends it either way).
    /// The chat is in the phase of the switch from the Enter until then.
    SwitchEngine {
        /// The engine's name in the config file.
        name: String,
    },
    /// The person asked to stop the running turn, the running shell line, or the engine's connection.
    Interrupt,
    /// The person decided on an approval request.
    Decide {
        /// The call's id.
        id: u64,
        /// The answer.
        decision: Decision,
    },
    /// The person chose a node in the tree.
    SwitchTo {
        /// The node.
        node: NodeId,
    },
    /// The person edited the message that opened `node`'s turn: send `text` as a new branch beside it.
    Edit {
        /// The node whose prompt was edited.
        node: NodeId,
        /// The edited prompt.
        text: String,
    },
    /// The person asked for the session list (the core answers with [`UiEvent::SessionsListed`]).
    ListSessions,
    /// The person asked for the conversation's tree with `/tree`. The UI opens nothing by itself: the host decides
    /// whether a tree can be opened as it does when the key that asks the same (Ctrl-T) comes, and when it can, it is
    /// that key that reaches the UI.
    OpenTree,
    /// The person asked for a new session in this folder, in this chat's place (`/new`): the chat starts it when no turn
    /// runs and no card waits, and the UI is told by [`UiEvent::Opened`], as for a session chosen in the list.
    NewSession,
    /// The person asked for the conversation to be compacted with `/compact` (no turn runs): the host asks the engine
    /// for a summary and tells the UI how it went, as a turn that has begun ([`UiEvent::TurnStarted`]), a wait for the
    /// summary and then [`UiEvent::Compacted`] and the turn's end, or a refusal row.
    Compact,
    /// The person asked for the MCP servers with `/mcp`: the host reads how each stands now and answers with
    /// [`UiEvent::McpListed`], which the UI draws.
    ListMcp,
    /// The person asked for the notes earlier sessions saved with `/memory`: the host reads both files and answers with
    /// [`UiEvent::MemoryListed`], which the UI draws.
    ListMemory,
    /// The person changed the todo list with `/todo add`, `done`, `drop` or `clear` (no turn runs): the host records the
    /// change in the session's journal and answers with [`UiEvent::Todo`], or with [`UiEvent::TodoRefused`] for a
    /// number the list does not have or a list over a bound.
    EditTodo {
        /// The change.
        edit: TodoEdit,
    },
    /// The person asked for the loaded Agent Skills with `/skills`: the host answers with [`UiEvent::SkillsListed`],
    /// which the UI draws.
    ListSkills,
    /// The person asked for the configured lifecycle hooks with `/hooks`: the host answers with
    /// [`UiEvent::HooksListed`], which the UI draws.
    ListHooks,
    /// The person typed `/hooks trust` (shows the repository hooks file and short hash and asks for confirmation) or
    /// `/hooks trust <hash>` (verifies the hash against disk, persists trust for this folder + SHA-256, and loads them).
    TrustProjectHooks {
        /// Confirmation hash passed with `/hooks trust <hash>`, or `None` for bare `/hooks trust` (review & ask only).
        confirm_hash: Option<String>,
    },
    /// The person typed `/hooks untrust`: the host revokes trust for the current repository's hooks file and
    /// disables those project hooks for this chat.
    UntrustProjectHooks,
    /// The person asked for the speed figures with `/stats`: the host reads the requests of the last run and of the
    /// session and answers with [`UiEvent::StatsListed`], which the UI draws.
    ListStats,
    /// The person asked for the settings in force with `/config`: the host reads them, with where each came from, and
    /// answers with [`UiEvent::ConfigListed`], which the UI draws.
    ListConfig,
    /// The person typed `/set KEY VALUE`: the host checks the key (the UI knows only what it shows, the host knows every
    /// setting) and answers with [`UiEvent::ShowIs`] and a row that says it holds for this chat only, or with a refusal row
    /// that names the key and why it cannot change in a chat. Nothing is written to the config file.
    Set {
        /// The key, as typed.
        key: String,
        /// The value, as typed.
        value: String,
    },
    /// The person chose a session to resume.
    Resume {
        /// The session.
        session: SessionId,
    },
    /// Put this text on the clipboard.
    Copy {
        /// The text.
        text: String,
    },
    /// Ring the terminal bell: a key the chat cannot act on now, or a held Enter that left nothing. Not a notice: what
    /// calls the person back to a window they left is [`Effect::Notice`], which the person's `notify` setting decides.
    Bell,
    /// Tell the person, who has the window out of focus, that the chat needs them ([`Notice`]): the host writes it in
    /// the frame it draws next, as the person's `notify` setting says (a bell, a desktop notification, or nothing).
    Notice(Notice),
    /// The person asked to write the composer's text in their editor (Ctrl-G, `/edit`): the host hands the terminal
    /// over, and answers with [`UiEvent::Edited`] when the editor is done, whatever came of it. Until then the composer
    /// is the editor's: it takes no key, and nothing the person typed meanwhile is kept. The text is what the composer
    /// holds now, as typed (an empty text for `/edit`, whose line the command consumed).
    OpenEditor {
        /// What the file the editor gets holds.
        text: String,
    },
    /// The `@` mention opened with no list of the work folder's files, or with an older one: the host walks the work folder
    /// off the UI's path and answers with [`UiEvent::FilesListed`] or [`UiEvent::FilesFailed`]. At most one walk is out at
    /// a time: the UI asks again only after the answer.
    ListFiles,
    /// The person pressed Shift-Tab: move the chat's permission mode one step of the cycle (`ask`, `edits`, `plan`,
    /// `ask`; never into `all`). The host owns the mode and answers with [`UiEvent::ModeIs`]; the UI changes the
    /// label it draws only when that comes.
    CycleMode,
    /// The person asked for this mode with `/mode NAME`. The host answers with [`UiEvent::ModeIs`], or with
    /// [`UiEvent::ModeRefused`] when it will not (`all`, unless the chat was started to allow it).
    SetMode {
        /// The mode asked for.
        mode: ApprovalMode,
    },
    /// Leave the program.
    Quit,
    /// A recorded [`Msg::Tick`] changed what the view shows, the last frame of a movement included: draw a frame. The
    /// live clock says the same through [`crate::Ticked`].
    Redraw,
}
