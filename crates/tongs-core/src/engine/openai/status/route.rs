use hyper::Uri;

use crate::engine::openai::endpoint::{Endpoint, SetupError};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {
    Health,
    Props,
    Slots,
    Metrics,
    Cache,
    CacheFiles,
    OllamaVersion,
    OllamaPs,
    OllamaShow,
    LmStudioModels,
    InputTokens,
}

impl Route {
    pub const ALL: [Self; 11] = [
        Self::Health,
        Self::Props,
        Self::Slots,
        Self::Metrics,
        Self::Cache,
        Self::CacheFiles,
        Self::OllamaVersion,
        Self::OllamaPs,
        Self::OllamaShow,
        Self::LmStudioModels,
        Self::InputTokens,
    ];

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Health => "health",
            Self::Props => "props",
            Self::Slots => "slots",
            Self::Metrics => "metrics",
            Self::Cache => "cache",
            Self::CacheFiles => "cache_files",
            Self::OllamaVersion => "ollama_version",
            Self::OllamaPs => "ollama_ps",
            Self::OllamaShow => "ollama_show",
            Self::LmStudioModels => "lmstudio_models",
            Self::InputTokens => "input_tokens",
        }
    }

    #[must_use]
    pub const fn path(self) -> &'static str {
        match self {
            Self::Health => "/health",
            Self::Props => "/props",
            Self::Slots => "/slots",
            Self::Metrics => "/metrics",
            Self::Cache => "/cache",
            Self::CacheFiles => "/cache/files",
            Self::OllamaVersion => "/api/version",
            Self::OllamaPs => "/api/ps",
            Self::OllamaShow => "/api/show",
            Self::LmStudioModels => "/api/v1/models",
            Self::InputTokens => "/chat/completions/input_tokens",
        }
    }

    pub(crate) const fn answer(self) -> &'static str {
        match self {
            Self::Health => "the /health answer",
            Self::Props => "the /props document",
            Self::Slots => "the /slots answer",
            Self::Metrics => "the /metrics answer",
            Self::Cache => "the /cache answer",
            Self::CacheFiles => "the /cache/files answer",
            Self::OllamaVersion => "the /api/version answer",
            Self::OllamaPs => "the /api/ps answer",
            Self::OllamaShow => "the /api/show answer",
            Self::LmStudioModels => "the /api/v1/models answer",
            Self::InputTokens => "the input token count",
        }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Urls {
    health: Uri,
    props: Uri,
    slots: Uri,
    metrics: Uri,
    cache: Uri,
    cache_files: Uri,
    ollama_version: Uri,
    ollama_ps: Uri,
    ollama_show: Uri,
    lmstudio_models: Uri,
    input_tokens: Uri,
}

impl Urls {
    pub(crate) fn of(endpoint: &Endpoint) -> Result<Self, SetupError> {
        Ok(Self {
            health: endpoint.server(Route::Health.path())?,
            props: endpoint.server(Route::Props.path())?,
            slots: endpoint.server(Route::Slots.path())?,
            metrics: endpoint.server(Route::Metrics.path())?,
            cache: endpoint.server(Route::Cache.path())?,
            cache_files: endpoint.server(Route::CacheFiles.path())?,
            ollama_version: endpoint.server(Route::OllamaVersion.path())?,
            ollama_ps: endpoint.server(Route::OllamaPs.path())?,
            ollama_show: endpoint.server(Route::OllamaShow.path())?,
            lmstudio_models: endpoint.server(Route::LmStudioModels.path())?,
            input_tokens: endpoint.api(Route::InputTokens.path())?,
        })
    }

    pub(crate) const fn get(&self, route: Route) -> &Uri {
        match route {
            Route::Health => &self.health,
            Route::Props => &self.props,
            Route::Slots => &self.slots,
            Route::Metrics => &self.metrics,
            Route::Cache => &self.cache,
            Route::CacheFiles => &self.cache_files,
            Route::OllamaVersion => &self.ollama_version,
            Route::OllamaPs => &self.ollama_ps,
            Route::OllamaShow => &self.ollama_show,
            Route::LmStudioModels => &self.lmstudio_models,
            Route::InputTokens => &self.input_tokens,
        }
    }
}
