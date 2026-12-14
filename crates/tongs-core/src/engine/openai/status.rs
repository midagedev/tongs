use std::collections::BTreeSet;

use serde::Serialize;
use serde::ser::{SerializeMap, Serializer};

use super::error::ServerState;
use super::pages::{
    CacheFilesView, CacheView, Health, OllamaModels, OllamaVersion, PageError, PropsView, Reading,
    SlotsView, Unreadable,
};
use super::transport::Transport;

mod metrics;
mod route;

pub use metrics::{Known, MetricsView, NotFinite, Sample, Unit};
pub use route::Route;
pub(super) use route::{PageBound, SHORT_BOUND, Urls};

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
}

enum Trouble {
    NotOffered,
    Loading,
    Refused { status: u16 },
    Unreadable { what: String },
    Unreachable { what: String },
}

impl Trouble {
    #[inline(never)]
    fn of(error: &PageError) -> Self {
        match error {
            PageError::NotOffered { .. } => Self::NotOffered,
            PageError::Refused {
                status,
                error,
                retry_after,
            } => match ServerState::of_refusal(*status, error, *retry_after) {
                Some(ServerState::Loading) => Self::Loading,
                Some(ServerState::Busy { .. } | ServerState::Unauthorized) | None => {
                    Self::Refused { status: *status }
                }
            },
            PageError::Unreachable(why) => Self::Unreachable {
                what: why.to_string(),
            },
            PageError::Unreadable { why } => Self::Unreadable {
                what: why.to_string(),
            },
        }
    }
}

impl<T> From<Trouble> for Section<T> {
    fn from(trouble: Trouble) -> Self {
        match trouble {
            Trouble::NotOffered => Self::NotOffered,
            Trouble::Loading => Self::Loading,
            Trouble::Refused { status } => Self::Refused { status },
            Trouble::Unreadable { what } => Self::Unreadable { what },
            Trouble::Unreachable { what } => Self::Unreachable { what },
        }
    }
}

fn section<P, V>(fetched: Option<Result<P, PageError>>, derive: impl FnOnce(P) -> V) -> Section<V> {
    match fetched {
        None => Section::NotOffered,
        Some(Ok(page)) => Section::Answered(derive(page)),
        Some(Err(error)) => Trouble::of(&error).into(),
    }
}

fn section_checked<P, V>(
    fetched: Option<Result<P, PageError>>,
    derive: impl FnOnce(P) -> Result<V, Unreadable>,
) -> Section<V> {
    match fetched {
        None => Section::NotOffered,
        Some(Ok(page)) => match derive(page) {
            Ok(view) => Section::Answered(view),
            Err(why) => Section::Unreadable {
                what: why.to_string(),
            },
        },
        Some(Err(error)) => Trouble::of(&error).into(),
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
    pub(super) fn is_absent(&self, route: Route) -> bool {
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

pub(crate) async fn read(transport: &Transport, remembered: &mut Remembered) -> ServerStatus {
    let mut reading = Reading::for_status(transport, remembered);
    reading.status_round().await;
    let props = section(reading.take_props(), |props| PropsView::of(&props));
    let (ollama_version, ollama_ps) = match props {
        Section::Answered(_) => (Section::NotOffered, Section::NotOffered),
        Section::NotOffered
        | Section::Loading
        | Section::Refused { .. }
        | Section::Unreadable { .. }
        | Section::Unreachable { .. } => {
            reading.ollama_version().await;
            let version = section_checked(reading.take_ollama_version(), OllamaVersion::of);
            let models = match version {
                Section::Answered(_) => {
                    reading.ps().await;
                    section(reading.take_ps(), |ps| OllamaModels::of(&ps))
                }
                Section::NotOffered
                | Section::Loading
                | Section::Refused { .. }
                | Section::Unreadable { .. }
                | Section::Unreachable { .. } => Section::NotOffered,
            };
            (version, models)
        }
    };
    let status = ServerStatus {
        health: section_checked(reading.take_health(), Health::of),
        props,
        slots: section(reading.take_slots(), SlotsView::of),
        metrics: section(reading.take_metrics(), |view| view),
        cache: section(reading.take_cache(), CacheView::of),
        cache_files: section(reading.take_cache_files(), CacheFilesView::of),
        ollama_version,
        ollama_ps,
    };
    remembered.learn(&status);
    status
}
