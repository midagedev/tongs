mod file;

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;

use crate::engine::EngineId;
use crate::entry::FactSource;
use crate::units::{Millis, Tokens};

pub use file::{FACT_FILE_VERSION, FactFileError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PositiveTokens(NonZeroU64);

impl PositiveTokens {
    #[must_use]
    pub const fn new(tokens: Tokens) -> Option<Self> {
        match NonZeroU64::new(tokens.get()) {
            Some(count) => Some(Self(count)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> Tokens {
        Tokens::new(self.0.get())
    }
}

impl fmt::Display for PositiveTokens {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReuseModel {
    LiveAppend { slack: PositiveTokens },
    Checkpoints { grid: Grid },
    Whole,
    Granular { min: Tokens, step: PositiveTokens },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Grid {
    MessageStarts,
    Doubling { first: PositiveTokens },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Form {
    LiveAppend,
    MessageStarts,
    Doubling,
    Whole,
    Granular,
}

impl Form {
    const ALL: [Self; 5] = [
        Self::LiveAppend,
        Self::MessageStarts,
        Self::Doubling,
        Self::Whole,
        Self::Granular,
    ];

    fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|form| form.name() == name)
    }

    const fn name(self) -> &'static str {
        match self {
            Self::LiveAppend => "live-append",
            Self::MessageStarts => "message-starts",
            Self::Doubling => "doubling",
            Self::Whole => "whole",
            Self::Granular => "granular",
        }
    }

    fn listed() -> String {
        let mut text = String::new();
        for (at, form) in Self::ALL.iter().enumerate() {
            let before = match at {
                0 => "",
                last if last + 1 == Self::ALL.len() => " or ",
                _ => ", ",
            };
            text.push_str(before);
            text.push_str(form.written());
        }
        text
    }

    const fn written(self) -> &'static str {
        match self {
            Self::LiveAppend => "live-append:SLACK",
            Self::MessageStarts => "message-starts",
            Self::Doubling => "doubling:FIRST",
            Self::Whole => "whole",
            Self::Granular => "granular:MIN:STEP",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FactError {
    #[error(
        "unknown_reuse: `{given}` is not a reuse model — pass {}",
        Form::listed()
    )]
    UnknownReuse { given: String },
    #[error(
        "reuse_arity: `{given}` gives {count} numbers; {form} takes {takes} — write it as {form}"
    )]
    ReuseArity {
        given: String,
        count: usize,
        takes: usize,
        form: &'static str,
    },
    #[error(
        "reuse_number: {field} `{text}` in `{given}` is not a whole number of tokens — write it as decimal digits, as \
         in {form}"
    )]
    ReuseNumber {
        given: String,
        field: &'static str,
        text: String,
        form: &'static str,
    },
    #[error("reuse_zero: {field} in `{given}` is 0 — {form} needs {field} of at least 1")]
    ReuseZero {
        given: String,
        field: &'static str,
        form: &'static str,
    },
}

impl FromStr for ReuseModel {
    type Err = FactError;

    fn from_str(given: &str) -> Result<Self, FactError> {
        let (name, texts) = match given.split_once(':') {
            Some((name, numbers)) => (name, numbers.split(':').collect()),
            None => (given, Vec::new()),
        };
        let Some(form) = Form::named(name) else {
            return Err(FactError::UnknownReuse {
                given: given.to_owned(),
            });
        };
        let reading = Reading {
            given,
            form,
            texts: &texts,
        };
        Ok(match form {
            Form::LiveAppend => {
                let [slack] = reading.texts()?;
                Self::LiveAppend {
                    slack: reading.positive("SLACK", slack)?,
                }
            }
            Form::MessageStarts => {
                let [] = reading.texts()?;
                Self::Checkpoints {
                    grid: Grid::MessageStarts,
                }
            }
            Form::Doubling => {
                let [first] = reading.texts()?;
                Self::Checkpoints {
                    grid: Grid::Doubling {
                        first: reading.positive("FIRST", first)?,
                    },
                }
            }
            Form::Whole => {
                let [] = reading.texts()?;
                Self::Whole
            }
            Form::Granular => {
                let [min, step] = reading.texts()?;
                Self::Granular {
                    min: reading.count("MIN", min)?,
                    step: reading.positive("STEP", step)?,
                }
            }
        })
    }
}

struct Reading<'a> {
    given: &'a str,
    form: Form,
    texts: &'a [&'a str],
}

impl<'a> Reading<'a> {
    fn texts<const N: usize>(&self) -> Result<[&'a str; N], FactError> {
        <[&str; N]>::try_from(self.texts).map_err(|_| FactError::ReuseArity {
            given: self.given.to_owned(),
            count: self.texts.len(),
            takes: N,
            form: self.form.written(),
        })
    }

    fn count(&self, field: &'static str, text: &str) -> Result<Tokens, FactError> {
        let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
        match text.parse::<u64>() {
            Ok(count) if digits => Ok(Tokens::new(count)),
            Ok(_) | Err(_) => Err(FactError::ReuseNumber {
                given: self.given.to_owned(),
                field,
                text: text.to_owned(),
                form: self.form.written(),
            }),
        }
    }

    fn positive(&self, field: &'static str, text: &str) -> Result<PositiveTokens, FactError> {
        PositiveTokens::new(self.count(field, text)?).ok_or_else(|| FactError::ReuseZero {
            given: self.given.to_owned(),
            field,
            form: self.form.written(),
        })
    }
}

impl ReuseModel {
    const fn form(&self) -> Form {
        match self {
            Self::LiveAppend { .. } => Form::LiveAppend,
            Self::Checkpoints {
                grid: Grid::MessageStarts,
            } => Form::MessageStarts,
            Self::Checkpoints {
                grid: Grid::Doubling { .. },
            } => Form::Doubling,
            Self::Whole => Form::Whole,
            Self::Granular { .. } => Form::Granular,
        }
    }
}

impl fmt::Display for ReuseModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = self.form().name();
        match self {
            Self::LiveAppend { slack } => write!(f, "{name}:{slack}"),
            Self::Checkpoints {
                grid: Grid::MessageStarts,
            }
            | Self::Whole => f.write_str(name),
            Self::Checkpoints {
                grid: Grid::Doubling { first },
            } => write!(f, "{name}:{first}"),
            Self::Granular { min, step } => write!(f, "{name}:{}:{step}", min.get()),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ThinkingBudget {
    PerRequest,
    Refused,
}

impl ThinkingBudget {
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::PerRequest => "request",
            Self::Refused => "refused",
        }
    }

    #[must_use]
    pub fn named(word: &str) -> Option<Self> {
        [Self::PerRequest, Self::Refused]
            .into_iter()
            .find(|budget| budget.word() == word)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Echo {
    pub short_by: Tokens,
    pub past_reasoning: PastReasoning,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PastReasoning {
    #[default]
    Rendered,
    Dropped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tenancy {
    Exclusive,
    #[default]
    Shared,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact<T> {
    pub value: T,
    pub source: FactSource,
}

impl<T> Fact<T> {
    #[must_use]
    pub const fn configured(value: T) -> Self {
        Self {
            value,
            source: FactSource::Configured,
        }
    }

    #[must_use]
    pub fn declared(value: T, route: &str) -> Self {
        Self {
            value,
            source: FactSource::Declared {
                route: route.to_owned(),
            },
        }
    }

    #[must_use]
    pub fn probed(value: T, requests: u32, server_version: &str) -> Self {
        Self {
            value,
            source: FactSource::Probed {
                requests,
                server_version: server_version.to_owned(),
            },
        }
    }

    #[must_use]
    pub const fn default_value(value: T) -> Self {
        Self {
            value,
            source: FactSource::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrefillRate(NonZeroU64);

impl PrefillRate {
    #[must_use]
    pub const fn per_second(tokens: Tokens) -> Option<Self> {
        match NonZeroU64::new(tokens.get()) {
            Some(rate) => Some(Self(rate)),
            None => None,
        }
    }

    #[must_use]
    pub const fn get(self) -> Tokens {
        Tokens::new(self.0.get())
    }

    #[must_use]
    pub fn time(self, tokens: Tokens) -> Millis {
        let millis = u128::from(tokens.get())
            .saturating_mul(1_000)
            .div_ceil(u128::from(self.0.get()));
        Millis::new(u64::try_from(millis).unwrap_or(u64::MAX))
    }
}

impl fmt::Display for PrefillRate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} tokens/s", self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineFacts {
    pub reuse: Option<Fact<ReuseModel>>,
    pub echo: Fact<Echo>,
    pub tenancy: Fact<Tenancy>,
    pub prefill: Option<Fact<PrefillRate>>,
    pub budget: Option<Fact<ThinkingBudget>>,
}

impl Default for EngineFacts {
    fn default() -> Self {
        Self {
            reuse: None,
            echo: Fact::default_value(Echo::default()),
            tenancy: Fact::default_value(Tenancy::default()),
            prefill: None,
            budget: None,
        }
    }
}

impl EngineFacts {
    pub fn from_flags(reuse: Option<&str>, tenancy: Option<Tenancy>) -> Result<Self, FactError> {
        let mut facts = Self::default();
        if let Some(reuse) = reuse {
            facts.reuse = Some(Fact::configured(reuse.parse()?));
            facts.echo = Fact::configured(Echo::default());
        }
        if let Some(tenancy) = tenancy {
            facts.tenancy = Fact::configured(tenancy);
        }
        Ok(facts)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    engines: BTreeMap<EngineId, EngineFacts>,
    none: EngineFacts,
}

impl Facts {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, engine: EngineId, facts: EngineFacts) {
        self.engines.insert(engine, facts);
    }

    #[must_use]
    pub fn get(&self, engine: &EngineId) -> &EngineFacts {
        self.engines.get(engine).unwrap_or(&self.none)
    }
}

#[cfg(test)]
mod rate_tests {
    use super::*;

    #[test]
    fn a_rate_turns_tokens_into_whole_milliseconds_rounded_up() {
        let rate = PrefillRate::per_second(Tokens::new(460)).unwrap();
        assert_eq!(
            rate.time(Tokens::new(8_192)),
            Millis::new(17_809),
            "8,192 tokens at 460 tokens/s take 17.8087 s, rounded up to the millisecond"
        );
        assert_eq!(
            rate.time(Tokens::new(0)),
            Millis::new(0),
            "nothing to read takes no time"
        );
        assert_eq!(
            PrefillRate::per_second(Tokens::new(1))
                .unwrap()
                .time(Tokens::new(u64::MAX)),
            Millis::new(u64::MAX),
            "a time past u64 milliseconds saturates rather than wraps"
        );
        assert!(
            PrefillRate::per_second(Tokens::new(0)).is_none(),
            "a rate of zero is refused: there is nothing to divide by"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn positive(n: u64) -> PositiveTokens {
        PositiveTokens::new(Tokens::new(n)).unwrap()
    }

    fn cases() -> [(&'static str, ReuseModel); 6] {
        [
            (
                "live-append:1",
                ReuseModel::LiveAppend { slack: positive(1) },
            ),
            (
                "message-starts",
                ReuseModel::Checkpoints {
                    grid: Grid::MessageStarts,
                },
            ),
            (
                "doubling:512",
                ReuseModel::Checkpoints {
                    grid: Grid::Doubling {
                        first: positive(512),
                    },
                },
            ),
            ("whole", ReuseModel::Whole),
            (
                "granular:1024:128",
                ReuseModel::Granular {
                    min: Tokens::new(1024),
                    step: positive(128),
                },
            ),
            (
                "granular:0:1",
                ReuseModel::Granular {
                    min: Tokens::new(0),
                    step: positive(1),
                },
            ),
        ]
    }

    #[test]
    fn every_form_reads_and_writes_back() {
        for (text, model) in cases() {
            assert_eq!(
                text.parse::<ReuseModel>(),
                Ok(model),
                "`{text}` is --reuse's grammar for {model:?}"
            );
            assert_eq!(
                model.to_string(),
                text,
                "a model writes the grammar it reads"
            );
        }
    }

    #[test]
    fn a_value_off_the_grammar_fails_by_name() {
        let cases = [
            ("", "unknown_reuse"),
            ("LIVE-APPEND:1", "unknown_reuse"),
            ("prefix", "unknown_reuse"),
            ("live-append", "reuse_arity"),
            ("live-append:1:2", "reuse_arity"),
            ("whole:3", "reuse_arity"),
            ("granular:1024", "reuse_arity"),
            ("live-append:", "reuse_number"),
            ("live-append:+1", "reuse_number"),
            ("live-append:-1", "reuse_number"),
            ("live-append: 1", "reuse_number"),
            ("doubling:99999999999999999999", "reuse_number"),
            ("granular:x:1", "reuse_number"),
            ("live-append:0", "reuse_zero"),
            ("doubling:0", "reuse_zero"),
            ("granular:1024:0", "reuse_zero"),
        ];
        for (text, name) in cases {
            let error = text.parse::<ReuseModel>().unwrap_err();
            assert!(
                error.to_string().starts_with(&format!("{name}: ")),
                "`{text}` fails as {name}, not as `{error}`"
            );
            assert!(
                error.to_string().contains(" — "),
                "every refusal names its next step: `{error}`"
            );
        }
    }

    #[test]
    fn a_value_off_the_grammar_fails_in_these_words() {
        let tail =
            "pass live-append:SLACK, message-starts, doubling:FIRST, whole or granular:MIN:STEP";
        let cases = [
            (
                "",
                format!("unknown_reuse: `` is not a reuse model — {tail}"),
            ),
            (
                "live-append",
                "reuse_arity: `live-append` gives 0 numbers; live-append:SLACK takes 1 — write it as live-append:SLACK"
                    .to_owned(),
            ),
            (
                "whole:",
                "reuse_arity: `whole:` gives 1 numbers; whole takes 0 — write it as whole".to_owned(),
            ),
            (
                "granular:x",
                "reuse_arity: `granular:x` gives 1 numbers; granular:MIN:STEP takes 2 — write it as granular:MIN:STEP"
                    .to_owned(),
            ),
            (
                "live-append:+1",
                "reuse_number: SLACK `+1` in `live-append:+1` is not a whole number of tokens — write it as decimal digits, as in live-append:SLACK"
                    .to_owned(),
            ),
            (
                "granular:x:0",
                "reuse_number: MIN `x` in `granular:x:0` is not a whole number of tokens — write it as decimal digits, as in granular:MIN:STEP"
                    .to_owned(),
            ),
            (
                "granular:1:y",
                "reuse_number: STEP `y` in `granular:1:y` is not a whole number of tokens — write it as decimal digits, as in granular:MIN:STEP"
                    .to_owned(),
            ),
            (
                "doubling:0",
                "reuse_zero: FIRST in `doubling:0` is 0 — doubling:FIRST needs FIRST of at least 1"
                    .to_owned(),
            ),
            (
                "granular:0:0",
                "reuse_zero: STEP in `granular:0:0` is 0 — granular:MIN:STEP needs STEP of at least 1"
                    .to_owned(),
            ),
        ];
        for (text, words) in cases {
            assert_eq!(
                text.parse::<ReuseModel>().unwrap_err().to_string(),
                words,
                "`{text}` is refused in these words"
            );
        }
    }

    #[test]
    fn the_forms_are_listed_as_the_errors_print_them_and_each_has_a_case() {
        assert_eq!(
            Form::listed(),
            "live-append:SLACK, message-starts, doubling:FIRST, whole or granular:MIN:STEP",
            "the unknown-reuse error lists every form, written, in the list's order, the last after `or`"
        );
        for form in Form::ALL {
            assert!(
                cases().iter().any(|(_, model)| model.form() == form),
                "{form:?} has a value in `cases`, so a form added to the list is read and written back by a test"
            );
            assert_eq!(
                Form::named(form.name()),
                Some(form),
                "a form is found by its own name"
            );
            assert!(
                form.written().starts_with(form.name()),
                "a form is written from its name: {}",
                form.written()
            );
        }
        for (text, model) in cases() {
            assert!(
                Form::ALL.contains(&model.form()),
                "`{text}` is written in a form the list holds: a variant left out of `Form::ALL` is never read"
            );
        }
    }

    #[test]
    fn a_form_takes_and_names_the_numbers_it_is_written_with() {
        for form in Form::ALL {
            let fields: Vec<&str> = form.written().split(':').skip(1).collect();
            let name = form.name();
            let ones = vec!["1"; fields.len()];
            let right = std::iter::once(name)
                .chain(ones.iter().copied())
                .collect::<Vec<_>>()
                .join(":");
            assert_eq!(
                right.parse::<ReuseModel>().map(|model| model.form()),
                Ok(form),
                "`{right}` gives the numbers {form:?} is written with and reads as it"
            );
            let more = format!("{right}:1");
            assert_eq!(
                more.parse::<ReuseModel>(),
                Err(FactError::ReuseArity {
                    given: more.clone(),
                    count: fields.len() + 1,
                    takes: fields.len(),
                    form: form.written(),
                }),
                "one number more than {form:?} is written with is an arity error naming its form"
            );
            for (at, field) in fields.iter().enumerate() {
                let mut texts = ones.clone();
                if let Some(text) = texts.get_mut(at) {
                    *text = "x";
                }
                let bad = std::iter::once(name)
                    .chain(texts.iter().copied())
                    .collect::<Vec<_>>()
                    .join(":");
                assert!(
                    matches!(
                        bad.parse::<ReuseModel>(),
                        Err(FactError::ReuseNumber { field: named, .. }) if named == *field
                    ),
                    "`{bad}` names the {at}th number of {form:?} as {field}"
                );
            }
        }
    }

    #[test]
    fn the_flags_configure_reuse_echo_and_tenancy() {
        let none = EngineFacts::from_flags(None, None).unwrap();
        assert_eq!(
            none,
            EngineFacts::default(),
            "no flag leaves every fact at its default"
        );
        assert_eq!(
            none.tenancy.value,
            Tenancy::Shared,
            "the host must say tongs is alone"
        );

        let both =
            EngineFacts::from_flags(Some("live-append:2"), Some(Tenancy::Exclusive)).unwrap();
        assert_eq!(
            both.reuse,
            Some(Fact::configured(ReuseModel::LiveAppend {
                slack: positive(2)
            })),
            "--reuse configures the model"
        );
        assert_eq!(
            both.echo,
            Fact::configured(Echo {
                short_by: Tokens::new(0),
                past_reasoning: PastReasoning::Rendered,
            }),
            "--reuse also configures the echo: short_by 0, past reasoning rendered (design §11.2)"
        );
        assert_eq!(
            both.tenancy,
            Fact::configured(Tenancy::Exclusive),
            "--exclusive configures exclusive tenancy"
        );
        assert!(
            EngineFacts::from_flags(Some("live-append:0"), None).is_err(),
            "a bad --reuse is refused, not ignored"
        );
    }

    #[test]
    fn an_engine_without_facts_reads_the_defaults() {
        let id = |model: &str| EngineId {
            backend: "b".into(),
            served_model: crate::engine::ModelName::new(model),
            fingerprint: "f".into(),
        };
        let mut facts = Facts::new();
        let exclusive = EngineFacts::from_flags(Some("whole"), Some(Tenancy::Exclusive)).unwrap();
        facts.set(id("a"), exclusive.clone());
        assert_eq!(
            facts.get(&id("a")),
            &exclusive,
            "facts are kept by EngineId"
        );
        assert_eq!(
            facts.get(&id("b")),
            &EngineFacts::default(),
            "another engine has none"
        );
    }
}
