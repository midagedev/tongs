use serde::{Deserialize, Serialize};

use super::{
    Echo, EngineFacts, Fact, FactError, PastReasoning, PrefillRate, Tenancy, ThinkingBudget,
};
use crate::engine::EngineId;
use crate::entry::FactSource;
use crate::units::Tokens;

pub const FACT_FILE_VERSION: u32 = 1;

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FactFileError {
    #[error(
        "unreadable: the bytes are not a fact file: {why} — probe the engine again to write it"
    )]
    Unreadable { why: String },
    #[error(
        "fact_version: the fact file is version {found}; this build reads {FACT_FILE_VERSION} — probe the engine again \
         with this build"
    )]
    Version { found: u32 },
    #[error(
        "other_engine: the fact file holds the facts of {found} — delete it; its name is shared by two engine ids"
    )]
    OtherEngine { found: EngineId },
    #[error("fact_reuse: the stored reuse model does not read ({source}) — probe the engine again")]
    Reuse {
        #[source]
        source: FactError,
    },
    #[error("zero_rate: the stored prefill rate is 0 tokens a second — probe the engine again")]
    ZeroRate,
    #[error(
        "fact_budget: the stored thinking budget `{found}` is not one this build reads (request, refused) — probe the engine again"
    )]
    Budget { found: String },
}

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

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    value: T,
    source: FactSource,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredEcho {
    short_by: u64,
    past_reasoning: StoredReasoning,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredReasoning {
    Rendered,
    Dropped,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum StoredTenancy {
    Exclusive,
    Shared,
}

impl<T> Stored<T> {
    fn of<F>(fact: &Fact<F>, value: impl FnOnce(&F) -> T) -> Self {
        Self {
            value: value(&fact.value),
            source: fact.source.clone(),
        }
    }
}

impl EngineFacts {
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
        // WHY: a struct of strings, numbers and enums always serializes; an empty file would read back as `unreadable`.
        let mut bytes = serde_json::to_vec(&file).unwrap_or_default();
        bytes.push(b'\n');
        bytes
    }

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

fn pick<T: Clone>(mine: &Fact<T>, theirs: &Fact<T>) -> Fact<T> {
    if mine.source == FactSource::Default {
        theirs.clone()
    } else {
        mine.clone()
    }
}
