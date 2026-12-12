//! A run's time limit and what the model has been told of it (design §6.2, §7.6).
//!
//! The host counts a [`Deadline`] from the harness's own clock and hands it to [`super::Session::set_deadline`]; the same
//! value is what the host stops the run at, so the model's notes and the stop come from one instant. The run tells the
//! model twice and no more, by `deadline` notes appended to the path (an earlier message is never edited, so the prefix
//! holds): when it starts, and once when a quarter of the time is left. What was told is [`Told`], and it moves forward
//! only, by [`Told::owed`], from where the time stands ([`Stand`]); [`Timing`] is the session's whole state, `Open` for a
//! run with no limit, which is told nothing.
//!
//! | told | the time | the note written | told after |
//! |---|---|---|---|
//! | `Nothing` | any | the start's | `Start` |
//! | `Start` | a quarter or less left | the short note | `Short` |
//! | `Start` | more than a quarter | none | `Start` |
//! | `Short` | any | none | `Short` |
//!
//! A run asks at two places: where it writes its input (`Run::tell_time`, before the input's own notes, so the start's
//! is the run's first note) and at a turn boundary before a fresh request, never before the retry of an
//! unreadable answer, the re-ask of an empty one or the last turn's request. A run with no input (a resume) has no
//! first note to write, so the start is written at its first boundary. A run that starts with its time already
//! short is told the start first and the short note at its first boundary: the two are never one note. The state is not
//! journaled and belongs to the session handle: a session opened again by another process is told again by its new
//! limit, since the limit is that run's own and an earlier run's note on the path speaks of another clock.

use std::sync::Arc;

use super::turn::Run;
use crate::entry::{Entry, NOTE_LEAD, NoteEntry, NoteKind};
use crate::journal::JournalError;
use crate::units::{Millis, UnixMillis};

/// When a run's time is up and how long it was given: counted once from a clock reading, and read against later ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadline {
    /// The instant the time is up.
    at: UnixMillis,
    /// The time the run was given.
    total: Millis,
}

impl Deadline {
    /// The deadline of a run given `total`, counted from `now`. The end saturates at the largest instant.
    #[must_use]
    pub const fn counted_from(now: UnixMillis, total: Millis) -> Self {
        Self {
            at: UnixMillis::new(now.get().saturating_add(total.get())),
            total,
        }
    }

    /// The time the run was given.
    #[must_use]
    pub const fn total(self) -> Millis {
        self.total
    }

    /// The time left at `now`, none once the instant has passed.
    #[must_use]
    pub const fn left(self, now: UnixMillis) -> Millis {
        Millis::new(self.at.get().saturating_sub(now.get()))
    }
}

/// How much of a limit the model has been told of, by the notes on the path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Told {
    /// No note about this limit was written.
    Nothing,
    /// The start's note was.
    Start,
    /// The short note was, after the start's: nothing more is said.
    Short,
}

/// Where the time stands against the quarter that is short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stand {
    /// More than a quarter of the limit is left.
    Ample,
    /// A quarter or less of it is left, or none.
    Short,
}

impl Stand {
    /// The stand with `left` of `total`: whole milliseconds, a product against the total, so no rounding decides it.
    const fn of(left: Millis, total: Millis) -> Self {
        if left.get().saturating_mul(4) <= total.get() {
            Self::Short
        } else {
            Self::Ample
        }
    }
}

/// What a boundary owes the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Say {
    /// The limit, once, as the run starts.
    Start,
    /// That the time is short, once.
    Short,
}

impl Told {
    /// What is owed when the time stands as `stand`, and what has been told once it is written: the table above, every
    /// pair named.
    const fn owed(self, stand: Stand) -> (Self, Option<Say>) {
        match (self, stand) {
            (Self::Nothing, Stand::Ample | Stand::Short) => (Self::Start, Some(Say::Start)),
            (Self::Start, Stand::Short) => (Self::Short, Some(Say::Short)),
            (Self::Start, Stand::Ample) => (Self::Start, None),
            (Self::Short, Stand::Ample | Stand::Short) => (Self::Short, None),
        }
    }
}

/// A session's time limit: none, or a [`Deadline`] and what the model has been told of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timing {
    /// The runs have no limit: nothing is told.
    Open,
    /// The runs have this limit.
    Limited {
        /// When the time is up.
        deadline: Deadline,
        /// What the model has been told of it.
        told: Told,
    },
}

impl Timing {
    /// The timing of a host that said `deadline` (none for no limit): the model has been told nothing of it yet.
    pub(crate) const fn of(deadline: Option<Deadline>) -> Self {
        match deadline {
            Some(deadline) => Self::Limited {
                deadline,
                told: Told::Nothing,
            },
            None => Self::Open,
        }
    }

    /// The note owed at `now` and the timing after it is written, which the caller keeps only when the note is: `None` and
    /// the same timing when nothing is owed. A function of the state and the instant it is given (R42).
    pub(crate) fn owes(self, now: UnixMillis) -> (Self, Option<NoteEntry>) {
        let Self::Limited { deadline, told } = self else {
            return (self, None);
        };
        let left = deadline.left(now);
        let (told, say) = told.owed(Stand::of(left, deadline.total()));
        let note = say.map(|say| {
            let text = match say {
                Say::Start => start_note(deadline.total()),
                Say::Short => short_note(left, deadline.total()),
            };
            NoteEntry::of(NoteKind::Deadline, text)
        });
        (Self::Limited { deadline, told }, note)
    }
}

impl Run<'_, '_> {
    /// Writes the note the session's time limit owes the model now, if one is owed (the table above), the instant being the
    /// clock seat's reading; `last` is the run's last entry, and the answer the new one. What the model was told moves
    /// forward once the note is written: a note that could not be written is owed again.
    ///
    /// # Errors
    ///
    /// [`JournalError`] when the entry cannot be written.
    ///
    /// # Cancel safety
    ///
    /// Dropped after the note was written and before the timing moved, it leaves the note on the path and the start or
    /// the short note owed again: the model may be told twice by a handle whose run was dropped there, never not at all.
    pub(super) async fn tell_time(&mut self, last: Arc<Entry>) -> Result<Arc<Entry>, JournalError> {
        let (timing, note) = self.state.timing.owes(self.ctx.seats.clock.now());
        let Some(note) = note else {
            return Ok(last);
        };
        let entry = self.append_note(note).await?;
        self.state.timing = timing;
        Ok(entry)
    }
}

/// A span as the model reads it: seconds under two minutes, else whole minutes. Rounded down, so a note never says more
/// time than there is.
fn span(of: Millis) -> String {
    let seconds = of.get() / 1000;
    if seconds < 120 {
        let unit = if seconds == 1 { "second" } else { "seconds" };
        format!("{seconds} {unit}")
    } else {
        format!("{} minutes", seconds / 60)
    }
}

/// The start's note: the limit, and that the model will be told once more, when it is short (design §7.6). Stored as
/// sent, so a reopened session sends the same bytes.
// PIN(2026-12-13): design value, design §7.6 (the `deadline` row of the notes' table).
fn start_note(total: Millis) -> String {
    format!(
        "{NOTE_LEAD}this run has {}. When time is short you will be told once; have a usable result in place before then.",
        span(total)
    )
}

/// The short note: how much is left, and to finish with what works now. Self-contained, since a compaction may have
/// summarized the start's note away. Stored as sent.
// PIN(2026-12-13): design value, design §7.6 (the `deadline` row of the notes' table).
fn short_note(left: Millis, total: Millis) -> String {
    format!(
        "{NOTE_LEAD}the time of this run is short, with {} left of its {}. Finish with what works now: make sure what is in place is usable, then say what is done and what is not.",
        span(left),
        span(total)
    )
}

#[cfg(test)]
mod tests;
