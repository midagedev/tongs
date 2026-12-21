use std::fmt;

use bytes::Bytes;

use super::error::{LoadProgress, RetryAfter, ServerError};
use super::status::{Bound, Route};
use super::transport::Transport;
use super::units::Millis;

mod fields;
mod llama;
mod metrics;
mod ollama;
mod openai;
mod props;
mod reading;

pub use llama::{
    CacheEntry, CacheFile, CacheFilesView, CacheRam, CacheView, Health, SlotView, SlotsView,
};
pub use metrics::{Known, MetricsView, NotFinite, Sample, Unit};
pub(crate) use ollama::{LmStudio, Show};
pub use ollama::{OllamaModel, OllamaModels, OllamaVersion};
pub(crate) use openai::{InputTokens, Models, ReleaseAnswer};
pub(crate) use props::Props;
pub use props::{Declaration, PropsView};
pub(crate) use reading::{Reading, StatusCore};

pub mod key {
    pub use super::llama::{N_DECODED, STATUS};
    pub use super::ollama::{CONTEXT_LENGTH, EXPIRES_AT, MODEL, SIZE, SIZE_VRAM, VERSION};
    pub use super::props::{
        BUILD_INFO, IS_SLEEPING, MODEL_ALIAS, MODEL_PATH, N_CTX, SUPPORTS_PARALLEL_TOOL_CALLS,
        SUPPORTS_TOOLS, TOTAL_SLOTS, VISION,
    };
}

pub(crate) trait Page: Sized {
    const ROUTE: Route;

    fn read(body: &[u8]) -> Result<Self, Unreadable>;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Unreachable {
    Connect { detail: String },
    TimedOut { waited: Millis },
    Cut { what: String },
}

impl fmt::Display for Unreachable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Connect { detail } => f.write_str(detail),
            Self::TimedOut { waited } => write!(f, "no answer in {waited}"),
            Self::Cut { what } => f.write_str(what),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum Unreadable {
    #[error("{what}")]
    Body { what: String },
    #[error("not JSON ({0})")]
    NotJson(serde_json::Error),
    #[error("not UTF-8 text")]
    NotText,
    #[error("the body is not {wanted}")]
    Shape { wanted: &'static str },
    #[error("the body has no {field}")]
    Missing { field: &'static str },
    #[error("the /props body is not a JSON object ({0})")]
    NotProps(String),
    #[error("the body holds no metric lines")]
    NoMetrics,
    #[error("none of its {lines} metric lines could be read")]
    NoReadableMetrics { lines: usize },
}

#[derive(Debug)]
pub(crate) enum PageError {
    Unreachable(Unreachable),
    Refused {
        status: u16,
        error: Box<ServerError>,
        retry_after: Option<RetryAfter>,
        progress: Option<LoadProgress>,
    },
    NotOffered {
        status: u16,
        error: Box<ServerError>,
    },
    Unreadable {
        why: Unreadable,
    },
}

pub(crate) async fn get<P: Page>(
    transport: &Transport,
    body: Option<Bytes>,
    bound: Bound,
) -> Result<P, PageError> {
    let raw = transport.fetch_page(P::ROUTE, body, bound).await?;
    P::read(&raw).map_err(|why| PageError::Unreadable { why })
}
