use ring::digest::{Context, SHA256};
use serde::Serialize;

use super::fields::{self, Object};
use super::{Page, Unreadable};
use crate::engine::openai::status::Route;
use crate::sight::{self, Declared};
use crate::units::Tokens;

const SHA256_BYTES: usize = 32;

pub const MODEL_ALIAS: &str = "model_alias";
pub const MODEL_PATH: &str = "model_path";
pub const BUILD_INFO: &str = "build_info";
pub const N_CTX: &str = "n_ctx";
pub const TOTAL_SLOTS: &str = "total_slots";
pub const SUPPORTS_TOOLS: &str = "supports_tools";
pub const SUPPORTS_PARALLEL_TOOL_CALLS: &str = "supports_parallel_tool_calls";
pub const VISION: &str = "vision";
pub const IS_SLEEPING: &str = "is_sleeping";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct EngineModel {
    pub(crate) format: Option<String>,
    pub(crate) arch: Option<String>,
    pub(crate) quant: Option<String>,
    pub(crate) bytes: Option<u64>,
    pub(crate) files: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Props {
    pub(crate) engine_name: Option<String>,
    pub(crate) engine_model: Option<EngineModel>,
    pub(crate) model_alias: Option<String>,
    pub(crate) model_path: Option<String>,
    pub(crate) build_info: Option<String>,
    pub(crate) n_ctx: Option<u64>,
    pub(crate) total_slots: Option<u64>,
    pub(crate) vision: Option<bool>,
    pub(crate) supports_tools: Option<bool>,
    pub(crate) supports_parallel_tool_calls: Option<bool>,
    pub(crate) supports_preserve_reasoning: Option<bool>,
    pub(crate) reasoning_effort_levels: Option<Vec<String>>,
    pub(crate) thinking_off: Option<String>,
    pub(crate) reasoning_budget: Option<String>,
    pub(crate) chat_template: Option<String>,
    pub(crate) is_sleeping: Option<bool>,
    pub(crate) cache_release: Option<u64>,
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
    pub cache_release: Option<u64>,
}

impl Declaration {
    pub const BUDGET_PER_REQUEST: &'static str = "request";

    #[must_use]
    pub fn releases_cache(&self) -> bool {
        self.cache_release.is_some_and(|version| version >= 1)
    }

    #[must_use]
    pub fn budget_per_request(&self) -> bool {
        self.reasoning_budget.as_deref() == Some(Self::BUDGET_PER_REQUEST)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PropsView {
    pub model_alias: Option<String>,
    pub model_path: Option<String>,
    pub build_info: Option<String>,
    pub n_ctx: Option<Tokens>,
    pub total_slots: Option<u64>,
    pub supports_tools: Option<bool>,
    pub supports_parallel_tool_calls: Option<bool>,
    pub vision: Option<bool>,
    pub is_sleeping: Option<bool>,
}

impl PropsView {
    pub(crate) fn of(props: &Props) -> Self {
        Self {
            model_alias: props.model_alias.clone(),
            model_path: props.model_path.clone(),
            build_info: props.build_info.clone(),
            n_ctx: props.context(),
            total_slots: props.slots(),
            supports_tools: props.supports_tools,
            supports_parallel_tool_calls: props.supports_parallel_tool_calls,
            vision: props.vision,
            is_sleeping: props.is_sleeping,
        }
    }
}

fn engine_model(facts: &Object) -> Option<EngineModel> {
    let model = EngineModel {
        format: fields::text(facts, "format"),
        arch: fields::text(facts, "arch"),
        quant: fields::text(facts, "quant"),
        bytes: fields::whole(facts, "bytes"),
        files: fields::whole(facts, "files"),
    };
    (model != EngineModel::default()).then_some(model)
}

impl Page for Props {
    const ROUTE: Route = Route::Props;

    fn read(body: &[u8]) -> Result<Self, Unreadable> {
        let document = fields::props_document(body)?;
        let top = fields::object(&document)
            .map_err(|_| Unreadable::NotProps("it is another JSON value".to_owned()))?;
        let engine = fields::within(top, "engine");
        let caps = fields::within(top, "chat_template_caps");
        let flag = |name: &str| caps.and_then(|caps| fields::flag(caps, name));
        Ok(Self {
            engine_name: engine.and_then(|engine| fields::text(engine, "name")),
            engine_model: engine
                .and_then(|engine| fields::within(engine, "model"))
                .and_then(engine_model),
            model_alias: fields::text(top, MODEL_ALIAS),
            model_path: fields::text(top, MODEL_PATH),
            build_info: fields::text(top, BUILD_INFO),
            n_ctx: fields::within(top, "default_generation_settings")
                .and_then(|settings| fields::whole(settings, N_CTX)),
            total_slots: fields::whole(top, TOTAL_SLOTS),
            vision: fields::within(top, "modalities")
                .and_then(|modalities| fields::flag(modalities, VISION)),
            supports_tools: flag(SUPPORTS_TOOLS),
            supports_parallel_tool_calls: flag(SUPPORTS_PARALLEL_TOOL_CALLS),
            supports_preserve_reasoning: flag("supports_preserve_reasoning"),
            reasoning_effort_levels: caps
                .and_then(|caps| fields::texts(caps, "reasoning_effort_levels")),
            thinking_off: fields::text(top, "thinking_off"),
            reasoning_budget: fields::text(top, "reasoning_budget"),
            chat_template: fields::text(top, "chat_template"),
            is_sleeping: fields::flag(top, IS_SLEEPING),
            cache_release: fields::whole(top, "cache_release"),
        })
    }
}

impl Props {
    pub(crate) fn declaration(&self) -> Declaration {
        Declaration {
            software: self.engine_name.clone(),
            build: self.build_info.clone(),
            model_alias: self.model_alias.clone(),
            window: self.context(),
            vision: self.vision,
            slots: self.slots(),
            tools: self.supports_tools,
            parallel_tools: self.supports_parallel_tool_calls,
            preserve_reasoning: self.supports_preserve_reasoning,
            reasoning_effort_levels: self.reasoning_effort_levels.clone(),
            thinking_off: self.thinking_off.clone(),
            reasoning_budget: self.reasoning_budget.clone(),
            cache_release: self.cache_release,
        }
    }

    pub(crate) fn vision(&self) -> Option<Declared> {
        self.vision.map(|vision| Declared {
            vision,
            route: sight::Route::Props,
        })
    }

    pub(crate) fn software(&self) -> Option<&str> {
        self.engine_name.as_deref()
    }

    pub(crate) fn model_alias(&self) -> Option<&str> {
        self.model_alias.as_deref()
    }

    pub(crate) fn context(&self) -> Option<Tokens> {
        self.n_ctx.filter(|window| *window > 0).map(Tokens::new)
    }

    fn slots(&self) -> Option<u64> {
        self.total_slots.filter(|slots| *slots > 0)
    }

    pub(crate) fn fingerprint(&self) -> Option<String> {
        let mut model: Vec<(&str, String)> = Vec::new();
        if let Some(facts) = &self.engine_model {
            for (field, value) in [
                ("format", &facts.format),
                ("arch", &facts.arch),
                ("quant", &facts.quant),
            ] {
                if let Some(value) = value {
                    model.push((field, value.clone()));
                }
            }
            for (field, value) in [("bytes", facts.bytes), ("files", facts.files)] {
                if let Some(value) = value {
                    model.push((field, value.to_string()));
                }
            }
        }
        if model.is_empty()
            && let Some(path) = &self.model_path
        {
            model.push((MODEL_PATH, path.clone()));
        }
        let template = self
            .chat_template
            .as_deref()
            .map(|text| ("chat_template", text));
        let fields: Vec<(&str, &str)> = model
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
