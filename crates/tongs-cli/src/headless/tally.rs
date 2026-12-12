//! What a headless run counts as its events go by: model turns, tool calls, the calls that were refused and why, the
//! tokens the engine reported and the cache verdicts, what the calls changed in the work folder, and the text of the last
//! model turn (the run's answer). Read off the core's events and nothing else, so the summary line, the `--json` result
//! and the journal cannot disagree.

use std::collections::BTreeMap;
use std::sync::Arc;

use tongs_core::events::{CallOutcome, Event, Wait};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::run::StopCheck;
use tongs_core::speed::Totals;
use tongs_core::tools::Bar;
use tongs_core::units::{Millis, Tokens};

use super::changed::{Changed, Ledger};
use super::unattended::NEEDS_APPROVAL;

/// Why a call did not run, among the ways the run itself refuses one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// It would have asked, and a headless run has no one to ask ([`Unattended`](super::unattended::Unattended)).
    NeedsApproval,
    /// A "reject always" kept in the session's journal covers it.
    Remembered,
    /// A deny rule of the config file matches it.
    DeniedByRule,
    /// The mode is `plan`, which runs nothing that changes anything.
    PlanMode,
}

impl Refusal {
    /// The name the result gives the kind: the model's own for the three the core names.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::NeedsApproval => NEEDS_APPROVAL,
            Self::Remembered => "rejected_before",
            Self::DeniedByRule => Bar::DENIED_BY_RULE,
            Self::PlanMode => Bar::PLAN_MODE,
        }
    }

    /// The kind of refusal an event is, when it is the end of a refused call.
    fn of(event: &Event) -> Option<Self> {
        let Event::CallFinished { outcome, .. } = event else {
            return None;
        };
        match outcome {
            CallOutcome::Rejected { why, .. } if why.starts_with(NEEDS_APPROVAL) => {
                Some(Self::NeedsApproval)
            }
            CallOutcome::Rejected { .. } => Some(Self::Remembered),
            CallOutcome::Failed { error, .. } => match error.as_str() {
                Bar::DENIED_BY_RULE => Some(Self::DeniedByRule),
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
    remembered: u32,
    denied_by_rule: u32,
    plan_mode: u32,
}

impl Counts {
    /// Counts one more call refused for `kind`.
    fn bump(&mut self, kind: Refusal) {
        let count = match kind {
            Refusal::NeedsApproval => &mut self.needs_approval,
            Refusal::Remembered => &mut self.remembered,
            Refusal::DeniedByRule => &mut self.denied_by_rule,
            Refusal::PlanMode => &mut self.plan_mode,
        };
        *count = count.saturating_add(1);
    }

    /// Each kind with its count, in the order the result lists them.
    const fn each(&self) -> [(Refusal, u32); 4] {
        let Self {
            needs_approval,
            remembered,
            denied_by_rule,
            plan_mode,
        } = self;
        [
            (Refusal::NeedsApproval, *needs_approval),
            (Refusal::Remembered, *remembered),
            (Refusal::DeniedByRule, *denied_by_rule),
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
    /// The text the current model turn has streamed: the answer when it is the last.
    text: String,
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
                self.text.clear();
            }
            Event::TextDelta { text } => self.text.push_str(text),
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
            Event::Compacted { usage, .. } => self.usage(usage),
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
                    self.text.clear();
                }
            }
            Event::RunStarted { .. }
            | Event::Noted { .. }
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
    pub(crate) const fn refusals_by_kind(&self) -> [(Refusal, u32); 4] {
        self.refused.each()
    }

    /// How many calls were refused in all.
    pub(crate) fn refusals(&self) -> u32 {
        self.refused
            .each()
            .iter()
            .fold(0, |sum, (_, n)| sum.saturating_add(*n))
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

    /// The text of the last model turn.
    pub(crate) fn text(&self) -> &str {
        &self.text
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
