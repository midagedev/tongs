//! The prefix model: how the fake counts tokens and what it remembers (the rules are in the crate docs).

use std::iter::Sum;
use std::ops::Add;

use serde::Serialize;
use serde_json::Value;

use crate::request::ChatRequest;

/// Bytes of a canonical render that make one token.
// PIN(2026-12-09): design value, design §15.1 ("one token per 4 bytes of a canonical render").
const BYTES_PER_TOKEN: usize = 4;

/// A count of tokens by the fake's rule: one token per four bytes of a render, rounded up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize)]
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

/// One request's prompt: its units in order, each the canonical render of the JSON it came from.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Prompt {
    units: Vec<String>,
}

impl Prompt {
    /// The prompt of a request: the header unit when the request carries render settings, then one unit a message.
    pub(crate) fn of(request: &ChatRequest) -> Self {
        let header = header_render(request);
        let messages = request.messages.iter().map(Value::to_string);
        Self {
            units: header.into_iter().chain(messages).collect(),
        }
    }

    /// The number of leading units this prompt shares with `other`.
    fn shared_units(&self, other: &Self) -> usize {
        self.units
            .iter()
            .zip(&other.units)
            .take_while(|(ours, theirs)| ours == theirs)
            .count()
    }

    /// The cost of the first `count` units.
    fn tokens_of_first(&self, count: usize) -> Tokens {
        self.units
            .iter()
            .take(count)
            .map(|unit| Tokens::of_render(unit))
            .sum()
    }
}

/// The render of the settings a chat template writes before the first message, or `None` when the request has none.
/// Keys are written in sorted order, as `Value`'s own renders are.
fn header_render(request: &ChatRequest) -> Option<String> {
    let fields = [
        ("chat_template_kwargs", &request.chat_template_kwargs),
        ("tools", &request.tools),
    ];
    let present: Vec<String> = fields
        .into_iter()
        .filter_map(|(key, value)| value.as_ref().map(|value| format!("\"{key}\":{value}")))
        .collect();
    (!present.is_empty()).then(|| format!("{{{}}}", present.join(",")))
}

/// What a request costs and what of it the fake already holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Counts {
    /// All of the prompt.
    pub(crate) prompt: Tokens,
    /// The leading part of the prompt that equals the start of an earlier prompt.
    pub(crate) cached: Tokens,
}

/// The prompts the fake has answered, which is all the "engine state" it has.
#[derive(Debug, Default)]
pub(crate) struct PrefixModel {
    seen: Vec<Prompt>,
}

impl PrefixModel {
    /// The counts for `prompt` against everything remembered so far.
    pub(crate) fn count(&self, prompt: &Prompt) -> Counts {
        // No earlier prompt at all is the first request of a series: nothing is shared.
        let shared = self
            .seen
            .iter()
            .map(|earlier| earlier.shared_units(prompt))
            .max()
            .unwrap_or(0);
        Counts {
            prompt: prompt.tokens_of_first(usize::MAX),
            cached: prompt.tokens_of_first(shared),
        }
    }

    /// Remembers an answered prompt.
    pub(crate) fn remember(&mut self, prompt: Prompt) {
        self.seen.push(prompt);
    }
}
