//! The reasoning effort a session's requests ask for: the `--effort` flag, else the config file's `effort`, held to what
//! the engine is declared to take.
//!
//! How a server takes an ask to think less or more is a fact about the server that no request reveals, and a field it does
//! not know may be refused or taken and ignored. Only the person who set the engine up knows, so the engine's entry says
//! it (`effort_field`, a named choice and never a guess from the address) and tongs sends nothing else:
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
//! # A kept fact
//!
//! An engine's entry is the first place that declares how it takes an effort, and the only one that can name any of the four.
//! A server that declares in its `/props` that it takes a budget in each request (`reasoning_budget: "request"`) can be
//! saved as that fact by `tongs doctor --save` ([`ThinkingBudget`]), and an entry that declares no `effort_field` is then
//! read as `reasoning_budget`. The entry wins: one that declares a field keeps it, whatever the fact says. A fact is kept
//! per engine id, which is known once the engine is connected, so an ask of an entry that declares no field is not refused
//! until the connect has read the fact ([`Ask::waits_for_facts`], [`Ask::settle`]).

use std::fmt;

use tongs_core::facts::ThinkingBudget;
use tongs_core::run::{Session, SessionError};
use tongs_core::wire::{Reasoning, ReasoningBudget, ReasoningEffort, RenderSettings, Thinking};

use crate::args::ArgError;
use crate::config::{self, Origin, Resolved};
use crate::failure::Failure;

/// The render settings `template_kwargs` writes for `off`.
const TEMPLATE_OFF: &str = r#"{"enable_thinking":false}"#;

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

    /// The field an engine whose kept facts say it takes a thinking budget `kept` takes its efforts as.
    pub(crate) const fn kept(kept: ThinkingBudget) -> Self {
        match kept {
            ThinkingBudget::PerRequest => Self::ReasoningBudget,
        }
    }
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
    fn takes(self, reasoning: Reasoning) -> bool {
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
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settled {
    /// The reasoning fields the requests carry; none when nothing was asked or the ask is in the header.
    pub(crate) reasoning: Reasoning,
    /// Whether a session made now writes `{"enable_thinking":false}` as its render settings.
    pub(crate) template_off: bool,
    /// Whether the start or the file asked for any effort.
    pub(crate) asked: bool,
    /// The engine's default when `reasoning` is it and not an asked effort: nothing was asked and the engine is declared to
    /// take `reasoning_budget` ([`DEFAULT_LEVEL`]); `None` otherwise.
    pub(crate) defaulted: Option<Defaulted>,
    declared: Declared,
}

/// The budget the engine's default asked for, and whether the highest level lifts it: all the line that says the default
/// needs of the table, so that a [`Settled`] stays small enough to be copied about.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Defaulted {
    budget: ReasoningBudget,
    top_is_no_cap: bool,
    /// Whether the engine takes a budget by a kept fact and not by its entry.
    from_kept: bool,
}

impl Settled {
    /// The render settings a new session is made with, when the ask is in the header.
    ///
    /// # Errors
    ///
    /// [`Failure::SessionEffort`] when the constant settings are refused, which is a defect.
    pub(crate) fn settings(self) -> Result<Option<RenderSettings>, Failure> {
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
    /// `reasoning_budget` is asked for [`DEFAULT_LEVEL`] by `budgets`, and any other asks for nothing.
    fn by_default(self, budgets: Budgets, from_kept: bool) -> Self {
        if self.declared.field != Some(EffortField::ReasoningBudget) {
            return self;
        }
        Self {
            reasoning: Reasoning {
                budget: Some(budgets.of(DEFAULT_LEVEL)),
                ..Reasoning::default()
            },
            defaulted: Some(Defaulted {
                budget: budgets.of(DEFAULT_LEVEL),
                top_is_no_cap: budgets.of(ReasoningEffort::Max) == ReasoningBudget::Unbounded,
                from_kept,
            }),
            ..self
        }
    }

    /// What the settled ask is, in words a row says.
    pub(crate) fn says(self) -> String {
        if self.template_off {
            return if self.declared.field == Some(EffortField::ReasoningBudget) {
                "off as `enable_thinking: false` in a session's first header, so a move does not apply it".to_owned()
            } else {
                "off through `template_kwargs`, which a session's first header holds, so a move does not apply it".to_owned()
            };
        }
        words(self.reasoning)
    }

    /// The line that says the engine's default is what the requests carry, with what lifts it: `None` where the ask was
    /// the person's and where the budget of the default is no cap.
    pub(crate) fn default_line(self) -> Option<String> {
        let defaulted = self.defaulted?;
        let ReasoningBudget::Tokens(tokens) = defaulted.budget else {
            return None;
        };
        let lifts = if defaulted.top_is_no_cap {
            "lifts it"
        } else {
            "raises it"
        };
        let because = if defaulted.from_kept {
            ", as this engine's saved facts say it takes a budget"
        } else {
            ""
        };
        Some(format!(
            "thinking capped at {tokens} tokens (effort {}{because}); --effort {} {lifts}",
            DEFAULT_LEVEL.word(),
            ReasoningEffort::Max.word()
        ))
    }
}

/// Why an ask is refused: the text the file's key and the flag are refused with.
#[derive(Clone, Copy)]
enum Refusal {
    NoField,
    NoLevels,
    NotListed,
    OffOfALevelField,
    LevelOfASwitch,
}

impl Refusal {
    /// Why the file's key is refused.
    const fn why(self) -> &'static str {
        match self {
            Self::NoField => {
                "asks for an effort of an engine that declares no `effort_field`: set it in the engine's entry (reasoning_effort, thinking, template_kwargs or reasoning_budget), or, for a server whose /props declares a reasoning_budget, keep that with `tongs doctor --save`"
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
            Self::NoField => {
                "a value the engine's entry declares it takes, and this engine declares no `effort_field`: set it (reasoning_effort, thinking, template_kwargs or reasoning_budget) in the engine's entry in the config file (a start by --endpoint alone has none: name an engine with --engine), or, for a server whose /props declares a reasoning_budget, keep that with `tongs doctor --save`, or leave --effort out"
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
) -> Result<Settled, Refusal> {
    let mut settled = Settled {
        declared,
        asked: true,
        ..Settled::default()
    };
    match (effort, declared.field) {
        (_, None) => return Err(Refusal::NoField),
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
}

impl Ask {
    /// What `resolved` asks, and what its engine's entry declares.
    pub(crate) fn of(resolved: &Resolved) -> Self {
        Self {
            effort: resolved.effort.clone(),
            field: resolved.effort_field,
            levels: resolved.effort_levels.clone(),
            budgets: resolved.effort_budgets,
        }
    }

    /// Whether the entry declares no field for an effort that was asked, which a thinking budget the engine's kept facts
    /// say it takes would still take: the refusal waits for the connect that reads them.
    pub(crate) const fn waits_for_facts(&self) -> bool {
        self.field.is_none() && self.effort.is_some()
    }

    /// What the session's requests ask for, held to what the engine is declared to take: by its entry, or, where the entry
    /// declares no `effort_field`, by the thinking budget its kept facts say it takes (`kept`). The entry wins. A value the
    /// engine does not declare is refused: a flag's as [`ArgError::BadValue`], the file's as the file's own bad value.
    ///
    /// # Errors
    ///
    /// [`Failure::Args`] for a flag's value the engine does not declare, [`Failure::ConfigFile`] for the file's.
    pub(crate) fn settle(&self, kept: Option<ThinkingBudget>) -> Result<Settled, Failure> {
        let by_fact = self.field.is_none().then_some(kept).flatten();
        let field = self.field.or(by_fact.map(EffortField::kept));
        let declared = Declared::of(field, &self.levels);
        let Some((effort, origin)) = &self.effort else {
            return Ok(
                Settled::declaring(field, &self.levels).by_default(self.budgets, by_fact.is_some())
            );
        };
        express(*effort, declared, &self.levels, self.budgets).map_err(|refusal| match origin {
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
    Ask::of(resolved).settle(None)
}

/// Why a session started with thinking off in its first header is not given a budget: the server ignores a budget on a
/// prompt that has no thought to cap, so a request that carried one would say what it does not do.
const HEADER_OFF_BUDGET: &str =
    "this session was started with thinking off, in its first header, which a budget does not lift";

/// Whether the session's first header holds thinking off, for a settled ask that can meet it: only an engine that takes
/// `reasoning_budget`, or asks for `off` in the header, has a request whose meaning the header changes.
fn header_off_matters(session: &Session, settled: Settled) -> Result<bool, SessionError> {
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
pub(crate) fn apply(session: &Session, settled: Settled) -> Result<(), Failure> {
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
        settled.reasoning
    } else if carried == Reasoning::default() {
        if settled.defaulted.is_some() && !header_off {
            settled.reasoning
        } else {
            carried
        }
    } else if settled.declared.takes(carried) {
        carried
    } else {
        return Err(Failure::SessionEffort {
            name: "session_effort_not_taken",
            why: format!(
                "the session's last request asked for {}, which this engine's entry does not declare it takes — pass `--effort` for one it does, or use the engine the session ran on",
                words(carried)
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
pub(crate) fn carry(session: &Session, settled: Settled) -> Result<Option<String>, SessionError> {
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
            settled.reasoning
        };
        (reasoning, row)
    } else if carried == Reasoning::default() {
        let reasoning = if settled.defaulted.is_some() && !header_off {
            settled.reasoning
        } else {
            carried
        };
        (reasoning, None)
    } else if settled.declared.takes(carried) {
        (carried, None)
    } else {
        let row = format!(
            "session_effort_not_taken: this session's last request asked for {}, which this engine's entry does not declare it takes, so its requests ask for none",
            words(carried)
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

/// The line that says an engine's default is in force for `session`: its next request carries the budget `settled` made the
/// default, and not another a reopened session brought with it. `None` where the ask was a person's or the session
/// carries its own.
///
/// # Errors
///
/// [`SessionError::Busy`] when a call of the session is running, which a session just opened or reopened has none.
pub(crate) fn default_row(
    session: &Session,
    settled: Settled,
) -> Result<Option<String>, SessionError> {
    if settled.defaulted.is_none() || session.reasoning()? != settled.reasoning {
        return Ok(None);
    }
    Ok(settled.default_line())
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
fn words(reasoning: Reasoning) -> String {
    let mut parts = Vec::new();
    if let Some(level) = reasoning.effort {
        parts.push(format!("`reasoning_effort` {}", level.word()));
    }
    if reasoning.thinking.is_some() {
        parts.push("`thinking` disabled".to_owned());
    }
    if let Some(budget) = reasoning.budget {
        parts.push(format!("`reasoning_budget` {}", budget.wire()));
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
                    Budgets::standard()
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
        assert!(listing.takes(high) && listing.takes(Reasoning::default()));
        assert!(
            !listing.takes(off),
            "a switch is not taken by a level field"
        );
        assert!(!declared(Some(EffortField::ReasoningEffort), &[ReasoningEffort::Low]).takes(high));
        assert!(declared(Some(EffortField::Thinking), &[]).takes(off));
        assert!(
            !declared(None, &[]).takes(high),
            "an engine that declares nothing takes no carried effort"
        );
        assert!(declared(None, &[]).takes(Reasoning::default()));
        let budgeted = declared(Some(EffortField::ReasoningBudget), &[]);
        assert!(budgeted.takes(capped) && budgeted.takes(Reasoning::default()));
        for other in [
            Some(EffortField::ReasoningEffort),
            Some(EffortField::Thinking),
            Some(EffortField::TemplateKwargs),
            None,
        ] {
            assert!(
                !declared(other, &[ReasoningEffort::High]).takes(capped),
                "a budget is taken only by the declaration that sends it, not by {other:?}"
            );
        }
        assert!(
            !budgeted.takes(high) && !budgeted.takes(off),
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
                && words(capped(4096)) == "`reasoning_budget` 4096"
                && words(Reasoning {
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
                Settled::declaring(field, &[ReasoningEffort::Low, ReasoningEffort::High]),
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
            Some("thinking capped at 4096 tokens (effort medium); --effort max lifts it")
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
            Some("thinking capped at 6000 tokens (effort medium); --effort max raises it")
        );
    }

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
        let kept = Some(ThinkingBudget::PerRequest);
        let high = Some((Effort::Level(ReasoningEffort::High), Origin::Flag));
        let by_fact = ask_of(None, high.clone()).settle(kept).unwrap();
        assert_eq!(by_fact.reasoning, capped(16_384), "a level is its tokens");
        assert!(by_fact.defaulted.is_none(), "an asked level is no default");

        let by_default = ask_of(None, None).settle(kept).unwrap();
        assert_eq!(by_default.reasoning, capped(4096), "no effort set: medium");
        assert_eq!(
            by_default.default_line().as_deref(),
            Some(
                "thinking capped at 4096 tokens (effort medium, as this engine's saved facts say it takes a budget); --effort max lifts it"
            ),
            "the line says the engine takes a budget by its facts, which the entry did not say"
        );
        let by_entry = ask_of(Some(EffortField::ReasoningBudget), None)
            .settle(kept)
            .unwrap();
        assert_eq!(
            by_entry.default_line().as_deref(),
            Some("thinking capped at 4096 tokens (effort medium); --effort max lifts it"),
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
        assert!(ask_of(None, high).settle(None).is_err());
        assert_eq!(
            ask_of(None, None).settle(None).unwrap().reasoning,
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
            EffortField::ReasoningBudget
        );
    }

    #[test]
    fn the_constant_render_settings_are_an_object() {
        assert!(RenderSettings::from_json(TEMPLATE_OFF).is_ok());
    }
}
