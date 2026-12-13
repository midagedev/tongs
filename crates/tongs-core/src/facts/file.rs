//! The fact file (design §4.2, M1): one engine's facts as a store keeps them, shared by every session on that
//! engine (and by `tongs doctor --save`). One JSON object with its own version, the [`EngineId`] it is
//! about, and each fact with its source:
//!
//! ```json
//! {"v":1,"engine":{…},"reuse":{"value":"live-append:1","source":"configured"},
//!  "echo":{"value":{"short_by":0,"past_reasoning":"rendered"},"source":"default"},
//!  "tenancy":{"value":"shared","source":"default"},"prefill":{"value":460,"source":"configured"}}
//! ```
//!
//! `reuse` is written in `--reuse`'s grammar and `prefill` in tokens a second; either is absent when unknown. `budget` is
//! how the server takes a cap on thinking (`"request"`, or `"refused"` for a server that refused the field when asked),
//! written only when its `/props` declared one and `tongs doctor --save` kept it, or when a request that carried the
//! field was answered or refused and the start (or the doctor) kept what came of it. A file that does not read, is of another version or is about another engine is refused by name, never
//! read as defaults.

use serde::{Deserialize, Serialize};

use super::{
    Echo, EngineFacts, Fact, FactError, PastReasoning, PrefillRate, Tenancy, ThinkingBudget,
};
use crate::engine::EngineId;
use crate::entry::FactSource;
use crate::units::Tokens;

/// The fact file's version.
pub const FACT_FILE_VERSION: u32 = 1;

/// A fact file that cannot be read as the facts of the engine asked for.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FactFileError {
    /// The bytes are not a fact file.
    #[error(
        "unreadable: the bytes are not a fact file: {why} — probe the engine again to write it"
    )]
    Unreadable {
        /// The parser's words.
        why: String,
    },
    /// The file is of a version this build does not read.
    #[error(
        "fact_version: the fact file is version {found}; this build reads {FACT_FILE_VERSION} — probe the engine again \
         with this build"
    )]
    Version {
        /// The version written.
        found: u32,
    },
    /// The file is about another engine: two ids hashed to one name, or the file was copied.
    #[error(
        "other_engine: the fact file holds the facts of {found} — delete it; its name is shared by two engine ids"
    )]
    OtherEngine {
        /// The engine the file names.
        found: EngineId,
    },
    /// The reuse model is not in `--reuse`'s grammar.
    #[error("fact_reuse: the stored reuse model does not read ({source}) — probe the engine again")]
    Reuse {
        /// Why.
        #[source]
        source: FactError,
    },
    /// The prefill rate is 0 tokens a second.
    #[error("zero_rate: the stored prefill rate is 0 tokens a second — probe the engine again")]
    ZeroRate,
    /// The thinking budget is a word this build does not read.
    #[error(
        "fact_budget: the stored thinking budget `{found}` is not one this build reads (request, refused) — probe the engine again"
    )]
    Budget {
        /// The word written.
        found: String,
    },
}

/// The file as written.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    v: u32,
    engine: EngineId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reuse: Option<Stored<String>>,
    echo: Stored<StoredEcho>,
    tenancy: Stored<StoredTenancy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prefill: Option<Stored<u64>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    budget: Option<Stored<String>>,
}

/// One fact as written: its value and its source.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    value: T,
    source: FactSource,
}

/// [`Echo`] as written.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEcho {
    short_by: u64,
    past_reasoning: StoredReasoning,
}

/// [`PastReasoning`] as written.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredReasoning {
    Rendered,
    Dropped,
}

/// [`Tenancy`] as written.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredTenancy {
    Exclusive,
    Shared,
}

impl<T> Stored<T> {
    /// `fact` as written, its value mapped by `value`.
    fn of<F>(fact: &Fact<F>, value: impl FnOnce(&F) -> T) -> Self {
        Self {
            value: value(&fact.value),
            source: fact.source.clone(),
        }
    }
}

impl EngineFacts {
    /// These facts as `engine`'s fact file: one JSON object and a newline.
    #[must_use]
    pub fn to_file(&self, engine: &EngineId) -> Vec<u8> {
        let file = File {
            v: FACT_FILE_VERSION,
            engine: engine.clone(),
            reuse: self
                .reuse
                .as_ref()
                .map(|fact| Stored::of(fact, ToString::to_string)),
            echo: Stored::of(&self.echo, |echo| StoredEcho {
                short_by: echo.short_by.get(),
                past_reasoning: match echo.past_reasoning {
                    PastReasoning::Rendered => StoredReasoning::Rendered,
                    PastReasoning::Dropped => StoredReasoning::Dropped,
                },
            }),
            tenancy: Stored::of(&self.tenancy, |tenancy| match tenancy {
                Tenancy::Exclusive => StoredTenancy::Exclusive,
                Tenancy::Shared => StoredTenancy::Shared,
            }),
            prefill: self
                .prefill
                .as_ref()
                .map(|fact| Stored::of(fact, |rate| rate.get().get())),
            budget: self
                .budget
                .as_ref()
                .map(|fact| Stored::of(fact, |budget| budget.word().to_owned())),
        };
        // A struct of strings, numbers and enums always serializes; an empty file would read back as `unreadable`.
        let mut bytes = serde_json::to_vec(&file).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }

    /// The facts of `engine`'s fact file `bytes`.
    ///
    /// # Errors
    ///
    /// [`FactFileError`]: bytes that are not a fact file, another version, another engine's file, or a value that is
    /// not its fact (a reuse model outside `--reuse`'s grammar, a prefill rate of 0).
    pub fn from_file(bytes: &[u8], engine: &EngineId) -> Result<Self, FactFileError> {
        let file: File =
            serde_json::from_slice(bytes).map_err(|error| FactFileError::Unreadable {
                why: error.to_string(),
            })?;
        if file.v != FACT_FILE_VERSION {
            return Err(FactFileError::Version { found: file.v });
        }
        if file.engine != *engine {
            return Err(FactFileError::OtherEngine { found: file.engine });
        }
        let reuse = match file.reuse {
            None => None,
            Some(stored) => Some(Fact {
                value: stored
                    .value
                    .parse()
                    .map_err(|source| FactFileError::Reuse { source })?,
                source: stored.source,
            }),
        };
        let prefill = match file.prefill {
            None => None,
            Some(stored) => Some(Fact {
                value: PrefillRate::per_second(Tokens::new(stored.value))
                    .ok_or(FactFileError::ZeroRate)?,
                source: stored.source,
            }),
        };
        let budget = match file.budget {
            None => None,
            Some(stored) => Some(Fact {
                value: ThinkingBudget::named(&stored.value).ok_or(FactFileError::Budget {
                    found: stored.value,
                })?,
                source: stored.source,
            }),
        };
        Ok(Self {
            reuse,
            echo: Fact {
                value: Echo {
                    short_by: Tokens::new(file.echo.value.short_by),
                    past_reasoning: match file.echo.value.past_reasoning {
                        StoredReasoning::Rendered => PastReasoning::Rendered,
                        StoredReasoning::Dropped => PastReasoning::Dropped,
                    },
                },
                source: file.echo.source,
            },
            tenancy: Fact {
                value: match file.tenancy.value {
                    StoredTenancy::Exclusive => Tenancy::Exclusive,
                    StoredTenancy::Shared => Tenancy::Shared,
                },
                source: file.tenancy.source,
            },
            prefill,
            budget,
        })
    }

    /// These facts, a host's configured ones, over `stored`, the store's: each fact these give from a source (not the
    /// default) wins, and `stored` fills the rest. A flag the host sets for one run overrides what a probe recorded.
    #[must_use]
    pub fn over(&self, stored: &Self) -> Self {
        Self {
            reuse: self.reuse.clone().or_else(|| stored.reuse.clone()),
            echo: pick(&self.echo, &stored.echo),
            tenancy: pick(&self.tenancy, &stored.tenancy),
            prefill: self.prefill.clone().or_else(|| stored.prefill.clone()),
            budget: self.budget.clone().or_else(|| stored.budget.clone()),
        }
    }
}

/// `mine` when a source gave it, else `theirs`.
fn pick<T: Clone>(mine: &Fact<T>, theirs: &Fact<T>) -> Fact<T> {
    if mine.source == FactSource::Default {
        theirs.clone()
    } else {
        mine.clone()
    }
}
