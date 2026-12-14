use std::fmt;

use ring::digest::{Context, SHA256};
use serde_json::Value;

use crate::sight::{Declared, Route};
use crate::units::Tokens;

const SHA256_BYTES: usize = 32;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Props {
    software: Option<String>,
    model_alias: Option<String>,
    model: Vec<(&'static str, String)>,
    model_path: Option<String>,
    chat_template: Option<String>,
    context: Option<Tokens>,
    vision: Option<bool>,
    sleeping: Option<bool>,
    declared: Declaration,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Declaration {
    pub software: Option<String>,
    pub build: Option<String>,
    pub model_alias: Option<String>,
    pub window: Option<Tokens>,
    pub vision: Option<bool>,
    pub slots: Option<u64>,
    pub tools: Option<bool>,
    pub parallel_tools: Option<bool>,
    pub preserve_reasoning: Option<bool>,
    pub reasoning_effort_levels: Option<Vec<String>>,
    pub thinking_off: Option<String>,
    pub reasoning_budget: Option<String>,
}

impl Declaration {
    pub const BUDGET_PER_REQUEST: &'static str = "request";

    #[must_use]
    pub fn budget_per_request(&self) -> bool {
        self.reasoning_budget.as_deref() == Some(Self::BUDGET_PER_REQUEST)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct NotProps(String);

impl fmt::Display for NotProps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the /props body is not a JSON object ({})", self.0)
    }
}

impl std::error::Error for NotProps {}

impl Props {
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
        let model_path = text(top.get("model_path"));
        if model.is_empty()
            && let Some(path) = &model_path
        {
            model.push(("model_path", path.clone()));
        }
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
            model_path,
            chat_template: text(top.get("chat_template")),
            context,
            vision,
            sleeping: top.get("is_sleeping").and_then(Value::as_bool),
            declared,
        })
    }

    pub(crate) fn declaration(&self) -> Declaration {
        self.declared.clone()
    }

    pub(crate) fn vision(&self) -> Option<Declared> {
        self.vision.map(|vision| Declared {
            vision,
            route: Route::Props,
        })
    }

    pub(crate) fn software(&self) -> Option<&str> {
        self.software.as_deref()
    }

    pub(crate) fn model_alias(&self) -> Option<&str> {
        self.model_alias.as_deref()
    }

    pub(crate) fn model_path(&self) -> Option<&str> {
        self.model_path.as_deref()
    }

    pub(crate) fn is_sleeping(&self) -> Option<bool> {
        self.sleeping
    }

    pub(crate) const fn context(&self) -> Option<Tokens> {
        self.context
    }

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
                // WHY: a length that does not fit a u64 cannot exist; the largest value keeps the arithmetic total.
                context.update(&u64::try_from(part.len()).unwrap_or(u64::MAX).to_be_bytes());
                context.update(part.as_bytes());
            }
        }
        let digest = context.finish();
        let mut digits = [0u8; 2 * SHA256_BYTES];
        crate::hex::encode_into(digest.as_ref(), &mut digits);
        Some(String::from_utf8_lossy(&digits).into_owned())
    }
}

#[cfg(test)]
mod tests;
