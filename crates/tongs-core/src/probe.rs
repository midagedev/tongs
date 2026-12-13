//! The questions `tongs doctor` asks a server, and what each answer comes to.
//!
//! Stage 0 asks nothing: what the server declares is read once when the adapter attaches ([`OpenAi::declared`]). Stage 1
//! sends at most four small streamed requests, one after the other, to settle what a declaration cannot:
//!
//! 1. a plain question, long enough that the server reads well over [`RATE_FLOOR`] tokens of it: whether `usage` comes
//!    back with `include_usage`, whether the server counts cached tokens or sends `timings`, and how fast it read the prompt;
//! 2. the same request again: how much of the prompt the server reports it did not read again;
//! 3. the same request, the answer its repeat got as a session sends it back, and one follow-up: whether that reuse holds
//!    when a session extends its prompt, which with the second request settles a `live-append` or `whole` rule (the two
//!    rules three counts can show);
//! 4. one tool offered and a weather question: whether a native call comes back with arguments that parse, and, when the
//!    server declares parallel calls, whether two come back in one turn. Its prompt is one the server has not read, so
//!    its read is a second prompt rate, which stands where the first request's was a server's start-up.
//!
//! The question whether a server takes a thinking budget is a request of its own ([`ask_budget`]), asked by a start that
//! nothing else tells, and by the doctor when the server declares none: it is not counted among these four.
//!
//! A model that spends its tokens reasoning can reach a request's limit before it writes what the check reads: the tool
//! answer that happens to is [`Skipped::CutByLimit`], neither a pass nor a failure. A plain answer the limit cut before
//! any text goes back in the extension as it is, as a session would replay it; a rule that fits is read from it and the
//! row says so ([`ReuseSeen::cut`]), and counts that fit none are [`Skipped::CutNoRule`], not a failure. A plain answer
//! the model ended with nothing ([`Skipped::HeldNothing`]) is one a session keeps off its path and asks again, so no
//! extension is sent with it.
//!
//! Every result is a [`Check`]: it passed with evidence, it failed for a named reason, the server declares nothing and no
//! request settles it, or it was not tried because an earlier step failed. The whole run has a bound ([`BOUND`]); each
//! request has its own first-byte limit. The bound is counted from the mark the host passes, taken before it attached to the
//! server. Time comes from the host's seats (R18).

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
use crate::engine::Engine;
use crate::engine::openai::{Completion as Sampled, OpenAi, OpenAiError, Reused, convert};
use crate::facts::{EngineFacts, Fact, PrefillRate, ReuseModel, ThinkingBudget};
use crate::run::Timer;
use crate::units::{Millis, Tokens, UnixMillis};
use crate::wire::{BudgetField, ChatRequest, ReasoningBudget, ReasoningRule, WireError};

use cases::{Cases, ToolBudget};

#[cfg(test)]
mod tests;

/// The fewest prompt tokens a server must have read again for its prompt rate to count as one.
// PIN(2026-12-12): design value [u], not measured here: below this a server's first tokens are taken to be mostly
// start-up (scheduling, the first kernel launches), so a rate from them is not the rate it reads a long prompt at.
pub const RATE_FLOOR: Tokens = Tokens::new(100);

/// How long the whole run may take, from its first request.
// PIN(2026-12-12): design value [u], not measured here: four small questions are taken to need seconds on a server that is
// up, so a run past one minute is a server that is stuck, and the person should read that, not wait.
pub const BOUND: Millis = Millis::new(60_000);

/// How long one request may go without a byte before it is given up.
// PIN(2026-12-12): design value [u], not measured here: the prompts are a few hundred tokens, which a server that is up
// reads in well under this; the bound above caps the sum.
const FIRST_BYTE: Duration = Duration::from_secs(20);

/// How many times slower than a later read the first request's must be to be left out of the prompt rate.
// PIN(2026-12-12): design value [u]. Measured, on three starts of one llama-server, the first request's read against the
// tool question's read in the same run: 78 and 2613 tokens a second (33 times), 851 and 2509 (2.9), 854 and 2590 (3.0);
// the same server run again read its first request at 3018. Two servers on one model file read their first requests at
// 3497 and 3018 (1.2 times). Under 2.9 sets all three start-ups aside, and 2 leaves room for the noise between two reads
// of one warm server, which was not measured.
pub const STARTUP_FACTOR: u64 = 2;

/// How many requests a run sends at most.
pub const MOST_REQUESTS: u32 = 4;

/// How long the one request that asks whether a server takes `reasoning_budget` may take, from its start to the end of
/// its answer.
// PIN(2026-12-13): design value [u], not measured here: the request is one short message and one answer token, which a
// server that is up answers in well under a second. Ten seconds is a server that is loading or stuck, and a start does not
// wait longer than that for a default it can go without; the answer that did not come is asked again at the next start.
pub const BUDGET_ASK_LIMIT: Millis = Millis::new(10_000);

/// What a prompt's counts were: the whole prompt and the part the server did not read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptCounts {
    /// The whole prompt.
    pub prompt: Tokens,
    /// The part served from the server's cache.
    pub cached: Tokens,
}

/// One result of a run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Check<E> {
    /// It held, with what showed it.
    Passed(E),
    /// It was tried and did not hold, for a named reason.
    Failed(Failure),
    /// The server declares nothing of it, and what it sent settles nothing: not a failure.
    NotDeclared,
    /// It was not tried.
    NotChecked(Skipped),
}

/// Why a check was not made: it was not tried, or the answer it got could not be judged.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skipped {
    /// The plain request, the first, failed, so nothing was asked after it.
    PlainRequestFailed,
    /// The server reports no counts of the prompt, so a repeat and an extension would show nothing.
    CountsNotReported,
    /// The run's bound was spent.
    Bound,
    /// The answer the check reads ended at the length limit it was asked with, before it was done: a model that spends
    /// its tokens reasoning writes no call and no text inside a small limit, so what it would have said is not known.
    /// Neither a failure of the model nor a pass.
    CutByLimit {
        /// The answer tokens the request allowed.
        allowed: Tokens,
    },
    /// The plain question's repeat was answered with nothing, the model ending its turn by itself with no text and no call
    /// ([`crate::engine::Answer::held_nothing`]). A session keeps such an answer off its path and asks again, so it never sends one back,
    /// and an extension that carried it would be a request no session makes: the repeat's counts stand, the extension is
    /// not asked.
    HeldNothing,
    /// The plain answers the extension sent back were cut at the limit before any text (all reasoning, or nothing), and the
    /// counts fit no reuse rule: a rule might have shown with an answer that had text, so this is no failure of the server.
    CutNoRule {
        /// The answer tokens the plain questions allowed.
        allowed: Tokens,
        /// The exact repeat's counts.
        repeat: PromptCounts,
        /// The extension's counts.
        extended: PromptCounts,
    },
}

impl Skipped {
    /// The reason's name, as a JSON object writes it.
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

/// The reason as a person reads it after `not checked:`.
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

/// Why a check failed. Each names what was wrong; none is a default standing in for a result.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// The request itself failed: refused, cut, not the protocol, or no byte in time.
    Request(OpenAiError),
    /// The probe's own request could not be made.
    NotBuilt(String),
    /// The stream carried no `usage`, though the request asked for it.
    NoUsage,
    /// The `usage` lacked its prompt count or its completion count.
    UsageIncomplete,
    /// `timings` came without a prompt rate, or with one under 1 token a second.
    NoRate,
    /// The server read fewer prompt tokens than [`RATE_FLOOR`], so its rate is not one.
    TooFewTokens {
        /// How many it read.
        computed: Tokens,
    },
    /// The answer to the tool question was text and no call.
    NoCall,
    /// The answer to the tool question was text that names the tool: the call came back as words, not as a call.
    CallAsText,
    /// A call came back, but not of the tool offered or with arguments that parse.
    BadCall {
        /// The name it gave.
        name: String,
        /// The start of its arguments, as received.
        arguments: String,
    },
    /// The exact repeat reused nothing.
    NoReuse {
        /// The prompt it re-read.
        prompt: Tokens,
    },
    /// A count of cached tokens above the prompt's.
    CachedAbovePrompt,
    /// The counts show reuse, and none of the rules a three-request run can show fits them.
    NoRule {
        /// The exact repeat's counts.
        repeat: PromptCounts,
        /// The extension's counts.
        extended: PromptCounts,
    },
}

impl Failure {
    /// The request's own failure, when that is what this is: the server refused, was cut, or did not answer in time.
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

    /// The failure's name, as a line and a JSON object write it.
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

/// `<name>: <what>` and, where the next step is the person's, what it is (R3).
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

/// Where a count of cached tokens was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CountSource {
    /// `usage.prompt_tokens_details.cached_tokens`.
    Usage,
    /// `timings.cache_n` with `timings.prompt_n`.
    Timings,
}

/// What a `usage` object held.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UsageSeen {
    /// `usage.prompt_tokens` of the first request.
    pub prompt: Tokens,
    /// `usage.completion_tokens` of the first request.
    pub completion: Tokens,
}

/// A server that counts the prompt tokens it did not read again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CachedSeen {
    /// The counts of the request they were read from: the exact repeat when it reused, else the extension when that
    /// reused, else the repeat (or the first when no repeat was sent).
    pub counts: PromptCounts,
    /// Where they came from.
    pub from: CountSource,
}

/// The prompt rate a server reported for a prompt it read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpeedSeen {
    /// Tokens a second, as the server reported it, rounded down.
    pub rate: Tokens,
    /// The prompt tokens the server read for it: at least [`RATE_FLOOR`].
    pub computed: Tokens,
    /// The first request's rate, when it was left out for reading under a [`STARTUP_FACTOR`]th of a later request's: a
    /// server's first request after it starts reads slowly, and that is no rate to keep. `None` when it is the rate here.
    pub startup: Option<Tokens>,
}

/// The reuse rule the counts show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReuseSeen {
    /// The rule.
    pub model: ReuseModel,
    /// The first request's counts.
    pub first: PromptCounts,
    /// The exact repeat's counts.
    pub repeat: PromptCounts,
    /// The extension's counts.
    pub extended: PromptCounts,
    /// The answer tokens the plain questions allowed, when the answer the extension sent back was cut by that limit before
    /// any text: the rule was read from an answer that was reasoning alone. `None` for an answer that had text.
    pub cut: Option<Tokens>,
}

/// How a server answered a request for two calls in one turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Parallel {
    /// Two or more calls came in the one turn.
    Seen {
        /// How many.
        calls: u32,
    },
    /// Two were asked for and one came.
    OneCall,
    /// The server declares no parallel calls (or nothing of them), so one was asked for.
    NotAsked,
}

/// A native tool call, as it came back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToolsSeen {
    /// How many calls the answer held.
    pub calls: u32,
    /// What came of the ask for two.
    pub parallel: Parallel,
    /// The answer-token ceiling sent when a small declared window clamped the tool question below its default limit;
    /// `None` when the full ceiling fit or no window was declared.
    pub clamped: Option<Tokens>,
}

/// Everything one run found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Findings {
    /// How many requests were sent.
    pub requests: u32,
    /// Whether the stream carries `usage`.
    pub usage: Check<UsageSeen>,
    /// Whether the server counts what it served from its cache.
    pub cached: Check<CachedSeen>,
    /// How fast it read a prompt, by its own `timings`: the first request's, or the tool question's where the first was a
    /// start-up.
    pub speed: Check<SpeedSeen>,
    /// The reuse rule its counts show.
    pub reuse: Check<ReuseSeen>,
    /// Whether it returns a native tool call.
    pub tools: Check<ToolsSeen>,
}

impl Findings {
    /// Every check not tried, for `skip`.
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

    /// The facts this run measured, as a fact file keeps them: the reuse rule the counts showed and the prompt rate of a
    /// prompt of at least [`RATE_FLOOR`] tokens. A check that did not pass gives none, and the rest of an engine's facts
    /// are not this run's to say. `server_version` is what the server declared as its build, else `unknown`.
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

/// The facts a run measured: each only when its check passed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Measured {
    /// The reuse rule, source `Probed` with its three requests.
    pub reuse: Option<Fact<ReuseModel>>,
    /// The prompt rate, source `Probed` with its one request.
    pub prefill: Option<Fact<PrefillRate>>,
    /// How the server takes a thinking budget, as its `/props` declared it: not measured by a check, and set by the host that
    /// read the declaration (source `Declared`).
    pub budget: Option<Fact<ThinkingBudget>>,
}

impl Measured {
    /// Whether the run measured no fact to keep.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.reuse.is_none() && self.prefill.is_none() && self.budget.is_none()
    }

    /// `stored`, an engine's facts as its store keeps them, with each fact this run measured written over its own: a fact
    /// the run did not measure stays as it was.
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

/// Why a request that asked whether a server takes `reasoning_budget` settled nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoAnswer {
    /// No answer within [`BUDGET_ASK_LIMIT`].
    TimedOut,
    /// A refusal that says nothing of the field: the key, the route, the model, a rate limit, a server that is busy or has
    /// failed (every status but 400 and 422).
    Status(u16),
    /// The server could not be reached.
    Connect,
    /// The server answered, and its stream was cut, errored or was not the protocol.
    Stream,
}

impl fmt::Display for NoAnswer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut => write!(f, "no answer in {}", BUDGET_ASK_LIMIT.words()),
            Self::Status(status) => write!(f, "the server answered {status}"),
            Self::Connect => f.write_str("the server could not be reached"),
            Self::Stream => f.write_str("the answer was cut or was not the protocol"),
        }
    }
}

/// What asking a server for a thinking budget came to ([`ask_budget`]). The question is not whether the server shortens its
/// thinking, which a request cannot show, but whether it refuses the field: a field a server ignores costs nothing, and a
/// field it refuses would fail a start.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetAsked {
    /// The request that carried `reasoning_budget` was answered: the server did not refuse the field.
    Taken,
    /// The server refused the request with 400 or 422, the statuses that say the request itself is wrong.
    Refused {
        /// The status.
        status: u16,
    },
    /// Nothing was settled.
    NoAnswer(NoAnswer),
}

impl BudgetAsked {
    /// The outcome of a request that failed with `error`. Only 400 and 422 say the request is wrong, so only they are a
    /// refusal of the field: a 401, 403, 404, 408 or 429, a 5xx, a cut stream and a connection that failed say nothing of it,
    /// and a wrong key must not be kept as a server that refuses a budget.
    #[must_use]
    pub const fn of_failure(error: &OpenAiError) -> Self {
        match error {
            OpenAiError::Http {
                status: status @ (400 | 422),
                ..
            } => Self::Refused { status: *status },
            OpenAiError::Http { status, .. } => Self::NoAnswer(NoAnswer::Status(*status)),
            OpenAiError::Connect { .. } => Self::NoAnswer(NoAnswer::Connect),
            OpenAiError::FirstTokenTimeout { .. } => Self::NoAnswer(NoAnswer::TimedOut),
            OpenAiError::StreamError { .. }
            | OpenAiError::StreamCut { .. }
            | OpenAiError::Malformed { .. } => Self::NoAnswer(NoAnswer::Stream),
        }
    }

    /// The fact this outcome keeps for the engine, when it settles one: `server_version` is the build the server declared, or
    /// `unknown`. An answer that settled nothing keeps nothing, so that it is asked again.
    #[must_use]
    pub fn fact(self, server_version: &str) -> Option<Fact<ThinkingBudget>> {
        match self {
            Self::Taken => Some(Fact::probed(ThinkingBudget::PerRequest, 1, server_version)),
            Self::Refused { .. } => Some(Fact::probed(ThinkingBudget::Refused, 1, server_version)),
            Self::NoAnswer(_) => None,
        }
    }
}

/// Asks the server once whether it refuses the thinking-budget field (`field`, defaulting to `reasoning_budget`): the
/// smallest chat request there is (one short message, one answer token, no tools, streamed as every request of the
/// adapter is) carrying `budget`, sent as `engine`'s model, within [`BUDGET_ASK_LIMIT`]. Nothing is journaled and no
/// session sees it. It never fails: what does not settle the question is [`BudgetAsked::NoAnswer`]. A 2xx answer
/// ([`BudgetAsked::Taken`]) shows only that the server did not refuse the field; it does not confirm the server read it.
///
/// # Cancel safety
///
/// Cancel safe: dropped at an await, the request in flight is cancelled and nothing is kept.
pub async fn ask_budget(
    engine: &OpenAi,
    timer: &dyn Timer,
    budget: ReasoningBudget,
    field: Option<&BudgetField>,
) -> BudgetAsked {
    let request = cases::budget_question(engine.id().served_model.clone(), budget, field);
    let engine = engine.with_first_byte(Duration::from_millis(BUDGET_ASK_LIMIT.get()));
    // Biased: a request that is ready wins over a timer that is too (a fixed timer in a test fires at once). The first-byte
    // limit bounds a server that sends nothing; the timer bounds one that sends its head and then trickles.
    tokio::select! {
        biased;
        done = engine.sample(&request) => match done {
            Ok(_) => BudgetAsked::Taken,
            Err(error) => BudgetAsked::of_failure(&error),
        },
        () = timer.sleep(BUDGET_ASK_LIMIT) => BudgetAsked::NoAnswer(NoAnswer::TimedOut),
    }
}

/// Where a run reads the time and waits.
#[derive(Clone, Copy)]
pub struct Seats<'a> {
    /// The clock the bound is read on, and the mark of the first request.
    pub clock: &'a dyn Clock,
    /// The timer the bound races.
    pub timer: &'a dyn Timer,
}

impl fmt::Debug for Seats<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Seats").finish_non_exhaustive()
    }
}

/// What one request came to.
pub(super) enum Asked {
    Answer(Box<Sampled>),
    Failed(Failure),
    /// The run's bound was spent before or during it.
    Bound,
}

/// The requests of one run: their count and the bound they share.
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

    /// Sends `request` within what is left of the bound: the answer, its failure, or the bound.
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
        // Biased: a request that is ready wins over a timer that is too (a fixed timer in a test fires at once).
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

/// Asks the server its questions. Stage 0 is what `engine` declared when it attached; this is stage 1. The run's [`BOUND`]
/// is counted from `started`, the mark the host took before it began to attach, so a server that held the connect for a
/// while leaves the questions the rest of the minute, not a new one. `reasoning` is the rule a session of this engine sends
/// an answer's reasoning back under, which the extension follows.
///
/// # Cancel safety
///
/// Cancel safe: dropped at an await, the request in flight is cancelled and nothing is kept.
pub async fn run(
    engine: &OpenAi,
    seats: &Seats<'_>,
    started: UnixMillis,
    reasoning: ReasoningRule,
) -> Findings {
    let cases = Cases::new(engine.id().served_model.clone(), started.get(), reasoning);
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

/// The first three requests: what the plain question, its repeat and its extension show. `Some` when nothing after them
/// may be asked, with why.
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
        // The repeat is where reuse shows on a live-append server, so its counts stand unless only the extension reuses.
        found.cached = judge::cached(&repeat);
    }
    // A session keeps an answer that held nothing off its path (the model ended its turn, no text, no call) and asks
    // again, so it never sends one back: there is no extension of the kind a session makes to ask for.
    let replay = convert::answer(repeat.answer.clone());
    if replay.held_nothing() {
        if first_counts.is_some() || repeat_counts.is_some() {
            found.reuse = Check::NotChecked(Skipped::HeldNothing);
        }
        return None;
    }
    // The server's slot holds the repeat's answer, so that is the one a session would send back, and it goes back as it is:
    // a session replays an answer the limit cut, text or none, as it replays any other. The row says when it was one.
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
        // On a server that only reuses an extension of its held sequence (or only reports cache counts on a hit), the
        // extension is where reuse shows.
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

/// The tool question, and what its answer shows.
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
            // The tool question's prompt is one the server has not read, and the first request's is the one a server that
            // has just started reads slowly: the later read is the rate where the first was start-up.
            found.speed = judge::speed_after(&found.speed, &done.report);
            judge::tools(&done.answer, two, budget)
        }
        Asked::Failed(failure) => Check::Failed(failure),
        Asked::Bound => Check::NotChecked(Skipped::Bound),
    };
}

/// The prompt counts a request reported, from usage or from timings, in the core's unit.
pub(super) fn counts_of(done: &Sampled) -> Option<PromptCounts> {
    match done.reused {
        Reused::Reported { prompt, cached } => Some(PromptCounts {
            prompt: Tokens::new(prompt.get()),
            cached: Tokens::new(cached.get()),
        }),
        Reused::NotReported => None,
    }
}
