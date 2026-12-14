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
use tokio::time::{Instant, timeout, timeout_at};
use tower_service::Service;

use super::answer::Answer;
use super::endpoint::{Bearer, Endpoint, SetupError};
use super::error::{OpenAiError, Overflow, RetryAfter, ServerError, chain, connect_detail};
use super::http_date;
use super::pages::{self, Models, PageError, Unreachable, Unreadable};
use super::status::{PageBound, Remembered, Route, SHORT_BOUND, ServerStatus, Urls};
use super::stream::ChatStream;
use super::tls;
use super::units::Millis;

const CHAT_ROUTE: &str = "/chat/completions";

// PIN(2026-12-09): design value; an error object is a few hundred bytes, an HTML error page a few kilobytes.
const MAX_ERROR_BODY: usize = 64 * 1024;

const ACCEPT_STREAM: &str = "text/event-stream";

const EVENT_STREAM: &str = "text/event-stream";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Timeouts {
    pub connect: Duration,
    pub first_byte: Duration,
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
    #[must_use]
    pub const fn with_connect(self, connect: Duration) -> Self {
        Self { connect, ..self }
    }

    #[must_use]
    pub const fn with_first_byte(self, first_byte: Duration) -> Self {
        Self { first_byte, ..self }
    }

    #[must_use]
    pub const fn with_drain(self, drain: Duration) -> Self {
        Self { drain, ..self }
    }
}

#[derive(Clone, Debug)]
struct TimedConnector<C> {
    inner: C,
    limit: Duration,
}

#[derive(Debug)]
pub(crate) enum ConnectFailure {
    TimedOut { limit: Duration },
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

#[derive(Debug)]
pub(crate) struct ResponseBody {
    rest: Incoming,
    stage: Stage,
}

#[derive(Debug)]
enum Stage {
    First(Bytes),
    Open,
    Ended,
}

impl ResponseBody {
    fn begun(first: Option<Bytes>, rest: Incoming) -> Self {
        let stage = match first {
            Some(first) => Stage::First(first),
            None => Stage::Ended,
        };
        Self { rest, stage }
    }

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

#[derive(Clone, Debug)]
pub struct Transport {
    pool: Pool,
    chat_url: Uri,
    urls: Urls,
    bearer: Option<Bearer>,
    timeouts: Timeouts,
}

impl Transport {
    pub fn new(
        endpoint: &Endpoint,
        bearer: Option<Bearer>,
        timeouts: Timeouts,
    ) -> Result<Self, SetupError> {
        let config = tls::config_for(endpoint, tls::platform_config)?;
        Self::with_tls(endpoint, bearer, timeouts, config)
    }

    fn with_tls(
        endpoint: &Endpoint,
        bearer: Option<Bearer>,
        timeouts: Timeouts,
        tls: ClientConfig,
    ) -> Result<Self, SetupError> {
        let mut http = HttpConnector::new();
        http.enforce_http(false);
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
            urls: Urls::of(endpoint)?,
            bearer,
            timeouts,
        })
    }

    #[must_use]
    pub fn with_first_byte(&self, first_byte: Duration) -> Self {
        Self {
            timeouts: self.timeouts.with_first_byte(first_byte),
            ..self.clone()
        }
    }

    pub async fn chat(&self, body: Bytes) -> Result<ChatStream, OpenAiError> {
        let request = self.request(Method::POST, &self.chat_url, body, ACCEPT_STREAM);
        let started = Instant::now();
        match timeout(self.timeouts.first_byte, self.open_stream(request)).await {
            Ok(opened) => opened.map(|body| ChatStream::new(body, self.timeouts.drain)),
            Err(_elapsed) => Err(too_slow(started)),
        }
    }

    pub(crate) const fn first_byte(&self) -> Duration {
        self.timeouts.first_byte
    }

    pub async fn models(&self) -> Result<Vec<String>, OpenAiError> {
        let fetched = pages::get::<Models>(self, None, None).await;
        match fetched.and_then(|models| models.ids().map_err(|why| PageError::Unreadable { why })) {
            Ok(listed) => Ok(listed),
            Err(PageError::Unreachable(Unreachable::Connect { detail })) => {
                Err(OpenAiError::Connect {
                    url: self.urls.get(Route::Models).to_string(),
                    detail,
                })
            }
            Err(PageError::Unreachable(Unreachable::TimedOut { waited })) => {
                Err(OpenAiError::FirstTokenTimeout { waited })
            }
            Err(PageError::Refused {
                status,
                error,
                retry_after,
            }) => Err(OpenAiError::Http {
                status,
                error: *error,
                retry_after,
            }),
            Err(PageError::NotOffered { status, error }) => Err(OpenAiError::Http {
                status,
                error: *error,
                retry_after: None,
            }),
            Err(PageError::Unreadable { why }) => {
                Err(malformed(format!("the body is not a model list ({why})")))
            }
        }
    }

    pub async fn status(&self, remembered: &mut Remembered) -> ServerStatus {
        super::status::read(self, remembered).await
    }

    pub(crate) fn path(&self, route: Route) -> &str {
        self.urls.get(route).path()
    }

    #[inline(never)]
    pub(crate) async fn fetch_page(
        &self,
        route: Route,
        body: Option<Bytes>,
        deadline: Option<Instant>,
    ) -> Result<Vec<u8>, PageError> {
        let (method, payload) = match body {
            Some(payload) => (Method::POST, payload),
            None => (Method::GET, Bytes::new()),
        };
        let request = self.request(method, self.urls.get(route), payload, "application/json");
        let reading = self.read_page_body(request, route.size_limit(), route.answer());
        let started = Instant::now();
        match route.bound() {
            PageBound::Transport => match timeout(self.timeouts.first_byte, reading).await {
                Ok(read) => read,
                Err(_elapsed) => Err(PageError::Unreachable(Unreachable::TimedOut {
                    waited: Millis::from_duration(started.elapsed()),
                })),
            },
            PageBound::Short => {
                let bounded = if let Some(until) = deadline {
                    timeout_at(until, reading).await
                } else {
                    let limit =
                        Duration::from_millis(SHORT_BOUND.get()).min(self.timeouts.first_byte);
                    timeout(limit, reading).await
                };
                match bounded {
                    Ok(read) => read,
                    Err(_elapsed) => Err(PageError::Unreachable(Unreachable::TimedOut {
                        waited: SHORT_BOUND,
                    })),
                }
            }
            PageBound::Unbounded => reading.await,
        }
    }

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

    async fn read_page_body(
        &self,
        request: Request<Full<Bytes>>,
        limit: usize,
        what: &str,
    ) -> Result<Vec<u8>, PageError> {
        let (head, mut incoming) = match self.pool.request(request).await {
            Ok(response) => response.into_parts(),
            Err(failed) => {
                return Err(PageError::Unreachable(Unreachable::Connect {
                    detail: connect_detail(&failed),
                }));
            }
        };
        if head.status != StatusCode::OK {
            let status = head.status.as_u16();
            let error = Box::new(ServerError::of_body(&error_body(&mut incoming).await));
            return Err(match status {
                404 | 501 => PageError::NotOffered { status, error },
                _ => PageError::Refused {
                    status,
                    error,
                    retry_after: retry_after(&head.headers),
                },
            });
        }
        let mut body = Vec::new();
        loop {
            match next_data(&mut incoming).await {
                Ok(Some(piece)) => {
                    if body.len() + piece.len() > limit {
                        return Err(PageError::Unreadable {
                            why: Unreadable::Body {
                                what: format!("{what} is longer than {limit} bytes"),
                            },
                        });
                    }
                    body.extend_from_slice(&piece);
                }
                Ok(None) => return Ok(body),
                Err(broken) => {
                    return Err(PageError::Unreadable {
                        why: Unreadable::Body {
                            what: format!("the connection broke inside {what}: {}", chain(&broken)),
                        },
                    });
                }
            }
        }
    }
}

fn malformed(what: String) -> OpenAiError {
    OpenAiError::Malformed {
        what,
        partial: Answer::default(),
    }
}

fn too_slow(started: Instant) -> OpenAiError {
    OpenAiError::FirstTokenTimeout {
        waited: Millis::from_duration(started.elapsed()),
    }
}

fn is_event_stream(value: &HeaderValue) -> bool {
    value.to_str().is_ok_and(|text| {
        text.split(';')
            .next()
            .is_some_and(|media| media.trim().eq_ignore_ascii_case(EVENT_STREAM))
    })
}

async fn error_body(incoming: &mut Incoming) -> Vec<u8> {
    let mut body = Vec::new();
    while body.len() < MAX_ERROR_BODY {
        // WHY: the status already names the failure; a body that cannot be read to the end adds nothing to it.
        let Ok(Some(piece)) = next_data(incoming).await else {
            break;
        };
        let room = MAX_ERROR_BODY - body.len();
        body.extend_from_slice(piece.get(..room.min(piece.len())).unwrap_or_default());
    }
    body
}

fn http_error(head: &Parts, body: &[u8]) -> OpenAiError {
    let status = head.status;
    let error = ServerError::of_body(body);
    if status == StatusCode::BAD_REQUEST && error.is_context_full() {
        return OpenAiError::ContextFull {
            error,
            overflow: Overflow::of_body(body),
        };
    }
    OpenAiError::Http {
        status: status.as_u16(),
        error,
        retry_after: retry_after(&head.headers),
    }
}

fn retry_after(headers: &HeaderMap) -> Option<RetryAfter> {
    // WHY: the header is a hint. A value that is neither a number of seconds nor an HTTP-date in its preferred form
    // (`http_date` says why the others are not read) is no hint, and the run's own back-off applies.
    let text = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(seconds) = text.parse::<u64>() {
        return Some(RetryAfter::Delay(Millis::new(seconds.saturating_mul(1000))));
    }
    http_date::instant(text).map(RetryAfter::At)
}

#[cfg(test)]
mod tests;
