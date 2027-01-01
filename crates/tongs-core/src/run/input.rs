use std::sync::Arc;

use crate::entry::{Entry, NoteEntry, Origin, UserEntry};
use crate::journal::Lost;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TurnMode {
    #[default]
    Normal,
    AnswerOnly,
}

impl TurnMode {
    pub(crate) const fn max_turns(self, limit: u32) -> u32 {
        match self {
            Self::Normal => limit,
            Self::AnswerOnly => 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserInput {
    notes: Vec<NoteEntry>,
    parts: Vec<UserEntry>,
    mode: TurnMode,
}

impl UserInput {
    #[must_use]
    pub fn typed(text: impl Into<String>) -> Self {
        Self::new(text, Origin::Typed)
    }

    #[must_use]
    pub fn new(text: impl Into<String>, origin: Origin) -> Self {
        Self {
            notes: Vec::new(),
            parts: vec![UserEntry {
                text: text.into(),
                origin,
                image: None,
            }],
            mode: TurnMode::Normal,
        }
    }

    pub(crate) const fn woken() -> Self {
        Self {
            notes: Vec::new(),
            parts: Vec::new(),
            mode: TurnMode::Normal,
        }
    }

    #[must_use]
    pub fn noted(mut self, notes: impl IntoIterator<Item = NoteEntry>) -> Self {
        self.notes.extend(notes);
        self
    }

    #[must_use]
    pub fn and(mut self, text: impl Into<String>, origin: Origin) -> Self {
        self.parts.push(UserEntry {
            text: text.into(),
            origin,
            image: None,
        });
        self
    }

    #[must_use]
    pub fn parts(&self) -> &[UserEntry] {
        &self.parts
    }

    pub(crate) fn is_typed(&self) -> bool {
        self.parts.iter().any(|part| part.origin == Origin::Typed)
    }

    #[must_use]
    pub fn notes(&self) -> &[NoteEntry] {
        &self.notes
    }

    #[must_use]
    pub fn answer_only(mut self) -> Self {
        self.mode = TurnMode::AnswerOnly;
        self
    }

    pub(crate) const fn mode(&self) -> TurnMode {
        self.mode
    }

    pub(crate) fn into_entries(self) -> (Vec<NoteEntry>, Vec<UserEntry>) {
        (self.notes, self.parts)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stop {
    EndTurn,
    Length,
    TurnLimit,
    SlipLimit,
    RepeatLimit,
    Cancelled,
    Compacted,
}

impl Stop {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::Length => "length",
            Self::TurnLimit => "turn_limit",
            Self::SlipLimit => "slip_limit",
            Self::RepeatLimit => "repeat_limit",
            Self::Cancelled => "cancelled",
            Self::Compacted => "compacted",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEnd {
    pub stop: Stop,
    pub turns: u32,
    pub last: Arc<Entry>,
    pub lost: Option<Lost>,
}
