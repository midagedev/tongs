use std::sync::Arc;

use super::turn::Run;
use crate::entry::{Entry, NOTE_LEAD, NoteEntry, NoteKind};
use crate::journal::JournalError;
use crate::units::{Millis, UnixMillis};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deadline {
    at: UnixMillis,
    total: Millis,
}

impl Deadline {
    #[must_use]
    pub const fn counted_from(now: UnixMillis, total: Millis) -> Self {
        Self {
            at: UnixMillis::new(now.get().saturating_add(total.get())),
            total,
        }
    }

    #[must_use]
    pub const fn total(self) -> Millis {
        self.total
    }

    #[must_use]
    pub const fn left(self, now: UnixMillis) -> Millis {
        Millis::new(self.at.get().saturating_sub(now.get()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Told {
    Nothing,
    Start,
    Short,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stand {
    Ample,
    Short,
}

impl Stand {
    const fn of(left: Millis, total: Millis) -> Self {
        if left.get().saturating_mul(4) <= total.get() {
            Self::Short
        } else {
            Self::Ample
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Say {
    Start,
    Short,
}

impl Told {
    const fn owed(self, stand: Stand) -> (Self, Option<Say>) {
        match (self, stand) {
            (Self::Nothing, Stand::Ample | Stand::Short) => (Self::Start, Some(Say::Start)),
            (Self::Start, Stand::Short) => (Self::Short, Some(Say::Short)),
            (Self::Start, Stand::Ample) => (Self::Start, None),
            (Self::Short, Stand::Ample | Stand::Short) => (Self::Short, None),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Timing {
    Open,
    Limited { deadline: Deadline, told: Told },
}

impl Timing {
    pub(crate) const fn of(deadline: Option<Deadline>) -> Self {
        match deadline {
            Some(deadline) => Self::Limited {
                deadline,
                told: Told::Nothing,
            },
            None => Self::Open,
        }
    }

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

fn span(of: Millis) -> String {
    let seconds = of.get() / 1000;
    if seconds < 120 {
        let unit = if seconds == 1 { "second" } else { "seconds" };
        format!("{seconds} {unit}")
    } else {
        format!("{} minutes", seconds / 60)
    }
}

// PIN(2026-12-13): design value, design §7.6 (the `deadline` row of the notes' table).
fn start_note(total: Millis) -> String {
    format!(
        "{NOTE_LEAD}this run has {}. When time is short you will be told once; have a usable result in place before then.",
        span(total)
    )
}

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
