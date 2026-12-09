//! What goes into the UI's `reduce` and what comes out of it.

use crate::event::{Mono, NodeId, UiEvent};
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

/// What the runtime must do after a `reduce`: the UI never acts on the world itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    /// The person sent this text as a prompt.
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
        /// Whether it is allowed.
        allow: bool,
    },
    /// The person chose a node in the tree.
    SwitchTo {
        /// The node.
        node: NodeId,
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
}
