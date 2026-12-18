use crate::event::{Mono, NodeId, SessionId, UiEvent};
use crate::permission::ApprovalMode;
use crate::todo::TodoEdit;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyCode {
    Char(char),
    Enter,
    Tab,
    Backspace,
    Delete,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Esc,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mods {
    pub shift: bool,
    pub ctrl: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Key {
    pub code: KeyCode,
    pub mods: Mods,
}

impl Key {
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

    #[must_use]
    pub const fn char(c: char) -> Key {
        Key::plain(KeyCode::Char(c))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "msg", rename_all = "snake_case")]
pub enum Msg {
    Event(UiEvent),
    Key(Key),
    Paste { text: String },
    Resize { cols: u16, rows: u16 },
    Tick { at: Mono },
    Focus { focused: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    AllowOnce,
    AllowAlways,
    Reject,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    TurnEnded,
    ApprovalNeeded,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Notify {
    #[default]
    Bell,
    Osc9,
    Off,
}

impl Notify {
    pub const WORDS: [&'static str; 3] = ["bell", "osc9", "off"];

    #[must_use]
    pub fn word(word: &str) -> Option<Notify> {
        match word {
            "bell" => Some(Notify::Bell),
            "osc9" => Some(Notify::Osc9),
            "off" => Some(Notify::Off),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Notify::Bell => "bell",
            Notify::Osc9 => "osc9",
            Notify::Off => "off",
        }
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Effect {
    Submit { text: String },
    Shell { command: String },
    SwitchEngine { name: String },
    Interrupt,
    Decide { id: u64, decision: Decision },
    SwitchTo { node: NodeId },
    Edit { node: NodeId, text: String },
    ListSessions,
    OpenTree,
    NewSession,
    Compact,
    ListMcp,
    ListMemory,
    EditTodo { edit: TodoEdit },
    ListSkills,
    ListHooks,
    TrustProjectHooks { confirm_hash: Option<String> },
    UntrustProjectHooks,
    ListStats,
    ListServer,
    Jobs { words: String },
    JobTail { number: u64 },
    Background,
    ListConfig,
    Set { key: String, value: String },
    Resume { session: SessionId },
    Copy { text: String },
    Bell,
    Notice(Notice),
    OpenEditor { text: String },
    ListFiles,
    CycleMode,
    SetMode { mode: ApprovalMode },
    Quit,
    Redraw,
}
