mod cases;
mod granular;
mod judge;

pub use granular::{
    DEFAULT_MAX_PAIRS, DEFAULT_START_TOKENS, GranularInference, GranularOptions, GranularResult,
    GranularSample, GranularSeen, infer_granular, probe_granular,
};

use std::fmt;
use std::time::Duration;

use crate::clock::Clock;
use crate::engine::CancellationToken;
use crate::engine::openai::{self, Completion as Sampled, OpenAi, OpenAiError, Reused, convert};
use crate::engine::{Counted, Engine};
use crate::events::RetryCause;
use crate::facts::{EngineFacts, Fact, PrefillRate, ReuseModel, ThinkingBudget};
use crate::run::{
    Earlier, Jitter, Next, RequestRate, Retries, Timer, Tries, count_within, next, spent,
};
use crate::units::{Millis, Tokens, UnixMillis};
use crate::wire::{
    BudgetField, ChatRequest, ExtraFields, ReasoningBudget, ReasoningRule, WireError,
};

use cases::{Cases, ToolBudget};

#[cfg(test)]
mod tests;

// PIN(2026-12-12): design value [u], not measured here: below this a server's first tokens are taken to be mostly
// start-up (scheduling, the first kernel launches), so a rate from them is not the rate it reads a long prompt at.
pub const RATE_FLOOR: Tokens = Tokens::new(100);

// PIN(2026-12-12): design value [u], not measured here: four small questions are taken to need seconds on a server that is
// up, so a run past one minute is a server that is stuck, and the person should read that, not wait.
pub const BOUND: Millis = Millis::new(60_000);

// PIN(2026-12-12): design value [u], not measured here: the prompts are a few hundred tokens, which a server that is up
// reads in well under this; the bound above caps the sum.
const FIRST_BYTE: Duration = Duration::from_secs(20);

// PIN(2026-12-12): design value [u]. Measured, on three starts of one llama-server, the first request's read against the
// tool question's read in the same run: 78 and 2613 tokens a second (33 times), 851 and 2509 (2.9), 854 and 2590 (3.0);
// the same server run again read its first request at 3018. Two servers on one model file read their first requests at
// 3497 and 3018 (1.2 times). Under 2.9 sets all three start-ups aside, and 2 leaves room for the noise between two reads
// of one warm server, which was not measured.
pub const STARTUP_FACTOR: u64 = 2;

pub const MOST_REQUESTS: u32 = 4;

// PIN(2026-12-13): design value [u], not measured here: the request is one short message and one answer token, which a
// server that is up answers in well under a second. Ten seconds is a server that is loading or stuck, and a start does not
// wait longer than that for a default it can go without; the answer that did not come is asked again at the next start.
pub const BUDGET_ASK_LIMIT: Millis = Millis::new(10_000);

// PIN(2026-12-18): design value [d]: how long a start that was given an effort goes on asking a busy server, as it cannot
// start without an answer. The five scheduled waits and one request-rate step are 73.2 s at their longest spread, so a
// provider's one-minute window is covered (`Retries`' pins). Why: 6 of 157 unattended starts met a 429 here and ended,
// with their work never tried [r: a hosted benchmark batch].
pub const EFFORT_ASK_LIMIT: Millis = Millis::new(75_000);

// PIN(2026-12-18): design value [d]: a wait is begun only with a second left after it for the answer, which takes a server
// that is up well under that.
const ANSWER_ROOM: Millis = Millis::new(1_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptCounts {
    pub prompt: Tokens,
    pub cached: Tokens,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check<E> {
    Passed(E),
    Failed(Failure),
    NotDeclared,
    NotChecked(Skipped),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skipped {
    PlainRequestFailed,
    CountsNotReported,
    Bound,
    CutByLimit {
        allowed: Tokens,
    },
    HeldNothing,
    CutNoRule {
        allowed: Tokens,
        repeat: PromptCounts,
        extended: PromptCounts,
    },
}

impl Skipped {
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::PlainRequestFailed => "plain_request_failed",
            Self::CountsNotReported => "counts_not_reported",
            Self::Bound => "bound",
            Self::HeldNothing => "held_nothing",
            Self::CutByLimit { .. } | Self::CutNoRule { .. } => "cut_by_limit",
        }
    }
}

impl fmt::Display for Skipped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PlainRequestFailed => f.write_str("the first request failed"),
            Self::CountsNotReported => {
                f.write_str("the server reports no cached tokens, so a repeat would show nothing")
            }
            Self::Bound => write!(f, "the {} bound was spent", BOUND.words()),
            Self::HeldNothing => f.write_str(
                "the plain question's answer held nothing (the model ended its turn with no text and no call), which a session asks again instead of sending back, so there was no answer for an extension to carry",
            ),
            Self::CutByLimit { allowed } => write!(
                f,
                "cut at the length limit ({allowed}), retry with thinking capped or off on the server, or run `tongs doctor` again"
            ),
            Self::CutNoRule {
                allowed,
                repeat,
                extended,
            } => write!(
                f,
                "the answers were cut at {allowed}, before any text, and the counts fit no rule (the repeat reused {} of {} and the extension {} of {}), which an answer with text might",
                repeat.cached.get(),
                repeat.prompt,
                extended.cached.get(),
                extended.prompt
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    Request(OpenAiError),
    NotBuilt(String),
    NoUsage,
    UsageIncomplete,
    NoRate,
    TooFewTokens {
        computed: Tokens,
    },
    NoCall,
    CallAsText,
    BadCall {
        name: String,
        arguments: String,
    },
    NoReuse {
        prompt: Tokens,
    },
    CachedAbovePrompt,
    NoRule {
        repeat: PromptCounts,
        extended: PromptCounts,
    },
}

impl Failure {
    #[must_use]
    pub const fn request(&self) -> Option<&OpenAiError> {
        match self {
            Self::Request(error) => Some(error),
            Self::NotBuilt(_)
            | Self::NoUsage
            | Self::UsageIncomplete
            | Self::NoRate
            | Self::TooFewTokens { .. }
            | Self::NoCall
            | Self::CallAsText
            | Self::BadCall { .. }
            | Self::NoReuse { .. }
            | Self::CachedAbovePrompt
            | Self::NoRule { .. } => None,
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Request(_) => "request_failed",
            Self::NotBuilt(_) => "request_not_built",
            Self::NoUsage => "no_usage",
            Self::UsageIncomplete => "usage_incomplete",
            Self::NoRate => "no_prompt_rate",
            Self::TooFewTokens { .. } => "too_few_tokens",
            Self::NoCall => "no_tool_call",
            Self::CallAsText => "call_as_text",
            Self::BadCall { .. } => "bad_tool_call",
            Self::NoReuse { .. } => "no_reuse",
            Self::CachedAbovePrompt => "cached_above_prompt",
            Self::NoRule { .. } => "no_rule_fits",
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request(error) => error.fmt(f),
            Self::NotBuilt(error) => write!(f, "{}: {error}", self.name()),
            Self::NoUsage => write!(
                f,
                "{}: the stream carried no usage though the request asked for it",
                self.name()
            ),
            Self::UsageIncomplete => write!(
                f,
                "{}: the usage lacked its prompt or its completion count",
                self.name()
            ),
            Self::NoRate => write!(
                f,
                "{}: timings came without a prompt rate of 1 token a second or more",
                self.name()
            ),
            Self::TooFewTokens { computed } => write!(
                f,
                "{}: the server read {computed} of the prompt, under the {RATE_FLOOR} a rate needs",
                self.name()
            ),
            Self::NoCall => write!(
                f,
                "{}: the model answered the tool question in text and called nothing",
                self.name()
            ),
            Self::CallAsText => write!(
                f,
                "{}: the call came back as text, not as a tool call",
                self.name()
            ),
            Self::BadCall { name, arguments } => write!(
                f,
                "{}: a call of {name} with arguments {arguments:?} is not the tool offered with a city",
                self.name()
            ),
            Self::NoReuse { prompt } => write!(
                f,
                "{}: the exact repeat re-read all {prompt} of its prompt, and the extension reused nothing",
                self.name()
            ),
            Self::CachedAbovePrompt => write!(
                f,
                "{}: the server counted more cached tokens than prompt tokens",
                self.name()
            ),
            Self::NoRule { repeat, extended } => write!(
                f,
                "{}: the repeat reused {} of {} and the extension {} of {}, which no rule of tongs' fits",
                self.name(),
                repeat.cached.get(),
                repeat.prompt,
                extended.cached.get(),
                extended.prompt
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountSource {
    Usage,
    Timings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageSeen {
    pub prompt: Tokens,
    pub completion: Tokens,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CachedSeen {
    pub counts: PromptCounts,
    pub from: CountSource,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeedSeen {
    pub rate: Tokens,
    pub computed: Tokens,
    pub startup: Option<Tokens>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReuseSeen {
    pub model: ReuseModel,
    pub first: PromptCounts,
    pub repeat: PromptCounts,
    pub extended: PromptCounts,
    pub cut: Option<Tokens>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parallel {
    Seen { calls: u32 },
    OneCall,
    NotAsked,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolsSeen {
    pub calls: u32,
    pub parallel: Parallel,
    pub clamped: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Findings {
    pub requests: u32,
    pub usage: Check<UsageSeen>,
    pub cached: Check<CachedSeen>,
    pub speed: Check<SpeedSeen>,
    pub reuse: Check<ReuseSeen>,
    pub tools: Check<ToolsSeen>,
}

impl Findings {
    fn skipped(skip: Skipped) -> Self {
        Self {
            requests: 0,
            usage: Check::NotChecked(skip),
            cached: Check::NotChecked(skip),
            speed: Check::NotChecked(skip),
            reuse: Check::NotChecked(skip),
            tools: Check::NotChecked(skip),
        }
    }

    #[must_use]
    pub fn facts(&self, server_version: &str) -> Measured {
        let reuse = match &self.reuse {
            Check::Passed(seen) => Some(Fact::probed(seen.model, 3, server_version)),
            Check::Failed(_) | Check::NotDeclared | Check::NotChecked(_) => None,
        };
        let prefill = match &self.speed {
            Check::Passed(seen) => {
                PrefillRate::per_second(seen.rate).map(|rate| Fact::probed(rate, 1, server_version))
            }
            Check::Failed(_) | Check::NotDeclared | Check::NotChecked(_) => None,
        };
        Measured {
            reuse,
            prefill,
            budget: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measured {
    pub reuse: Option<Fact<ReuseModel>>,
    pub prefill: Option<Fact<PrefillRate>>,
    pub budget: Option<Fact<ThinkingBudget>>,
}

impl Measured {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.reuse.is_none() && self.prefill.is_none() && self.budget.is_none()
    }

    #[must_use]
    pub fn over(self, stored: EngineFacts) -> EngineFacts {
        EngineFacts {
            reuse: self.reuse.or(stored.reuse),
            prefill: self.prefill.or(stored.prefill),
            budget: self.budget.or(stored.budget),
            ..stored
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoAnswer {
    TimedOut,
    Status(u16),
    QuotaSpent,
    Connect,
    Stream,
}

impl fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut => write!(f, "no answer in {}", BUDGET_ASK_LIMIT.words()),
            Self::Status(status) => write!(f, "the server answered {status}"),
            Self::QuotaSpent => {
                f.write_str("the server answered 429 and says the quota or balance is spent")
            }
            Self::Connect => f.write_str("the server could not be reached"),
            Self::Stream => f.write_str("the answer was cut or was not the protocol"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetAsked {
    Taken,
    Refused { status: u16 },
    NoAnswer(NoAnswer),
}

impl BudgetAsked {
    #[must_use]
    pub const fn of_failure(error: &OpenAiError) -> Self {
        match error {
            OpenAiError::Http {
                status: status @ (400 | 422),
                ..
            } => Self::Refused { status: *status },
            OpenAiError::ContextFull { .. } => Self::Refused { status: 400 },
            OpenAiError::Http { status, .. } => Self::NoAnswer(NoAnswer::Status(*status)),
            OpenAiError::Connect { .. } => Self::NoAnswer(NoAnswer::Connect),
            OpenAiError::FirstTokenTimeout { .. } => Self::NoAnswer(NoAnswer::TimedOut),
            OpenAiError::StreamError { .. }
            | OpenAiError::StreamCut { .. }
            | OpenAiError::Malformed { .. } => Self::NoAnswer(NoAnswer::Stream),
        }
    }

    #[must_use]
    pub fn fact(self, server_version: &str) -> Option<Fact<ThinkingBudget>> {
        match self {
            Self::Taken => Some(Fact::probed(ThinkingBudget::PerRequest, 1, server_version)),
            Self::Refused { .. } => Some(Fact::probed(ThinkingBudget::Refused, 1, server_version)),
            Self::NoAnswer(_) => None,
        }
    }
}

async fn ask_once(
    engine: &OpenAi,
    timer: &dyn Timer,
    request: &ChatRequest,
) -> Result<(), OpenAiError> {
    let engine = engine.with_first_byte(Duration::from_millis(BUDGET_ASK_LIMIT.get()));
    tokio::select! {
        biased;
        done = engine.sample(request) => done.map(drop),
        () = timer.sleep(BUDGET_ASK_LIMIT) => {
            Err(OpenAiError::FirstTokenTimeout { waited: openai::Millis::new(BUDGET_ASK_LIMIT.get()) })
        }
    }
}

pub async fn ask_budget(
    engine: &OpenAi,
    timer: &dyn Timer,
    budget: ReasoningBudget,
    field: Option<&BudgetField>,
    extra: &ExtraFields,
) -> Result<BudgetAsked, WireError> {
    let request = cases::budget_question(engine.id().served_model.clone(), budget, field, extra)?;
    Ok(match ask_once(engine, timer, &request).await {
        Ok(()) => BudgetAsked::Taken,
        Err(error) => BudgetAsked::of_failure(&error),
    })
}

#[derive(Clone, Copy, Debug)]
pub struct BusyQuestion<'a> {
    pub budget: ReasoningBudget,
    pub field: Option<&'a BudgetField>,
    pub extra: &'a ExtraFields,
    pub limit: Millis,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AskAgain {
    pub attempt: u32,
    pub of: u32,
    pub after: Millis,
    pub cause: RetryCause,
}

pub async fn ask_budget_while_busy(
    engine: &OpenAi,
    seats: &Seats<'_>,
    jitter: &dyn Jitter,
    question: &BusyQuestion<'_>,
    told: &mut impl FnMut(AskAgain),
) -> Result<BudgetAsked, WireError> {
    let request = cases::budget_question(
        engine.id().served_model.clone(),
        question.budget,
        question.field,
        question.extra,
    )?;
    let run = Retries::default();
    let step = run.request_rate.step;
    let rule = Retries {
        request_rate: RequestRate { step, total: step },
        ..run
    };
    let started = seats.clock.now();
    let mut tries = Tries::NONE;
    loop {
        let Err(error) = ask_once(engine, seats.timer, &request).await else {
            return Ok(BudgetAsked::Taken);
        };
        let asked = BudgetAsked::of_failure(&error);
        let error = convert::error(error);
        if spent(&error) {
            return Ok(BudgetAsked::NoAnswer(NoAnswer::QuotaSpent));
        }
        let now = seats.clock.now();
        let gone = now.get().saturating_sub(started.get());
        let room = question.limit.get().saturating_sub(gone);
        // WHY: the connect was answered before this question, so a connection lost now is one that broke.
        match next(&error, tries, Earlier::Answered, now, None, jitter, &rule) {
            Next::Retry { after, cause, of }
                if after.get().saturating_add(ANSWER_ROOM.get()) <= room =>
            {
                told(AskAgain {
                    attempt: tries.retried.saturating_add(1),
                    of,
                    after,
                    cause,
                });
                seats.timer.sleep(after).await;
                tries = tries.then(after);
            }
            Next::Retry { .. }
            | Next::GiveUp(_)
            | Next::ContextFull(_)
            | Next::Unreadable(_)
            | Next::Fail => return Ok(asked),
        }
    }
}

pub async fn ask_count(engine: &OpenAi, timer: &dyn Timer, extra: &ExtraFields) -> Counted {
    let request = cases::count_question(engine.id().served_model.clone(), extra);
    count_within(engine, &request, &CancellationToken::new(), timer).await
}

#[derive(Clone, Copy)]
pub struct Seats<'a> {
    pub clock: &'a dyn Clock,
    pub timer: &'a dyn Timer,
}

impl fmt::Debug for Seats<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Seats").finish_non_exhaustive()
    }
}

pub(super) enum Asked {
    Answer(Box<Sampled>),
    Failed(Failure),
    Bound,
}

pub(super) struct Ask<'a> {
    engine: &'a OpenAi,
    seats: &'a Seats<'a>,
    started: UnixMillis,
    sent: u32,
}

impl<'a> Ask<'a> {
    pub(super) const fn new(engine: &'a OpenAi, seats: &'a Seats<'a>, started: UnixMillis) -> Self {
        Self {
            engine,
            seats,
            started,
            sent: 0,
        }
    }

    pub(super) const fn sent(&self) -> u32 {
        self.sent
    }

    pub(super) async fn sample(&mut self, request: Result<ChatRequest, WireError>) -> Asked {
        let request = match request {
            Ok(request) => request,
            Err(error) => return Asked::Failed(Failure::NotBuilt(error.to_string())),
        };
        let spent = self
            .seats
            .clock
            .now()
            .get()
            .saturating_sub(self.started.get());
        let Some(left) = BOUND
            .checked_sub(Millis::new(spent))
            .filter(|left| left.get() > 0)
        else {
            return Asked::Bound;
        };
        let limit = FIRST_BYTE.min(Duration::from_millis(left.get()));
        let engine = self.engine.with_first_byte(limit);
        self.sent += 1;
        tokio::select! {
            biased;
            done = engine.sample(&request) => match done {
                Ok(done) => Asked::Answer(Box::new(done)),
                Err(error) => Asked::Failed(Failure::Request(error)),
            },
            () = self.seats.timer.sleep(left) => Asked::Bound,
        }
    }
}

pub async fn run(
    engine: &OpenAi,
    seats: &Seats<'_>,
    started: UnixMillis,
    reasoning: ReasoningRule,
    extra: &ExtraFields,
) -> Findings {
    let cases =
        Cases::new(engine.id().served_model.clone(), started.get(), reasoning).with_extra(extra);
    let mut ask = Ask {
        engine,
        seats,
        started,
        sent: 0,
    };
    let mut found = Findings::skipped(Skipped::Bound);
    let stopped = text(&mut ask, &cases, &mut found).await;
    if stopped.is_none() {
        let declared = engine.declared();
        let parallel = declared.and_then(|declared| declared.parallel_tools);
        let window = declared.and_then(|declared| declared.window);
        tools(&mut ask, &cases, parallel == Some(true), window, &mut found).await;
    }
    found.requests = ask.sent;
    found
}

async fn text(ask: &mut Ask<'_>, cases: &Cases, found: &mut Findings) -> Option<Skipped> {
    let first = match ask.sample(Ok(cases.base())).await {
        Asked::Answer(done) => done,
        Asked::Failed(failure) => {
            *found = Findings::skipped(Skipped::PlainRequestFailed);
            found.usage = Check::Failed(failure);
            return Some(Skipped::PlainRequestFailed);
        }
        Asked::Bound => return Some(Skipped::Bound),
    };
    found.usage = judge::usage(&first.report);
    found.speed = judge::speed(&first.report);
    found.cached = judge::cached(&first);
    found.reuse = Check::NotChecked(Skipped::CountsNotReported);
    let first_counts = counts_of(&first);
    let first_prompt = first_counts.map(|counts| counts.prompt).or_else(|| {
        first
            .report
            .usage_prompt
            .map(|wire| Tokens::new(wire.get()))
    });
    let first_prompt = first_prompt?;
    let repeat = match ask.sample(Ok(cases.base())).await {
        Asked::Answer(done) => done,
        Asked::Failed(failure) => {
            found.reuse = Check::Failed(failure);
            return None;
        }
        Asked::Bound => {
            found.reuse = Check::NotChecked(Skipped::Bound);
            return Some(Skipped::Bound);
        }
    };
    let repeat_counts = counts_of(&repeat);
    if repeat_counts.is_some() {
        found.cached = judge::cached(&repeat);
    }
    let replay = convert::answer(repeat.answer.clone());
    if replay.held_nothing() {
        if first_counts.is_some() || repeat_counts.is_some() {
            found.reuse = Check::NotChecked(Skipped::HeldNothing);
        }
        return None;
    }
    let cut = judge::cut_before_text(&repeat.answer).then_some(cases::PLAIN_ANSWER);
    let extension = cases.extension(&replay);
    let extended = match ask.sample(Ok(extension.clone())).await {
        Asked::Answer(done) => done,
        Asked::Failed(failure) => {
            found.reuse = Check::Failed(failure);
            return None;
        }
        Asked::Bound => {
            found.reuse = Check::NotChecked(Skipped::Bound);
            return Some(Skipped::Bound);
        }
    };
    let extended_counts = counts_of(&extended)?;
    let repeat_counts = repeat_counts.unwrap_or(PromptCounts {
        prompt: repeat
            .report
            .usage_prompt
            .map_or(first_prompt, |wire| Tokens::new(wire.get())),
        cached: Tokens::new(0),
    });
    let first_counts = first_counts.unwrap_or(PromptCounts {
        prompt: first_prompt,
        cached: Tokens::new(0),
    });
    if repeat_counts.cached == Tokens::new(0) && extended_counts.cached > Tokens::new(0) {
        found.cached = judge::cached(&extended);
    }
    found.reuse = judge::reuse(
        &cases.base(),
        &extension,
        first_counts,
        repeat_counts,
        extended_counts,
        cut,
    );
    None
}

async fn tools(
    ask: &mut Ask<'_>,
    cases: &Cases,
    two: bool,
    window: Option<Tokens>,
    found: &mut Findings,
) {
    let budget = ToolBudget::for_window(window);
    found.tools = match ask.sample(cases.tool(two, budget)).await {
        Asked::Answer(done) => {
            found.speed = judge::speed_after(&found.speed, &done.report);
            judge::tools(&done.answer, two, budget)
        }
        Asked::Failed(failure) => Check::Failed(failure),
        Asked::Bound => Check::NotChecked(Skipped::Bound),
    };
}

pub(super) fn counts_of(done: &Sampled) -> Option<PromptCounts> {
    match done.reused {
        Reused::Reported { prompt, cached } => Some(PromptCounts {
            prompt: Tokens::new(prompt.get()),
            cached: Tokens::new(cached.get()),
        }),
        Reused::PromptOnly { .. } | Reused::NotReported => None,
    }
}
