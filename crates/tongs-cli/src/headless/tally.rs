//! What a headless run counts as its events go by: model turns, tool calls, the calls that were refused and why, the
//! tokens the engine reported and the cache verdicts, what the calls changed in the work folder, and the run's answer: the
//! text of the last model turn, with the text of the answers cut at the length limit that it goes on from in front of it
//! ([`Answer`]). Read off the core's events and nothing else, so the summary line, the `--json` result and the journal
//! cannot disagree.

use std::collections::BTreeMap;
use std::sync::Arc;

use tongs_core::entry::NoteKind;
use tongs_core::events::{CallOutcome, Event, Wait};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::run::StopCheck;
use tongs_core::speed::Totals;
use tongs_core::tools::Bar;
use tongs_core::units::{Millis, Tokens};

use super::changed::{Changed, Ledger};
use super::unattended::{FROZEN, FROZEN_PREFIX, NEEDS_APPROVAL};

/// Why a call did not run, among the ways the run itself refuses one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// It would have asked, and a headless run has no one to ask ([`Unattended`](super::unattended::Unattended)).
    NeedsApproval,
    /// It touched a frozen path (`--freeze` / `permissions.frozen`) in an unattended run; counted in the summary and
    /// `--json` result without turning the run's exit code into `refused`.
    Frozen,
    /// A "reject always" kept in the session's journal covers it.
    Remembered,
    /// A deny rule of the config file matches it.
    DeniedByRule,
    /// A `pre_tool` hook denied it.
    DeniedByHook,
    /// The mode is `plan`, which runs nothing that changes anything.
    PlanMode,
}

impl Refusal {
    /// The name the result gives the kind: the model's own for the core-named ones.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::NeedsApproval => NEEDS_APPROVAL,
            Self::Frozen => FROZEN,
            Self::Remembered => "rejected_before",
            Self::DeniedByRule => Bar::DENIED_BY_RULE,
            Self::DeniedByHook => Bar::DENIED_BY_HOOK,
            Self::PlanMode => Bar::PLAN_MODE,
        }
    }

    /// The kind of refusal an event is, when it is the end of a refused call.
    fn of(event: &Event) -> Option<Self> {
        let Event::CallFinished { outcome, .. } = event else {
            return None;
        };
        match outcome {
            CallOutcome::Rejected {
                why,
                remembered: false,
            } if why.starts_with(FROZEN_PREFIX) => Some(Self::Frozen),
            CallOutcome::Rejected {
                why,
                remembered: false,
            } if why.starts_with(NEEDS_APPROVAL) => Some(Self::NeedsApproval),
            CallOutcome::Rejected { .. } => Some(Self::Remembered),
            CallOutcome::Failed { error, .. } => match error.as_str() {
                Bar::DENIED_BY_RULE => Some(Self::DeniedByRule),
                Bar::DENIED_BY_HOOK => Some(Self::DeniedByHook),
                Bar::PLAN_MODE => Some(Self::PlanMode),
                _ => None,
            },
            CallOutcome::Output { .. } | CallOutcome::Cancelled { .. } | CallOutcome::NotRun => {
                None
            }
        }
    }
}

/// How many calls were refused for each kind. A field per kind and no index: reading or counting a kind is a `match` on
/// [`Refusal`] with no `_` arm, and [`Counts::each`] names every field, so a kind added to the enum or a field added
/// here stops the build at each place that must say it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Counts {
    needs_approval: u32,
    frozen: u32,
    remembered: u32,
    denied_by_rule: u32,
    denied_by_hook: u32,
    plan_mode: u32,
}

impl Counts {
    /// Counts one more call refused for `kind`.
    fn bump(&mut self, kind: Refusal) {
        let count = match kind {
            Refusal::NeedsApproval => &mut self.needs_approval,
            Refusal::Frozen => &mut self.frozen,
            Refusal::Remembered => &mut self.remembered,
            Refusal::DeniedByRule => &mut self.denied_by_rule,
            Refusal::DeniedByHook => &mut self.denied_by_hook,
            Refusal::PlanMode => &mut self.plan_mode,
        };
        *count = count.saturating_add(1);
    }

    /// Each kind with its count, in the order the result lists them.
    const fn each(&self) -> [(Refusal, u32); 6] {
        let Self {
            needs_approval,
            frozen,
            remembered,
            denied_by_rule,
            denied_by_hook,
            plan_mode,
        } = self;
        [
            (Refusal::NeedsApproval, *needs_approval),
            (Refusal::Frozen, *frozen),
            (Refusal::Remembered, *remembered),
            (Refusal::DeniedByRule, *denied_by_rule),
            (Refusal::DeniedByHook, *denied_by_hook),
            (Refusal::PlanMode, *plan_mode),
        ]
    }
}

/// A token count summed over the requests that reported it: `None` while none did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sum(Option<u64>);

impl Sum {
    fn add(&mut self, tokens: Tokens) {
        self.0 = Some(self.0.unwrap_or(0).saturating_add(tokens.get()));
    }

    /// The total, when any request reported the count.
    pub(crate) const fn get(self) -> Option<u64> {
        self.0
    }
}

/// The text of the run's answer so far (design §6.3). The answer is the last model turn's text, which a turn that ends in
/// calls leaves behind when the next turn starts. When a turn is cut at the server's length limit and the run asks the
/// model to go on, the model continues where it was cut, mid-sentence, so the answer is the cut turns' text and the last
/// turn's, joined in order with nothing between them. The run says it asks the model to go on with a `length` note
/// ([`Event::Noted`]), which is what moves the answer from one phase to the next; a cut the run ends on writes none. An
/// `empty` note moves it the same way when the turn that went on from a cut answer held nothing and is asked again.
#[derive(Debug)]
enum Answer {
    /// The text the turn in progress, or the last turn, has streamed: nothing precedes it.
    Whole(String),
    /// A cut turn ended and the run asked the model to go on: the text so far, which the next turn's text follows.
    Asked(String),
    /// A turn that goes on from a cut one: `text` is the cut turns' text and this turn's, which starts at byte `from`.
    Continued {
        /// The cut turns' text, then this turn's.
        text: String,
        /// Where this turn's own text starts in `text`: what a retry of this turn's request takes back.
        from: usize,
    },
}

impl Default for Answer {
    fn default() -> Self {
        Self::Whole(String::new())
    }
}

impl Answer {
    /// A model turn starts: the one that goes on from a cut answer keeps that text; any other turn starts the answer again.
    fn turn_started(self) -> Self {
        match self {
            Self::Asked(text) => {
                let from = text.len();
                Self::Continued { text, from }
            }
            Self::Whole(_) | Self::Continued { .. } => Self::Whole(String::new()),
        }
    }

    /// The run asked the model to go on from a turn that was cut: what has streamed stays, and the next turn adds to it.
    fn went_on(self) -> Self {
        match self {
            Self::Whole(text) | Self::Asked(text) | Self::Continued { text, .. } => {
                Self::Asked(text)
            }
        }
    }

    /// The run asked again after an answer that held nothing (`empty` note). When that answer was the turn that went on
    /// from a cut one, the model is asked to go on from the same place, so the cut text stays and the next turn's follows
    /// it; after any other turn the next turn starts the answer again, as it does after any turn.
    fn asked_again(self) -> Self {
        match self {
            Self::Continued { mut text, from } => {
                text.truncate(from);
                Self::Asked(text)
            }
            Self::Whole(_) | Self::Asked(_) => self,
        }
    }

    /// A piece of the answer's text streamed in.
    fn streamed(&mut self, piece: &str) {
        match self {
            Self::Whole(text) | Self::Asked(text) | Self::Continued { text, .. } => {
                text.push_str(piece);
            }
        }
    }

    /// The request that was streaming is sent again (design §6.3), so what its failed attempt streamed is taken back: the
    /// turn's own text only, never the cut turns' before it.
    fn retried(&mut self) {
        match self {
            Self::Whole(text) => text.clear(),
            Self::Continued { text, from } => text.truncate(*from),
            // No request is streaming between a cut turn and the turn that goes on from it: nothing to take back.
            Self::Asked(_) => {}
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Whole(text) | Self::Asked(text) | Self::Continued { text, .. } => text,
        }
    }
}

/// What the run has counted so far.
#[derive(Debug, Default)]
pub(crate) struct Tally {
    turns: u32,
    calls: u32,
    refused: Counts,
    prompt: Sum,
    cached: Sum,
    completion: Sum,
    /// The last request's prompt tokens, which the compaction policy reads.
    last_prompt: Option<Tokens>,
    verdicts: BTreeMap<&'static str, u32>,
    /// The run's answer so far.
    answer: Answer,
    /// What the run's calls did to the work folder.
    calls_changed: Ledger,
    /// How many times a refused request was sent again (design §6.3): the retries the run began.
    retries: u32,
    /// The waits those retries were given, summed. A wait cut short by a signal or `--timeout` counts whole: the events
    /// say when a wait began, not when it ended.
    retry_wait: Millis,
    /// The speed of the run's requests added up.
    speed: Totals,
    /// What the run's last stop check came to; `None` when none ran or was due.
    check: Option<Arc<StopCheck>>,
}

impl Tally {
    /// Counts `event`; the refusal when it ends a call that was refused.
    pub(crate) fn see(&mut self, event: &Event) -> Option<Refusal> {
        self.calls_changed.see(event);
        match event {
            Event::TurnStarted { .. } => {
                self.turns = self.turns.saturating_add(1);
                self.answer = std::mem::take(&mut self.answer).turn_started();
            }
            Event::TextDelta { text } => self.answer.streamed(text),
            Event::Noted {
                note: NoteKind::Length,
                ..
            } => self.answer = std::mem::take(&mut self.answer).went_on(),
            Event::Noted {
                note: NoteKind::Empty,
                ..
            } => self.answer = std::mem::take(&mut self.answer).asked_again(),
            Event::TurnEnded {
                usage,
                verdict,
                speed,
                ..
            } => {
                self.usage(usage);
                if let Some(speed) = speed {
                    self.speed = self.speed.with(speed);
                }
                if let Reused::Reported { prompt, .. } = usage.reused {
                    self.last_prompt = Some(prompt);
                }
                let count = self.verdicts.entry(verdict.name()).or_insert(0);
                *count = count.saturating_add(1);
            }
            // The first summary request of a compaction that asked twice: its tokens were spent as the second's were.
            Event::SummaryAgain { usage, .. } | Event::Compacted { usage, .. } => self.usage(usage),
            Event::Checked { check, .. } => self.check = Some(Arc::clone(check)),
            Event::CallFinished { .. } => self.calls = self.calls.saturating_add(1),
            Event::Waiting {
                wait: Wait::Retry { after, cause, .. },
                ..
            } => {
                self.retries = self.retries.saturating_add(1);
                self.retry_wait = Millis::new(self.retry_wait.get().saturating_add(after.get()));
                // The attempt that failed streamed part of an answer, and the retried request replaces it: the turn's text
                // is the retry's, never the two joined.
                if cause.discards() {
                    self.answer.retried();
                }
            }
            Event::RunStarted { .. }
            | Event::Noted { .. }
            | Event::Hooked { .. }
            | Event::Received { .. }
            | Event::InboxRefused { .. }
            | Event::Posted { .. }
            | Event::Waiting { .. }
            | Event::FirstToken { .. }
            | Event::ThoughtDelta { .. }
            | Event::CallStart { .. }
            | Event::CallArgs { .. }
            | Event::Slip { .. }
            | Event::CallPlanned { .. }
            | Event::ApprovalRequested { .. }
            | Event::ApprovalDecided { .. }
            | Event::CallStarted { .. }
            | Event::RepeatBlocked { .. }
            | Event::RunEnded { .. }
            | Event::RunFailed { .. }
            | Event::CompactionStopped { .. }
            | Event::JournalRepaired { .. }
            | Event::Branched { .. }
            | Event::HeadSwitched { .. }
            | Event::Lagged { .. } => {}
        }
        let refusal = Refusal::of(event);
        if let Some(kind) = refusal {
            self.refused.bump(kind);
        }
        refusal
    }

    fn usage(&mut self, usage: &Usage) {
        if let Reused::Reported { prompt, cached } = usage.reused {
            self.prompt.add(prompt);
            self.cached.add(cached);
        }
        if let Some(completion) = usage.completion {
            self.completion.add(completion);
        }
    }

    pub(crate) const fn turns(&self) -> u32 {
        self.turns
    }

    pub(crate) const fn calls(&self) -> u32 {
        self.calls
    }

    /// How many calls were refused for each kind, in the order the result lists them.
    pub(crate) const fn refusals_by_kind(&self) -> [(Refusal, u32); 6] {
        self.refused.each()
    }

    /// How many calls were refused in all (including frozen-path refusals counted in the summary and `--json`).
    pub(crate) fn refusals(&self) -> u32 {
        self.refused
            .each()
            .iter()
            .fold(0, |sum, (_, n)| sum.saturating_add(*n))
    }

    /// Refusals that turn a finished run's exit code into `refused` (80): every refusal kind except [`Refusal::Frozen`],
    /// which hands the model a read-only tool error and lets the run finish with its own exit code.
    pub(crate) fn exit_refusals(&self) -> u32 {
        self.refused.each().iter().fold(0, |sum, (kind, n)| {
            if *kind == Refusal::Frozen {
                sum
            } else {
                sum.saturating_add(*n)
            }
        })
    }

    pub(crate) const fn prompt(&self) -> Sum {
        self.prompt
    }

    pub(crate) const fn cached(&self) -> Sum {
        self.cached
    }

    pub(crate) const fn completion(&self) -> Sum {
        self.completion
    }

    /// The prompt tokens of the last request the engine counted.
    pub(crate) const fn last_prompt(&self) -> Option<Tokens> {
        self.last_prompt
    }

    /// The verdicts by name with how many turns got each, in the order of the names.
    pub(crate) fn verdicts(&self) -> impl Iterator<Item = (&'static str, u32)> + '_ {
        self.verdicts.iter().map(|(name, count)| (*name, *count))
    }

    /// What the run's requests measured, added up ([`Totals`]).
    pub(crate) const fn speed(&self) -> &Totals {
        &self.speed
    }

    /// The run's answer: the text of the last model turn, after the text of the cut answers it goes on from.
    pub(crate) fn text(&self) -> &str {
        self.answer.text()
    }

    /// How many retries the run began.
    pub(crate) const fn retries(&self) -> u32 {
        self.retries
    }

    /// The waits of those retries, summed.
    pub(crate) const fn retry_wait(&self) -> Millis {
        self.retry_wait
    }

    /// What the run changed in the work folder so far ([`Changed`]).
    /// What the run's last stop check came to, when one was due.
    pub(crate) fn check(&self) -> Option<&StopCheck> {
        self.check.as_deref()
    }

    pub(crate) fn changed(&self) -> Changed {
        self.calls_changed.changed()
    }
}

#[cfg(test)]
mod tests;
