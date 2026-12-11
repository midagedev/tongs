//! Tokens, units and the canonical render the fake counts (the rules are in the crate docs).

use std::borrow::Cow;
use std::iter::Sum;
use std::ops::Add;

use serde::Serialize;
use serde_json::Value;

use crate::config::PastReasoning;
use crate::image::{IMAGE_TOKENS, PLACEHOLDER};
use crate::request::ChatRequest;

/// Bytes of a canonical render that make one token.
// PIN(2026-12-09): design value, design §15.1 ("one token per 4 bytes of a canonical render").
const BYTES_PER_TOKEN: usize = 4;

/// A count of tokens by the fake's rule: one token per four bytes of a render, rounded up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize)]
#[serde(transparent)]
pub struct Tokens(usize);

impl Tokens {
    /// A count of `count` tokens.
    #[must_use]
    pub const fn new(count: usize) -> Self {
        Self(count)
    }

    /// The count as a number.
    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }

    /// The cost of one unit: its render's bytes over four, rounded up.
    pub(crate) fn of_render(render: &str) -> Self {
        Self(render.len().div_ceil(BYTES_PER_TOKEN))
    }

    /// `self - other`, stopping at zero: a count never goes below none.
    pub(crate) const fn saturating_sub(self, other: Self) -> Self {
        Self(self.0.saturating_sub(other.0))
    }
}

impl Add for Tokens {
    type Output = Self;

    fn add(self, other: Self) -> Self {
        Self(self.0.saturating_add(other.0))
    }
}

impl Sum for Tokens {
    fn sum<I: Iterator<Item = Self>>(iter: I) -> Self {
        iter.fold(Self::default(), Add::add)
    }
}

/// The canonical render of a JSON value: compact, object keys sorted at every depth, so key order and whitespace never
/// change a unit and content always does. It does not lean on `serde_json`'s map order, which a feature of another
/// crate in the build (`preserve_order`) could change.
pub(crate) fn canonical(value: &Value) -> String {
    let mut out = String::new();
    write_canonical(value, &mut out);
    out
}

fn write_canonical(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (position, item) in items.iter().enumerate() {
                if position > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            out.push('{');
            for (position, (key, item)) in by_key(map.iter()).into_iter().enumerate() {
                if position > 0 {
                    out.push(',');
                }
                // A string's `Display` is its JSON text with the escapes JSON needs.
                out.push_str(&Value::String(key.to_owned()).to_string());
                out.push(':');
                write_canonical(item, out);
            }
            out.push('}');
        }
        scalar @ (Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_)) => {
            out.push_str(&scalar.to_string());
        }
    }
}

/// The entries of an object in key order, whatever order the map yields them in.
fn by_key<'a>(
    entries: impl Iterator<Item = (&'a String, &'a Value)>,
) -> Vec<(&'a String, &'a Value)> {
    let mut sorted: Vec<_> = entries.collect();
    sorted.sort_by(|(left, _), (right, _)| left.cmp(right));
    sorted
}

/// One unit of a prompt: the canonical render of the JSON it came from, and its cost.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unit {
    render: String,
    tokens: Tokens,
}

impl Unit {
    /// The unit of a JSON value.
    pub(crate) fn of(value: &Value) -> Self {
        Self::of_render(canonical(value))
    }

    /// The unit of a message. A chat template reads a message with a null `content`, or none, as one with an empty
    /// string, so its unit is the same whichever a client sends: the captured servers answer a call with no text with
    /// `""`, and a client that writes `null` for it (design §3.4) sends the same prompt. [u: read from the Qwen and
    /// bloomery templates' handling of a missing content; no capture sends a null one back.]
    ///
    /// An image part costs [`IMAGE_TOKENS`] whatever its size: the unit's render holds the SHA-256 of the image's bytes
    /// where its URL was (so two images are the same text exactly when their bytes are), and its cost is that of the
    /// render with every such hash taken out, plus the fixed cost of each image.
    pub(crate) fn of_message(message: &Value) -> Self {
        match message.get("content") {
            Some(Value::Null) | None => {
                let mut filled = message.clone();
                if let Some(fields) = filled.as_object_mut() {
                    fields.insert("content".to_owned(), Value::String(String::new()));
                }
                Self::of(&filled)
            }
            Some(Value::Array(_)) => Self::of_parts(message),
            Some(_) => Self::of(message),
        }
    }

    /// The unit of a message whose content is an array of parts.
    fn of_parts(message: &Value) -> Self {
        let mut bare = message.clone();
        let mut images = 0_usize;
        if let Some(Value::Array(parts)) = bare.get_mut("content") {
            for part in parts {
                if let Some(Value::String(url)) = part.pointer_mut("/image_url/url")
                    && url.starts_with(PLACEHOLDER)
                {
                    url.clear();
                    images += 1;
                }
            }
        }
        let render = canonical(message);
        let tokens = Tokens::of_render(&canonical(&bare)) + Tokens::new(images * IMAGE_TOKENS);
        Self { render, tokens }
    }

    fn of_render(render: String) -> Self {
        let tokens = Tokens::of_render(&render);
        Self { render, tokens }
    }

    /// The unit's cost.
    pub(crate) fn tokens(&self) -> Tokens {
        self.tokens
    }

    /// Whether two units are the same text: the cost follows from the render.
    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.render == other.render
    }
}

/// One request's prompt as the server processed it: the header unit when the request carries render settings, then
/// one unit a message, with the reasoning of past runs left out when the echo says the template drops it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Prompt {
    units: Vec<Unit>,
}

impl Prompt {
    /// The prompt of a request. Under [`PastReasoning::Dropped`] an assistant message before the request's last user
    /// message renders without its `reasoning_content`; one after it (the run in progress) keeps it.
    pub(crate) fn of(request: &ChatRequest, past_reasoning: PastReasoning) -> Self {
        let header = header_render(request).map(Unit::of_render);
        let last_user = request
            .messages
            .iter()
            .rposition(|message| role(message) == Some("user"));
        let messages = request.messages.iter().enumerate().map(|(index, message)| {
            let past = last_user.is_some_and(|last| index < last);
            let dropped = past_reasoning == PastReasoning::Dropped
                && past
                && role(message) == Some("assistant");
            let rendered = if dropped {
                without_reasoning(message)
            } else {
                Cow::Borrowed(message)
            };
            Unit::of_message(&rendered)
        });
        Self {
            units: header.into_iter().chain(messages).collect(),
        }
    }

    /// The units in order.
    pub(crate) fn units(&self) -> &[Unit] {
        &self.units
    }

    /// The cost of the whole prompt.
    pub(crate) fn tokens(&self) -> Tokens {
        self.units.iter().map(Unit::tokens).sum()
    }

    /// Hands the units over, to be held.
    pub(crate) fn into_units(self) -> Vec<Unit> {
        self.units
    }
}

fn role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

/// A message without its `reasoning_content`.
fn without_reasoning(message: &Value) -> Cow<'_, Value> {
    let mut stripped = message.clone();
    if let Some(fields) = stripped.as_object_mut() {
        fields.remove("reasoning_content");
    }
    Cow::Owned(stripped)
}

/// The render of the settings a chat template writes before the first message, or `None` when the request has none.
fn header_render(request: &ChatRequest) -> Option<String> {
    let fields = [
        ("chat_template_kwargs", &request.chat_template_kwargs),
        ("tools", &request.tools),
    ];
    let present: Vec<String> = fields
        .into_iter()
        .filter_map(|(key, value)| {
            value
                .as_ref()
                .map(|value| format!("\"{key}\":{}", canonical(value)))
        })
        .collect();
    (!present.is_empty()).then(|| format!("{{{}}}", present.join(",")))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// `serde_json`'s map yields its keys sorted unless a feature of another crate keeps insertion order, so the sort is
    /// pinned on entries handed over in another order.
    #[test]
    fn entries_come_in_key_order_whatever_order_the_map_yields_them() {
        let (z, a, m) = ("z".to_owned(), "a".to_owned(), "m".to_owned());
        let (one, two, three) = (json!(1), json!(2), json!(3));
        let sorted = by_key([(&z, &one), (&a, &two), (&m, &three)].into_iter());
        let keys: Vec<&str> = sorted.iter().map(|(key, _)| key.as_str()).collect();
        assert_eq!(
            keys,
            ["a", "m", "z"],
            "entries given as z, a, m come back in key order"
        );
    }

    #[test]
    fn a_render_costs_one_token_per_four_bytes_rounded_up() {
        for (render, tokens) in [
            ("", 0),
            ("a", 1),
            ("abcd", 1),
            ("abcde", 2),
            ("abcdefgh", 2),
        ] {
            assert_eq!(
                Tokens::of_render(render).get(),
                tokens,
                "{render:?} is {} bytes",
                render.len()
            );
        }
    }

    #[test]
    fn the_canonical_render_sorts_keys_at_every_depth_and_keeps_array_order() {
        let value = json!({"b": [{"y": 1, "x": 2}, "s"], "a": null, "c": "q\"uote"});
        assert_eq!(
            canonical(&value),
            r#"{"a":null,"b":[{"x":2,"y":1},"s"],"c":"q\"uote"}"#,
            "keys sort, arrays keep their order, strings keep their escapes"
        );
    }

    #[test]
    fn saturating_subtraction_stops_at_zero() {
        assert_eq!(
            Tokens::new(2).saturating_sub(Tokens::new(5)),
            Tokens::new(0),
            "a count never goes below none"
        );
    }
}
