//! The HTTP layer: one request to `{base}/v1/chat/completions` or `{base}/v1/models`, the limits on how long the server
//! may be silent, and an HTTP error turned into a named one before any stream is handed out.
//!
//! The client is hyper's pooled one over rustls (chosen over reqwest for its dependency count, see the crate's
//! `Cargo.toml`). A connection that carried a finished answer goes back to the pool for the next turn; one that did not
//! (a stream dropped half-way, a cancelled request) is closed, so a client that leaves is seen by the server to leave.
//!
//! # Limits
//!
//! `connect` bounds the whole connect: name lookup, TCP and the TLS handshake. `first_byte` runs from the call until the
//! first byte of the response *body* has arrived, connect time included; a server that holds its head back while it
//! reads a long prompt, and one that sends its head early and its body late, are both waited for as long as it says.
//! After that byte no limit is set here: the caller's cancellation token ends a stream that stalls. `drain` is the one
//! wait after the answer: how long a finished stream waits for the body's closing bytes, so that its connection goes
//! back to the pool.

use std::error::Error;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::header::{
    ACCEPT, AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderValue, RETRY_AFTER, USER_AGENT,
};
use hyper::http::response::Parts;
use hyper::{Method, Request, StatusCode, Uri};
use hyper_rustls::{HttpsConnector, HttpsConnectorBuilder};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::{TokioExecutor, TokioTimer};
use rustls::ClientConfig;
use serde::Deserialize;
use tokio::time::{Instant, timeout};
use tower_service::Service;

use super::answer::Answer;
use super::endpoint::{Bearer, Endpoint, SetupError};
use super::error::{OpenAiError, RetryAfter, ServerError, chain, connect_detail};
use super::http_date;
use super::stream::ChatStream;
use super::tls;
use super::units::Millis;

/// The chat route, under the API's base ([`Endpoint::api`]; design §4.1).
const CHAT_ROUTE: &str = "/chat/completions";

/// The model list route, under the API's base (design §4.2).
pub(crate) const MODELS_ROUTE: &str = "/models";

/// The route a server describes itself at (design §4.2): llama-server and bloomery answer it, a plain OpenAI-compatible
/// server may not.
const PROPS_ROUTE: &str = "/props";

/// Bytes of an error body read; the rest is dropped with the connection.
// PIN(2026-12-09): design value; an error object is a few hundred bytes, an HTML error page a few kilobytes.
const MAX_ERROR_BODY: usize = 64 * 1024;

/// Bytes of a model list read; more is not a model list.
// PIN(2026-12-09): design value; a server lists tens of models at about 200 bytes each.
const MAX_MODELS_BODY: usize = 1024 * 1024;

/// Bytes of a `/props` document read; more is not one.
// PIN(2026-12-09): design value; the captured documents are 14 KB with an 11 KB chat template (tests/shapes/*/03-props.body).
const MAX_PROPS_BODY: usize = 1024 * 1024;

/// The `Accept` of a chat request.
const ACCEPT_STREAM: &str = "text/event-stream";

/// The media type of a chat stream.
const EVENT_STREAM: &str = "text/event-stream";

/// How long the client waits for a server, in three parts. See the module docs for what each covers.
///
/// Another crate makes one from [`Timeouts::default`] and the `with_*` methods, never as a literal: the type is
/// `#[non_exhaustive]`, so a part added later (a fourth wait) does not break a host that sets the three it knows.
///
/// ```
/// use std::time::Duration;
/// use tongs_core::engine::openai::Timeouts;
///
/// let timeouts = Timeouts::default()
///     .with_connect(Duration::from_secs(3))
///     .with_drain(Duration::from_millis(50));
/// assert_eq!(timeouts.connect, Duration::from_secs(3));
/// assert_eq!(timeouts.first_byte, Timeouts::default().first_byte);
/// ```
///
/// A literal does not compile outside this crate (E0639), which is what keeps a new part from breaking the host:
///
/// ```compile_fail,E0639
/// use std::time::Duration;
/// use tongs_core::engine::openai::Timeouts;
///
/// let literal = Timeouts {
///     connect: Duration::from_secs(3),
///     ..Timeouts::default()
/// };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timeouts {
    /// The longest the connect may take: name lookup, TCP, TLS handshake.
    pub connect: Duration,
    /// The longest between the call and the first byte of the response body: a ceiling for a server that never
    /// answers. Design §6.3's first-token limit is the run's, set from the engine's recorded prefill rate; this must
    /// never be the shorter of the two.
    pub first_byte: Duration,
    /// How long a finished stream waits for the body's closing bytes after `[DONE]`, so that its connection goes back
    /// to the pool. A body that does not end within it costs the next request a new connection, never an error.
    pub drain: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            // PIN(2026-12-09): design value; a live server answers a connect in milliseconds, a dead one never does.
            connect: Duration::from_secs(10),
            // PIN(2026-12-09): design §6.3. This is the transport's ceiling, not the first-token limit: the run sets
            // that limit from the engine's recorded prefill rate, and without a rate no fixed short limit is right
            // (a cold 32k prompt on a laptop takes over a minute to read). So the ceiling is long, the wait is shown,
            // and the person cancels.
            first_byte: Duration::from_secs(600),
            // PIN(2026-12-09): design value; a server ends the body right after `[DONE]`, microseconds on a LAN. One
            // that
            // is slower costs the next request a new connection, never an error.
            drain: Duration::from_millis(100),
        }
    }
}

impl Timeouts {
    /// These limits with another connect limit ([`Timeouts::connect`]).
    #[must_use]
    pub const fn with_connect(self, connect: Duration) -> Self {
        Self { connect, ..self }
    }

    /// These limits with another first-byte limit ([`Timeouts::first_byte`]).
    #[must_use]
    pub const fn with_first_byte(self, first_byte: Duration) -> Self {
        Self { first_byte, ..self }
    }

    /// These limits with another wait for a finished body's end ([`Timeouts::drain`]).
    #[must_use]
    pub const fn with_drain(self, drain: Duration) -> Self {
        Self { drain, ..self }
    }
}

/// A connector that gives up after a limit, on the connect as a whole.
#[derive(Clone, Debug)]
struct TimedConnector<C> {
    inner: C,
    limit: Duration,
}

/// Why a connect failed, as the connector reports it to the pool.
#[derive(Debug)]
pub(crate) enum ConnectFailure {
    /// The limit ran out.
    TimedOut {
        /// The limit.
        limit: Duration,
    },
    /// The lookup, the TCP connect or the TLS handshake failed; the cause is its source.
    Failed(Box<dyn Error + Send + Sync>),
}

impl fmt::Display for ConnectFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TimedOut { limit } => write!(
                f,
                "the name lookup, connect and TLS handshake did not finish in {}",
                Millis::from_duration(*limit)
            ),
            Self::Failed(_) => f.write_str("the name lookup, connect or TLS handshake failed"),
        }
    }
}

impl Error for ConnectFailure {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::TimedOut { .. } => None,
            Self::Failed(cause) => Some(&**cause),
        }
    }
}

impl<C> Service<Uri> for TimedConnector<C>
where
    C: Service<Uri>,
    C::Response: Send + 'static,
    C::Future: Send + 'static,
    C::Error: Into<Box<dyn Error + Send + Sync>>,
{
    type Response = C::Response;
    type Error = ConnectFailure;
    type Future = Pin<Box<dyn Future<Output = Result<C::Response, ConnectFailure>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), ConnectFailure>> {
        self.inner
            .poll_ready(cx)
            .map_err(|cause| ConnectFailure::Failed(cause.into()))
    }

    fn call(&mut self, uri: Uri) -> Self::Future {
        let limit = self.limit;
        let connecting = self.inner.call(uri);
        Box::pin(async move {
            match timeout(limit, connecting).await {
                Ok(connected) => connected.map_err(|cause| ConnectFailure::Failed(cause.into())),
                Err(_elapsed) => Err(ConnectFailure::TimedOut { limit }),
            }
        })
    }
}

type Pool = Client<TimedConnector<HttpsConnector<HttpConnector>>, Full<Bytes>>;

/// The body of a 200 response, read in chunks: the first chunk is read before the body is handed out, to know the server
/// answered, so the body begins with it.
#[derive(Debug)]
pub(crate) struct ResponseBody {
    rest: Incoming,
    stage: Stage,
}

/// Where the reading of a [`ResponseBody`] stands.
#[derive(Debug)]
enum Stage {
    /// The first chunk has been read and is the next to hand out.
    First(Bytes),
    /// The chunks to come are in `rest`.
    Open,
    /// The body ended, so `rest` is not read again: [`ResponseBody::chunk`] says `None` for good. A body that broke is
    /// not a stage: the error is handed out once, and no reader reads on after one.
    Ended,
}

impl ResponseBody {
    /// The body of a response whose first data was read as `first`, or `None` when the body ended before any.
    fn begun(first: Option<Bytes>, rest: Incoming) -> Self {
        let stage = match first {
            Some(first) => Stage::First(first),
            None => Stage::Ended,
        };
        Self { rest, stage }
    }

    /// The next non-empty chunk of the body, or `None` at its end.
    ///
    /// # Errors
    ///
    /// The error that broke the body: a reset, or a chunked body that ended without its closing chunk.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: a chunk is returned whole or not at all, so a dropped future loses nothing. The one await is on the
    /// body in place, and the stage changes only after it.
    pub(crate) async fn chunk(&mut self) -> Result<Option<Bytes>, hyper::Error> {
        match &mut self.stage {
            Stage::First(first) => {
                let first = std::mem::take(first);
                self.stage = Stage::Open;
                Ok(Some(first))
            }
            Stage::Open => {
                let next = next_data(&mut self.rest).await?;
                if next.is_none() {
                    self.stage = Stage::Ended;
                }
                Ok(next)
            }
            Stage::Ended => Ok(None),
        }
    }
}

/// The next data frame with bytes in it, skipping empty frames and trailers.
async fn next_data(body: &mut Incoming) -> Result<Option<Bytes>, hyper::Error> {
    loop {
        match body.frame().await {
            None => return Ok(None),
            Some(Err(broken)) => return Err(broken),
            Some(Ok(frame)) => {
                if let Ok(data) = frame.into_data()
                    && !data.is_empty()
                {
                    return Ok(Some(data));
                }
            }
        }
    }
}

/// A client for one endpoint: cheap to clone, and clones share one connection pool.
#[derive(Clone, Debug)]
pub struct Transport {
    pool: Pool,
    chat_url: Uri,
    models_url: Uri,
    props_url: Uri,
    bearer: Option<Bearer>,
    timeouts: Timeouts,
}

impl Transport {
    /// A transport for `endpoint`. An `https` endpoint is verified against the platform's trust; an `http` one starts no
    /// verifier at all. The token, when there is one, is sent as `Authorization: Bearer` on every request; it is the
    /// caller's to read from wherever it lives (this crate reads no environment).
    ///
    /// # Errors
    ///
    /// [`SetupError::Tls`] when the endpoint is `https` and the platform's verifier cannot start (a host with no
    /// certificate store, say), [`SetupError::Endpoint`] when a route does not make a URL with the endpoint.
    pub fn new(
        endpoint: &Endpoint,
        bearer: Option<Bearer>,
        timeouts: Timeouts,
    ) -> Result<Self, SetupError> {
        let config = tls::config_for(endpoint, tls::platform_config)?;
        Self::with_tls(endpoint, bearer, timeouts, config)
    }

    /// As [`Transport::new`], with the TLS configuration given: how the tests trust a certificate of their own.
    fn with_tls(
        endpoint: &Endpoint,
        bearer: Option<Bearer>,
        timeouts: Timeouts,
        tls: ClientConfig,
    ) -> Result<Self, SetupError> {
        let mut http = HttpConnector::new();
        // The https connector below hands an `http` URL to this one, which refuses it unless told not to.
        http.enforce_http(false);
        // The request goes out in one write and the answer comes in small events: Nagle's wait helps neither.
        http.set_nodelay(true);
        let https = HttpsConnectorBuilder::new()
            .with_tls_config(tls)
            .https_or_http()
            .enable_http1()
            .wrap_connector(http);
        let connector = TimedConnector {
            inner: https,
            limit: timeouts.connect,
        };
        let pool = Client::builder(TokioExecutor::new())
            .pool_timer(TokioTimer::new())
            .build(connector);
        Ok(Self {
            pool,
            chat_url: endpoint.api(CHAT_ROUTE)?,
            models_url: endpoint.api(MODELS_ROUTE)?,
            props_url: endpoint.server(PROPS_ROUTE)?,
            bearer,
            timeouts,
        })
    }

    /// This transport with another first-byte limit, sharing the connection pool. Design §6.3 sets the limit per
    /// request (a base plus the predicted re-read of the prompt), so the caller varies it per call.
    #[must_use]
    pub fn with_first_byte(&self, first_byte: Duration) -> Self {
        Self {
            timeouts: self.timeouts.with_first_byte(first_byte),
            ..self.clone()
        }
    }

    /// Posts `body`, which is sent exactly as given (it is built elsewhere and never re-serialised here), and returns
    /// the answer's stream once its first byte has arrived.
    ///
    /// # Errors
    ///
    /// [`OpenAiError::Connect`] when no response came, [`OpenAiError::FirstTokenTimeout`] when no byte of the body came
    /// within the first-byte limit, [`OpenAiError::Http`] for any status but 200, [`OpenAiError::StreamCut`] when the
    /// connection broke before the first byte, and [`OpenAiError::Malformed`] for a 200 that is not an event stream.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe. Dropping the future at any await withdraws the request: the connection it was using is closed, and
    /// nothing else is kept. No answer has been handed out yet, so nothing is lost.
    pub async fn chat(&self, body: Bytes) -> Result<ChatStream, OpenAiError> {
        let request = self.request(Method::POST, &self.chat_url, body, ACCEPT_STREAM);
        let started = Instant::now();
        match timeout(self.timeouts.first_byte, self.open_stream(request)).await {
            Ok(opened) => opened.map(|body| ChatStream::new(body, self.timeouts.drain)),
            Err(_elapsed) => Err(too_slow(started)),
        }
    }

    /// The ids `GET /v1/models` lists, in the server's order.
    ///
    /// The first-byte limit bounds the whole call here: a model list is small.
    ///
    /// # Errors
    ///
    /// [`OpenAiError::Connect`], [`OpenAiError::FirstTokenTimeout`] and [`OpenAiError::Http`] as for
    /// [`Transport::chat`]; [`OpenAiError::Malformed`] when the body is not a model list or is longer than 1 MiB.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: the call changes nothing on the server, and a dropped future closes its connection.
    pub async fn models(&self) -> Result<Vec<String>, OpenAiError> {
        let body = self
            .get(&self.models_url, MAX_MODELS_BODY, "the model list")
            .await?;
        let list: ModelList = serde_json::from_slice(&body)
            .map_err(|source| malformed(format!("the body is not a model list ({source})")))?;
        Ok(list.data.into_iter().map(|model| model.id).collect())
    }

    /// The body `GET /props` answers, as bytes: the server's description of itself (design §4.2). What it says is
    /// [`Props`](super::props::Props)'s to read; a server that has no such route answers [`OpenAiError::Http`].
    ///
    /// # Errors
    ///
    /// As [`Transport::models`], with [`OpenAiError::Malformed`] for a body longer than 1 MiB.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe, as [`Transport::models`].
    pub(crate) async fn props(&self) -> Result<Vec<u8>, OpenAiError> {
        self.get(&self.props_url, MAX_PROPS_BODY, "the /props document")
            .await
    }

    /// `GET`s `url` and reads its body, at most `limit` bytes, inside the first-byte limit.
    async fn get(&self, url: &Uri, limit: usize, what: &str) -> Result<Vec<u8>, OpenAiError> {
        let request = self.request(Method::GET, url, Bytes::new(), "application/json");
        let started = Instant::now();
        match timeout(
            self.timeouts.first_byte,
            self.read_body(request, limit, what),
        )
        .await
        {
            Ok(read) => read,
            Err(_elapsed) => Err(too_slow(started)),
        }
    }

    /// A request with the headers every call carries.
    fn request(
        &self,
        method: Method,
        url: &Uri,
        body: Bytes,
        accept: &'static str,
    ) -> Request<Full<Bytes>> {
        let post = method == Method::POST;
        let mut request = Request::new(Full::new(body));
        *request.method_mut() = method;
        *request.uri_mut() = url.clone();
        let headers = request.headers_mut();
        headers.insert(ACCEPT, HeaderValue::from_static(accept));
        headers.insert(
            USER_AGENT,
            HeaderValue::from_static(concat!("tongs/", env!("CARGO_PKG_VERSION"))),
        );
        if post {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        }
        if let Some(bearer) = &self.bearer {
            headers.insert(AUTHORIZATION, bearer.header());
        }
        request
    }

    /// Sends a request and returns the response's head and body, or the named error for no response.
    async fn send(&self, request: Request<Full<Bytes>>) -> Result<(Parts, Incoming), OpenAiError> {
        let url = request.uri().clone();
        match self.pool.request(request).await {
            Ok(response) => Ok(response.into_parts()),
            Err(failed) => Err(OpenAiError::Connect {
                url: url.to_string(),
                detail: connect_detail(&failed),
            }),
        }
    }

    /// The chat request to its first body byte.
    async fn open_stream(
        &self,
        request: Request<Full<Bytes>>,
    ) -> Result<ResponseBody, OpenAiError> {
        let (head, mut incoming) = self.send(request).await?;
        if head.status != StatusCode::OK {
            return Err(http_error(&head, &error_body(&mut incoming).await));
        }
        let first = next_data(&mut incoming)
            .await
            .map_err(|broken| OpenAiError::StreamCut {
                partial: Answer::default(),
                why: format!(
                    "the connection broke before the first byte of the body: {}",
                    chain(&broken)
                ),
            })?;
        // Judged once the server has answered: a server that holds its head back says nothing about the body's kind.
        if let Some(kind) = head.headers.get(CONTENT_TYPE)
            && !is_event_stream(kind)
        {
            return Err(OpenAiError::Malformed {
                what: format!(
                    "the 200 answer to a streaming request is {kind:?}, not {EVENT_STREAM}: the server did not stream"
                ),
                partial: Answer::default(),
            });
        }
        Ok(ResponseBody::begun(first, incoming))
    }

    /// A `GET` to the end of its body, which must be a 200 of at most `limit` bytes; `what` names it in an error.
    async fn read_body(
        &self,
        request: Request<Full<Bytes>>,
        limit: usize,
        what: &str,
    ) -> Result<Vec<u8>, OpenAiError> {
        let (head, mut incoming) = self.send(request).await?;
        if head.status != StatusCode::OK {
            return Err(http_error(&head, &error_body(&mut incoming).await));
        }
        let mut body = Vec::new();
        loop {
            match next_data(&mut incoming).await {
                Ok(Some(piece)) => {
                    if body.len() + piece.len() > limit {
                        return Err(malformed(format!("{what} is longer than {limit} bytes")));
                    }
                    body.extend_from_slice(&piece);
                }
                Ok(None) => return Ok(body),
                Err(broken) => {
                    return Err(malformed(format!(
                        "the connection broke inside {what}: {}",
                        chain(&broken)
                    )));
                }
            }
        }
    }
}

/// An error for bytes that are not what a plain `GET` should answer; no stream began, so no answer arrived.
fn malformed(what: String) -> OpenAiError {
    OpenAiError::Malformed {
        what,
        partial: Answer::default(),
    }
}

/// The error for a limit that ran out.
fn too_slow(started: Instant) -> OpenAiError {
    OpenAiError::FirstTokenTimeout {
        waited: Millis::from_duration(started.elapsed()),
    }
}

/// `GET /v1/models`.
#[derive(Deserialize)]
struct ModelList {
    data: Vec<ModelEntry>,
}

/// One model of the list; its other fields are skipped.
#[derive(Deserialize)]
struct ModelEntry {
    id: String,
}

/// Whether a `Content-Type` is the event stream's, parameters aside.
fn is_event_stream(value: &HeaderValue) -> bool {
    value.to_str().is_ok_and(|text| {
        text.split(';')
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case(EVENT_STREAM))
    })
}

/// The start of an error body, at most [`MAX_ERROR_BODY`] bytes.
async fn error_body(incoming: &mut Incoming) -> Vec<u8> {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_BODY {
        // R4 reason: the status already names the failure; a body that cannot be read to the end adds nothing to it.
        let Ok(Some(piece)) = next_data(incoming).await else {
            break;
        };
        let room = MAX_ERROR_BODY - body.len();
        body.extend_from_slice(piece.get(..room.min(piece.len())).unwrap_or_default());
    }
    body
}

/// The error for a response that is not a 200.
fn http_error(head: &Parts, body: &[u8]) -> OpenAiError {
    OpenAiError::Http {
        status: head.status.as_u16(),
        error: ServerError::of_body(body),
        retry_after: retry_after(&head.headers),
    }
}

/// `Retry-After` in the form the server wrote it: a number of seconds, as milliseconds, or an HTTP-date, as the instant it
/// names (RFC 9110, section 10.2.3). Turning a date into a wait needs the clock, so that is the run's.
fn retry_after(headers: &HeaderMap) -> Option<RetryAfter> {
    // R4 reason: the header is a hint. A value that is neither a number of seconds nor an HTTP-date in its preferred form
    // (`http_date` says why the others are not read) is no hint, and the run's own back-off applies.
    let text = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = text.parse::<u64>() {
        // A delay too long for a count is the longest one.
        return Some(RetryAfter::Delay(Millis::new(seconds.saturating_mul(1000))));
    }
    http_date::instant(text).map(RetryAfter::At)
}

#[cfg(test)]
mod tests;
