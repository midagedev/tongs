//! The typed view of one streamed chunk: OpenAI's `chat.completion.chunk` as bloomery, llama-server and hosted servers
//! send it. Only the fields this layer reads are named; the rest are skipped by serde. Strings borrow from the event
//! when the JSON holds no escape in them and are copied only when it does.

use std::borrow::Cow;
use std::fmt;

use serde::Deserialize;
use serde::de::{Deserializer, IgnoredAny, SeqAccess, Visitor};
use serde_json::Value;

/// A JSON string that borrows from its source when it can: `Cow<str>` does not do so inside an `Option` on its own.
#[derive(Debug)]
pub(crate) struct Text<'a>(pub(crate) Cow<'a, str>);

impl<'de: 'a, 'a> Deserialize<'de> for Text<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct TextVisitor;

        impl<'de> Visitor<'de> for TextVisitor {
            type Value = Text<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string")
            }

            fn visit_borrowed_str<E>(self, text: &'de str) -> Result<Self::Value, E> {
                Ok(Text(Cow::Borrowed(text)))
            }

            fn visit_str<E>(self, text: &str) -> Result<Self::Value, E> {
                Ok(Text(Cow::Owned(text.to_owned())))
            }

            fn visit_string<E>(self, text: String) -> Result<Self::Value, E> {
                Ok(Text(Cow::Owned(text)))
            }
        }

        deserializer.deserialize_str(TextVisitor)
    }
}

/// One chunk. A chunk may carry a choice, `usage`, `timings`, an `error`, or several of them: the usage chunk of a
/// stream has no choices, and `timings` rides on the finish chunk or on a chunk of its own.
#[derive(Debug, Deserialize)]
pub(crate) struct Chunk<'a> {
    /// The model the server says answered: absent, `null` or empty on a server that does not say.
    #[serde(default, borrow)]
    pub(crate) model: Option<Text<'a>>,
    /// `choices[0]`; the rest (a server asked for `n` > 1) are skipped, as are the choice's own `index` and role.
    #[serde(default, borrow, rename = "choices", deserialize_with = "first_choice")]
    pub(crate) choice: Option<Choice<'a>>,
    /// Absent, or `null` on every chunk but the last when the request set `include_usage`.
    #[serde(default)]
    pub(crate) usage: Option<Usage>,
    /// llama-server's and bloomery's counts.
    #[serde(default)]
    pub(crate) timings: Option<Timings>,
    /// An in-stream error: an object, or a bare string. Only an error pays for a `Value`.
    #[serde(default)]
    pub(crate) error: Option<Value>,
}

/// The first element of `choices`, without a `Vec` for it; the rest are skipped. `null` and `[]` are no choice.
fn first_choice<'de: 'a, 'a, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<Choice<'a>>, D::Error> {
    struct Choices<'a>(std::marker::PhantomData<&'a ()>);

    impl<'de: 'a, 'a> Visitor<'de> for Choices<'a> {
        type Value = Option<Choice<'a>>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an array of choices")
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }

        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let first = seq.next_element::<Choice<'a>>()?;
            while seq.next_element::<IgnoredAny>()?.is_some() {}
            Ok(first)
        }
    }

    deserializer.deserialize_any(Choices(std::marker::PhantomData))
}

/// A choice: what the delta adds, and why the answer ended.
#[derive(Debug, Deserialize)]
pub(crate) struct Choice<'a> {
    /// The delta; absent on a choice that only carries a finish reason.
    #[serde(default, borrow)]
    pub(crate) delta: Option<DeltaBody<'a>>,
    /// `null` until the answer ends.
    #[serde(default, borrow)]
    pub(crate) finish_reason: Option<Text<'a>>,
}

/// A delta. Each field may be absent or `null`; an empty string adds nothing.
#[derive(Debug, Deserialize)]
pub(crate) struct DeltaBody<'a> {
    /// The text.
    #[serde(default, borrow)]
    pub(crate) content: Option<Text<'a>>,
    /// The reasoning, in the spelling design §3.4 names.
    #[serde(default, borrow)]
    pub(crate) reasoning_content: Option<Text<'a>>,
    /// The reasoning, in the spelling vLLM and `OpenRouter` use; read only when `reasoning_content` is absent.
    #[serde(default, borrow)]
    pub(crate) reasoning: Option<Text<'a>>,
    /// The call fragments of this delta.
    #[serde(default, borrow)]
    pub(crate) tool_calls: Option<Vec<ToolFragment<'a>>>,
}

/// A piece of one call: the first piece of an index carries the id and the name, later ones only arguments.
#[derive(Debug, Deserialize)]
pub(crate) struct ToolFragment<'a> {
    /// Which call this piece belongs to.
    #[serde(default)]
    pub(crate) index: Option<u32>,
    /// The call id.
    #[serde(default, borrow)]
    pub(crate) id: Option<Text<'a>>,
    /// The name and the arguments piece.
    #[serde(default, borrow)]
    pub(crate) function: Option<FunctionFragment<'a>>,
}

/// The `function` of a call fragment.
#[derive(Debug, Deserialize)]
pub(crate) struct FunctionFragment<'a> {
    /// The tool's name.
    #[serde(default, borrow)]
    pub(crate) name: Option<Text<'a>>,
    /// A piece of the argument string.
    #[serde(default, borrow)]
    pub(crate) arguments: Option<Text<'a>>,
}

/// OpenAI's `usage`.
#[derive(Debug, Deserialize)]
pub(crate) struct Usage {
    /// The prompt's tokens.
    #[serde(default)]
    pub(crate) prompt_tokens: Option<u64>,
    /// The answer's tokens.
    #[serde(default)]
    pub(crate) completion_tokens: Option<u64>,
    /// Detail of the prompt; absent on a server that does not count cached tokens.
    #[serde(default)]
    pub(crate) prompt_tokens_details: Option<PromptDetails>,
}

/// `usage.prompt_tokens_details`.
#[derive(Debug, Deserialize)]
pub(crate) struct PromptDetails {
    /// The prompt's tokens served from the server's cache.
    #[serde(default)]
    pub(crate) cached_tokens: Option<u64>,
}

/// llama-server's and bloomery's `timings`.
#[derive(Debug, Deserialize)]
pub(crate) struct Timings {
    /// The tokens the server read again, so the prompt is `prompt_n + cache_n`.
    #[serde(default)]
    pub(crate) prompt_n: Option<u64>,
    /// The tokens the server did not read again.
    #[serde(default)]
    pub(crate) cache_n: Option<u64>,
    /// The tokens the model wrote.
    #[serde(default)]
    pub(crate) predicted_n: Option<u64>,
    /// The milliseconds the server spent reading the prompt it computed.
    #[serde(default)]
    pub(crate) prompt_ms: Reading,
    /// The server's own prompt rate, tokens a second.
    #[serde(default)]
    pub(crate) prompt_per_second: Reading,
    /// The milliseconds the server spent writing the tokens.
    #[serde(default)]
    pub(crate) predicted_ms: Reading,
    /// The server's own decode rate, tokens a second.
    #[serde(default)]
    pub(crate) predicted_per_second: Reading,
    /// Why the server's cache was refused (bloomery); kept as sent.
    #[serde(default)]
    pub(crate) cache_refused: Option<Value>,
}

/// A timing figure as a server sent it: a number, or nothing. A `null`, a string or anything else is no measurement, so
/// it reads as nothing and the answer it rode on is not faulted for a figure it did not need.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Reading(pub(crate) Option<f64>);

impl<'de> Deserialize<'de> for Reading {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct NumberVisitor;

        impl<'de> Visitor<'de> for NumberVisitor {
            type Value = Reading;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a number")
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
                Ok(Reading(Some(value)))
            }

            #[expect(
                clippy::cast_precision_loss,
                reason = "a timing figure is a measurement, not an identifier: rounding past 2^53 changes nothing it says"
            )]
            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(Reading(Some(value as f64)))
            }

            #[expect(clippy::cast_precision_loss, reason = "as in visit_u64")]
            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(Reading(Some(value as f64)))
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(Reading(None))
            }

            fn visit_none<E>(self) -> Result<Self::Value, E> {
                Ok(Reading(None))
            }

            fn visit_some<D2: Deserializer<'de>>(
                self,
                deserializer: D2,
            ) -> Result<Self::Value, D2::Error> {
                deserializer.deserialize_any(self)
            }

            fn visit_str<E>(self, _: &str) -> Result<Self::Value, E> {
                Ok(Reading(None))
            }

            fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
                Ok(Reading(None))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                while seq.next_element::<IgnoredAny>()?.is_some() {}
                Ok(Reading(None))
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Self::Value, A::Error> {
                while map.next_entry::<IgnoredAny, IgnoredAny>()?.is_some() {}
                Ok(Reading(None))
            }
        }

        deserializer.deserialize_any(NumberVisitor)
    }
}

#[cfg(test)]
mod tests;
