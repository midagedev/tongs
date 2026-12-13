//! What a server says about itself at `GET /props` (design §4.2), read leniently.
//!
//! bloomery and llama-server both answer it, with different documents (the captured ones are in `tests/shapes/*/
//! 03-props.body`). Only what an [`EngineId`](crate::engine::EngineId) is made of is read:
//!
//! | field | bloomery | llama-server |
//! |---|---|---|
//! | the serving software | `engine.name` | not declared |
//! | the served model's name | `model_alias` | `model_alias` (the model's path) |
//! | what the model is | `engine.model`: `format`, `arch`, `quant`, `bytes`, `files` | `model_path` |
//! | what the template is | `chat_template` | `chat_template` |
//! | the context window | `default_generation_settings.n_ctx` | `default_generation_settings.n_ctx` |
//! | whether it takes images | `modalities.vision` | `modalities.vision` |
//! | the build | `build_info` | `build_info` |
//! | the slots | `total_slots` | `total_slots` |
//! | what the template supports | `chat_template_caps` (`supports_tools`, `supports_parallel_tool_calls`) | `chat_template_caps` (the same, and `supports_preserve_reasoning`, `reasoning_effort_levels`) |
//! | how thinking is switched off | `thinking_off` | not declared |
//! | how a thinking budget is taken | the key tongs reads is `reasoning_budget` (`request`: an integer field of each request); neither captured document has it | not declared |
//!
//! `modalities.vision` is not part of the identity: it says whether this run has an image encoder, which a restart of
//! the same model may change. It is read as a declaration ([`Props::vision`]) and never fingerprinted.
//!
//! A field that is absent, or not of the type read, is a field the server did not declare: this reads no more than
//! the server says and never guesses the rest. The window is no part of the identity: it changes with a launch's `-c` and
//! is read for the chat to size its meter and its compaction ([`Props::context`]). `engine.args`, `engine.server_pid` and every other field are never read,
//! since they change on each launch of the same model (design §4.2).

use std::fmt;

use ring::digest::{Context, SHA256};
use serde_json::Value;

use crate::sight::{Declared, Route};
use crate::units::Tokens;

/// Bytes of a SHA-256 digest; the fingerprint is all of them, as 64 hex digits (design §4.2).
const SHA256_BYTES: usize = 32;

/// What the server declares, and nothing it does not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Props {
    /// The serving software's name, as it declares it.
    software: Option<String>,
    /// The name the server serves its model under.
    model_alias: Option<String>,
    /// What the model is, as `(field, value)` pairs in a fixed order: bloomery's `engine.model` fields, else
    /// llama-server's `model_path`.
    model: Vec<(&'static str, String)>,
    /// The chat template's text.
    chat_template: Option<String>,
    /// The context window in tokens the server runs with.
    context: Option<Tokens>,
    /// `modalities.vision`, when the server declares it as a boolean.
    vision: Option<bool>,
    /// What the server declares beyond the identity: the build, the slots, the template's capabilities.
    declared: Declaration,
}

/// What a server declares at `/props` besides what makes up its engine id: each part is `None` when the server did not
/// say it (absent, or of another type), never a guess. `tongs doctor` shows it as the server's own word.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Declaration {
    /// The serving software's name (`engine.name`).
    pub software: Option<String>,
    /// The build (`build_info`), as the server writes it.
    pub build: Option<String>,
    /// The name the model is served under (`model_alias`).
    pub model_alias: Option<String>,
    /// The context window in tokens (`default_generation_settings.n_ctx`).
    pub window: Option<Tokens>,
    /// `modalities.vision`.
    pub vision: Option<bool>,
    /// `total_slots`: how many requests the server holds a sequence for at once.
    pub slots: Option<u64>,
    /// `chat_template_caps.supports_tools`.
    pub tools: Option<bool>,
    /// `chat_template_caps.supports_parallel_tool_calls`.
    pub parallel_tools: Option<bool>,
    /// `chat_template_caps.supports_preserve_reasoning`.
    pub preserve_reasoning: Option<bool>,
    /// `chat_template_caps.reasoning_effort_levels`, in the order the server lists them.
    pub reasoning_effort_levels: Option<Vec<String>>,
    /// `thinking_off`: how the server turns the model's thinking off, as it words it.
    pub thinking_off: Option<String>,
    /// `reasoning_budget`: how the server takes a cap on the model's thinking, as it words it. The one word read is
    /// [`Declaration::BUDGET_PER_REQUEST`]; any other is kept as written and read as nothing declared.
    pub reasoning_budget: Option<String>,
}

impl Declaration {
    /// The word of `reasoning_budget` that says the server takes an integer `reasoning_budget` in each request, `-1`
    /// for no cap.
    pub const BUDGET_PER_REQUEST: &'static str = "request";

    /// Whether the server declares that it takes a thinking budget in each request, in the one word tongs reads.
    #[must_use]
    pub fn budget_per_request(&self) -> bool {
        self.reasoning_budget.as_deref() == Some(Self::BUDGET_PER_REQUEST)
    }
}

/// A `/props` body that is not a document this reads.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NotProps(String);

impl fmt::Display for NotProps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the /props body is not a JSON object ({})", self.0)
    }
}

impl std::error::Error for NotProps {}

impl Props {
    /// Reads a `/props` body.
    ///
    /// # Errors
    ///
    /// [`NotProps`] when the body is not one JSON object: a server that has no such route may answer it with its own
    /// page.
    pub(crate) fn parse(body: &[u8]) -> Result<Self, NotProps> {
        let document: Value =
            serde_json::from_slice(body).map_err(|source| NotProps(source.to_string()))?;
        let Value::Object(top) = &document else {
            return Err(NotProps("it is another JSON value".to_owned()));
        };
        let text = |value: Option<&Value>| value.and_then(Value::as_str).map(str::to_owned);
        let engine = top.get("engine");
        let mut model: Vec<(&'static str, String)> = Vec::new();
        if let Some(facts) = engine.and_then(|engine| engine.get("model")) {
            for field in ["format", "arch", "quant"] {
                if let Some(value) = text(facts.get(field)) {
                    model.push((field, value));
                }
            }
            for field in ["bytes", "files"] {
                if let Some(count) = facts.get(field).and_then(Value::as_u64) {
                    model.push((field, count.to_string()));
                }
            }
        }
        if model.is_empty()
            && let Some(path) = text(top.get("model_path"))
        {
            model.push(("model_path", path));
        }
        // A window that is not a positive whole number is one the server did not declare.
        let context = top
            .get("default_generation_settings")
            .and_then(|settings| settings.get("n_ctx"))
            .and_then(Value::as_u64)
            .filter(|window| *window > 0)
            .map(Tokens::new);
        let vision = top
            .get("modalities")
            .and_then(|modalities| modalities.get("vision"))
            .and_then(Value::as_bool);
        let software = text(engine.and_then(|engine| engine.get("name")));
        let model_alias = text(top.get("model_alias"));
        let caps = top.get("chat_template_caps");
        let flag = |name: &str| {
            caps.and_then(|caps| caps.get(name))
                .and_then(Value::as_bool)
        };
        let declared = Declaration {
            software: software.clone(),
            build: text(top.get("build_info")),
            model_alias: model_alias.clone(),
            window: context,
            vision,
            slots: top
                .get("total_slots")
                .and_then(Value::as_u64)
                .filter(|slots| *slots > 0),
            tools: flag("supports_tools"),
            parallel_tools: flag("supports_parallel_tool_calls"),
            preserve_reasoning: flag("supports_preserve_reasoning"),
            reasoning_effort_levels: caps
                .and_then(|caps| caps.get("reasoning_effort_levels"))
                .and_then(Value::as_array)
                .and_then(|levels| {
                    levels
                        .iter()
                        .map(|level| level.as_str().map(str::to_owned))
                        .collect::<Option<Vec<String>>>()
                }),
            thinking_off: text(top.get("thinking_off")),
            reasoning_budget: text(top.get("reasoning_budget")),
        };
        Ok(Self {
            software,
            model_alias,
            model,
            chat_template: text(top.get("chat_template")),
            context,
            vision,
            declared,
        })
    }

    /// What the server declares beyond its identity.
    pub(crate) fn declaration(&self) -> Declaration {
        self.declared.clone()
    }

    /// Whether the server declares that it takes images, and the route it said so at; `None` when it declares none.
    pub(crate) fn vision(&self) -> Option<Declared> {
        self.vision.map(|vision| Declared {
            vision,
            route: Route::Props,
        })
    }

    /// The serving software's name, when the server declares one.
    pub(crate) fn software(&self) -> Option<&str> {
        self.software.as_deref()
    }

    /// The name the server serves its model under.
    pub(crate) fn model_alias(&self) -> Option<&str> {
        self.model_alias.as_deref()
    }

    /// The context window in tokens, when the server declares one.
    pub(crate) const fn context(&self) -> Option<Tokens> {
        self.context
    }

    /// The SHA-256 of what the server declares about its model and template, as hex, or `None` when it declares
    /// neither. Each field enters with its name and its length, so no two documents with different fields give the same bytes.
    pub(crate) fn fingerprint(&self) -> Option<String> {
        let template = self
            .chat_template
            .as_deref()
            .map(|text| ("chat_template", text));
        let fields: Vec<(&str, &str)> = self
            .model
            .iter()
            .map(|(name, value)| (*name, value.as_str()))
            .chain(template)
            .collect();
        if fields.is_empty() {
            return None;
        }
        let mut context = Context::new(&SHA256);
        for (name, value) in fields {
            for part in [name, value] {
                // A length that does not fit a u64 cannot exist; the largest value keeps the arithmetic total.
                context.update(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
                context.update(part.as_bytes());
            }
        }
        let digest = context.finish();
        let mut digits = [0u8; 2 * SHA256_BYTES];
        crate::hex::encode_into(digest.as_ref(), &mut digits);
        // Every byte written is an ASCII hex digit, so the lossy read changes nothing.
        Some(String::from_utf8_lossy(&digits).into_owned())
    }
}

#[cfg(test)]
mod tests;
