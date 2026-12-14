use serde_json::Value;

use super::status::Route;
use crate::engine::ModelName;
use crate::units::Tokens;

const NUM_CTX: &str = "num_ctx";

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
        .filter(|entry| named(entry, &["model", "name"], model))
        .find_map(|entry| positive(entry.get("context_length")))
        .map(|tokens| Loaded {
            tokens,
            route: WindowRoute::OllamaPs,
        })
}

pub(crate) fn from_show(body: &[u8]) -> Option<Loaded> {
    let document: Value = serde_json::from_slice(body).ok()?;
    let tokens = positive(document.get("serving_context_length")).or_else(|| {
        document
            .get("parameters")?
            .as_str()?
            .lines()
            .find_map(num_ctx)
    })?;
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

fn num_ctx(line: &str) -> Option<Tokens> {
    let mut words = line.split_whitespace();
    if words.next()? != NUM_CTX {
        return None;
    }
    let count = words.next()?.parse::<u64>().ok()?;
    (count > 0).then(|| Tokens::new(count))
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
