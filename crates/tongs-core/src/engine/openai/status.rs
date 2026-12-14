use std::collections::BTreeSet;
use std::time::Duration;

use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};
use tokio::time::{Instant, timeout_at};

use super::error::{CONTEXT_FULL_STATUS, OpenAiError, ServerState};
use super::props::NotProps;
use super::transport::Transport;
use super::units::Millis;

mod metrics;
mod parse;
mod route;

pub use metrics::{Known, MetricsView, NotFinite, Sample, Unit};
pub use parse::{
    CacheEntry, CacheFile, CacheFilesView, CacheRam, CacheView, Health, OllamaModel, OllamaModels,
    OllamaVersion, PropsView, SlotView, SlotsView,
};
pub use route::Route;
pub(super) use route::Urls;

// PIN(2026-12-14): design value; llama-server answers /slots and /metrics between decode batches, so a long prompt
// batch can hold an answer for seconds; a reading that waits longer is not a reading.
const BOUND: Millis = Millis::new(10_000);

#[derive(Debug, thiserror::Error)]
enum Unreadable {
    #[error("not JSON ({0})")]
    NotJson(serde_json::Error),
    #[error("not UTF-8 text")]
    NotText,
    #[error("the body is not {wanted}")]
    Shape { wanted: &'static str },
    #[error("the body has no {field}")]
    Missing { field: &'static str },
    #[error("{0}")]
    Props(NotProps),
    #[error("the body holds no metric lines")]
    NoMetrics,
    #[error("none of its {lines} metric lines could be read")]
    NoReadableMetrics { lines: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Answered,
    NotOffered,
    Loading,
    Refused { status: u16 },
    Unreadable,
    Unreachable,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Section<T> {
    Answered(T),
    NotOffered,
    Loading,
    Refused { status: u16 },
    Unreadable { what: String },
    Unreachable { what: String },
}

fn trouble_words(kind: Kind, what: &str) -> Option<String> {
    match kind {
        Kind::Answered => None,
        Kind::NotOffered => Some("not offered".to_owned()),
        Kind::Loading => Some("loading".to_owned()),
        Kind::Refused { status } => Some(format!("refused ({status})")),
        Kind::Unreadable => Some(format!("unreadable: {what}")),
        Kind::Unreachable => Some(format!("unreachable: {what}")),
    }
}

impl<T> Section<T> {
    #[must_use]
    pub const fn kind(&self) -> Kind {
        match self {
            Self::Answered(_) => Kind::Answered,
            Self::NotOffered => Kind::NotOffered,
            Self::Loading => Kind::Loading,
            Self::Refused { status } => Kind::Refused { status: *status },
            Self::Unreadable { .. } => Kind::Unreadable,
            Self::Unreachable { .. } => Kind::Unreachable,
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Answered(_) => "answered",
            Self::NotOffered => "not_offered",
            Self::Loading => "loading",
            Self::Refused { .. } => "refused",
            Self::Unreadable { .. } => "unreadable",
            Self::Unreachable { .. } => "unreachable",
        }
    }

    #[must_use]
    pub const fn answered(&self) -> Option<&T> {
        match self {
            Self::Answered(view) => Some(view),
            Self::NotOffered
            | Self::Loading
            | Self::Refused { .. }
            | Self::Unreadable { .. }
            | Self::Unreachable { .. } => None,
        }
    }

    #[must_use]
    pub fn trouble(&self) -> Option<String> {
        let what = match self {
            Self::Unreadable { what } | Self::Unreachable { what } => what.as_str(),
            Self::Answered(_) | Self::NotOffered | Self::Loading | Self::Refused { .. } => "",
        };
        trouble_words(self.kind(), what)
    }

    fn of(error: &OpenAiError) -> Self {
        match error {
            OpenAiError::Http {
                status,
                error,
                retry_after,
            } => match (
                *status,
                ServerState::of_refusal(*status, error, *retry_after),
            ) {
                (_, Some(ServerState::Loading)) => Self::Loading,
                (404 | 501, _) => Self::NotOffered,
                (status, _) => Self::Refused { status },
            },
            OpenAiError::ContextFull { .. } => Self::Refused {
                status: CONTEXT_FULL_STATUS,
            },
            OpenAiError::Connect { detail, .. } => Self::Unreachable {
                what: detail.clone(),
            },
            OpenAiError::FirstTokenTimeout { waited } => Self::Unreachable {
                what: format!("no answer in {waited}"),
            },
            OpenAiError::Malformed { what, .. } => Self::Unreadable { what: what.clone() },
            OpenAiError::StreamCut { why, .. } => Self::Unreadable { what: why.clone() },
            OpenAiError::StreamError { error, .. } => Self::Unreadable {
                what: error.to_string(),
            },
        }
    }
}

impl Section<Vec<u8>> {
    fn parsed<T>(self, parse: fn(&[u8]) -> Result<T, Unreadable>) -> Section<T> {
        match self {
            Self::Answered(body) => match parse(&body) {
                Ok(view) => Section::Answered(view),
                Err(error) => Section::Unreadable {
                    what: error.to_string(),
                },
            },
            Self::NotOffered => Section::NotOffered,
            Self::Loading => Section::Loading,
            Self::Refused { status } => Section::Refused { status },
            Self::Unreadable { what } => Section::Unreadable { what },
            Self::Unreachable { what } => Section::Unreachable { what },
        }
    }
}

impl<T: Serialize> Serialize for Section<T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("state", self.name())?;
        match self {
            Self::Answered(view) => map.serialize_entry("data", view)?,
            Self::Refused { status } => map.serialize_entry("status", status)?,
            Self::Unreadable { what } | Self::Unreachable { what } => {
                map.serialize_entry("detail", what)?;
            }
            Self::NotOffered | Self::Loading => {}
        }
        map.end()
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ServerStatus {
    pub health: Section<Health>,
    pub props: Section<PropsView>,
    pub slots: Section<SlotsView>,
    pub metrics: Section<MetricsView>,
    pub cache: Section<CacheView>,
    pub cache_files: Section<CacheFilesView>,
    pub ollama_version: Section<OllamaVersion>,
    pub ollama_ps: Section<OllamaModels>,
}

impl ServerStatus {
    #[must_use]
    pub const fn kinds(&self) -> [(Route, Kind); 8] {
        [
            (Route::Health, self.health.kind()),
            (Route::Props, self.props.kind()),
            (Route::Slots, self.slots.kind()),
            (Route::Metrics, self.metrics.kind()),
            (Route::Cache, self.cache.kind()),
            (Route::CacheFiles, self.cache_files.kind()),
            (Route::OllamaVersion, self.ollama_version.kind()),
            (Route::OllamaPs, self.ollama_ps.kind()),
        ]
    }

    #[must_use]
    pub fn reached(&self) -> bool {
        // WHY: the Ollama routes are asked only after these six, so they say nothing about whether a server answered.
        [
            self.health.kind(),
            self.props.kind(),
            self.slots.kind(),
            self.metrics.kind(),
            self.cache.kind(),
            self.cache_files.kind(),
        ]
        .iter()
        .any(|kind| *kind != Kind::Unreachable)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Remembered {
    absent: BTreeSet<Route>,
}

impl Remembered {
    fn is_absent(&self, route: Route) -> bool {
        self.absent.contains(&route)
    }

    fn learn(&mut self, status: &ServerStatus) {
        for (route, kind) in status.kinds() {
            if kind == Kind::NotOffered {
                self.absent.insert(route);
            }
        }
    }
}

struct Asker<'a> {
    transport: &'a Transport,
    remembered: &'a Remembered,
    deadline: Instant,
}

impl Asker<'_> {
    async fn body(&self, route: Route) -> Section<Vec<u8>> {
        if self.remembered.is_absent(route) {
            return Section::NotOffered;
        }
        match timeout_at(self.deadline, self.transport.page(route)).await {
            Err(_elapsed) => Section::of(&OpenAiError::FirstTokenTimeout { waited: BOUND }),
            Ok(Err(error)) => Section::of(&error),
            Ok(Ok(body)) => Section::Answered(body),
        }
    }

    async fn ollama(
        &self,
        props: &Section<PropsView>,
    ) -> (Section<OllamaVersion>, Section<OllamaModels>) {
        match props {
            Section::Answered(_) => (Section::NotOffered, Section::NotOffered),
            Section::NotOffered
            | Section::Loading
            | Section::Refused { .. }
            | Section::Unreadable { .. }
            | Section::Unreachable { .. } => {
                let version = self
                    .body(Route::OllamaVersion)
                    .await
                    .parsed(parse::ollama_version);
                let models = match version {
                    Section::Answered(_) => self
                        .body(Route::OllamaPs)
                        .await
                        .parsed(parse::ollama_models),
                    Section::NotOffered
                    | Section::Loading
                    | Section::Refused { .. }
                    | Section::Unreadable { .. }
                    | Section::Unreachable { .. } => Section::NotOffered,
                };
                (version, models)
            }
        }
    }
}

pub(crate) async fn read(transport: &Transport, remembered: &mut Remembered) -> ServerStatus {
    let deadline = Instant::now() + Duration::from_millis(BOUND.get());
    let ask = Asker {
        transport,
        remembered,
        deadline,
    };
    let (health, props, slots, metrics, cache, cache_files) = tokio::join!(
        ask.body(Route::Health),
        ask.body(Route::Props),
        ask.body(Route::Slots),
        ask.body(Route::Metrics),
        ask.body(Route::Cache),
        ask.body(Route::CacheFiles),
    );
    let health = health.parsed(parse::health);
    let props = props.parsed(parse::props);
    let slots = slots.parsed(parse::slots);
    let metrics = metrics.parsed(metrics::parse);
    let cache = cache.parsed(parse::cache);
    let cache_files = cache_files.parsed(parse::cache_files);
    let (ollama_version, ollama_ps) = ask.ollama(&props).await;
    let status = ServerStatus {
        health,
        props,
        slots,
        metrics,
        cache,
        cache_files,
        ollama_version,
        ollama_ps,
    };
    remembered.learn(&status);
    status
}
