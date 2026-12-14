use std::borrow::Cow;
use std::iter::Sum;
use std::ops::Add;

use serde::Serialize;
use serde_json::Value;

use crate::config::PastReasoning;
use crate::image::{IMAGE_TOKENS, PLACEHOLDER};
use crate::request::ChatRequest;

// PIN(2026-12-09): design value, design §15.1 ("one token per 4 bytes of a canonical render").
const BYTES_PER_TOKEN: usize = 4;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize)]
#[serde(transparent)]
pub struct Tokens(usize);

impl Tokens {
    #[must_use]
    pub const fn new(count: usize) -> Self {
        Self(count)
    }

    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }

    pub(crate) fn of_render(render: &str) -> Self {
        Self(render.len().div_ceil(BYTES_PER_TOKEN))
    }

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

fn by_key<'a>(
    entries: impl Iterator<Item = (&'a String, &'a Value)>,
) -> Vec<(&'a String, &'a Value)> {
    let mut sorted: Vec<_> = entries.collect();
    sorted.sort_by(|(left, _), (right, _)| left.cmp(right));
    sorted
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Unit {
    render: String,
    tokens: Tokens,
}

impl Unit {
    pub(crate) fn of(value: &Value) -> Self {
        Self::of_render(canonical(value))
    }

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

    pub(crate) fn tokens(&self) -> Tokens {
        self.tokens
    }

    pub(crate) fn same_as(&self, other: &Self) -> bool {
        self.render == other.render
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Prompt {
    units: Vec<Unit>,
}

impl Prompt {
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

    pub(crate) fn units(&self) -> &[Unit] {
        &self.units
    }

    pub(crate) fn tokens(&self) -> Tokens {
        self.units.iter().map(Unit::tokens).sum()
    }

    pub(crate) fn into_units(self) -> Vec<Unit> {
        self.units
    }
}

fn role(message: &Value) -> Option<&str> {
    message.get("role").and_then(Value::as_str)
}

fn without_reasoning(message: &Value) -> Cow<'_, Value> {
    let mut stripped = message.clone();
    if let Some(fields) = stripped.as_object_mut() {
        fields.remove("reasoning_content");
    }
    Cow::Owned(stripped)
}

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
