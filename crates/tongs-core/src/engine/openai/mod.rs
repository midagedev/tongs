//! The OpenAI-compatible wire client, below the engine contract: HTTP and TLS, the server-sent event decoder, the
//! decoder of chat chunks into typed deltas, and the errors of design §4.1 with the retry class design §6.3 gives each.
//!
//! This is the adapter's layer. Its types (`Delta`, `Sink`, `Answer`, `Call`, `Completion`, `Reused`, `ServerError`,
//! `Tokens`, `Millis`, `UnixMillis`, `RetryAfter`, and [`OpenAiError`] for `EngineError`) carry design §4.1's names so
//! the adapter that maps them onto the core's `Engine`, `Sink` and `EngineError` does so mechanically. The request body
//! is built elsewhere and arrives as bytes; nothing here serialises a message (R22, R24).
//!
//! ```text
//!   caller ── body bytes ──▶ Transport::chat ──▶ ChatStream::read(sink) ──▶ Completion
//!                              │  POST, limits,        │  SSE events → deltas,
//!                              │  HTTP errors          │  usage/timings, stream errors
//!                              ▼                       ▼
//!                           endpoint, tls          sse, chunk, answer
//! ```
//!
//! # Use
//!
//! ```no_run
//! # async fn demo() -> Result<(), Box<dyn std::error::Error>> {
//! use bytes::Bytes;
//! use tongs_core::engine::openai::{Delta, Endpoint, Sink, Timeouts, Transport};
//!
//! struct Print;
//! impl Sink for Print {
//!     fn delta(&mut self, delta: Delta<'_>) {
//!         let _ = delta; // the loop's sink feeds the event stream here and never blocks
//!     }
//! }
//!
//! let endpoint = Endpoint::parse("http://127.0.0.1:8080")?;
//! let transport = Transport::new(&endpoint, None, Timeouts::default())?;
//! let body = Bytes::from_static(br#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#);
//! let mut stream = transport.chat(body).await?;
//! let completion = stream.read(&mut Print).await?;
//! assert!(completion.answer.finish.is_some());
//! # Ok(())
//! # }
//! ```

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
