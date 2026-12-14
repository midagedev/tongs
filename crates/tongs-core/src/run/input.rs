//! What a run takes and how it ends.

use std::sync::Arc;

use crate::entry::{Entry, NoteEntry, Origin, UserEntry};

/// How a turn runs: normally (allowing tool calls up to the session limit) or as a single synthesis turn with no tool
/// execution (`tool_choice: "none"` when tools are listed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TurnMode {
    /// Standard turn loop with tools enabled up to the harness turn limit.
    #[default]
    Normal,
    /// Single-turn answer only: sets `tool_choice: "none"` when tools are listed and never executes tool calls.
    AnswerOnly,
}

impl TurnMode {
    /// Effective maximum turn count for this mode given the harness's configured `limit`.
    pub(crate) const fn max_turns(self, limit: u32) -> u32 {
        match self {
            Self::Normal => limit,
            Self::AnswerOnly => 1,
        }
    }
}

/// One input to [`super::Session::prompt`]: one or more parts, each written as a `user` entry; consecutive user
/// entries render as one message, their texts joined by a blank line (design §3.4). The host may put notes before
/// the parts ([`UserInput::noted`]): each is written as a `note` entry first, and joins the same message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserInput {
    /// The notes the host has due, in the order they are written, before the parts.
    notes: Vec<NoteEntry>,
    /// The parts in order; never empty.
    parts: Vec<UserEntry>,
    /// Whether this prompt runs a normal tool loop or a single answer-only turn.
    mode: TurnMode,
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
            notes: Vec::new(),
            parts: vec![UserEntry {
                text: text.into(),
                origin,
                image: None,
            }],
            mode: TurnMode::Normal,
        }
    }

    /// The input with `notes` written before its parts, in the order given: each is a `note` entry on the path, its
    /// text as given, joined to the message the parts make (design §3.4, §7.6). Notes already on the input stay first.
    #[must_use]
    pub fn noted(mut self, notes: impl IntoIterator<Item = NoteEntry>) -> Self {
        self.notes.extend(notes);
        self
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

    /// The notes, in the order they are written.
    #[must_use]
    pub fn notes(&self) -> &[NoteEntry] {
        &self.notes
    }

    /// Bounds this prompt to a single answer-only turn: sets `tool_choice` to `none` when tools are listed and never
    /// executes tool calls (for example, a structured-output repair turn).
    #[must_use]
    pub fn answer_only(mut self) -> Self {
        self.mode = TurnMode::AnswerOnly;
        self
    }

    /// The execution mode for this prompt.
    pub(crate) const fn mode(&self) -> TurnMode {
        self.mode
    }

    /// The notes and then the parts, to be written in that order.
    pub(crate) fn into_entries(self) -> (Vec<NoteEntry>, Vec<UserEntry>) {
        (self.notes, self.parts)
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
    /// The last entry it wrote (an `assistant`, `tool`, `partial`, `empty` or `user` entry, or a compaction's `header`),
    /// or the path's last entry when it wrote none. A host reads the final answer here: a run that ends on an answer that
    /// held nothing ends on its `empty` entry, which is off the path, and the `check` note written after an answer the
    /// run ended on (design §7.10) is not this entry: the answer is.
    pub last: Arc<Entry>,
}
