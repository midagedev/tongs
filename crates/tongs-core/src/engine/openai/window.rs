use super::pages::{LmStudio, OllamaModel, OllamaModels, Show};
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

pub(crate) fn from_ps(ps: &OllamaModels, model: &ModelName) -> Option<Loaded> {
    ps.models
        .iter()
        .filter(|entry| listed_as(entry, model))
        .find_map(|entry| positive(entry.context_length))
        .map(|tokens| Loaded {
            tokens,
            route: WindowRoute::OllamaPs,
        })
}

// WHY: Ollama's `serving_context_length` is the limit its configuration makes known "without loading the model"
// (api/types.go): a declared window, not a loaded one.
pub(crate) fn from_show(show: &Show) -> Option<Loaded> {
    positive(show.serving_context_length).map(|tokens| Loaded {
        tokens,
        route: WindowRoute::OllamaShow,
    })
}

pub(crate) fn from_lmstudio(page: &LmStudio, model: &ModelName) -> Option<Loaded> {
    let instances = page
        .models
        .iter()
        .find(|entry| entry.key.as_deref() == Some(model.as_str()))?
        .loaded_instances
        .as_deref()?;
    let instance = match instances {
        [only] => only,
        several => several
            .iter()
            .find(|instance| instance.id.as_deref() == Some(model.as_str()))?,
    };
    positive(instance.context_length).map(|tokens| Loaded {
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

fn listed_as(entry: &OllamaModel, model: &ModelName) -> bool {
    let asked = with_tag(model.as_str());
    entry
        .model
        .as_deref()
        .into_iter()
        .chain([entry.name.as_str()])
        .any(|name| with_tag(name) == asked)
}

fn positive(tokens: Option<Tokens>) -> Option<Tokens> {
    tokens.filter(|count| count.get() > 0)
}
