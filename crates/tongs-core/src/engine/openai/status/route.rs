use hyper::Uri;

use crate::engine::openai::endpoint::{Endpoint, SetupError};
use crate::engine::openai::units::Millis;

// PIN(2026-12-14): design value; a page is a small JSON document or a page of metric lines; the captured /props
// documents are 14 KB with an 11 KB chat template (tests/shapes/*/03-props.body), and a server lists tens of models at
// about 200 bytes each.
const MAX_PAGE_BODY: usize = 1024 * 1024;

// PIN(2026-12-14): design value; llama-server answers /slots and /metrics between decode batches, so a long prompt
// batch can hold an answer for seconds; a reading that waits longer is not a reading.
pub(crate) const SHORT_BOUND: Millis = Millis::new(10_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PageBound {
    Transport,
    Short,
    Unbounded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {
    Models,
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
    pub const ALL: [Self; 12] = [
        Self::Models,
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
            Self::Models => "models",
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
            Self::Models => "/models",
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
            Self::Models => "the model list",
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

    pub(crate) const fn bound(self) -> PageBound {
        match self {
            Self::Models => PageBound::Transport,
            Self::InputTokens => PageBound::Unbounded,
            Self::Health
            | Self::Props
            | Self::Slots
            | Self::Metrics
            | Self::Cache
            | Self::CacheFiles
            | Self::OllamaVersion
            | Self::OllamaPs
            | Self::OllamaShow
            | Self::LmStudioModels => PageBound::Short,
        }
    }

    pub(crate) const fn size_limit(self) -> usize {
        let _ = self;
        MAX_PAGE_BODY
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Urls {
    models: Uri,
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
            models: endpoint.api(Route::Models.path())?,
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
            Route::Models => &self.models,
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
