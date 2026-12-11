//! What a run takes and how it ends.

use std::sync::Arc;

use crate::entry::{Entry, Origin, UserEntry};

/// One input to [`super::Session::prompt`]: one or more parts, each written as a `user` entry; consecutive user
/// entries render as one message, their texts joined by a blank line (design §3.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserInput {
    /// The parts in order; never empty.
    parts: Vec<UserEntry>,
}

impl UserInput {
    /// Text the person typed.
    #[must_use]
    pub fn typed(text: impl Into<String>) -> Self {
        Self::new(text, Origin::Typed)
    }

    /// One part with its origin.
    #[must_use]
    pub fn new(text: impl Into<String>, origin: Origin) -> Self {
        Self {
            parts: vec![UserEntry {
                text: text.into(),
                origin,
                image: None,
            }],
        }
    }

    /// The input with one more part after the others.
    #[must_use]
    pub fn and(mut self, text: impl Into<String>, origin: Origin) -> Self {
        self.parts.push(UserEntry {
            text: text.into(),
            origin,
            image: None,
        });
        self
    }

    /// The parts, in order.
    #[must_use]
    pub fn parts(&self) -> &[UserEntry] {
        &self.parts
    }

    /// The parts, to be written.
    pub(crate) fn into_parts(self) -> Vec<UserEntry> {
        self.parts
    }
}

/// Why a run stopped (design §6.1, §6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stop {
    /// The model answered without calls.
    EndTurn,
    /// The model's answer hit its length limit (finish reason `length`).
    Length,
    /// The run reached [`super::Limits::turns`] model turns.
    TurnLimit,
    /// [`super::Limits::slips`] turns in a row had no usable call where one was due.
    SlipLimit,
    /// The model repeated a call whose result was already given twice (from M2a, with tools).
    RepeatLimit,
    /// The run's token fired.
    Cancelled,
    /// A compaction was written (design §8): the history before the kept turn is replaced by its summary.
    Compacted,
}

impl Stop {
    /// The stop's name, as an event log and ACP's stop reasons spell it: `end_turn`, `length`, `turn_limit`,
    /// `slip_limit`, `repeat_limit`, `cancelled`, `compacted`.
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

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunEnd {
    /// Why it stopped.
    pub stop: Stop,
    /// The model turns it began, each opened by an [`crate::events::Event::TurnStarted`]: answered, cut, or refused.
    /// A compaction begins none: its summary request is not a turn.
    pub turns: u32,
    /// The last entry it wrote (an `assistant`, `tool`, `partial` or `user` entry, or a compaction's `header`), or the
    /// path's last entry when it wrote none. A host reads the final answer here.
    pub last: Arc<Entry>,
}
