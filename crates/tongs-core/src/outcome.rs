mod counts;
mod diagnosis;
mod floor;

use serde::{Deserialize, Serialize};

use crate::units::Tokens;

pub use counts::{Counts, CountsError, TimingCounts, UsageCounts};
pub use diagnosis::{
    CacheBreak, FieldDiff, HeaderPart, ItemMark, ItemRole, LocalWhy, PrefixDiff, ServerCause,
};
pub(crate) use diagnosis::{FieldsShape, PrevSent, SentShape, diagnose};
pub(crate) use floor::apply_model;
pub use floor::{Chain, Digests, Prior, Series, floor, verdict};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reused {
    Reported { prompt: Tokens, cached: Tokens },
    PromptOnly { prompt: Tokens },
    NotReported,
}

impl Reused {
    #[must_use]
    pub const fn prompt(self) -> Option<Tokens> {
        match self {
            Self::Reported { prompt, .. } | Self::PromptOnly { prompt } => Some(prompt),
            Self::NotReported => None,
        }
    }

    #[must_use]
    pub const fn reread(self) -> Option<Tokens> {
        match self {
            Self::Reported { prompt, cached } => prompt.checked_sub(cached),
            Self::PromptOnly { .. } | Self::NotReported => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "UsageFields", into = "UsageFields")]
pub struct Usage {
    pub reused: Reused,
    pub completion: Option<Tokens>,
}

impl Usage {
    #[must_use]
    pub fn context(self) -> Option<Tokens> {
        self.reused.prompt()?.checked_add(self.completion?)
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageFields {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cached: Option<Tokens>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    completion: Option<Tokens>,
}

#[derive(Debug)]
struct HalfReported;

impl std::fmt::Display for HalfReported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "`usage` has `cached` without `prompt`; a cached count is written with its prompt",
        )
    }
}

impl TryFrom<UsageFields> for Usage {
    type Error = HalfReported;

    fn try_from(fields: UsageFields) -> Result<Self, HalfReported> {
        let reused = match (fields.prompt, fields.cached) {
            (Some(prompt), Some(cached)) => Reused::Reported { prompt, cached },
            (Some(prompt), None) => Reused::PromptOnly { prompt },
            (None, None) => Reused::NotReported,
            (None, Some(_)) => return Err(HalfReported),
        };
        Ok(Self {
            reused,
            completion: fields.completion,
        })
    }
}

impl From<Usage> for UsageFields {
    fn from(usage: Usage) -> Self {
        let (prompt, cached) = match usage.reused {
            Reused::Reported { prompt, cached } => (Some(prompt), Some(cached)),
            Reused::PromptOnly { prompt } => (Some(prompt), None),
            Reused::NotReported => (None, None),
        };
        Self {
            prompt,
            cached,
            completion: usage.completion,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Verdict {
    Met {
        floor: Tokens,
        cached: Tokens,
    },
    Missed {
        floor: Tokens,
        cached: Tokens,
    },
    Displaced {
        floor: Tokens,
        cached: Tokens,
        why: String,
    },
    Unknown {
        floor: Tokens,
        cached: Tokens,
    },
    NoFloor,
    NotReported,
}

impl Verdict {
    #[must_use]
    pub const fn floor(&self) -> Option<Tokens> {
        match self {
            Self::Met { floor, .. }
            | Self::Missed { floor, .. }
            | Self::Displaced { floor, .. }
            | Self::Unknown { floor, .. } => Some(*floor),
            Self::NoFloor | Self::NotReported => None,
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Met { .. } => "met",
            Self::Missed { .. } => "missed",
            Self::Displaced { .. } => "displaced",
            Self::Unknown { .. } => "unknown",
            Self::NoFloor => "no_floor",
            Self::NotReported => "not_reported",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_is_flat_and_refuses_half_a_report() {
        let usage = Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(120),
                cached: Tokens::new(100),
            },
            completion: Some(Tokens::new(7)),
        };
        let text = serde_json::to_string(&usage).unwrap();
        assert_eq!(
            text, r#"{"prompt":120,"cached":100,"completion":7}"#,
            "usage is one flat object"
        );
        assert_eq!(
            serde_json::from_str::<Usage>(&text).unwrap(),
            usage,
            "and reads back"
        );
        assert!(
            serde_json::from_str::<Usage>(r#"{"cached":1}"#).is_err(),
            "a cached count without a prompt count is not a report this format writes"
        );
    }

    #[test]
    fn a_prompt_count_with_no_cached_count_is_kept_and_claims_no_reuse() {
        let text = r#"{"prompt":120,"completion":7}"#;
        let usage = serde_json::from_str::<Usage>(text).unwrap();
        assert_eq!(
            usage.reused,
            Reused::PromptOnly {
                prompt: Tokens::new(120)
            },
            "the prompt's size stands without a cached count"
        );
        assert_eq!(
            serde_json::to_string(&usage).unwrap(),
            text,
            "and is written back"
        );
        assert_eq!(
            (usage.reused.prompt(), usage.reused.reread()),
            (Some(Tokens::new(120)), None),
            "how much was read again is not known"
        );
    }

    #[test]
    fn verdicts_are_snake_case() {
        assert_eq!(
            serde_json::to_string(&Verdict::NoFloor).unwrap(),
            r#""no_floor""#,
            "a verdict without counts is a bare name"
        );
        assert_eq!(
            serde_json::to_string(&Verdict::Met {
                floor: Tokens::new(1),
                cached: Tokens::new(2)
            })
            .unwrap(),
            r#"{"met":{"floor":1,"cached":2}}"#,
            "a verdict with counts names them"
        );
    }
}
