use std::borrow::Cow;
use std::sync::Arc;

use super::turn::Run;
use crate::entry::{Entry, NOTE_LEAD, NoteEntry, NoteKind, ToolResult};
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

    fn ends_at_utc(self) -> String {
        let second_of_day = self.at.get() / 1000 % 86_400;
        format!(
            "{:02}:{:02}:{:02}",
            second_of_day / 3600,
            second_of_day / 60 % 60,
            second_of_day % 60
        )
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
    StartShort,
    Short,
}

impl Told {
    const fn owed(self, stand: Stand) -> (Self, Option<Say>) {
        match (self, stand) {
            (Self::Nothing, Stand::Ample) => (Self::Start, Some(Say::Start)),
            (Self::Nothing, Stand::Short) => (Self::Short, Some(Say::StartShort)),
            (Self::Start, Stand::Ample) => (Self::Start, None),
            (Self::Start, Stand::Short) => (Self::Short, Some(Say::Short)),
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

    pub(crate) const fn deadline(self) -> Option<Deadline> {
        match self {
            Self::Limited { deadline, .. } => Some(deadline),
            Self::Open => None,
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
                Say::Start => start_note(deadline),
                Say::StartShort => start_short_note(left, deadline),
                Say::Short => short_note(left, deadline.total()),
            };
            NoteEntry::of(NoteKind::Deadline, text)
        });
        (Self::Limited { deadline, told }, note)
    }

    pub(crate) fn stamped(self, result: ToolResult, now: UnixMillis) -> ToolResult {
        let Self::Limited { deadline, .. } = self else {
            return result;
        };
        let stamp = time_stamp(deadline.left(now), deadline.total());
        match result {
            ToolResult::Output {
                text,
                exit,
                images,
                check,
            } => ToolResult::Output {
                text: ending_with(text, &stamp),
                exit,
                images,
                check,
            },
            ToolResult::Error { name, message } => ToolResult::Error {
                name,
                message: ending_with(message, &stamp),
            },
            ToolResult::Rejected { why } => ToolResult::Rejected {
                why: Some(ending_with(why.unwrap_or_default(), &stamp)),
            },
            ToolResult::Cancelled | ToolResult::NotRun | ToolResult::Interrupted => result,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Stamp {
    Settled,
    Owed,
    Due,
}

impl Stamp {
    pub(crate) const fn of_turn(last_call: bool) -> Self {
        if last_call { Self::Due } else { Self::Owed }
    }

    pub(crate) const fn at_call(self, last_call: bool) -> Self {
        match self {
            Self::Settled => Self::Settled,
            Self::Owed | Self::Due => Self::of_turn(last_call),
        }
    }

    // WHY: the calls after a rejection are not run and their results hold no text, so the rejection is the turn's last result that can carry the line.
    pub(crate) const fn falls_on(self, result: &ToolResult) -> bool {
        match self {
            Self::Settled => false,
            Self::Due => true,
            Self::Owed => matches!(result, ToolResult::Rejected { .. }),
        }
    }
}

#[must_use]
pub fn without_time_left(result: &ToolResult) -> Cow<'_, ToolResult> {
    match result {
        ToolResult::Output {
            text,
            exit,
            images,
            check,
        } => unstamped(text).map(|text| ToolResult::Output {
            text: text.to_owned(),
            exit: *exit,
            images: images.clone(),
            check: check.clone(),
        }),
        ToolResult::Error { name, message } => {
            unstamped(message).map(|message| ToolResult::Error {
                name: name.clone(),
                message: message.to_owned(),
            })
        }
        ToolResult::Rejected { why } => {
            why.as_deref()
                .and_then(unstamped)
                .map(|why| ToolResult::Rejected {
                    why: Some(why.to_owned()),
                })
        }
        ToolResult::Cancelled | ToolResult::NotRun | ToolResult::Interrupted => None,
    }
    .map_or(Cow::Borrowed(result), Cow::Owned)
}

fn unstamped(text: &str) -> Option<&str> {
    let (body, last) = text.rsplit_once('\n').unwrap_or(("", text));
    last.strip_prefix(STAMP_OPEN)
        .and_then(|rest| rest.strip_suffix(STAMP_CLOSE))
        .and_then(|rest| rest.split_once(STAMP_MIDDLE))
        .is_some_and(|(left, total)| is_span(left) && is_span(total))
        .then_some(body)
}

fn is_span(text: &str) -> bool {
    text.split_once(' ').is_some_and(|(count, unit)| {
        !count.is_empty()
            && count.bytes().all(|byte| byte.is_ascii_digit())
            && matches!(unit, "second" | "seconds" | "minutes")
    })
}

impl Run<'_, '_> {
    pub(super) async fn tell_time(
        &mut self,
        mut last: Arc<Entry>,
        first: Option<NoteEntry>,
    ) -> Result<Arc<Entry>, JournalError> {
        let (timing, note) = self.state.timing.owes(self.ctx.seats.clock.now());
        for note in [first, note].into_iter().flatten() {
            last = self.append_note(note).await?;
        }
        self.state.timing = timing;
        Ok(last)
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

// PIN(2026-12-17): design value, design §7.6 (the `deadline` row): with no clock a model made up the time used, too high, in 13 of 25 long runs, and went on doing so after one reading of `date` [m: trial journals, tongs fb595149 and ca39ef30, Qwen4-35B-A3B, Terminal-Bench 2.1, 2026-12-16 and 2026-12-17].
fn start_note(deadline: Deadline) -> String {
    format!(
        "{NOTE_LEAD}this run has {}, and ends at {} UTC. {STAMP_RULE} Have a usable result in place before the end.",
        span(deadline.total()),
        deadline.ends_at_utc()
    )
}

// PIN(2026-12-17): design value, design §7.6 (the `deadline` row): the start of a run that has a quarter of its limit or less.
fn start_short_note(left: Millis, deadline: Deadline) -> String {
    format!(
        "{NOTE_LEAD}this run has {} left of its {}, and ends at {} UTC: a quarter of its time or less. {STAMP_RULE} Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not.",
        span(left),
        span(deadline.total()),
        deadline.ends_at_utc()
    )
}

// PIN(2026-12-17): design value, design §6.2 ("The time limit"): a model does not keep a clock from one reading, so the time left is where it reads next [m: trial journals, tongs ca39ef30, 2026-12-17].
fn time_stamp(left: Millis, total: Millis) -> String {
    format!(
        "{STAMP_OPEN}{}{STAMP_MIDDLE}{}{STAMP_CLOSE}",
        span(left),
        span(total)
    )
}

const STAMP_OPEN: &str = "[tongs: ";
const STAMP_MIDDLE: &str = " left of this run's ";
const STAMP_CLOSE: &str = "]";

fn ending_with(mut text: String, line: &str) -> String {
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(line);
    text
}

// PIN(2026-12-17): design value, design §7.6 (the `deadline` row).
const STAMP_RULE: &str = "After each turn's tool calls, the last result ends with the time left; go by that, not by a guess.";

// PIN(2026-12-17): design value, design §7.6 (the `deadline` row): "Finish with what works now" stopped a run with 13 minutes left that had reckoned 8 would do [m: trial journals, tongs fb595149, Qwen4-35B-A3B, Terminal-Bench 2.1, 2026-12-16].
fn short_note(left: Millis, total: Millis) -> String {
    format!(
        "{NOTE_LEAD}a quarter of this run's time is left: {} of its {}. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not.",
        span(left),
        span(total)
    )
}

#[cfg(test)]
mod tests;
