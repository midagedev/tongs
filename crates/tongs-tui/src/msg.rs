//! What goes into the UI's `reduce` and what comes out of it.

use crate::event::{Mono, NodeId, SessionId, UiEvent};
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

/// What the runtime must do after a `reduce`: the UI never acts on the world itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The person sent this text as a prompt: on Enter when no turn runs, or, for a message queued while one ran,
    /// from the `TurnEnded` that ends it.
    Submit {
        /// The prompt.
        text: String,
    },
    /// The person asked to stop the running turn.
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
    /// Ring the terminal bell (a turn ended while the window was not in focus).
    Bell,
    /// Leave the program.
    Quit,
    /// A recorded [`Msg::Tick`] changed what the view shows, the last frame of a movement included: draw a frame. The
    /// live clock says the same through [`crate::Ticked`].
    Redraw,
}
