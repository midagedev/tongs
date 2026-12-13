//! The reasoning effort a session's requests ask for: the `--effort` flag, else the config file's `effort`, held to what
//! the engine is declared to take.
//!
//! How a server takes an ask to think less or more is a fact about the server that no request reveals, and a field it does
//! not know may be refused or taken and ignored. The person who set the engine up knows, so the engine's entry says it
//! (`effort_field`, a named choice and never a guess from the address), and a server may say it of itself at `/props`
//! (below); tongs sends nothing else:
//!
//! | `effort_field` | takes | sent as |
//! |---|---|---|
//! | `reasoning_effort` | the levels in the entry's `effort_levels` | the request field `reasoning_effort` |
//! | `thinking` | `off` | the request field `thinking`, `{"type":"disabled"}` |
//! | `template_kwargs` | `off` | the session's render settings, `{"enable_thinking":false}`, in its first header |
//! | `reasoning_budget` | every level, and `off` | a level is the request field `reasoning_budget`, a count of tokens from [`BUDGETS`] or the entry's `effort_budgets`; `off` is the render settings of `template_kwargs` |
//!
//! A value the entry does not declare, and any value for an entry that declares nothing, is a refusal by name before the
//! first request. Of the four only `template_kwargs`, and `off` of `reasoning_budget`, are in the header, so a session
//! that did not start with it is not given it later: a reopen or a move that asks for it says so by name. The converse is
//! refused too: a session started with thinking off in its header is not given a budget later, since the server ignores a
//! budget on a prompt that has no thought to cap.
//!
//! `off` of `reasoning_budget` is the template's own switch and not a budget of 0: the switch is what was measured to take
//! the thought away, and a server may read 0 as the same, as a cut at the first token, or refuse it.
//!
//! # The default
//!
//! An engine declared to take `reasoning_budget`, with no effort set by the flag, the engine's entry or the file, and
//! none carried by the session, is asked for [`DEFAULT_LEVEL`]. Every other `effort_field` keeps sending nothing until an
//! effort is set. The default is a state of its own ([`Settled::defaulted`]), never an asked effort: a session that
//! carries a level of its own is not moved to the default by a reopen, and a flag, the entry or the file wins over it.
//!
//! # Where the field comes from
//!
//! An engine's entry is the first place that declares how it takes an effort, and the only one that can name any of the four.
//! An entry that declares no `effort_field` (every start by `--endpoint` alone) is read as `reasoning_budget` when a fact
//! says its server takes a thinking budget in each request ([`ThinkingBudget`]). A fact has four sources, in the order a
//! start reads them, the first three costing nothing: what `tongs doctor --save` kept of a declaration or of an ask
//! ([`Source::Saved`], [`Source::AskedBefore`]), what the server's `/props` declares now (`reasoning_budget: "request"`,
//! [`Source::Declared`]), and, where those say nothing, one request that carries the field ([`Source::Asked`]). The entry wins:
//! one that declares a field keeps it, whatever a fact says, and never asks. A fact is kept per engine id, which is known
//! once the engine is connected, so an ask of an entry that declares no field is not refused until the connect has read the
//! facts ([`Ask::waits_for_facts`], [`Ask::settle`]).
//!
//! The one request ([`tongs_core::probe::ask_budget`], made by `learn`) asks whether the server refuses the field, which
//! is the only thing a request can show: a field a server ignores costs nothing, and one it refuses would fail a start, so
//! the field goes out only on a fact. A 2xx keeps [`ThinkingBudget::PerRequest`], a 400 or a 422 keeps
//! [`ThinkingBudget::Refused`] (neither is asked again), and an answer that settles nothing keeps nothing, sends none, and is
//! said ([`Silence`], the row [`Settled::unlearned_line`]). A server that takes the field and ignores it is sent the field to
//! no effect. A start that asks for `--effort off` asks nothing: it has no budget to send. `$TONGS_ASK_BUDGET=off` stops the
//! request. [`Learned::of`] and [`Learned::asked`] are the places that decide.

mod learn;

use std::fmt;

use tongs_core::engine::openai::Declaration;
use tongs_core::entry::FactSource;
use tongs_core::facts::{Fact, ThinkingBudget};
use tongs_core::probe::{BudgetAsked, NoAnswer};
use tongs_core::run::{Session, SessionError};
use tongs_core::wire::{
    BudgetField, Reasoning, ReasoningBudget, ReasoningEffort, RenderSettings, Thinking,
};

pub(crate) use learn::{handle, learn};

use crate::args::ArgError;
use crate::config::{self, Origin, Resolved};
use crate::failure::Failure;

/// The render settings `template_kwargs` writes for `off`.
const TEMPLATE_OFF: &str = r#"{"enable_thinking":false}"#;

/// Plain statement when a server's answer does not confirm that a thinking-budget field was read.
pub(crate) const BUDGET_UNCONFIRMED: &str = "the server's answer gives no sign it was read";

/// What tongs did when asking for a thinking budget of `tokens` via `field`: the one phrasing shared by the chat,
/// `tongs run` and `tongs doctor`.
pub(crate) fn asked_for_budget(tokens: u32, field: &str) -> String {
    format!("asked for a budget of {tokens} via {field}")
}

/// What tongs did when asking for `budget` (a token count or `-1` unbounded) via `field`.
pub(crate) fn asked_budget_words(budget: ReasoningBudget, field: &str) -> String {
    match budget {
        ReasoningBudget::Tokens(tokens) => asked_for_budget(tokens, field),
        ReasoningBudget::Unbounded => format!("asked for an unbounded budget (-1) via {field}"),
    }
}

/// What each level of effort asks for, in tokens of thinking, from an engine whose `effort_field` is `reasoning_budget`: the
/// one table the docs and the help are tested against ([`Budgets::words`]). The engine's `effort_budgets` may replace a
/// level's.
// PIN(2026-12-12): a first measurement, one saved agent request (a 5,090-token prompt that asks for a large file) replayed
// 8 times a setting against a 35B mixture-of-experts model on bloomery-serve, the server's own sampler (temperature 0.8):
// with the thought unbounded the median answer took 24,911 completion ids, a median 53,905 characters of it thought, and
// the first answer was anomalous (an empty stop, a short or cut write, or a script that does not parse) in 6 of 8
// replays; with `reasoning_budget` 4096 in 1 of 8, with 1024 in 2 of 8, and with the template's own switch
// (`enable_thinking: false`) in 0 of 8; the median request took 203 s, 157 s, 122 s and 89 s. Only whether the file parsed
// and closed was checked, not its quality, and the model, the request and the temperature were one each. low and medium
// are the two budgets measured; high 16384 and xhigh 32768 are steps above them (four times, then twice) and were not measured; max is
// `-1`, no cap, the request as it was before a budget was asked for.
pub(crate) const BUDGETS: [(ReasoningEffort, ReasoningBudget); 5] = [
    (ReasoningEffort::Low, ReasoningBudget::Tokens(1024)),
    (ReasoningEffort::Medium, ReasoningBudget::Tokens(4096)),
    (ReasoningEffort::High, ReasoningBudget::Tokens(16_384)),
    (ReasoningEffort::Xhigh, ReasoningBudget::Tokens(32_768)),
    (ReasoningEffort::Max, ReasoningBudget::Unbounded),
];

/// The level an engine declared to take `reasoning_budget` is asked for when no effort is set anywhere.
// PIN(2026-12-12): `medium`, 4096 tokens: of the two budgets the first measurement above tried, the one that kept the most
// thought (anomalous first answers 1 of 8 against 2 of 8 for `low`, a gap n = 8 cannot rank); `off` was 0 of 8.
pub(crate) const DEFAULT_LEVEL: ReasoningEffort = ReasoningEffort::Medium;

/// The budget of each level an engine's requests carry: [`BUDGETS`] with the engine's own `effort_budgets` over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Budgets {
    low: ReasoningBudget,
    medium: ReasoningBudget,
    high: ReasoningBudget,
    xhigh: ReasoningBudget,
    max: ReasoningBudget,
}

impl Default for Budgets {
    fn default() -> Self {
        Self::standard()
    }
}

/// A merged table whose levels do not each take more than the one below.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NotIncreasing {
    /// The lower of the two levels, and its budget.
    pub(crate) lower: (ReasoningEffort, ReasoningBudget),
    /// The level above it, whose budget is not above the lower's.
    pub(crate) higher: (ReasoningEffort, ReasoningBudget),
}

impl fmt::Display for NotIncreasing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (lower, higher) = (self.lower, self.higher);
        write!(
            f,
            "gives `{}` {} and `{}` {}: each level must take more tokens than the one below it, with -1 (unbounded) above every count and only for the last, and a level left out keeps its default ({})",
            higher.0.word(),
            higher.1.wire(),
            lower.0.word(),
            lower.1.wire(),
            Budgets::standard().words(),
        )
    }
}

/// Whether `lower` takes fewer tokens than `higher`, `-1` taking more than any count.
const fn below(lower: ReasoningBudget, higher: ReasoningBudget) -> bool {
    match (lower, higher) {
        (ReasoningBudget::Tokens(low), ReasoningBudget::Tokens(high)) => low < high,
        (ReasoningBudget::Tokens(_), ReasoningBudget::Unbounded) => true,
        (ReasoningBudget::Unbounded, _) => false,
    }
}

impl Budgets {
    /// [`BUDGETS`], as the table.
    pub(crate) fn standard() -> Self {
        let mut table = Self {
            low: ReasoningBudget::Unbounded,
            medium: ReasoningBudget::Unbounded,
            high: ReasoningBudget::Unbounded,
            xhigh: ReasoningBudget::Unbounded,
            max: ReasoningBudget::Unbounded,
        };
        for (level, budget) in BUDGETS {
            table.set(level, budget);
        }
        table
    }

    /// [`BUDGETS`] with `given` over it.
    ///
    /// # Errors
    ///
    /// [`NotIncreasing`] for the first two neighbouring levels of the merged table where the upper does not take more than
    /// the lower: the check is of the whole table, so `low` alone given above the default `medium` is refused.
    pub(crate) fn with(
        given: &[(ReasoningEffort, ReasoningBudget)],
    ) -> Result<Self, NotIncreasing> {
        let mut table = Self::standard();
        for (level, budget) in given {
            table.set(*level, *budget);
        }
        for pair in table.each().windows(2) {
            if let [lower, higher] = pair
                && !below(lower.1, higher.1)
            {
                return Err(NotIncreasing {
                    lower: *lower,
                    higher: *higher,
                });
            }
        }
        Ok(table)
    }

    /// The budget `level` asks for.
    pub(crate) const fn of(self, level: ReasoningEffort) -> ReasoningBudget {
        match level {
            ReasoningEffort::Low => self.low,
            ReasoningEffort::Medium => self.medium,
            ReasoningEffort::High => self.high,
            ReasoningEffort::Xhigh => self.xhigh,
            ReasoningEffort::Max => self.max,
        }
    }

    fn set(&mut self, level: ReasoningEffort, budget: ReasoningBudget) {
        match level {
            ReasoningEffort::Low => self.low = budget,
            ReasoningEffort::Medium => self.medium = budget,
            ReasoningEffort::High => self.high = budget,
            ReasoningEffort::Xhigh => self.xhigh = budget,
            ReasoningEffort::Max => self.max = budget,
        }
    }

    /// Every level and its budget, lowest first.
    fn each(self) -> [(ReasoningEffort, ReasoningBudget); 5] {
        ReasoningEffort::ALL.map(|level| (level, self.of(level)))
    }

    /// The table in the words the docs and the help give it: `low 1024, medium 4096, …, max -1`.
    pub(crate) fn words(self) -> String {
        self.each()
            .iter()
            .map(|(level, budget)| format!("{} {}", level.word(), budget.wire()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// What a person asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effort {
    /// No thinking, as the engine takes the ask.
    Off,
    /// A level of effort.
    Level(ReasoningEffort),
}

impl Effort {
    /// The effort a word names: `off`, `low`, `medium`, `high`, `xhigh` or `max`.
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        if word == "off" {
            return Some(Self::Off);
        }
        ReasoningEffort::from_word(word).map(Self::Level)
    }

    /// The word the effort is spelled with, in a flag and in the file.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Level(level) => level.word(),
        }
    }

    /// Whether an engine declared to take its efforts as `field`, with `levels`, takes this one.
    pub(crate) fn declared(self, field: Option<EffortField>, levels: &[ReasoningEffort]) -> bool {
        match (self, field) {
            (
                Self::Off,
                Some(
                    EffortField::Thinking
                    | EffortField::TemplateKwargs
                    | EffortField::ReasoningBudget,
                ),
            )
            | (Self::Level(_), Some(EffortField::ReasoningBudget)) => true,
            (Self::Level(level), Some(EffortField::ReasoningEffort)) => levels.contains(&level),
            (Self::Off, Some(EffortField::ReasoningEffort))
            | (Self::Level(_), Some(EffortField::Thinking | EffortField::TemplateKwargs))
            | (_, None) => false,
        }
    }
}

/// How an engine is declared to take an effort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffortField {
    /// The request field `reasoning_effort`, for the levels the entry lists.
    ReasoningEffort,
    /// The request field `thinking`, for `off`.
    Thinking,
    /// The session's render settings, for `off`.
    TemplateKwargs,
    /// The request field `reasoning_budget` for every level, and the session's render settings for `off`.
    ReasoningBudget,
}

impl EffortField {
    /// The field a word names.
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        [
            Self::ReasoningEffort,
            Self::Thinking,
            Self::TemplateKwargs,
            Self::ReasoningBudget,
        ]
        .into_iter()
        .find(|field| field.word() == word)
    }

    /// The word the field is spelled with in the file.
    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::ReasoningEffort => "reasoning_effort",
            Self::Thinking => "thinking",
            Self::TemplateKwargs => "template_kwargs",
            Self::ReasoningBudget => "reasoning_budget",
        }
    }

    /// The field an engine whose kept facts say how it takes a thinking budget (`kept`) takes its efforts as: `None` for a
    /// server that refused the field when it was asked.
    pub(crate) const fn kept(kept: ThinkingBudget) -> Option<Self> {
        match kept {
            ThinkingBudget::PerRequest => Some(Self::ReasoningBudget),
            ThinkingBudget::Refused => None,
        }
    }
}

/// Whose word it is that an engine takes a thinking budget, when its entry declares no `effort_field`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    /// The server's `/props` said so at this start's connect.
    Declared,
    /// `tongs doctor --save` kept such a declaration for the engine.
    Saved,
    /// This start asked the server once, and it did not refuse the field.
    Asked,
    /// An earlier start, or `tongs doctor --save`, asked the server once, and it did not refuse the field: kept for the engine.
    AskedBefore,
}

/// Whether a refusal of the field is this start's own finding or a kept one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turned {
    /// A kept fact says the server refused the field when it was asked: said at the start that learned it, and quiet after.
    Before,
    /// This start asked, and the server refused with this status (400 or 422).
    Now(u16),
}

/// Why a start could not tell that a server takes a thinking budget, and sends none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Silence {
    /// `/props` names `reasoning_budget` in a word tongs does not read: the server has said how it takes one, and not in a
    /// way a request can be made for, so it is not asked.
    OtherWord,
    /// Nothing declares it and no fact is kept, and no request was made: the ask is off (`$TONGS_ASK_BUDGET`), or no engine
    /// is connected yet.
    NotAsked,
    /// The request that asks settled nothing: the answer is not one that says the field is refused or taken.
    NoAnswer(NoAnswer),
}

/// What the server's `/props` said of a thinking budget at the connect: the one fact a start reads from the server itself,
/// copied out of the adapter before the engine is handed to the harness.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Declaring {
    /// `reasoning_budget` is `request`: each request takes an integer budget, `-1` for no cap.
    Request,
    /// `reasoning_budget` is a word tongs does not read.
    OtherWord,
    /// No document, or a document with no `reasoning_budget`: the server says nothing of it.
    #[default]
    Nothing,
}

impl Declaring {
    /// What `declared`, the adapter's reading of `/props`, said.
    pub(crate) fn of(declared: Option<&Declaration>) -> Self {
        match declared {
            Some(declared) if declared.budget_per_request() => Self::Request,
            Some(Declaration {
                reasoning_budget: Some(_),
                ..
            }) => Self::OtherWord,
            Some(_) | None => Self::Nothing,
        }
    }
}

/// What a start learned of how the engine takes a thinking budget, apart from its entry: made by [`Learned::of`] and
/// [`Learned::asked`] and by nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Learned {
    /// A fact says the server takes a budget in each request (or did not refuse the field).
    Takes(Source),
    /// The server refused the field when it was asked: none is sent.
    Refused(Turned),
    /// Nothing says so.
    Unknown(Silence),
}

impl Learned {
    /// What a start knows of an engine from the fact kept for it (`saved`) and what its server declares now (`declaring`),
    /// before any request. A kept fact that says the server takes a budget stands first, which a person asked for or an
    /// earlier ask settled; then the server's own word now, which stands over a kept refusal (the server may have changed since
    /// it was asked); then a kept refusal. `Unknown(NotAsked)` is what a start may settle by asking ([`Learned::asked`]).
    pub(crate) fn of(saved: Option<&Fact<ThinkingBudget>>, declaring: Declaring) -> Self {
        let kept = saved.map(|fact| (fact.value, &fact.source));
        match (kept, declaring) {
            (Some((ThinkingBudget::PerRequest, FactSource::Probed { .. })), _) => {
                Self::Takes(Source::AskedBefore)
            }
            (Some((ThinkingBudget::PerRequest, _)), _) => Self::Takes(Source::Saved),
            (_, Declaring::Request) => Self::Takes(Source::Declared),
            (Some((ThinkingBudget::Refused, _)), _) => Self::Refused(Turned::Before),
            (None, Declaring::OtherWord) => Self::Unknown(Silence::OtherWord),
            (None, Declaring::Nothing) => Self::Unknown(Silence::NotAsked),
        }
    }

    /// What the one request that asked the server came to.
    pub(crate) const fn asked(asked: BudgetAsked) -> Self {
        match asked {
            BudgetAsked::Taken => Self::Takes(Source::Asked),
            BudgetAsked::Refused { status } => Self::Refused(Turned::Now(status)),
            BudgetAsked::NoAnswer(why) => Self::Unknown(Silence::NoAnswer(why)),
        }
    }

    /// Whether asking the server could settle it: nothing declares it, no fact is kept, and no request was made yet.
    pub(crate) const fn may_be_asked(self) -> bool {
        matches!(self, Self::Unknown(Silence::NotAsked))
    }

    /// What is known before the engine is connected: nothing.
    const fn before_the_connect() -> Self {
        Self::Unknown(Silence::NotAsked)
    }

    /// The reason an ask of an engine whose entry declares no field is refused, when it is.
    const fn gap(self) -> Gap {
        match self {
            Self::Unknown(Silence::OtherWord) => Gap::OtherWord,
            Self::Unknown(Silence::NoAnswer(_)) => Gap::NoAnswer,
            Self::Refused(_) => Gap::Refused,
            // A fact that says the server takes a budget gives the engine a field, so it never refuses for want of one.
            Self::Unknown(Silence::NotAsked) | Self::Takes(_) => Gap::NotAsked,
        }
    }
}

/// Where an engine's `effort_field` came from at this start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FieldFrom {
    /// The engine's entry declares one.
    #[default]
    Entry,
    /// The entry declares none, and this is what the start learned of the server.
    Learned(Learned),
}

/// Why an entry that declares no `effort_field` leaves an asked effort with nothing to be sent as.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gap {
    /// Nothing says the server takes a thinking budget, and no request was made to find out.
    NotAsked,
    /// `/props` names `reasoning_budget` in a word tongs does not read.
    OtherWord,
    /// The request that asks whether the server takes a budget got no answer that settles it.
    NoAnswer,
    /// The server refused the field when it was asked.
    Refused,
}

/// What an engine is declared to take, kept with the effort settled so that a session's carried ask can be held to it too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Declared {
    field: Option<EffortField>,
    /// Bit `n` is [`ReasoningEffort::ALL`]`[n]`.
    levels: u8,
}

impl Declared {
    fn of(field: Option<EffortField>, listed: &[ReasoningEffort]) -> Self {
        let levels = ReasoningEffort::ALL
            .iter()
            .enumerate()
            .filter(|(_, level)| listed.contains(level))
            .fold(0, |bits, (at, _)| bits | (1 << at));
        Self { field, levels }
    }

    /// Whether requests under `reasoning` are ones the engine is declared to take (none asked is always).
    fn takes(self, reasoning: &Reasoning) -> bool {
        let level_ok = reasoning.effort.is_none_or(|level| {
            self.field == Some(EffortField::ReasoningEffort)
                && ReasoningEffort::ALL
                    .iter()
                    .position(|each| *each == level)
                    .is_some_and(|at| self.levels & (1 << at) != 0)
        });
        let thinking_ok = reasoning.thinking.is_none() || self.field == Some(EffortField::Thinking);
        let budget_ok =
            reasoning.budget.is_none() || self.field == Some(EffortField::ReasoningBudget);
        level_ok && thinking_ok && budget_ok
    }
}

/// What a start or a move settled: the fields of every request, whether the first header carries the switch, and what the
/// engine is declared to take.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settled {
    /// The reasoning fields the requests carry; none when nothing was asked or the ask is in the header.
    pub(crate) reasoning: Reasoning,
    /// Whether a session made now writes `{"enable_thinking":false}` as its render settings.
    pub(crate) template_off: bool,
    /// Whether the start or the file asked for any effort.
    pub(crate) asked: bool,
    /// The engine's default when `reasoning` is it and not an asked effort: nothing was asked and the engine is declared to
    /// take a thinking budget ([`DEFAULT_LEVEL`]); `None` otherwise.
    pub(crate) defaulted: Option<Defaulted>,
    /// Where the engine's `effort_field` came from: its entry, the server's `/props`, a kept fact, or nowhere.
    pub(crate) from: FieldFrom,
    /// The JSON field name that carries a thinking budget when not the default (`reasoning_budget`).
    budget_field: Option<BudgetField>,
    declared: Declared,
}

/// The budget the engine's default asked for, and whether the highest level lifts it: all the line that says the default
/// needs of the table.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Defaulted {
    budget: ReasoningBudget,
    top_is_no_cap: bool,
}

impl Settled {
    /// The render settings a new session is made with, when the ask is in the header.
    ///
    /// # Errors
    ///
    /// [`Failure::SessionEffort`] when the constant settings are refused, which is a defect.
    pub(crate) fn settings(&self) -> Result<Option<RenderSettings>, Failure> {
        if !self.template_off {
            return Ok(None);
        }
        RenderSettings::from_json(TEMPLATE_OFF)
            .map(Some)
            .map_err(|error| Failure::SessionEffort {
                name: "internal",
                why: format!("the render settings for effort off were refused: {error} — this is a defect in tongs; report it"),
            })
    }

    /// The JSON field name that carries a thinking budget on the wire (`reasoning_budget` by default).
    pub(crate) fn budget_field_name(&self) -> &str {
        self.budget_field
            .as_ref()
            .map_or(BudgetField::DEFAULT, BudgetField::as_str)
    }
}

impl Settled {
    /// A settled ask of nothing, for an engine declared as `field` with `levels`.
    pub(crate) fn declaring(field: Option<EffortField>, levels: &[ReasoningEffort]) -> Self {
        Self {
            declared: Declared::of(field, levels),
            ..Self::default()
        }
    }

    /// This settled ask of nothing, with the engine's default where it has one: an engine declared to take
    /// a thinking budget is asked for [`DEFAULT_LEVEL`] by `budgets`, and any other asks for nothing.
    fn by_default(self, budgets: Budgets, budget_field: Option<BudgetField>) -> Self {
        if self.declared.field != Some(EffortField::ReasoningBudget) {
            return Self {
                budget_field,
                ..self
            };
        }
        let budget = budgets.of(DEFAULT_LEVEL);
        Self {
            reasoning: Reasoning {
                budget: Some(budget),
                ..Reasoning::default()
            }
            .with_budget_field(budget_field.clone()),
            defaulted: Some(Defaulted {
                budget,
                top_is_no_cap: budgets.of(ReasoningEffort::Max) == ReasoningBudget::Unbounded,
            }),
            budget_field,
            ..self
        }
    }

    /// What the settled ask is, in words a row says.
    pub(crate) fn says(&self) -> String {
        if self.template_off {
            return if self.declared.field == Some(EffortField::ReasoningBudget) {
                "off as `enable_thinking: false` in a session's first header, so a move does not apply it".to_owned()
            } else {
                "off through `template_kwargs`, which a session's first header holds, so a move does not apply it".to_owned()
            };
        }
        words(&self.reasoning)
    }

    /// The line that says the engine's default is what the requests ask for, with what lifts it: `None` where the ask was
    /// the person's and where the budget of the default is no cap. States only what tongs asked for (including the field
    /// name) and never claims the budget took effect when the server's answer gives no sign it was read.
    pub(crate) fn default_line(&self) -> Option<String> {
        // An ask the person made, or a budget with no cap, is not a default; but the request that probed the server
        // was made all the same, and is said once.
        let Some(defaulted) = self.defaulted else {
            return self.asked_line();
        };
        let ReasoningBudget::Tokens(tokens) = defaulted.budget else {
            return self.asked_line();
        };
        let lifts = if defaulted.top_is_no_cap {
            "lifts it"
        } else {
            "raises it"
        };
        let level = DEFAULT_LEVEL.word();
        let top = ReasoningEffort::Max.word();
        let field = self.budget_field_name();
        let asked = asked_for_budget(tokens, field);
        Some(match self.from {
            FieldFrom::Learned(Learned::Takes(Source::Saved)) => format!(
                "{asked} (effort {level}; this engine's saved facts say /props declared it; {BUDGET_UNCONFIRMED}); --effort {top} {lifts}"
            ),
            FieldFrom::Learned(Learned::Takes(Source::Declared)) => format!(
                "{asked} (effort {level}; this server's /props declares it; {BUDGET_UNCONFIRMED}); --effort {top} {lifts}"
            ),
            FieldFrom::Learned(Learned::Takes(Source::Asked)) => format!(
                "thinking_budget_asked: {asked} (effort {level}); one probe got 2xx, which gives no sign it was read (kept for this engine; set budget_field if it reads another name); --effort {top} {lifts}"
            ),
            FieldFrom::Learned(Learned::Takes(Source::AskedBefore)) => format!(
                "{asked} (effort {level}); saved facts say a probe got 2xx, which gives no sign it was read (set budget_field if it reads another name); --effort {top} {lifts}"
            ),
            FieldFrom::Entry | FieldFrom::Learned(Learned::Refused(_) | Learned::Unknown(_)) => {
                format!("{asked} (effort {level}; {BUDGET_UNCONFIRMED}); --effort {top} {lifts}")
            }
        })
    }

    /// The row of a probe request that got 2xx, said whatever the requests carry: it was made all the same, and a person
    /// who sees one more request in their server's log is told once what it was and that a 2xx does not confirm it was read.
    pub(crate) fn asked_line(&self) -> Option<String> {
        matches!(self.from, FieldFrom::Learned(Learned::Takes(Source::Asked))).then(|| {
            let field = self.budget_field_name();
            let asked = self.reasoning.budget.map_or_else(
                || format!("asked for a budget via {field}"),
                |budget| asked_budget_words(budget, field),
            );
            format!(
                "thinking_budget_asked: {asked}; one probe got 2xx, which gives no sign it was read (kept for this engine; set budget_field if it reads another name)"
            )
        })
    }

    /// The row a start owes about a thinking budget it sends none of, once: that the server refused the field when this start
    /// asked, or that the ask settled nothing, or that the server declares one in a word tongs does not read. `None` where
    /// the entry declares a field, where a fact says the server takes a budget (its row is [`Settled::default_line`]), where
    /// a kept refusal stands (said when it was learned), and where no request was made.
    pub(crate) fn unlearned_line(&self) -> Option<String> {
        let FieldFrom::Learned(learned) = self.from else {
            return None;
        };
        let field = self.budget_field_name();
        let tail = "`effort_field` or `budget_field` in the engine's entry in the config file says how it takes one";
        match learned {
            Learned::Refused(Turned::Now(status)) => Some(format!(
                "thinking_budget_refused: one probe asked for a budget via {field} and the server refused it with {status}, which is kept for this engine so that it is not asked again; no thinking budget is sent, and {tail}; `tongs doctor --save` asks again"
            )),
            Learned::Unknown(Silence::NoAnswer(why)) => Some(format!(
                "thinking_budget_unknown: no thinking budget is sent — one probe asked for a budget via {field} and settled nothing ({why}), so it is asked again at the next start; {tail}"
            )),
            Learned::Unknown(Silence::OtherWord) => Some(format!(
                "thinking_budget_unknown: no thinking budget is sent — the server's /props names `reasoning_budget` in a word tongs does not read; {tail}"
            )),
            Learned::Takes(_)
            | Learned::Refused(Turned::Before)
            | Learned::Unknown(Silence::NotAsked) => None,
        }
    }

    /// The one row a start owes about the thinking budget: the engine's default (or the ask that found it), or why none is sent.
    pub(crate) fn budget_row(&self) -> Option<String> {
        self.default_line().or_else(|| self.unlearned_line())
    }
}

/// Why an ask is refused: the text the file's key and the flag are refused with.
#[derive(Clone, Copy)]
enum Refusal {
    NoField(Gap),
    NoLevels,
    NotListed,
    OffOfALevelField,
    LevelOfASwitch,
}

impl Refusal {
    /// Why the file's key is refused.
    const fn why(self) -> &'static str {
        match self {
            Self::NoField(Gap::NotAsked) => {
                "asks for an effort of an engine that declares no `effort_field`, and nothing says the server takes a thinking budget (it was not asked: `--effort off` has no budget to ask about, `$TONGS_ASK_BUDGET` is off, or no engine is connected): set `effort_field` in the engine's entry (reasoning_effort, thinking, template_kwargs or reasoning_budget), or run `tongs doctor` to see what the server declares"
            }
            Self::NoField(Gap::OtherWord) => {
                "asks for an effort of an engine that declares no `effort_field`, and the server's /props names `reasoning_budget` in a word tongs does not read: set `effort_field` in the engine's entry (reasoning_effort, thinking, template_kwargs or reasoning_budget), or run `tongs doctor` to see what the server declares"
            }
            Self::NoField(Gap::NoAnswer) => {
                "asks for an effort of an engine that declares no `effort_field`, and the one request that asks whether the server takes a thinking budget settled nothing (no answer, or an answer that says nothing of the field): ask again by starting again, or set `effort_field` in the engine's entry (reasoning_effort, thinking, template_kwargs or reasoning_budget)"
            }
            Self::NoField(Gap::Refused) => {
                "asks for an effort of an engine that declares no `effort_field`, and the server refused a request that carried a thinking budget, which is kept for this engine: set `effort_field` in the engine's entry if the server does take one, or run `tongs doctor --save` to ask again"
            }
            Self::NoLevels => {
                "asks for a level of an engine that lists no `effort_levels`, so the server is not known to take one"
            }
            Self::NotListed => "is not one of the engine's `effort_levels`",
            Self::OffOfALevelField => {
                "asks for off of an engine whose `effort_field` is reasoning_effort, which has no word for it: declare thinking or template_kwargs where the server takes one"
            }
            Self::LevelOfASwitch => {
                "asks for a level of an engine whose `effort_field` is a switch that takes off only"
            }
        }
    }

    /// What the flag is refused with.
    const fn expected(self) -> &'static str {
        match self {
            Self::NoField(Gap::NotAsked) => {
                "a value the engine's entry declares it takes: this engine declares no `effort_field`, and nothing says the server takes a thinking budget (it was not asked: `--effort off` has no budget to ask about, or `$TONGS_ASK_BUDGET` is off). Set `effort_field` (reasoning_effort, thinking, template_kwargs or reasoning_budget) in the engine's entry in the config file and start with --engine NAME (a start by --endpoint alone has no entry), or run `tongs doctor` to see what the server declares, or leave --effort out"
            }
            Self::NoField(Gap::OtherWord) => {
                "a value the engine's entry declares it takes: this engine declares no `effort_field`, and the server's /props names `reasoning_budget` in a word tongs does not read. Set `effort_field` (reasoning_effort, thinking, template_kwargs or reasoning_budget) in the engine's entry in the config file and start with --engine NAME (a start by --endpoint alone has no entry), or run `tongs doctor` to see what the server declares, or leave --effort out"
            }
            Self::NoField(Gap::NoAnswer) => {
                "a value the engine's entry declares it takes: this engine declares no `effort_field`, and the one request that asks whether the server takes a thinking budget settled nothing (no answer, or an answer that says nothing of the field). Start again to ask again, or set `effort_field` (reasoning_effort, thinking, template_kwargs or reasoning_budget) in the engine's entry in the config file and start with --engine NAME, or leave --effort out"
            }
            Self::NoField(Gap::Refused) => {
                "a value the engine's entry declares it takes: this engine declares no `effort_field`, and the server refused a request that carried a thinking budget, which is kept for this engine. Set `effort_field` in the engine's entry in the config file and start with --engine NAME if the server does take one, or run `tongs doctor --save` to ask again, or leave --effort out"
            }
            Self::NoLevels => {
                "a level the engine's entry in the config file lists in `effort_levels`, and this engine lists none: add `effort_levels` to its entry, or leave --effort out"
            }
            Self::NotListed => {
                "a level the engine's entry in the config file lists in `effort_levels`: add the level there if the server takes it, or ask for one it lists"
            }
            Self::OffOfALevelField => {
                "a level: this engine's `effort_field` is reasoning_effort, which has no word for off; declare thinking or template_kwargs in the entry where the server takes one"
            }
            Self::LevelOfASwitch => {
                "off: this engine's `effort_field` is a switch that takes off only"
            }
        }
    }
}

/// How `effort` is to be sent to an engine declared as `declared`, or why it is refused.
fn express(
    effort: Effort,
    declared: Declared,
    listed: &[ReasoningEffort],
    budgets: Budgets,
    budget_field: Option<BudgetField>,
    gap: Gap,
) -> Result<Settled, Refusal> {
    let mut settled = Settled {
        declared,
        asked: true,
        budget_field: budget_field.clone(),
        ..Settled::default()
    };
    match (effort, declared.field) {
        (_, None) => return Err(Refusal::NoField(gap)),
        (Effort::Level(level), Some(EffortField::ReasoningEffort)) => {
            if listed.is_empty() {
                return Err(Refusal::NoLevels);
            }
            if !listed.contains(&level) {
                return Err(Refusal::NotListed);
            }
            settled.reasoning.effort = Some(level);
        }
        (Effort::Off, Some(EffortField::ReasoningEffort)) => return Err(Refusal::OffOfALevelField),
        (Effort::Level(_), Some(EffortField::Thinking | EffortField::TemplateKwargs)) => {
            return Err(Refusal::LevelOfASwitch);
        }
        (Effort::Off, Some(EffortField::Thinking)) => {
            settled.reasoning.thinking = Some(Thinking::Disabled);
        }
        (Effort::Off, Some(EffortField::TemplateKwargs | EffortField::ReasoningBudget)) => {
            settled.template_off = true;
        }
        (Effort::Level(level), Some(EffortField::ReasoningBudget)) => {
            settled.reasoning.budget = Some(budgets.of(level));
            settled.reasoning = settled.reasoning.with_budget_field(budget_field);
        }
    }
    Ok(settled)
}

/// What settles an engine's effort: what was asked, and what the engine's entry declares of how it takes one. Kept by what
/// settles again once the engine is connected and the facts kept for it can be read ([`Ask::settle`]).
#[derive(Clone, Debug)]
pub(crate) struct Ask {
    /// What the flag, the environment or the file asked, and where it came from.
    effort: Option<(Effort, Origin)>,
    /// The entry's `effort_field`.
    field: Option<EffortField>,
    /// The entry's `effort_levels`.
    levels: Vec<ReasoningEffort>,
    /// The tokens of each level.
    budgets: Budgets,
    /// The entry's `budget_field`, when not the default.
    budget_field: Option<BudgetField>,
}

impl Ask {
    /// What `resolved` asks, and what its engine's entry declares.
    pub(crate) fn of(resolved: &Resolved) -> Self {
        Self {
            effort: resolved.effort.clone(),
            field: resolved.effort_field,
            levels: resolved.effort_levels.clone(),
            budgets: resolved.effort_budgets,
            budget_field: resolved.budget_field.clone(),
        }
    }

    /// The effort mechanism declared by the entry: `effort_field`, or `reasoning_budget` when `budget_field` is set.
    fn entry_field(&self) -> Option<EffortField> {
        self.field.or_else(|| {
            self.budget_field
                .as_ref()
                .map(|_| EffortField::ReasoningBudget)
        })
    }

    /// The configured budget wire field name, if set.
    pub(crate) fn budget_field(&self) -> Option<&BudgetField> {
        self.budget_field.as_ref()
    }

    /// Whether the entry declares no field for an effort that was asked, which a thinking budget the connected server
    /// declares, or the engine's kept facts say it takes, would still take: the refusal waits for the connect that reads them.
    pub(crate) fn waits_for_facts(&self) -> bool {
        self.entry_field().is_none() && self.effort.is_some()
    }

    /// The budget the one request that asks a server whether it takes one carries: the engine's default.
    pub(crate) fn default_budget(&self) -> ReasoningBudget {
        self.budgets.of(DEFAULT_LEVEL)
    }

    /// Whether this ask could be settled by asking the server whether it takes a thinking budget: the entry declares no
    /// `effort_field` (and no `budget_field`), and what was asked is not `off`, which has no budget to send. An entry
    /// that names a field never asks.
    pub(crate) fn wants_a_budget(&self) -> bool {
        self.entry_field().is_none() && !matches!(self.effort, Some((Effort::Off, _)))
    }

    /// What the session's requests ask for, held to what the engine is declared to take: by its entry, or, where the entry
    /// declares no `effort_field`, by the thinking budget a fact says it takes (`learned`: the server's own `/props` or a
    /// kept fact). The entry wins. A value the engine does not declare is refused, naming why nothing said it takes one: a
    /// flag's as [`ArgError::BadValue`], the file's as the file's own bad value.
    ///
    /// # Errors
    ///
    /// [`Failure::Args`] for a flag's value the engine does not declare, [`Failure::ConfigFile`] for the file's.
    pub(crate) fn settle(&self, learned: Learned) -> Result<Settled, Failure> {
        let by_fact = match learned {
            Learned::Takes(_) => EffortField::kept(ThinkingBudget::PerRequest),
            Learned::Refused(_) | Learned::Unknown(_) => None,
        };
        let entry_field = self.entry_field();
        let field = entry_field.or(by_fact);
        let from = match entry_field {
            Some(_) => FieldFrom::Entry,
            None => FieldFrom::Learned(learned),
        };
        let budget_field = self.budget_field.clone().filter(|name| !name.is_default());
        let declared = Declared::of(field, &self.levels);
        let Some((effort, origin)) = &self.effort else {
            return Ok(Settled {
                from,
                ..Settled::declaring(field, &self.levels).by_default(self.budgets, budget_field)
            });
        };
        express(
            *effort,
            declared,
            &self.levels,
            self.budgets,
            budget_field,
            learned.gap(),
        )
        .map(|settled| Settled { from, ..settled })
        .map_err(|refusal| match origin {
            Origin::File(at) => Failure::ConfigFile(config::Error::BadValue {
                path: at.path.clone(),
                key: at.key.clone(),
                why: refusal.why(),
            }),
            Origin::Flag | Origin::Env(_) => Failure::Args(ArgError::BadValue {
                flag: "--effort",
                given: effort.word().to_owned(),
                expected: refusal.expected(),
            }),
        })
    }
}

/// What the session's requests ask for, held to what the chosen engine's entry declares it takes, before the engine is
/// connected and any fact kept for it can be read ([`Ask::settle`] with none).
///
/// # Errors
///
/// [`Failure::Args`] for a flag's value the engine does not declare, [`Failure::ConfigFile`] for the file's.
pub(crate) fn settle(resolved: &Resolved) -> Result<Settled, Failure> {
    Ask::of(resolved).settle(Learned::before_the_connect())
}

/// Why a session started with thinking off in its first header is not given a budget: the server ignores a budget on a
/// prompt that has no thought to cap, so a request that carried one would say what it does not do.
const HEADER_OFF_BUDGET: &str =
    "this session was started with thinking off, in its first header, which a budget does not lift";

/// Whether the session's first header holds thinking off, for a settled ask that can meet it: only an engine that takes
/// a thinking budget, or asks for `off` in the header, has a request whose meaning the header changes.
fn header_off_matters(session: &Session, settled: &Settled) -> Result<bool, SessionError> {
    if settled.template_off || settled.declared.field == Some(EffortField::ReasoningBudget) {
        header_is_off(session)
    } else {
        Ok(false)
    }
}

/// Puts a reopened `session`'s next requests under what `settled` says: what was asked for, else what its last request
/// carried when the engine is declared to take it, else, for a session that carried nothing, the engine's default.
///
/// # Errors
///
/// [`Failure::Open`] when a call of the session is running (a session just opened has none), and
/// [`Failure::SessionEffort`] when the ask is the header's and the session started without it, when a budget is asked of a
/// session started with thinking off, or when nothing was asked and the session's last request carried an effort this
/// engine is not declared to take.
pub(crate) fn apply(session: &Session, settled: &Settled) -> Result<(), Failure> {
    let header_off = header_off_matters(session, settled).map_err(Failure::Open)?;
    if settled.template_off && !header_off {
        return Err(Failure::SessionEffort {
            name: "session_effort_in_header",
            why: "`--effort off` is written in a session's first header for this engine (`effort_field` template_kwargs or reasoning_budget), and this session was started without it — start a new session, or leave the effort out".to_owned(),
        });
    }
    if settled.asked && header_off && settled.reasoning.budget.is_some() {
        return Err(Failure::SessionEffort {
            name: "session_effort_in_header",
            why: format!(
                "{HEADER_OFF_BUDGET}, so `--effort` for a level cannot be applied to it — start a new session, or leave the effort out"
            ),
        });
    }
    let carried = session.reasoning().map_err(Failure::Open)?;
    let reasoning = if settled.asked {
        settled.reasoning.clone()
    } else if carried == Reasoning::default() {
        if settled.defaulted.is_some() && !header_off {
            settled.reasoning.clone()
        } else {
            carried
        }
    } else if settled.declared.takes(&carried) {
        carried.with_budget_field(settled.budget_field.clone())
    } else {
        return Err(Failure::SessionEffort {
            name: "session_effort_not_taken",
            why: format!(
                "the session's last request asked for {}, which this engine's entry does not declare it takes — pass `--effort` for one it does, or use the engine the session ran on",
                words(&carried)
            ),
        });
    };
    session.set_reasoning(reasoning).map_err(Failure::Open)
}

/// Puts a session opened inside a running chat under what `settled` says, which is the chat's current engine's: what was
/// asked for, else what the session's last request carried when the engine is declared to take it, else, for a session
/// that carried nothing, the engine's default. Where [`apply`] refuses at the start, a chat that is already drawn says so
/// in a row and goes on without the effort it cannot ask for: the row is returned.
///
/// # Errors
///
/// [`SessionError::Busy`] when a call of the session is running, which one just opened has none.
pub(crate) fn carry(session: &Session, settled: &Settled) -> Result<Option<String>, SessionError> {
    let carried = session.reasoning()?;
    let header_off = header_off_matters(session, settled)?;
    let (reasoning, row) = if settled.asked {
        let lacks = settled.template_off && !header_off;
        let refused = header_off && settled.reasoning.budget.is_some();
        let row = if lacks {
            Some("session_effort_in_header: this session was started without the effort off that this engine's entry asks for in a session's first header, so its requests ask for none of it — start a new session to have it".to_owned())
        } else if refused {
            Some(format!(
                "session_effort_in_header: {HEADER_OFF_BUDGET}, so its requests ask for no budget — start a new session to have one"
            ))
        } else {
            None
        };
        let reasoning = if refused {
            Reasoning::default()
        } else {
            settled.reasoning.clone()
        };
        (reasoning, row)
    } else if carried == Reasoning::default() {
        let reasoning = if settled.defaulted.is_some() && !header_off {
            settled.reasoning.clone()
        } else {
            carried
        };
        (reasoning, None)
    } else if settled.declared.takes(&carried) {
        (
            carried.with_budget_field(settled.budget_field.clone()),
            None,
        )
    } else {
        let row = format!(
            "session_effort_not_taken: this session's last request asked for {}, which this engine's entry does not declare it takes, so its requests ask for none",
            words(&carried)
        );
        (Reasoning::default(), Some(row))
    };
    session.set_reasoning(reasoning)?;
    Ok(row)
}

/// What a move onto an engine asks of `session`: `settled`, with the engine's default taken out when the session's first header
/// holds thinking off, as [`apply`] does at a reopen, so that the move asks for no budget and says no default.
///
/// # Errors
///
/// [`SessionError::Busy`] when a call of the session is running, which a session being moved has none.
pub(crate) fn for_move(session: &Session, settled: Settled) -> Result<Settled, SessionError> {
    if settled.defaulted.is_some() && header_is_off(session)? {
        return Ok(Settled {
            reasoning: Reasoning::default(),
            defaulted: None,
            ..settled
        });
    }
    Ok(settled)
}

/// The row a start says once about the thinking budget: that an engine's default is in force for `session` (its next request
/// carries the budget `settled` made the default, and not another a reopened session brought with it), or that none is sent
/// because nothing says the server takes one. `None` where the ask was a person's, where the entry declares a field that
/// takes no default, and where the session carries its own.
///
/// # Errors
///
/// [`SessionError::Busy`] when a call of the session is running, which a session just opened or reopened has none.
pub(crate) fn default_row(
    session: &Session,
    settled: &Settled,
) -> Result<Option<String>, SessionError> {
    let carried = session.reasoning()?;
    if settled.defaulted.is_some() && carried == settled.reasoning {
        return Ok(settled.default_line());
    }
    if carried == Reasoning::default() {
        return Ok(settled.unlearned_line().or_else(|| settled.asked_line()));
    }
    Ok(settled.asked_line())
}

/// Whether the session's first header carries `enable_thinking: false` among its render settings.
fn header_is_off(session: &Session) -> Result<bool, SessionError> {
    let settings = session.render_settings()?;
    Ok(settings.is_some_and(|text| {
        serde_json::from_str::<serde_json::Value>(text.as_json()).is_ok_and(|value| {
            value.get("enable_thinking") == Some(&serde_json::Value::Bool(false))
        })
    }))
}

/// `reasoning` in the words of the request fields it makes.
fn words(reasoning: &Reasoning) -> String {
    let mut parts = Vec::new();
    if let Some(level) = reasoning.effort {
        parts.push(format!("`reasoning_effort` {}", level.word()));
    }
    if reasoning.thinking.is_some() {
        parts.push("`thinking` disabled".to_owned());
    }
    if let Some(budget) = reasoning.budget {
        parts.push(format!(
            "`{}` {}",
            reasoning.budget_field_name(),
            budget.wire()
        ));
    }
    parts.join(" and ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn declared(field: Option<EffortField>, levels: &[ReasoningEffort]) -> Declared {
        Declared::of(field, levels)
    }

    #[test]
    fn each_declaration_takes_the_values_its_table_row_says_and_no_others() {
        let levels = [ReasoningEffort::High];
        let table = [
            (
                Effort::Level(ReasoningEffort::High),
                Some(EffortField::ReasoningEffort),
                true,
            ),
            (
                Effort::Level(ReasoningEffort::Low),
                Some(EffortField::ReasoningEffort),
                false,
            ),
            (Effort::Off, Some(EffortField::ReasoningEffort), false),
            (Effort::Off, Some(EffortField::Thinking), true),
            (Effort::Off, Some(EffortField::TemplateKwargs), true),
            (
                Effort::Level(ReasoningEffort::High),
                Some(EffortField::Thinking),
                false,
            ),
            (
                Effort::Level(ReasoningEffort::High),
                Some(EffortField::TemplateKwargs),
                false,
            ),
            (Effort::Off, None, false),
            (Effort::Level(ReasoningEffort::High), None, false),
            (Effort::Off, Some(EffortField::ReasoningBudget), true),
            (
                Effort::Level(ReasoningEffort::Low),
                Some(EffortField::ReasoningBudget),
                true,
            ),
            (
                Effort::Level(ReasoningEffort::Max),
                Some(EffortField::ReasoningBudget),
                true,
            ),
        ];
        for (effort, field, takes) in table {
            assert_eq!(
                effort.declared(field, &levels),
                takes,
                "{effort:?} of {field:?}"
            );
            assert_eq!(
                express(
                    effort,
                    declared(field, &levels),
                    &levels,
                    Budgets::standard(),
                    None,
                    Gap::NotAsked
                )
                .is_ok(),
                takes,
                "{effort:?} of {field:?}: the table and the settling agree"
            );
        }
    }

    #[test]
    fn a_carried_ask_is_taken_only_by_the_declaration_that_makes_it() {
        let high = Reasoning {
            effort: Some(ReasoningEffort::High),
            ..Reasoning::default()
        };
        let off = Reasoning {
            thinking: Some(Thinking::Disabled),
            ..Reasoning::default()
        };
        let capped = Reasoning {
            budget: Some(ReasoningBudget::Tokens(4096)),
            ..Reasoning::default()
        };
        let listing = declared(Some(EffortField::ReasoningEffort), &[ReasoningEffort::High]);
        assert!(listing.takes(&high) && listing.takes(&Reasoning::default()));
        assert!(
            !listing.takes(&off),
            "a switch is not taken by a level field"
        );
        assert!(
            !declared(Some(EffortField::ReasoningEffort), &[ReasoningEffort::Low]).takes(&high)
        );
        assert!(declared(Some(EffortField::Thinking), &[]).takes(&off));
        assert!(
            !declared(None, &[]).takes(&high),
            "an engine that declares nothing takes no carried effort"
        );
        assert!(declared(None, &[]).takes(&Reasoning::default()));
        let budgeted = declared(Some(EffortField::ReasoningBudget), &[]);
        assert!(budgeted.takes(&capped) && budgeted.takes(&Reasoning::default()));
        for other in [
            Some(EffortField::ReasoningEffort),
            Some(EffortField::Thinking),
            Some(EffortField::TemplateKwargs),
            None,
        ] {
            assert!(
                !declared(other, &[ReasoningEffort::High]).takes(&capped),
                "a budget is taken only by the declaration that sends it, not by {other:?}"
            );
        }
        assert!(
            !budgeted.takes(&high) && !budgeted.takes(&off),
            "and the budget field takes no other field's ask"
        );
    }

    /// The settled ask of an engine declared as `field`, with `effort` set, over the default table.
    fn settled_of(
        field: Option<EffortField>,
        effort: Option<(Effort, Origin)>,
    ) -> Result<Settled, Failure> {
        settle(&Resolved {
            effort_field: field,
            effort_levels: vec![ReasoningEffort::Low, ReasoningEffort::High],
            effort,
            ..Resolved::default()
        })
    }

    fn capped(tokens: u32) -> Reasoning {
        Reasoning {
            budget: Some(ReasoningBudget::Tokens(tokens)),
            ..Reasoning::default()
        }
    }

    #[test]
    fn the_table_holds_each_level_once_lowest_first_and_the_words_are_its_own() {
        let levels: Vec<ReasoningEffort> = BUDGETS.iter().map(|(level, _)| *level).collect();
        assert_eq!(
            levels,
            ReasoningEffort::ALL,
            "every level once, in the order of the levels: the docs and the help read the table in it"
        );
        assert_eq!(
            Budgets::standard().words(),
            "low 1024, medium 4096, high 16384, xhigh 32768, max -1"
        );
        assert_eq!(
            Budgets::default(),
            Budgets::standard(),
            "an entry that says nothing is the table"
        );
        for (level, budget) in BUDGETS {
            assert_eq!(Budgets::standard().of(level), budget, "{level:?}");
        }
        assert_eq!(
            BUDGETS.last().map(|(_, budget)| *budget),
            Some(ReasoningBudget::Unbounded),
            "the highest level lifts the cap"
        );
        assert_eq!(
            Budgets::standard().of(DEFAULT_LEVEL),
            ReasoningBudget::Tokens(4096),
            "the default is the 4096 tokens measured"
        );
    }

    #[test]
    fn each_level_of_a_budget_engine_asks_for_its_budget_and_off_asks_for_the_header() {
        for (level, budget) in BUDGETS {
            let asked = settled_of(
                Some(EffortField::ReasoningBudget),
                Some((Effort::Level(level), Origin::Flag)),
            )
            .unwrap();
            assert_eq!(
                asked.reasoning,
                Reasoning {
                    budget: Some(budget),
                    ..Reasoning::default()
                },
                "{level:?} asks for {budget:?} and nothing else"
            );
            assert!(asked.asked && asked.defaulted.is_none() && !asked.template_off);
        }
        let off = settled_of(
            Some(EffortField::ReasoningBudget),
            Some((Effort::Off, Origin::Flag)),
        )
        .unwrap();
        assert!(
            off.template_off && off.asked && off.reasoning == Reasoning::default(),
            "off is the template's switch in the first header, never a budget of 0: {off:?}"
        );
        assert!(
            off.says().contains("enable_thinking: false"),
            "{}",
            off.says()
        );
        assert!(
            capped(4096).budget.is_some()
                && words(&capped(4096)) == "`reasoning_budget` 4096"
                && words(&Reasoning {
                    budget: Some(ReasoningBudget::Unbounded),
                    ..Reasoning::default()
                }) == "`reasoning_budget` -1",
            "a row says the budget as the request carries it"
        );
    }

    #[test]
    fn the_engine_s_own_table_is_what_a_level_asks_for() {
        let table =
            Budgets::with(&[(ReasoningEffort::Medium, ReasoningBudget::Tokens(6000))]).unwrap();
        let settled = settle(&Resolved {
            effort_field: Some(EffortField::ReasoningBudget),
            effort: Some((Effort::Level(ReasoningEffort::Medium), Origin::Flag)),
            effort_budgets: table,
            ..Resolved::default()
        })
        .unwrap();
        assert_eq!(settled.reasoning, capped(6000));
    }

    #[test]
    fn an_override_replaces_a_level_and_the_merged_table_must_rise_with_the_level() {
        use ReasoningBudget::{Tokens, Unbounded};
        use ReasoningEffort::{High, Low, Max, Medium, Xhigh};

        let merged = Budgets::with(&[(Low, Tokens(2048)), (Max, Tokens(65_536))]).unwrap();
        assert_eq!(
            (merged.of(Low), merged.of(Medium), merged.of(Max)),
            (Tokens(2048), Tokens(4096), Tokens(65_536)),
            "a level left out keeps its default"
        );
        assert_eq!(
            Budgets::with(&[(Low, Tokens(0))]).unwrap().of(Low),
            Tokens(0),
            "0 is a budget"
        );
        assert_eq!(Budgets::with(&[]).unwrap(), Budgets::standard());
        let refused = [
            // The check is of the merged table: `low` alone above the default `medium` fails.
            (
                vec![(Low, Tokens(8192))],
                (Low, Tokens(8192)),
                (Medium, Tokens(4096)),
            ),
            (
                vec![(Medium, Tokens(1024))],
                (Low, Tokens(1024)),
                (Medium, Tokens(1024)),
            ),
            (
                vec![(High, Unbounded)],
                (High, Unbounded),
                (Xhigh, Tokens(32_768)),
            ),
            (
                vec![(Xhigh, Unbounded)],
                (Xhigh, Unbounded),
                (Max, Unbounded),
            ),
            (
                vec![(Low, Unbounded)],
                (Low, Unbounded),
                (Medium, Tokens(4096)),
            ),
            (
                vec![(Max, Tokens(100))],
                (Xhigh, Tokens(32_768)),
                (Max, Tokens(100)),
            ),
        ];
        for (given, lower, higher) in refused {
            assert_eq!(
                Budgets::with(&given),
                Err(NotIncreasing { lower, higher }),
                "{given:?}"
            );
        }
        let said = Budgets::with(&[(Low, Tokens(8192))])
            .unwrap_err()
            .to_string();
        assert!(
            said.contains("`medium` 4096") && said.contains("`low` 8192") && said.contains("-1"),
            "the refusal names the two levels and their tokens: {said}"
        );
    }

    #[test]
    fn the_default_is_medium_for_reasoning_budget_alone_and_only_when_nothing_is_set() {
        let asked_none = |field| settled_of(field, None).unwrap();
        let budget = asked_none(Some(EffortField::ReasoningBudget));
        assert_eq!(budget.reasoning, capped(4096), "medium: 4096 tokens");
        assert!(
            budget.defaulted.is_some() && !budget.asked && !budget.template_off,
            "the default is a state of its own, not an asked effort: {budget:?}"
        );
        for field in [
            Some(EffortField::ReasoningEffort),
            Some(EffortField::Thinking),
            Some(EffortField::TemplateKwargs),
            None,
        ] {
            let other = asked_none(field);
            assert_eq!(
                other,
                Settled {
                    // 2026-12-13: where the field comes from is part of a settled ask: what the start learned of the server for an
                    // entry that declares none, the entry for the rest.
                    from: field.map_or(FieldFrom::Learned(NOTHING_SAID), |_| FieldFrom::Entry),
                    ..Settled::declaring(field, &[ReasoningEffort::Low, ReasoningEffort::High])
                },
                "{field:?} sends nothing until an effort is set"
            );
            assert!(other.default_line().is_none());
        }
        // A set effort is never moved to the default, whoever set it.
        for origin in [
            Origin::Flag,
            Origin::file(std::path::Path::new("config.json"), "effort".to_owned()),
        ] {
            let high = settled_of(
                Some(EffortField::ReasoningBudget),
                Some((Effort::Level(ReasoningEffort::High), origin)),
            )
            .unwrap();
            assert_eq!(high.reasoning, capped(16_384));
            assert!(high.defaulted.is_none() && high.asked);
            assert!(
                high.default_line().is_none(),
                "no default is said for a person's ask"
            );
        }
    }

    #[test]
    fn the_line_of_the_default_says_its_budget_and_what_lifts_it() {
        let by_default = settled_of(Some(EffortField::ReasoningBudget), None).unwrap();
        assert_eq!(
            by_default.default_line().as_deref(),
            Some(
                "asked for a budget of 4096 via reasoning_budget (effort medium; the server's answer gives no sign it was read); --effort max lifts it"
            )
        );
        // An engine whose own table gives `max` a count raises the cap and does not lift it; the line says what is true.
        let table = Budgets::with(&[
            (ReasoningEffort::Medium, ReasoningBudget::Tokens(6000)),
            (ReasoningEffort::Max, ReasoningBudget::Tokens(99_999)),
        ])
        .unwrap();
        let own = settle(&Resolved {
            effort_field: Some(EffortField::ReasoningBudget),
            effort_budgets: table,
            ..Resolved::default()
        })
        .unwrap();
        assert_eq!(
            own.default_line().as_deref(),
            Some(
                "asked for a budget of 6000 via reasoning_budget (effort medium; the server's answer gives no sign it was read); --effort max raises it"
            )
        );
        // A configured `budget_field` changes only the field name named in the line and on the request.
        let strata = settle(&Resolved {
            budget_field: Some(BudgetField::new("reasoning_budget_tokens").unwrap()),
            ..Resolved::default()
        })
        .unwrap();
        assert_eq!(
            strata.default_line().as_deref(),
            Some(
                "asked for a budget of 4096 via reasoning_budget_tokens (effort medium; the server's answer gives no sign it was read); --effort max lifts it"
            )
        );
        assert_eq!(
            strata.reasoning.budget_field_name(),
            "reasoning_budget_tokens"
        );
    }

    /// What a start learns of a server that declares nothing and has no kept fact.
    const NOTHING_SAID: Learned = Learned::Unknown(Silence::NotAsked);

    /// The ask of an engine whose entry declares `field`, with `effort` set.
    fn ask_of(field: Option<EffortField>, effort: Option<(Effort, Origin)>) -> Ask {
        Ask::of(&Resolved {
            effort_field: field,
            effort,
            ..Resolved::default()
        })
    }

    // 2026-12-12: a fact kept for the engine (`tongs doctor --save` of a server that declares a budget per request) declares
    // `reasoning_budget` where the entry declares no field, and only there.
    #[test]
    fn a_kept_budget_stands_for_an_entry_that_declares_no_field_and_never_for_one_that_does() {
        let kept = Learned::Takes(Source::Saved);
        let high = Some((Effort::Level(ReasoningEffort::High), Origin::Flag));
        let by_fact = ask_of(None, high.clone()).settle(kept).unwrap();
        assert_eq!(by_fact.reasoning, capped(16_384), "a level is its tokens");
        assert!(by_fact.defaulted.is_none(), "an asked level is no default");

        let by_default = ask_of(None, None).settle(kept).unwrap();
        assert_eq!(by_default.reasoning, capped(4096), "no effort set: medium");
        assert_eq!(
            by_default.default_line().as_deref(),
            Some(
                "asked for a budget of 4096 via reasoning_budget (effort medium; this engine's saved facts say /props declared it; the server's answer gives no sign it was read); --effort max lifts it"
            ),
            "the line says the engine takes a budget by its facts, which the entry did not say"
        );
        let by_entry = ask_of(Some(EffortField::ReasoningBudget), None)
            .settle(kept)
            .unwrap();
        assert_eq!(
            by_entry.default_line().as_deref(),
            Some(
                "asked for a budget of 4096 via reasoning_budget (effort medium; the server's answer gives no sign it was read); --effort max lifts it"
            ),
            "an entry that declares the field says no more than it did before there were facts"
        );

        // The entry wins: a field it declares is its own, whatever the fact says.
        let switch = ask_of(Some(EffortField::Thinking), high.clone()).settle(kept);
        assert!(
            switch.is_err(),
            "a level of an entry whose field is a switch is refused, fact or not"
        );
        let plain = ask_of(Some(EffortField::Thinking), None)
            .settle(kept)
            .unwrap();
        assert_eq!(
            plain.reasoning,
            Reasoning::default(),
            "and the entry's other fields take no default from the fact"
        );

        // No fact, no field: the refusal this settles with is the entry alone's.
        assert!(ask_of(None, high).settle(NOTHING_SAID).is_err());
        assert_eq!(
            ask_of(None, None).settle(NOTHING_SAID).unwrap().reasoning,
            Reasoning::default(),
            "nothing asked and nothing declared sends nothing"
        );
    }

    #[test]
    fn only_an_ask_no_entry_field_takes_waits_for_the_facts_of_the_connected_engine() {
        let high = Some((Effort::Level(ReasoningEffort::High), Origin::Flag));
        assert!(ask_of(None, high.clone()).waits_for_facts());
        assert!(
            !ask_of(None, None).waits_for_facts(),
            "nothing was asked, so nothing is refused"
        );
        for field in [
            EffortField::ReasoningEffort,
            EffortField::Thinking,
            EffortField::TemplateKwargs,
            EffortField::ReasoningBudget,
        ] {
            assert!(
                !ask_of(Some(field), high.clone()).waits_for_facts(),
                "{field:?}: a field the entry declares refuses what it refuses before the connect"
            );
        }
        assert_eq!(
            EffortField::kept(ThinkingBudget::PerRequest),
            Some(EffortField::ReasoningBudget)
        );
        assert_eq!(
            EffortField::kept(ThinkingBudget::Refused),
            None,
            "a server that refused the field has none to be read as"
        );
    }

    /// A fact kept for the engine, from `source`.
    fn kept(value: ThinkingBudget, source: FactSource) -> Fact<ThinkingBudget> {
        Fact { value, source }
    }

    // 2026-12-13: a start learns that an engine whose entry declares no field takes a thinking budget from its server's own
    // `/props` and from what one request showed, as well as from a fact kept by `tongs doctor --save`, and the functions that
    // decide are these two. Red line before them: `settle` took the kept fact alone, so a bare `--endpoint` start on a server
    // that declared `request`, or that was never refused the field, sent no budget.
    #[test]
    fn learned_is_decided_in_one_place_and_a_kept_fact_stands_where_the_server_is_silent() {
        use Declaring::{Nothing, OtherWord, Request};
        let saved = kept(
            ThinkingBudget::PerRequest,
            FactSource::Declared {
                route: "/props".to_owned(),
            },
        );
        let asked = kept(
            ThinkingBudget::PerRequest,
            FactSource::Probed {
                requests: 1,
                server_version: "unknown".to_owned(),
            },
        );
        let refused = kept(
            ThinkingBudget::Refused,
            FactSource::Probed {
                requests: 1,
                server_version: "unknown".to_owned(),
            },
        );
        assert_eq!(Learned::of(None, Request), Learned::Takes(Source::Declared));
        assert_eq!(
            Learned::of(Some(&saved), Request),
            Learned::Takes(Source::Saved),
            "both say `request`: the kept one a person asked for is the one named"
        );
        assert_eq!(
            Learned::of(Some(&saved), Nothing),
            Learned::Takes(Source::Saved)
        );
        assert_eq!(
            Learned::of(Some(&saved), OtherWord),
            Learned::Takes(Source::Saved),
            "a word tongs does not read takes nothing away from a kept fact"
        );
        assert_eq!(
            Learned::of(Some(&asked), Nothing),
            Learned::Takes(Source::AskedBefore),
            "a fact an earlier ask kept is named as that, so the row does not say the server declared it"
        );
        assert_eq!(
            Learned::of(Some(&refused), Nothing),
            Learned::Refused(Turned::Before),
            "a kept refusal stands, quietly, so that the server is not asked again"
        );
        assert_eq!(
            Learned::of(Some(&refused), Request),
            Learned::Takes(Source::Declared),
            "what the server declares now stands over what it refused when it was asked"
        );
        assert_eq!(
            Learned::of(None, OtherWord),
            Learned::Unknown(Silence::OtherWord)
        );
        assert_eq!(
            Learned::of(None, Nothing),
            Learned::Unknown(Silence::NotAsked)
        );
        assert!(Learned::of(None, Nothing).may_be_asked());
        for not_askable in [
            Learned::of(None, Request),
            Learned::of(None, OtherWord),
            Learned::of(Some(&refused), Nothing),
            Learned::of(Some(&asked), Nothing),
        ] {
            assert!(
                !not_askable.may_be_asked(),
                "{not_askable:?}: a server that declared, or was asked, is not asked again"
            );
        }
    }

    #[test]
    fn an_ask_that_came_to_something_is_learned_as_what_it_came_to() {
        assert_eq!(
            Learned::asked(BudgetAsked::Taken),
            Learned::Takes(Source::Asked)
        );
        assert_eq!(
            Learned::asked(BudgetAsked::Refused { status: 422 }),
            Learned::Refused(Turned::Now(422))
        );
        assert_eq!(
            Learned::asked(BudgetAsked::NoAnswer(NoAnswer::Status(401))),
            Learned::Unknown(Silence::NoAnswer(NoAnswer::Status(401)))
        );
    }

    #[test]
    fn declaring_reads_the_one_word_of_the_props_and_no_other() {
        let said = |word: Option<&str>| {
            Declaring::of(Some(&Declaration {
                reasoning_budget: word.map(str::to_owned),
                ..Declaration::default()
            }))
        };
        assert_eq!(said(Some("request")), Declaring::Request);
        assert_eq!(said(Some("server")), Declaring::OtherWord);
        assert_eq!(
            said(None),
            Declaring::Nothing,
            "a /props document with no key declares none"
        );
        assert_eq!(
            Declaring::of(None),
            Declaring::Nothing,
            "a server with no /props document has nowhere to declare it"
        );
    }

    #[test]
    fn a_budget_the_server_declares_is_taken_by_level_and_by_default_and_says_whose_word_it_is() {
        let high = Some((Effort::Level(ReasoningEffort::High), Origin::Flag));
        let said = Learned::Takes(Source::Declared);
        let asked = ask_of(None, high).settle(said).unwrap();
        assert_eq!(asked.reasoning, capped(16_384), "a level is its tokens");
        assert_eq!(asked.from, FieldFrom::Learned(said));
        assert!(asked.defaulted.is_none() && asked.budget_row().is_none());

        let by_default = ask_of(None, None).settle(said).unwrap();
        assert_eq!(by_default.reasoning, capped(4096), "no effort set: medium");
        assert_eq!(
            by_default.default_line().as_deref(),
            Some(
                "asked for a budget of 4096 via reasoning_budget (effort medium; this server's /props declares it; the server's answer gives no sign it was read); --effort max lifts it"
            )
        );
        assert!(
            by_default.unlearned_line().is_none(),
            "a start that sends a budget says it sent one, not that it did not"
        );
        let entry = ask_of(Some(EffortField::ReasoningBudget), None)
            .settle(said)
            .unwrap();
        assert_eq!(
            entry.from,
            FieldFrom::Entry,
            "the entry's field is the entry's"
        );
    }

    // 2026-12-13 (#22): a budget asked after a 2xx probe states only what tongs did (`asked for a budget of N via
    // <field>`) and that 2xx gives no sign the server read it.
    #[test]
    fn a_budget_sent_because_the_field_was_not_refused_says_so_and_not_that_thinking_is_capped() {
        let now = ask_of(None, None)
            .settle(Learned::Takes(Source::Asked))
            .unwrap();
        assert_eq!(now.reasoning, capped(4096));
        let row = now.budget_row().unwrap();
        assert!(
            row.starts_with(
                "thinking_budget_asked: asked for a budget of 4096 via reasoning_budget"
            ) && row.contains("one probe got 2xx, which gives no sign it was read")
                && row.contains("kept for this engine")
                && row.contains("budget_field")
                && row.ends_with("--effort max lifts it")
                && !row.contains("capped")
                && !row.contains("is sent with each request"),
            "{row}"
        );
        let before = ask_of(None, None)
            .settle(Learned::Takes(Source::AskedBefore))
            .unwrap();
        let row = before.budget_row().unwrap();
        assert!(
            row.starts_with("asked for a budget of 4096 via reasoning_budget (effort medium)")
                && row.contains("saved facts say a probe got 2xx, which gives no sign it was read")
                && !row.contains("capped")
                && !row.contains("thinking_budget_asked")
                && !row.contains("is sent with each request"),
            "{row}"
        );
    }

    #[test]
    fn a_start_that_sends_no_budget_says_why_once_by_name_and_a_kept_refusal_stays_quiet() {
        let refused = ask_of(None, None)
            .settle(Learned::Refused(Turned::Now(400)))
            .unwrap();
        assert_eq!(refused.reasoning, Reasoning::default(), "none is sent");
        let row = refused.budget_row().unwrap();
        assert!(
            row.starts_with("thinking_budget_refused: ")
                && row.contains("asked for a budget via reasoning_budget")
                && row.contains("refused it with 400")
                && row.contains("kept for this engine so that it is not asked again")
                && row.contains("`effort_field`")
                && row.contains("`tongs doctor --save` asks again"),
            "{row}"
        );
        let quiet = ask_of(None, None)
            .settle(Learned::Refused(Turned::Before))
            .unwrap();
        assert!(
            quiet.budget_row().is_none() && quiet.reasoning == Reasoning::default(),
            "a refusal kept at an earlier start is not said again"
        );
        let unknown = ask_of(None, None)
            .settle(Learned::Unknown(Silence::NoAnswer(NoAnswer::TimedOut)))
            .unwrap();
        let row = unknown.budget_row().unwrap();
        assert!(
            row.starts_with("thinking_budget_unknown: no thinking budget is sent — ")
                && row.contains("settled nothing (no answer in 10 s)")
                && row.contains("asked again at the next start")
                && row.contains("`effort_field`"),
            "{row}"
        );
        let other = ask_of(None, None)
            .settle(Learned::Unknown(Silence::OtherWord))
            .unwrap();
        assert!(
            other
                .budget_row()
                .is_some_and(|row| row.contains("a word tongs does not read")),
            "{other:?}"
        );
        let off = ask_of(None, None).settle(NOTHING_SAID).unwrap();
        assert!(
            off.budget_row().is_none() && off.reasoning == Reasoning::default(),
            "no request was made (the ask is off): nothing is sent and nothing is said"
        );
        for field in [
            EffortField::ReasoningEffort,
            EffortField::Thinking,
            EffortField::TemplateKwargs,
            EffortField::ReasoningBudget,
        ] {
            let declared = ask_of(Some(field), None).settle(NOTHING_SAID).unwrap();
            assert!(
                declared.unlearned_line().is_none(),
                "{field:?}: an entry that declares a field has nothing to say it does not know"
            );
        }
    }

    // 2026-12-13: an effort asked of an engine nothing says takes one is refused with the reason the start could not tell and
    // the way out, and not with "a start by --endpoint alone has none".
    #[test]
    fn an_effort_asked_where_nothing_says_the_server_takes_one_is_refused_naming_why_and_the_way_out()
     {
        for (learned, reason, way_out) in [
            (
                Learned::Unknown(Silence::NotAsked),
                "it was not asked",
                "`tongs doctor`",
            ),
            (
                Learned::Unknown(Silence::OtherWord),
                "names `reasoning_budget` in a word tongs does not read",
                "`tongs doctor`",
            ),
            (
                Learned::Unknown(Silence::NoAnswer(NoAnswer::Connect)),
                "settled nothing",
                "`effort_field`",
            ),
            (
                Learned::Refused(Turned::Before),
                "refused a request that carried a thinking budget",
                "`tongs doctor --save`",
            ),
        ] {
            for origin in [
                Origin::Flag,
                Origin::file(std::path::Path::new("config.json"), "effort".to_owned()),
            ] {
                let refused = ask_of(
                    None,
                    Some((Effort::Level(ReasoningEffort::High), origin.clone())),
                )
                .settle(learned)
                .unwrap_err()
                .to_string();
                assert!(
                    refused.contains("declares no `effort_field`")
                        && refused.contains(reason)
                        && refused.contains(way_out),
                    "{learned:?}, {origin:?}: {refused}"
                );
            }
        }
    }

    #[test]
    fn only_an_ask_that_does_not_turn_the_budget_off_may_ask_the_server() {
        let off = Some((Effort::Off, Origin::Flag));
        let high = Some((Effort::Level(ReasoningEffort::High), Origin::Flag));
        assert!(ask_of(None, None).wants_a_budget());
        assert!(ask_of(None, high.clone()).wants_a_budget());
        assert!(
            !ask_of(None, off).wants_a_budget(),
            "off has no budget to send, so nothing is asked"
        );
        for field in [
            EffortField::ReasoningEffort,
            EffortField::Thinking,
            EffortField::TemplateKwargs,
            EffortField::ReasoningBudget,
        ] {
            assert!(
                !ask_of(Some(field), None).wants_a_budget()
                    && !ask_of(Some(field), high.clone()).wants_a_budget(),
                "{field:?}: an entry that names a field never asks"
            );
        }
    }

    #[test]
    fn the_constant_render_settings_are_an_object() {
        assert!(RenderSettings::from_json(TEMPLATE_OFF).is_ok());
    }

    // 2026-12-13 (#22): every budget row states only what tongs asked ("asked for a budget of N via <field>") and never
    // claims thinking was capped or that the budget applied when the server's answer gives no sign it was read.
    #[test]
    fn a_budget_row_states_only_what_tongs_asked_and_that_the_server_gave_no_sign_it_was_read() {
        for (label, settled) in [
            (
                "entry",
                ask_of(Some(EffortField::ReasoningBudget), None)
                    .settle(NOTHING_SAID)
                    .unwrap(),
            ),
            (
                "asked",
                ask_of(None, None)
                    .settle(Learned::Takes(Source::Asked))
                    .unwrap(),
            ),
            (
                "asked_before",
                ask_of(None, None)
                    .settle(Learned::Takes(Source::AskedBefore))
                    .unwrap(),
            ),
        ] {
            let row = settled.budget_row().expect("a default budget row");
            assert!(
                row.contains("asked for a budget of 4096 via reasoning_budget")
                    && row.contains("gives no sign it was read")
                    && !row.contains("thinking capped")
                    && !row.contains("is sent with each request"),
                "{label}: {row}"
            );
        }
    }
}
