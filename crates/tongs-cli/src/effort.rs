mod learn;

use std::fmt;

use tongs_core::engine::openai::Declaration;
use tongs_core::entry::FactSource;
use tongs_core::facts::{Fact, ThinkingBudget};
use tongs_core::probe::{AskAgain, BudgetAsked, NoAnswer};
use tongs_core::run::{Session, SessionError};
use tongs_core::wire::{
    BudgetField, ExtraFields, Reasoning, ReasoningBudget, ReasoningEffort, RenderSettings, Thinking,
};

pub(crate) use learn::{handle, learn, learn_while_busy};

use crate::args::ArgError;
use crate::config::{self, Origin, Resolved};
use crate::exit::Exit;
use crate::failure::{EffortUnsettled, Failure, of_status};

const TEMPLATE_OFF: &str = r#"{"enable_thinking":false}"#;

pub(crate) fn asked_budget_words(budget: ReasoningBudget, field: &str) -> String {
    match budget {
        ReasoningBudget::Tokens(tokens) => format!("asked for a budget of {tokens} via {field}"),
        ReasoningBudget::Unbounded => format!("asked for an unbounded budget (-1) via {field}"),
    }
}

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

// PIN(2026-12-12): `medium`, 4096 tokens: of the two budgets the first measurement above tried, the one that kept the most
// thought (anomalous first answers 1 of 8 against 2 of 8 for `low`, a gap n = 8 cannot rank); `off` was 0 of 8.
pub(crate) const DEFAULT_LEVEL: ReasoningEffort = ReasoningEffort::Medium;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NotIncreasing {
    pub(crate) lower: (ReasoningEffort, ReasoningBudget),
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

const fn below(lower: ReasoningBudget, higher: ReasoningBudget) -> bool {
    match (lower, higher) {
        (ReasoningBudget::Tokens(low), ReasoningBudget::Tokens(high)) => low < high,
        (ReasoningBudget::Tokens(_), ReasoningBudget::Unbounded) => true,
        (ReasoningBudget::Unbounded, _) => false,
    }
}

impl Budgets {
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

    fn each(self) -> [(ReasoningEffort, ReasoningBudget); 5] {
        ReasoningEffort::ALL.map(|level| (level, self.of(level)))
    }

    pub(crate) fn words(self) -> String {
        self.each()
            .iter()
            .map(|(level, budget)| format!("{} {}", level.word(), budget.wire()))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Effort {
    Off,
    Level(ReasoningEffort),
}

impl Effort {
    pub(crate) fn from_word(word: &str) -> Option<Self> {
        if word == "off" {
            return Some(Self::Off);
        }
        ReasoningEffort::from_word(word).map(Self::Level)
    }

    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Level(level) => level.word(),
        }
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EffortField {
    ReasoningEffort,
    Thinking,
    TemplateKwargs,
    ReasoningBudget,
}

impl EffortField {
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

    pub(crate) const fn word(self) -> &'static str {
        match self {
            Self::ReasoningEffort => "reasoning_effort",
            Self::Thinking => "thinking",
            Self::TemplateKwargs => "template_kwargs",
            Self::ReasoningBudget => "reasoning_budget",
        }
    }

    pub(crate) const fn kept(kept: ThinkingBudget) -> Option<Self> {
        match kept {
            ThinkingBudget::PerRequest => Some(Self::ReasoningBudget),
            ThinkingBudget::Refused => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Declared,
    Saved,
    Asked,
    AskedBefore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Turned {
    Before,
    Now(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Silence {
    OtherWord,
    NotAsked,
    NoAnswer(NoAnswer),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Declaring {
    Request,
    OtherWord,
    #[default]
    Nothing,
}

impl Declaring {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Learned {
    Takes(Source),
    Refused(Turned),
    Unknown(Silence),
}

impl Learned {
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

    pub(crate) const fn asked(asked: BudgetAsked) -> Self {
        match asked {
            BudgetAsked::Taken => Self::Takes(Source::Asked),
            BudgetAsked::Refused { status } => Self::Refused(Turned::Now(status)),
            BudgetAsked::NoAnswer(why) => Self::Unknown(Silence::NoAnswer(why)),
        }
    }

    const fn passing(self) -> Option<NoAnswer> {
        let Self::Unknown(Silence::NoAnswer(why)) = self else {
            return None;
        };
        match why {
            NoAnswer::Status(status) if !matches!(of_status(status), Exit::TryAgain) => None,
            NoAnswer::Status(_)
            | NoAnswer::QuotaSpent
            | NoAnswer::TimedOut
            | NoAnswer::Connect
            | NoAnswer::Stream => Some(why),
        }
    }

    pub(crate) const fn may_be_asked(self) -> bool {
        matches!(self, Self::Unknown(Silence::NotAsked))
    }

    const fn before_the_connect() -> Self {
        Self::Unknown(Silence::NotAsked)
    }

    const fn gap(self) -> Gap {
        match self {
            Self::Unknown(Silence::OtherWord) => Gap::OtherWord,
            Self::Unknown(Silence::NoAnswer(_)) => Gap::NoAnswer,
            Self::Refused(_) => Gap::Refused,
            Self::Unknown(Silence::NotAsked) | Self::Takes(_) => Gap::NotAsked,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum FieldFrom {
    #[default]
    Entry,
    Learned(Learned),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Gap {
    NotAsked,
    OtherWord,
    NoAnswer,
    Refused,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Declared {
    field: Option<EffortField>,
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Settled {
    pub(crate) reasoning: Reasoning,
    pub(crate) template_off: bool,
    pub(crate) asked: bool,
    pub(crate) defaulted: Option<Defaulted>,
    pub(crate) from: FieldFrom,
    pub(crate) extra_body: ExtraFields,
    budget_field: Option<BudgetField>,
    declared: Declared,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Defaulted {
    budget: ReasoningBudget,
    top_is_no_cap: bool,
}

impl Settled {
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

    pub(crate) fn budget_field_name(&self) -> &str {
        BudgetField::name_or_default(self.budget_field.as_ref())
    }
}

impl Settled {
    pub(crate) fn declaring(field: Option<EffortField>, levels: &[ReasoningEffort]) -> Self {
        Self {
            declared: Declared::of(field, levels),
            ..Self::default()
        }
    }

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

    pub(crate) fn default_line(&self) -> Option<String> {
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
        let via = if field == "reasoning_budget" {
            String::new()
        } else {
            format!(" via {field}")
        };
        Some(match self.from {
            FieldFrom::Learned(Learned::Takes(Source::Saved)) => {
                format!("budget {tokens}{via} ({level}, saved; --effort {top} {lifts})")
            }
            FieldFrom::Learned(Learned::Takes(Source::Declared)) => {
                format!("budget {tokens}{via} ({level}, /props; --effort {top} {lifts})")
            }
            FieldFrom::Learned(Learned::Takes(Source::Asked)) => {
                format!("thinking_budget_asked: {tokens}{via} ({level}, 2xx unconfirmed)")
            }
            FieldFrom::Learned(Learned::Takes(Source::AskedBefore)) => {
                format!("budget {tokens}{via} ({level}, 2xx unconfirmed; --effort {top} {lifts})")
            }
            FieldFrom::Entry | FieldFrom::Learned(Learned::Refused(_) | Learned::Unknown(_)) => {
                if via.is_empty() {
                    format!("budget {tokens} ({level}, unconfirmed; --effort {top} {lifts})")
                } else {
                    format!("budget {tokens}{via} ({level}, unconfirmed)")
                }
            }
        })
    }

    pub(crate) fn asked_line(&self) -> Option<String> {
        matches!(self.from, FieldFrom::Learned(Learned::Takes(Source::Asked))).then(|| {
            let field = self.budget_field_name();
            let via = if field == "reasoning_budget" {
                String::new()
            } else {
                format!(" via {field}")
            };
            match self.reasoning.budget {
                Some(ReasoningBudget::Tokens(tokens)) => {
                    format!("thinking_budget_asked: {tokens}{via} (2xx unconfirmed)")
                }
                Some(ReasoningBudget::Unbounded) => {
                    format!("thinking_budget_asked: unbounded{via} (2xx unconfirmed)")
                }
                None => format!("thinking_budget_asked: probed{via} (2xx unconfirmed)"),
            }
        })
    }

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

    pub(crate) fn budget_row(&self) -> Option<String> {
        self.default_line().or_else(|| self.unlearned_line())
    }
}

#[derive(Clone, Copy)]
enum Refusal {
    NoField(Gap),
    NoLevels,
    NotListed,
    OffOfALevelField,
    LevelOfASwitch,
}

impl Refusal {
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

#[derive(Clone, Debug)]
pub(crate) struct Ask {
    effort: Option<(Effort, Origin)>,
    field: Option<EffortField>,
    levels: Vec<ReasoningEffort>,
    budgets: Budgets,
    budget_field: Option<BudgetField>,
    extra_body: ExtraFields,
}

impl Ask {
    pub(crate) fn of(resolved: &Resolved) -> Self {
        Self {
            effort: resolved.effort.clone(),
            field: resolved.effort_field,
            levels: resolved.effort_levels.clone(),
            budgets: resolved.effort_budgets,
            budget_field: resolved.budget_field.clone(),
            extra_body: resolved.extra_body.clone(),
        }
    }

    pub(crate) const fn extra_body(&self) -> &ExtraFields {
        &self.extra_body
    }

    fn entry_field(&self) -> Option<EffortField> {
        self.field.or_else(|| {
            self.budget_field
                .as_ref()
                .map(|_| EffortField::ReasoningBudget)
        })
    }

    pub(crate) fn budget_field(&self) -> Option<&BudgetField> {
        self.budget_field.as_ref()
    }

    pub(crate) fn waits_for_facts(&self) -> bool {
        self.entry_field().is_none() && self.effort.is_some()
    }

    pub(crate) fn ends_if_unsettled(&self) -> bool {
        let silent = BudgetAsked::NoAnswer(NoAnswer::TimedOut);
        self.settle(Learned::asked(silent)).is_err()
    }

    pub(crate) fn default_budget(&self) -> ReasoningBudget {
        self.budgets.of(DEFAULT_LEVEL)
    }

    pub(crate) fn wants_a_budget(&self) -> bool {
        self.entry_field().is_none() && !matches!(self.effort, Some((Effort::Off, _)))
    }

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
                extra_body: self.extra_body.clone(),
                ..Settled::declaring(field, &self.levels).by_default(self.budgets, budget_field)
            });
        };
        if field.is_none()
            && let Some(asked) = learned.passing()
        {
            return Err(Failure::EffortUnsettled(EffortUnsettled {
                effort: effort.word(),
                origin: origin.clone(),
                asked,
            }));
        }
        express(
            *effort,
            declared,
            &self.levels,
            self.budgets,
            budget_field,
            learned.gap(),
        )
        .map(|settled| Settled {
            from,
            extra_body: self.extra_body.clone(),
            ..settled
        })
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

pub(crate) fn asked_again_words(again: &AskAgain) -> String {
    tongs_tui::retry_words(
        crate::chat::retry_why(again.cause),
        again.attempt,
        again.of,
        again.after.get(),
    )
}

pub(crate) fn settle(resolved: &Resolved) -> Result<Settled, Failure> {
    Ask::of(resolved).settle(Learned::before_the_connect())
}

const HEADER_OFF_BUDGET: &str =
    "this session was started with thinking off, in its first header, which a budget does not lift";

fn header_off_matters(session: &Session, settled: &Settled) -> Result<bool, SessionError> {
    if settled.template_off || settled.declared.field == Some(EffortField::ReasoningBudget) {
        header_is_off(session)
    } else {
        Ok(false)
    }
}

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
    } else if let FieldFrom::Learned(learned) = settled.from
        && let Some(asked) = learned.passing()
        && carried.budget.is_some()
    {
        return Err(Failure::SessionBudgetUnsettled { asked });
    } else {
        return Err(Failure::SessionEffort {
            name: "session_effort_not_taken",
            why: format!(
                "the session's last request asked for {}, which this engine's entry does not declare it takes — pass `--effort` for one it does, or use the engine the session ran on",
                words(&carried)
            ),
        });
    };
    shape(session, reasoning, &settled.extra_body).map_err(Failure::Open)
}

// WHY: the reopened session carries the last request's fields, of whichever entry sent it; this entry's budget and
// extra fields are checked against each other, so the carried ones leave before either is set.
pub(crate) fn shape(
    session: &Session,
    reasoning: Reasoning,
    extra_body: &ExtraFields,
) -> Result<(), SessionError> {
    session.set_extra_fields(ExtraFields::new())?;
    session.set_reasoning(reasoning)?;
    session.set_extra_fields(extra_body.clone())
}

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
    shape(session, reasoning, &settled.extra_body)?;
    Ok(row)
}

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

pub(crate) struct BudgetRows {
    pub(crate) fell_back: Option<String>,
    pub(crate) in_force: String,
}

// WHY: a budget the engine refused or did not answer for is a fallback, which stays in sight (R4); the others are in /config.
pub(crate) fn budget_rows(
    session: &Session,
    settled: &Settled,
) -> Result<BudgetRows, SessionError> {
    let row = default_row(session, settled)?;
    Ok(BudgetRows {
        fell_back: row.filter(|_| settled.unlearned_line().is_some()),
        in_force: sends_line(settled, &session.reasoning()?),
    })
}

// WHY: it is read off the fields a request of this session carries, not off the chat's own setting, which a reopened
// session need not follow.
pub(crate) fn sends_line(settled: &Settled, sent: &Reasoning) -> String {
    let Some(budget) = &sent.budget else {
        let beside = if settled.extra_body.is_empty() {
            ""
        } else {
            " beside the entry's `extra_body`"
        };
        return format!("no thinking budget is sent{beside}");
    };
    let own = (*sent == settled.reasoning).then_some(settled);
    if let Some(line) = own.and_then(Settled::default_line) {
        return line;
    }
    let via = match sent.budget_field_name() {
        "reasoning_budget" => String::new(),
        field => format!(" via {field}"),
    };
    match budget {
        ReasoningBudget::Tokens(tokens) => format!("budget {tokens}{via}"),
        ReasoningBudget::Unbounded => format!("budget unbounded{via}"),
    }
}

fn header_is_off(session: &Session) -> Result<bool, SessionError> {
    let settings = session.render_settings()?;
    Ok(settings.is_some_and(|text| {
        serde_json::from_str::<serde_json::Value>(text.as_json()).is_ok_and(|value| {
            value.get("enable_thinking") == Some(&serde_json::Value::Bool(false))
        })
    }))
}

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
                    from: field.map_or(FieldFrom::Learned(NOTHING_SAID), |_| FieldFrom::Entry),
                    ..Settled::declaring(field, &[ReasoningEffort::Low, ReasoningEffort::High])
                },
                "{field:?} sends nothing until an effort is set"
            );
            assert!(other.default_line().is_none());
        }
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
            Some("budget 4096 (medium, unconfirmed; --effort max lifts it)")
        );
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
            Some("budget 6000 (medium, unconfirmed; --effort max raises it)")
        );
        let strata = settle(&Resolved {
            budget_field: Some(BudgetField::new("reasoning_budget_tokens").unwrap()),
            ..Resolved::default()
        })
        .unwrap();
        assert_eq!(
            strata.default_line().as_deref(),
            Some("budget 4096 via reasoning_budget_tokens (medium, unconfirmed)")
        );
        assert_eq!(
            strata.reasoning.budget_field_name(),
            "reasoning_budget_tokens"
        );
    }

    const NOTHING_SAID: Learned = Learned::Unknown(Silence::NotAsked);

    fn ask_of(field: Option<EffortField>, effort: Option<(Effort, Origin)>) -> Ask {
        Ask::of(&Resolved {
            effort_field: field,
            effort,
            ..Resolved::default()
        })
    }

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
            Some("budget 4096 (medium, saved; --effort max lifts it)"),
            "the line says the engine takes a budget by its facts, which the entry did not say"
        );
        let by_entry = ask_of(Some(EffortField::ReasoningBudget), None)
            .settle(kept)
            .unwrap();
        assert_eq!(
            by_entry.default_line().as_deref(),
            Some("budget 4096 (medium, unconfirmed; --effort max lifts it)"),
            "an entry that declares the field says no more than it did before there were facts"
        );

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
        let engine = Origin::file(
            std::path::Path::new("config.json"),
            "engines.a.effort".to_owned(),
        );
        for origin in [Origin::Flag, engine] {
            let high = Some((Effort::Level(ReasoningEffort::High), origin));
            assert!(ask_of(None, high.clone()).ends_if_unsettled());
            assert!(!ask_of(Some(EffortField::ReasoningBudget), high).ends_if_unsettled());
        }
        assert!(!ask_of(None, None).ends_if_unsettled());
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

    fn kept(value: ThinkingBudget, source: FactSource) -> Fact<ThinkingBudget> {
        Fact { value, source }
    }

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
            Some("budget 4096 (medium, /props; --effort max lifts it)")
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

    #[test]
    fn a_budget_sent_because_the_field_was_not_refused_says_so_and_not_that_thinking_is_capped() {
        let now = ask_of(None, None)
            .settle(Learned::Takes(Source::Asked))
            .unwrap();
        assert_eq!(now.reasoning, capped(4096));
        let row = now.budget_row().unwrap();
        assert_eq!(
            row, "thinking_budget_asked: 4096 (medium, 2xx unconfirmed)",
            "{row}"
        );
        let before = ask_of(None, None)
            .settle(Learned::Takes(Source::AskedBefore))
            .unwrap();
        let row = before.budget_row().unwrap();
        assert_eq!(
            row, "budget 4096 (medium, 2xx unconfirmed; --effort max lifts it)",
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

    #[test]
    fn an_effort_a_server_could_not_settle_for_now_is_not_a_bad_value_wherever_it_was_written() {
        for (why, exit, said) in [
            (NoAnswer::Status(429), Exit::TryAgain, "answered 429"),
            (NoAnswer::Status(500), Exit::TryAgain, "answered 500"),
            (NoAnswer::TimedOut, Exit::TryAgain, "no answer in 10 s"),
            (NoAnswer::Stream, Exit::TryAgain, "the answer was cut"),
            (NoAnswer::Connect, Exit::Unavailable, "could not be reached"),
            (
                NoAnswer::QuotaSpent,
                Exit::Unavailable,
                "quota or balance is spent",
            ),
        ] {
            for (origin, asked_by) in [
                (Origin::Flag, "the effort `high` was asked for"),
                (
                    Origin::file(std::path::Path::new("config.json"), "effort".to_owned()),
                    "`effort` of config.json asks for the effort `high`",
                ),
            ] {
                let high = Some((Effort::Level(ReasoningEffort::High), origin));
                let failure = ask_of(None, high.clone())
                    .settle(Learned::asked(BudgetAsked::NoAnswer(why)))
                    .unwrap_err();
                assert_eq!(failure.exit(), exit, "{why:?}");
                let text = failure.to_string();
                assert!(
                    text.starts_with("effort_unsettled: ")
                        && text.contains(asked_by)
                        && text.contains(said)
                        && text.contains("set `effort_field`"),
                    "{why:?}: {text}"
                );
                assert!(
                    ask_of(Some(EffortField::ReasoningBudget), high)
                        .settle(Learned::Unknown(Silence::NoAnswer(why)))
                        .is_ok(),
                    "an entry that names its field rests on no answer"
                );
            }
        }
    }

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
                Learned::Unknown(Silence::NoAnswer(NoAnswer::Status(401))),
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
                row.contains("4096")
                    && row.contains("unconfirmed")
                    && row.chars().count() <= 66
                    && !row.contains("thinking capped")
                    && !row.contains("is sent with each request"),
                "{label} ({} cols): {row}",
                row.chars().count()
            );
        }
    }
}
