mod adapter;
mod answer;
mod chunk;
pub(crate) mod convert;
mod endpoint;
mod error;
mod http_date;
mod identity;
mod pages;
mod ready;
mod sse;
mod status;
mod stream;
mod tls;
mod transport;
mod units;
mod window;

pub use adapter::{ConnectError, NoList, OpenAi, OpenAiConfig};
pub use answer::{
    Answer, Call, Completion, Delta, Figures, Report, Reused, Sink, Timed, TimingsReport,
};
pub use endpoint::{Bearer, Endpoint, Reach, SetupError};
pub use error::{LoadProgress, OpenAiError, Overflow, Retry, RetryAfter, ServerError, ServerState};
pub use identity::IdentityError;
pub use pages::{
    CacheEntry, CacheFile, CacheFilesView, CacheRam, CacheView, Declaration, Health, Known,
    MetricsView, NotFinite, OllamaModel, OllamaModels, OllamaVersion, PropsView, Sample, SlotView,
    SlotsView, Unit, key,
};
pub use ready::{Loading, POLL, Wait};
pub use status::{Kind, Remembered, Route, Section, ServerStatus};
pub use stream::ChatStream;
pub use transport::{Timeouts, Transport};
pub use units::{Millis, Tokens, UnixMillis};
pub use window::{Loaded, WindowRoute};

#[cfg(test)]
mod tests;
