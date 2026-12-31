use std::borrow::Cow;
use std::collections::BTreeMap;
use std::sync::Arc;

use tongs_core::entry::NoteKind;
use tongs_core::events::{CallOutcome, Event, HookOutcome, RunStart, TurnEnd, Wait};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::run::StopCheck;
use tongs_core::speed::Totals;
use tongs_core::tools::{Bar, FROZEN_ERROR_NAME};
use tongs_core::units::{Millis, Tokens};

use super::changed::{Changed, Ledger};
use super::unattended::{FROZEN_PREFIX, NEEDS_APPROVAL};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refusal {
    NeedsApproval,
    Frozen,
    Remembered,
    DeniedByRule,
    DeniedByHook,
    PlanMode,
}

impl Refusal {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::NeedsApproval => NEEDS_APPROVAL,
            Self::Frozen => FROZEN_ERROR_NAME,
            Self::Remembered => "rejected_before",
            Self::DeniedByRule => Bar::DENIED_BY_RULE,
            Self::DeniedByHook => Bar::DENIED_BY_HOOK,
            Self::PlanMode => Bar::PLAN_MODE,
        }
    }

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
                FROZEN_ERROR_NAME => Some(Self::Frozen),
                _ => None,
            },
            CallOutcome::Output { .. } | CallOutcome::Cancelled { .. } | CallOutcome::NotRun => {
                None
            }
        }
    }
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Sum(Option<u64>);

impl Sum {
    fn add(&mut self, tokens: Tokens) {
        self.0 = Some(self.0.unwrap_or(0).saturating_add(tokens.get()));
    }

    pub(crate) const fn get(self) -> Option<u64> {
        self.0
    }
}

#[derive(Debug)]
enum Answer {
    Whole(String),
    Asked(String),
    Continued { text: String, from: usize },
}

impl Default for Answer {
    fn default() -> Self {
        Self::Whole(String::new())
    }
}

impl Answer {
    fn turn_started(self) -> Self {
        match self {
            Self::Asked(text) => {
                let from = text.len();
                Self::Continued { text, from }
            }
            Self::Whole(_) | Self::Continued { .. } => Self::Whole(String::new()),
        }
    }

    fn went_on(self) -> Self {
        match self {
            Self::Whole(text) | Self::Asked(text) | Self::Continued { text, .. } => {
                Self::Asked(text)
            }
        }
    }

    fn asked_again(self) -> Self {
        match self {
            Self::Continued { mut text, from } => {
                text.truncate(from);
                Self::Asked(text)
            }
            Self::Whole(_) | Self::Asked(_) => self,
        }
    }

    fn streamed(&mut self, piece: &str) {
        match self {
            Self::Whole(text) | Self::Asked(text) | Self::Continued { text, .. } => {
                text.push_str(piece);
            }
        }
    }

    fn retried(&mut self) {
        match self {
            Self::Whole(text) => text.clear(),
            Self::Continued { text, from } => text.truncate(*from),
            Self::Asked(_) => {}
        }
    }

    fn text(&self) -> &str {
        match self {
            Self::Whole(text) | Self::Asked(text) | Self::Continued { text, .. } => text,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Turn {
    #[default]
    Open,
    Called,
    Answered,
    Compacting,
}

#[derive(Debug, Default)]
pub(crate) struct Tally {
    turns: u32,
    calls: u32,
    refused: Counts,
    prompt: Sum,
    cached: Sum,
    completion: Sum,
    last_prompt: Option<Tokens>,
    verdicts: BTreeMap<&'static str, u32>,
    answer: Answer,
    turn: Turn,
    answered_before: Option<String>,
    calls_changed: Ledger,
    retries: u32,
    retry_wait: Millis,
    speed: Totals,
    check: Option<Arc<StopCheck>>,
}

impl Tally {
    pub(crate) fn see(&mut self, event: &Event) -> Option<Refusal> {
        self.calls_changed.see(event);
        self.keep_an_answer_the_run_goes_on_from(event);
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
                if let Some(prompt) = usage.reused.prompt() {
                    self.last_prompt = Some(prompt);
                }
                let count = self.verdicts.entry(verdict.name()).or_insert(0);
                *count = count.saturating_add(1);
            }
            Event::SummaryAgain { usage, .. } | Event::Compacted { usage, .. } => self.usage(usage),
            Event::Checked { check, .. } => self.check = Some(Arc::clone(check)),
            Event::CallFinished { .. } => self.calls = self.calls.saturating_add(1),
            Event::Waiting {
                wait: Wait::Retry { after, cause, .. },
                ..
            } => {
                self.retries = self.retries.saturating_add(1);
                self.retry_wait = Millis::new(self.retry_wait.get().saturating_add(after.get()));
                if cause.discards() && self.turn != Turn::Compacting {
                    self.answer.retried();
                }
            }
            Event::RunStarted { .. }
            | Event::Noted { .. }
            | Event::Hooked { .. }
            | Event::Received { .. }
            | Event::InboxRefused { .. }
            | Event::Posted { .. }
            | Event::BudgetLifted { .. }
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
            | Event::ImagesLetGo { .. }
            | Event::ContextCounted { .. }
            | Event::ContextOverflow { .. }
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

    // WHY: a run told of a job it left running has given its answer; what it says next is about the job.
    fn keep_an_answer_the_run_goes_on_from(&mut self, event: &Event) {
        self.turn = match (self.turn, event) {
            (Turn::Answered, Event::Noted { note, .. }) => {
                if *note == NoteKind::Job {
                    let answer = std::mem::take(&mut self.answer);
                    let text = answer.text().trim_end();
                    if !text.is_empty() {
                        self.answered_before = Some(joined(self.answered_before.as_deref(), text));
                    }
                }
                Turn::Open
            }
            (
                _,
                Event::RunStarted {
                    how: RunStart::Prompt | RunStart::Resume,
                    ..
                },
            ) => {
                self.answered_before = None;
                Turn::Open
            }
            (
                _,
                Event::RunStarted {
                    how: RunStart::Compaction,
                    ..
                },
            ) => Turn::Compacting,
            (Turn::Answered, Event::Checked { check, .. })
                if matches!(**check, StopCheck::Returned { .. }) =>
            {
                Turn::Open
            }
            (
                Turn::Answered,
                Event::Hooked {
                    outcome: HookOutcome::Continued { .. },
                    ..
                }
                | Event::Received { .. },
            )
            | (_, Event::TurnStarted { .. }) => Turn::Open,
            (
                Turn::Open | Turn::Called | Turn::Answered,
                Event::Waiting {
                    wait: Wait::Retry { cause, .. },
                    ..
                },
            ) if cause.discards() => Turn::Open,
            (_, Event::CallStart { .. } | Event::CallPlanned { .. }) => Turn::Called,
            (
                Turn::Open,
                Event::TurnEnded {
                    end: TurnEnd::Answered { .. },
                    ..
                },
            ) => Turn::Answered,
            (turn, _) => turn,
        };
    }

    fn usage(&mut self, usage: &Usage) {
        if let Some(prompt) = usage.reused.prompt() {
            self.prompt.add(prompt);
        }
        if let Reused::Reported { cached, .. } = usage.reused {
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

    pub(crate) const fn refusals_by_kind(&self) -> [(Refusal, u32); 6] {
        self.refused.each()
    }

    pub(crate) fn refusals(&self) -> u32 {
        self.refused
            .each()
            .iter()
            .fold(0, |sum, (_, n)| sum.saturating_add(*n))
    }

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

    pub(crate) const fn last_prompt(&self) -> Option<Tokens> {
        self.last_prompt
    }

    pub(crate) fn verdicts(&self) -> impl Iterator<Item = (&'static str, u32)> + '_ {
        self.verdicts.iter().map(|(name, count)| (*name, *count))
    }

    pub(crate) const fn speed(&self) -> &Totals {
        &self.speed
    }

    pub(crate) fn text(&self) -> Cow<'_, str> {
        match self.answered_before.as_deref() {
            Some(before) => Cow::Owned(joined(Some(before), self.answer.text())),
            None => Cow::Borrowed(self.answer.text()),
        }
    }

    pub(crate) fn last_text(&self) -> &str {
        self.answer.text()
    }

    pub(crate) const fn retries(&self) -> u32 {
        self.retries
    }

    pub(crate) const fn retry_wait(&self) -> Millis {
        self.retry_wait
    }

    pub(crate) fn check(&self) -> Option<&StopCheck> {
        self.check.as_deref()
    }

    pub(crate) fn changed(&self) -> Changed {
        self.calls_changed.changed()
    }
}

fn joined(before: Option<&str>, text: &str) -> String {
    match before {
        Some(before) if text.trim().is_empty() => before.to_owned(),
        Some(before) => format!("{before}\n\n{text}"),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests;
