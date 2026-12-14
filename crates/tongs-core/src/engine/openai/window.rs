use serde_json::Value;

use super::status::Route;
use crate::engine::ModelName;
use crate::units::Tokens;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRoute {
    Props,
    OllamaPs,
    OllamaShow,
    LmStudio,
}

impl WindowRoute {
    #[must_use]
    pub const fn route(self) -> Route {
        match self {
            Self::Props => Route::Props,
            Self::OllamaPs => Route::OllamaPs,
            Self::OllamaShow => Route::OllamaShow,
            Self::LmStudio => Route::LmStudioModels,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        self.route().path()
    }

    #[must_use]
    pub const fn is_declared(self) -> bool {
        match self {
            Self::OllamaShow => true,
            Self::Props | Self::OllamaPs | Self::LmStudio => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub tokens: Tokens,
    pub route: WindowRoute,
}

pub(crate) fn from_ps(body: &[u8], model: &ModelName) -> Option<Loaded> {
    let document: Value = serde_json::from_slice(body).ok()?;
    document
        .get("models")?
        .as_array()?
        .iter()
        .filter(|entry| listed_as(entry, model))
        .find_map(|entry| positive(entry.get("context_length")))
        .map(|tokens| Loaded {
            tokens,
            route: WindowRoute::OllamaPs,
        })
}

// WHY: Ollama's `serving_context_length` is the limit its configuration makes known "without loading the model"
// (api/types.go): a declared window, not a loaded one.
pub(crate) fn from_show(body: &[u8]) -> Option<Loaded> {
    let document: Value = serde_json::from_slice(body).ok()?;
    let tokens = positive(document.get("serving_context_length"))?;
    Some(Loaded {
        tokens,
        route: WindowRoute::OllamaShow,
    })
}

pub(crate) fn from_lmstudio(body: &[u8], model: &ModelName) -> Option<Loaded> {
    let document: Value = serde_json::from_slice(body).ok()?;
    let instances = document
        .get("models")?
        .as_array()?
        .iter()
        .find(|entry| named(entry, &["key"], model))?
        .get("loaded_instances")?
        .as_array()?;
    let instance = match instances.as_slice() {
        [only] => only,
        several => several
            .iter()
            .find(|instance| named(instance, &["id"], model))?,
    };
    let tokens = positive(instance.get("config")?.get("context_length"))?;
    Some(Loaded {
        tokens,
        route: WindowRoute::LmStudio,
    })
}

// PIN(2026-12-14): "latest", from Ollama's docs/api.md, "Model names": "The tag is optional and, if not provided, will
// default to `latest`." A name has a tag when its last path segment has a colon; a registry host may carry a port.
const DEFAULT_TAG: &str = "latest";

fn with_tag(name: &str) -> String {
    let last = name.rsplit('/').next().unwrap_or(name);
    if last.contains(':') {
        name.to_owned()
    } else {
        format!("{name}:{DEFAULT_TAG}")
    }
}

fn listed_as(entry: &Value, model: &ModelName) -> bool {
    let asked = with_tag(model.as_str());
    ["model", "name"].iter().any(|key| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|name| with_tag(name) == asked)
    })
}

fn named(entry: &Value, keys: &[&str], model: &ModelName) -> bool {
    keys.iter().any(|key| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .is_some_and(|name| name == model.as_str())
    })
}

fn positive(value: Option<&Value>) -> Option<Tokens> {
    value
        .and_then(Value::as_u64)
        .filter(|count| *count > 0)
        .map(Tokens::new)
}
