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
mod stream;
mod tls;
mod transport;
mod units;

pub use adapter::{ConnectError, NoList, OpenAi, OpenAiConfig};
pub use answer::{
    Answer, Call, Completion, Delta, Figures, Report, Reused, Sink, Timed, TimingsReport,
};
pub use endpoint::{Bearer, Endpoint, Reach, SetupError};
pub use error::{OpenAiError, Retry, RetryAfter, ServerError, ServerState};
pub use identity::IdentityError;
pub use props::Declaration;
pub use ready::{Loading, POLL, Wait};
pub use stream::ChatStream;
pub use transport::{Timeouts, Transport};
pub use units::{Millis, Tokens, UnixMillis};

#[cfg(test)]
mod tests;
