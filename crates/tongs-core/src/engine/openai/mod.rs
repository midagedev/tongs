mod adapter;
mod answer;
mod chunk;
pub(crate) mod convert;
mod endpoint;
mod error;
mod http_date;
mod identity;
mod props;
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
pub use error::{OpenAiError, Overflow, Retry, RetryAfter, ServerError, ServerState};
pub use identity::IdentityError;
pub use props::Declaration;
pub use ready::{Loading, POLL, Wait};
pub use status::{
    CacheEntry, CacheFile, CacheFilesView, CacheRam, CacheView, Health, Kind, Known, MetricsView,
    NotFinite, OllamaModel, OllamaModels, OllamaVersion, PropsView, Remembered, Route, Sample,
    Section, ServerStatus, SlotView, SlotsView, Unit,
};
pub use stream::ChatStream;
pub use transport::{Timeouts, Transport};
pub use units::{Millis, Tokens, UnixMillis};
pub use window::{Loaded, WindowRoute};

#[cfg(test)]
mod tests;
