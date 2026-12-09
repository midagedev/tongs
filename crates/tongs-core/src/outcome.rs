//! Outcomes (design §4.3): what a response reported about reuse ([`Reused`], [`Usage`]) and the [`Verdict`] that sets
//! it beside the floor a fact backs. These are the shapes an `assistant` entry keeps; the floor and verdict arithmetic
//! that fills them builds on them.

use serde::{Deserialize, Serialize};

use crate::units::Tokens;

/// The prompt counts a response reported, or that it reported none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reused {
    /// The response's `usage` (or `timings`) gave both counts.
    Reported {
        /// The request's prompt tokens.
        prompt: Tokens,
        /// The prompt tokens the engine did not compute again.
        cached: Tokens,
    },
    /// The response carried no prompt counts.
    NotReported,
}

/// A request's token counts as the response reported them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "UsageFields", into = "UsageFields")]
pub struct Usage {
    /// The prompt and cached counts, or that none came.
    pub reused: Reused,
    /// The completion tokens, when reported.
    pub completion: Option<Tokens>,
}

/// `usage` as the journal writes it: `prompt` and `cached` together or not at all, `completion` when reported.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct UsageFields {
    /// The prompt count of [`Reused::Reported`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prompt: Option<Tokens>,
    /// The cached count of [`Reused::Reported`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cached: Option<Tokens>,
    /// [`Usage::completion`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    completion: Option<Tokens>,
}

/// A `usage` object with `prompt` or `cached` but not both.
#[derive(Debug)]
struct HalfReported;

impl std::fmt::Display for HalfReported {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(
            "`usage` has `prompt` or `cached` without the other; both or neither are written",
        )
    }
}

impl TryFrom<UsageFields> for Usage {
    type Error = HalfReported;

    fn try_from(fields: UsageFields) -> Result<Self, HalfReported> {
        let reused = match (fields.prompt, fields.cached) {
            (Some(prompt), Some(cached)) => Reused::Reported { prompt, cached },
            (None, None) => Reused::NotReported,
            (Some(_), None) | (None, Some(_)) => return Err(HalfReported),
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
            Reused::NotReported => (None, None),
        };
        Self {
            prompt,
            cached,
            completion: usage.completion,
        }
    }
}

/// The floor a fact backs, set beside what the engine reported (design §4.3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Verdict {
    /// The engine reused at least the floor.
    Met {
        /// The tokens the fact says must be reused.
        floor: Tokens,
        /// The tokens the engine reported reused.
        cached: Tokens,
    },
    /// The engine reused less than the floor, with no cause named, under exclusive tenancy: a fact to doubt.
    Missed {
        /// The tokens the fact says must be reused.
        floor: Tokens,
        /// The tokens the engine reported reused.
        cached: Tokens,
    },
    /// The engine reused less than the floor and named why (bloomery's `cache_refused`, as sent).
    Displaced {
        /// The tokens the fact says must be reused.
        floor: Tokens,
        /// The tokens the engine reported reused.
        cached: Tokens,
        /// The cause, as the engine sent it.
        why: String,
    },
    /// The engine reused less than the floor on a shared server, where another client may have taken the state.
    Unknown {
        /// The tokens the fact says must be reused.
        floor: Tokens,
        /// The tokens the engine reported reused.
        cached: Tokens,
    },
    /// No fact backs a floor, or no earlier request qualifies.
    NoFloor,
    /// The response reported no counts.
    NotReported,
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
            serde_json::from_str::<Usage>(r#"{"prompt":1}"#).is_err(),
            "a prompt count without a cached count is not a report this format writes"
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
