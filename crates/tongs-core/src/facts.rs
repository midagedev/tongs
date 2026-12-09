//! Facts (design §4.2, §4.3): what tongs knows about an engine, each with its source, keyed by [`EngineId`] and never
//! by a URL. M0 has configured facts only: a host passes them in its configuration ([`Facts`]), and the CLI's
//! `--reuse` and `--exclusive` make them through [`EngineFacts::from_flags`]. M1 keeps them per `EngineId` in the store
//! (a fact file, [`EngineFacts::to_file`], through [`crate::store::FactStore`]); a session reads the configured facts
//! over the stored ones ([`EngineFacts::over`]).
//!
//! Three facts back a floor ([`crate::outcome::verdict`]):
//!
//! - [`ReuseModel`]: how the engine's slot reuses the sequence it holds;
//! - [`Echo`]: how an answer sent back renders against how it was generated;
//! - [`Tenancy`]: whether tongs is the engine's only client.
//!
//! With no `reuse` fact there is no floor: tongs predicts nothing it cannot back (design §4.3).

mod file;

use std::collections::BTreeMap;
use std::fmt;
use std::num::NonZeroU64;
use std::str::FromStr;

use crate::engine::EngineId;
use crate::entry::FactSource;
use crate::units::{Millis, Tokens};

pub use file::{FACT_FILE_VERSION, FactFileError};

/// A token count of at least one: a slack, a checkpoint grid's first size, a hosted cache's step. Zero would make a
/// floor claim the whole prompt, loop forever or divide by zero, so the type refuses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PositiveTokens(NonZeroU64);

impl PositiveTokens {
    /// `tokens`, or `None` when it is zero.
    #[must_use]
    pub const fn new(tokens: Tokens) -> Option<Self> {
        match NonZeroU64::new(tokens.get()) {
            Some(count) => Some(Self(count)),
            None => None,
        }
    }

    /// The count.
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

/// How an engine reuses what it holds (design §4.3). The CLI writes each as `--reuse`'s grammar, which `Display`
/// writes and `FromStr` reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ReuseModel {
    /// The slot keeps its last sequence and re-reads at least `slack` tokens (`live-append:SLACK`).
    LiveAppend {
        /// The tokens re-read even when the request extends the held sequence: at least the last one.
        slack: PositiveTokens,
    },
    /// Reuse stops at a checkpoint of `grid` (`message-starts`, `doubling:FIRST`).
    Checkpoints {
        /// Where the checkpoints are.
        grid: Grid,
    },
    /// All or nothing: only a request that holds the whole held sequence reuses it (`whole`).
    Whole,
    /// A hosted cache: nothing under `min`, then whole steps (`granular:MIN:STEP`).
    Granular {
        /// The fewest tokens the cache reuses at all.
        min: Tokens,
        /// The size of each step above `min`.
        step: PositiveTokens,
    },
}

/// Where a checkpointing engine can restore from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Grid {
    /// At the start of every message.
    MessageStarts,
    /// At `first·2ⁱ` tokens (bloomery's host cache restores at 512 × 2ⁱ).
    Doubling {
        /// The first checkpoint.
        first: PositiveTokens,
    },
}

/// Each form of `--reuse`: its name, how it is written, and the names of its numbers.
const FORMS: [(&str, &str, &[&str]); 5] = [
    ("live-append", "live-append:SLACK", &["SLACK"]),
    ("message-starts", "message-starts", &[]),
    ("doubling", "doubling:FIRST", &["FIRST"]),
    ("whole", "whole", &[]),
    ("granular", "granular:MIN:STEP", &["MIN", "STEP"]),
];

/// The `--reuse` forms, as an error names them.
const ALL_FORMS: &str =
    "live-append:SLACK, message-starts, doubling:FIRST, whole or granular:MIN:STEP";

/// A `--reuse` value or a fact that is not one this build reads (design §11.2).
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FactError {
    /// The name before the first `:` is not a reuse model.
    #[error("unknown_reuse: `{given}` is not a reuse model — pass {ALL_FORMS}")]
    UnknownReuse {
        /// The value as given.
        given: String,
    },
    /// The model takes another count of numbers.
    #[error(
        "reuse_arity: `{given}` gives {count} numbers; {form} takes {takes} — write it as {form}"
    )]
    ReuseArity {
        /// The value as given.
        given: String,
        /// The numbers it gave.
        count: usize,
        /// The numbers the model takes.
        takes: usize,
        /// The model's form.
        form: &'static str,
    },
    /// A number is not a whole count of tokens.
    #[error(
        "reuse_number: {field} `{text}` in `{given}` is not a whole number of tokens — write it as decimal digits, as \
         in {form}"
    )]
    ReuseNumber {
        /// The value as given.
        given: String,
        /// Which number.
        field: &'static str,
        /// Its text.
        text: String,
        /// The model's form.
        form: &'static str,
    },
    /// A number that must be at least 1 is 0.
    #[error("reuse_zero: {field} in `{given}` is 0 — {form} needs {field} of at least 1")]
    ReuseZero {
        /// The value as given.
        given: String,
        /// Which number.
        field: &'static str,
        /// The model's form.
        form: &'static str,
    },
}

impl FromStr for ReuseModel {
    type Err = FactError;

    /// Reads `--reuse`'s grammar: `live-append:SLACK`, `message-starts`, `doubling:FIRST`, `whole` or
    /// `granular:MIN:STEP`, each number decimal digits; SLACK, FIRST and STEP at least 1.
    fn from_str(given: &str) -> Result<Self, FactError> {
        let mut parts = given.split(':');
        let name = parts.next().unwrap_or_default();
        let numbers: Vec<&str> = parts.collect();
        let Some(&(_, form, fields)) = FORMS.iter().find(|(known, _, _)| *known == name) else {
            return Err(FactError::UnknownReuse {
                given: given.to_owned(),
            });
        };
        if numbers.len() != fields.len() {
            return Err(FactError::ReuseArity {
                given: given.to_owned(),
                count: numbers.len(),
                takes: fields.len(),
                form,
            });
        }
        let mut counts = Vec::with_capacity(numbers.len());
        for (&text, &field) in numbers.iter().zip(fields) {
            counts.push(number(given, field, text, form)?);
        }
        let positive = |at: usize| -> Result<PositiveTokens, FactError> {
            let field = fields.get(at).copied().unwrap_or_default();
            counts
                .get(at)
                .copied()
                .and_then(PositiveTokens::new)
                .ok_or_else(|| FactError::ReuseZero {
                    given: given.to_owned(),
                    field,
                    form,
                })
        };
        Ok(match name {
            "live-append" => Self::LiveAppend {
                slack: positive(0)?,
            },
            "message-starts" => Self::Checkpoints {
                grid: Grid::MessageStarts,
            },
            "doubling" => Self::Checkpoints {
                grid: Grid::Doubling {
                    first: positive(0)?,
                },
            },
            "granular" => Self::Granular {
                min: counts.first().copied().unwrap_or_default(),
                step: positive(1)?,
            },
            // `FORMS` holds five names and the `find` above matched one of them; `whole` is the last.
            _ => Self::Whole,
        })
    }
}

/// One number of a `--reuse` value: decimal digits only (no sign, no space), within a `u64`.
fn number(
    given: &str,
    field: &'static str,
    text: &str,
    form: &'static str,
) -> Result<Tokens, FactError> {
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    match text.parse::<u64>() {
        Ok(count) if digits => Ok(Tokens::new(count)),
        Ok(_) | Err(_) => Err(FactError::ReuseNumber {
            given: given.to_owned(),
            field,
            text: text.to_owned(),
            form,
        }),
    }
}

impl fmt::Display for ReuseModel {
    /// Writes the model in `--reuse`'s grammar, which [`ReuseModel::from_str`] reads back.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LiveAppend { slack } => write!(f, "live-append:{slack}"),
            Self::Checkpoints {
                grid: Grid::MessageStarts,
            } => f.write_str("message-starts"),
            Self::Checkpoints {
                grid: Grid::Doubling { first },
            } => write!(f, "doubling:{first}"),
            Self::Whole => f.write_str("whole"),
            Self::Granular { min, step } => write!(f, "granular:{}:{step}", min.get()),
        }
    }
}

/// How an answer sent back renders, against the sequence the engine generated (design §4.3).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Echo {
    /// How many tokens fewer of a request's prompt a later request shares once the answer follows it: the
    /// generation prompt's tail that the sent-back answer renders differently.
    pub short_by: Tokens,
    /// Whether the template renders the reasoning of runs before the last user message.
    pub past_reasoning: PastReasoning,
}

/// What a template does with an earlier run's reasoning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PastReasoning {
    /// It renders it as sent.
    #[default]
    Rendered,
    /// It drops the reasoning of every run before the last user message, so adding a user message re-renders them.
    Dropped,
}

/// Whether tongs is the engine's only client (design §4.2). Only the host knows; no server declares it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Tenancy {
    /// tongs is the only client: a shortfall nobody named is a fact to doubt (`missed`).
    Exclusive,
    /// Others may use the engine and take its state: a shortfall nobody named is `unknown`. The default.
    #[default]
    Shared,
}

/// A fact's value and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fact<T> {
    /// The value.
    pub value: T,
    /// Its source: declared, probed, configured or the default.
    pub source: FactSource,
}

impl<T> Fact<T> {
    /// A value the host configured.
    #[must_use]
    pub const fn configured(value: T) -> Self {
        Self {
            value,
            source: FactSource::Configured,
        }
    }

    /// A value no source gave: the default.
    #[must_use]
    pub const fn default_value(value: T) -> Self {
        Self {
            value,
            source: FactSource::Default,
        }
    }
}

/// How fast an engine reads a prompt it did not keep: tokens a second, at least one (design §6.3: the slowest prefill
/// rate recorded for the `EngineId`). It turns a count of tokens to re-read into a time: the first-token limit's
/// allowance and the seconds a switch's price shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PrefillRate(NonZeroU64);

impl PrefillRate {
    /// `tokens` a second, or `None` for zero (an engine that reads nothing in a second has no rate to divide by).
    #[must_use]
    pub const fn per_second(tokens: Tokens) -> Option<Self> {
        match NonZeroU64::new(tokens.get()) {
            Some(rate) => Some(Self(rate)),
            None => None,
        }
    }

    /// The tokens read in one second.
    #[must_use]
    pub const fn get(self) -> Tokens {
        Tokens::new(self.0.get())
    }

    /// How long reading `tokens` takes at this rate, rounded up to the next millisecond; `u64::MAX` milliseconds when
    /// it does not fit.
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

/// The facts about one engine that back its floors and its times.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EngineFacts {
    /// The reuse model; `None` backs no floor.
    pub reuse: Option<Fact<ReuseModel>>,
    /// How an answer sent back renders.
    pub echo: Fact<Echo>,
    /// Whether tongs is the only client.
    pub tenancy: Fact<Tenancy>,
    /// The slowest prefill rate recorded for the engine; `None` gives no time to a count of tokens.
    pub prefill: Option<Fact<PrefillRate>>,
}

impl Default for EngineFacts {
    /// No reuse fact and no prefill rate; the echo `short_by 0` with past reasoning rendered, and shared tenancy, both
    /// by default.
    fn default() -> Self {
        Self {
            reuse: None,
            echo: Fact::default_value(Echo::default()),
            tenancy: Fact::default_value(Tenancy::default()),
            prefill: None,
        }
    }
}

impl EngineFacts {
    /// The facts the CLI's flags configure (design §11.2): `--reuse MODEL` sets the reuse model and, with it, the echo
    /// fact `short_by 0` with past reasoning rendered; `--exclusive` sets [`Tenancy::Exclusive`]. A flag not given
    /// leaves its fact at the default.
    ///
    /// # Errors
    ///
    /// The [`FactError`] of a `reuse` value that is not `--reuse`'s grammar.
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

/// Every engine's facts, by [`EngineId`]; an engine with none has [`EngineFacts::default`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Facts {
    /// The engines with facts of their own.
    engines: BTreeMap<EngineId, EngineFacts>,
    /// What an engine without its own facts has.
    none: EngineFacts,
}

impl Facts {
    /// No engine has facts of its own.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `engine`'s facts, replacing any it had.
    pub fn set(&mut self, engine: EngineId, facts: EngineFacts) {
        self.engines.insert(engine, facts);
    }

    /// `engine`'s facts, or the defaults when it has none of its own.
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

    #[test]
    fn every_form_reads_and_writes_back() {
        let cases = [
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
        ];
        for (text, model) in cases {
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
