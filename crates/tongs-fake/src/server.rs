//! The server: the accept loop, the routes, the script and the record of what was asked.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper::header::AUTHORIZATION;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{HeaderMap, Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

use crate::answer::Answer;
use crate::api_error::ApiError;
use crate::body::ScriptedBody;
use crate::config::{
    Config, CountsMode, DEFAULT_MODEL, Declares, Echo, Gate, ImageInput, ModelsRoute, Profile,
    PropsRoute, Spoken,
};
use crate::delivery::{self, Ending};
use crate::dialect::Dialect;
use crate::error::FakeError;
use crate::held::{Measured, Sequence, Start};
use crate::image::SeenImage;
use crate::read_routes;
use crate::record::RecordedRequest;
use crate::request::ChatRequest;
use crate::reuse::ReuseModel;
use crate::script::{ErrorCode, ErrorObject, Reply, RetryAfter};
use crate::state::{Departure, Shared, State, Tap};
use crate::units::Prompt;
use crate::wire::Meta;

/// The chat route.
const CHAT_PATH: &str = "/v1/chat/completions";

/// The route that lists the models.
const MODELS_PATH: &str = "/v1/models";

/// The route that describes the server and its model, on the profiles whose server has one and a test asked for it.
const PROPS_PATH: &str = "/props";

/// The route that says whether the server is up, on the profiles whose server has one.
const HEALTH_PATH: &str = "/health";

/// Builds a [`FakeServer`]: start from a [`Profile`], override single settings, give the script, and
/// [`start`](FakeBuilder::start).
#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until it is started"]
pub struct FakeBuilder {
    config: Config,
    replies: VecDeque<Reply>,
}

impl FakeBuilder {
    /// Reuses with `model` instead of the profile's.
    pub fn reuse(mut self, model: ReuseModel) -> Self {
        self.config.reuse = Some(model);
        self
    }

    /// Reuses nothing: every request is read whole and `cached_tokens` is 0, whatever the profile said.
    pub fn no_reuse(mut self) -> Self {
        self.config.reuse = None;
        self
    }

    /// Reports `mode`'s counts instead of the profile's.
    pub fn counts(mut self, mode: CountsMode) -> Self {
        self.config.counts = mode;
        self
    }

    /// Claims `spoken` times in `timings`, instead of the zeros of a server that did no work.
    pub fn spoken(mut self, spoken: Spoken) -> Self {
        self.config.spoken = spoken;
        self
    }

    /// Renders an answer sent back as `echo` says, instead of exactly.
    pub fn echo(mut self, echo: Echo) -> Self {
        self.config.echo = echo;
        self
    }

    /// Reads the images a request carries, or refuses them as the profile's server does without image input
    /// ([`ImageInput`]).
    pub fn images(mut self, input: ImageInput) -> Self {
        self.config.images = input;
        self
    }

    /// Serves `GET /props` as `route` says: its document declares the server's image input (design §4.2), or has no such
    /// key. Without this the route is absent, as it was before the fake served it.
    pub fn props(mut self, route: PropsRoute) -> Self {
        self.config.props = route;
        self
    }

    /// Has `GET /props` declare a context window of `tokens` (`default_generation_settings.n_ctx`, where llama-server and
    /// bloomery declare it), so a client's meter and compaction can be tested against a server that says its window.
    /// Takes effect only where the route is served ([`FakeBuilder::props`]).
    pub fn props_window(mut self, tokens: u64) -> Self {
        self.config.props_window = Some(tokens);
        self
    }

    /// Declares more in the `/props` document than the sight: the window, the build, the slots, the template's
    /// capabilities and how thinking is switched off, each where the captured documents hold it. Only a server that serves
    /// `/props` ([`FakeBuilder::props`]) has a document to put them in.
    pub fn declares(mut self, declares: Declares) -> Self {
        self.config.declares = declares;
        self
    }

    /// Answers every route 503 `unavailable_error` "Loading model", llama-server's own wording, for the first `requests`
    /// requests, then serves as it was set up: a server that takes the connection and is not ready.
    pub fn loading(mut self, requests: usize) -> Self {
        self.config.gate = Some(Gate::Loading { requests });
        self
    }

    /// Answers every route 503 `unavailable_error` (not the loading words) with `Retry-After` of `retry_after` seconds,
    /// on every request: a server that is busy.
    pub fn busy(mut self, retry_after: u64) -> Self {
        self.config.gate = Some(Gate::Busy { retry_after });
        self
    }

    /// Answers 401 on every route for a request that does not send `Authorization: Bearer <key>`.
    pub fn requires_key(mut self, key: impl Into<String>) -> Self {
        self.config.gate = Some(Gate::Key(key.into()));
        self
    }

    /// Reports `tokens_per_second` as the prompt rate in `timings`, with a `prompt_ms` that matches it, for the profiles
    /// whose `timings` carry rates (`Slot` and `Bloomery`). Without this the times are 0, as they always were.
    pub fn prompt_rate(mut self, tokens_per_second: u64) -> Self {
        self.config.prompt_rate = Some(tokens_per_second);
        self
    }

    /// Has the first prompt the server reads report `tokens_per_second` as its prompt rate, and every later one the rate
    /// [`prompt_rate`](Self::prompt_rate) set: a server that has just started reads its first prompt slowly. A request
    /// answered with a scripted error reads no prompt, and a slot another client took ([`FakeServer::displace`]) is
    /// not a start.
    pub fn start_up_rate(mut self, tokens_per_second: u64) -> Self {
        self.config.start_up_rate = Some(tokens_per_second);
        self
    }

    /// Has every answer carry `model` as its `model`, whatever the request asked for: a server that serves another model
    /// than the one named, as a router or a silent swap does.
    pub fn answers_as(mut self, model: impl Into<String>) -> Self {
        self.config.answers_as = Some(model.into());
        self
    }

    /// Lists these model ids at `GET /v1/models`, instead of the one default.
    pub fn models(mut self, ids: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.config.models = ids.into_iter().map(Into::into).collect();
        self
    }

    /// Answers `GET /v1/models` as `route` says: the list (the default), no such route (the 404 of a hosted API that has no
    /// model list), or a body that is no list. The chat route is not touched.
    pub fn models_route(mut self, route: ModelsRoute) -> Self {
        self.config.models_route = route;
        self
    }

    /// Adds `replies` to the script, one per chat request, in order.
    pub fn replies(mut self, replies: impl IntoIterator<Item = Reply>) -> Self {
        self.replies.extend(replies);
        self
    }

    /// Binds `127.0.0.1:0` and starts serving.
    ///
    /// # Errors
    ///
    /// [`FakeError::InvalidReuse`] when the reuse model is one the fake cannot run (a doubling grid from 0 tokens, a
    /// granular step of 0, a live-append slack of 0), [`FakeError::NoRefusalWords`] for a server of the OpenAI wire told
    /// to refuse images, [`FakeError::NoPropsDocument`] for one told to serve `/props`, [`FakeError::Bind`] when the listener cannot bind or report its address.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: nothing is spawned before the last await, so a dropped future leaves nothing running.
    pub async fn start(self) -> Result<FakeServer, FakeError> {
        if let Some(reuse) = self.config.reuse
            && let Some(reason) = reuse.invalid()
        {
            return Err(FakeError::InvalidReuse { reuse, reason });
        }
        if self.config.images == ImageInput::Refused
            && self.config.dialect.blind_refusal().is_none()
        {
            return Err(FakeError::NoRefusalWords);
        }
        if self.config.props != PropsRoute::Absent
            && read_routes::props_json(
                self.config.dialect,
                self.config.props,
                &self.config.declares,
                "",
                None,
            )
            .is_none()
        {
            return Err(FakeError::NoPropsDocument);
        }
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(FakeError::Bind)?;
        let addr = listener.local_addr().map_err(FakeError::Bind)?;
        let shared = Arc::new(Shared::new(self.config, self.replies));
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve(listener, Arc::clone(&shared), stopped));
        Ok(FakeServer {
            addr,
            shared,
            stop,
            task,
        })
    }
}

/// An in-process OpenAI-compatible server bound to `127.0.0.1` on a port the system chose.
///
/// Dropping it stops the accept loop and the connections; [`FakeServer::shutdown`] does the same and reports how the
/// serving task ended.
#[derive(Debug)]
pub struct FakeServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<(), FakeError>>,
}

impl FakeServer {
    /// A builder that starts from `profile`.
    pub fn builder(profile: Profile) -> FakeBuilder {
        FakeBuilder {
            config: Config::of(profile),
            replies: VecDeque::new(),
        }
    }

    /// Starts a [`Profile::Slot`] server; each chat request takes the next of `replies`. A shorthand for
    /// `FakeServer::builder(Profile::Slot).replies(replies).start()`.
    ///
    /// # Errors
    ///
    /// [`FakeError::Bind`] when the listener cannot bind or report its address.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: nothing is spawned before the last await, so a dropped future leaves nothing running.
    pub async fn start(replies: impl IntoIterator<Item = Reply>) -> Result<Self, FakeError> {
        Self::builder(Profile::default())
            .replies(replies)
            .start()
            .await
    }

    /// The address the server listens on.
    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// The base URL of the server, `http://127.0.0.1:<port>`, with no trailing slash.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Every request received so far, oldest first, whatever its route or answer was.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        let state = self.shared.lock();
        state
            .requests
            .iter()
            .zip(&state.departures)
            .map(|(record, departure)| RecordedRequest {
                client_left_at: departure.at(),
                ..record.clone()
            })
            .collect()
    }

    /// Drops the held sequence, as another client's request would take the slot: the next request finds nothing held,
    /// and a stream still open no longer adds to what was held.
    pub fn displace(&self) {
        self.shared.lock().held.displace();
    }

    /// Stops the server and returns how its task ended.
    ///
    /// # Errors
    ///
    /// [`FakeError::Accept`] if the accept loop had already failed, [`FakeError::Task`] if the task panicked.
    ///
    /// # Cancel safety
    ///
    /// The stop signal is sent before the first await, so a dropped future leaves the server stopping; only the report
    /// of how it ended is lost.
    pub async fn shutdown(self) -> Result<(), FakeError> {
        let Self { stop, task, .. } = self;
        // R20 reason: a closed receiver means the serving task already ended; its result is read just below either way.
        stop.send(()).ok();
        task.await.map_err(FakeError::Task)?
    }
}

/// The accept loop: one task a connection, all owned by this task's `JoinSet` and aborted when it ends.
async fn serve(
    listener: TcpListener,
    shared: Arc<Shared>,
    mut stopped: oneshot::Receiver<()>,
) -> Result<(), FakeError> {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            // Either a stop signal or a dropped `FakeServer` ends the loop.
            _ = &mut stopped => return Ok(()),
            accepted = listener.accept() => {
                let (stream, _peer) = accepted.map_err(FakeError::Accept)?;
                connections.spawn(serve_connection(stream, Arc::clone(&shared)));
            }
            // Reap finished connections so the set does not grow with the number served.
            Some(_) = connections.join_next() => {}
        }
    }
}

/// Serves one connection until it ends.
async fn serve_connection(stream: TcpStream, shared: Arc<Shared>) {
    let service = service_fn(move |request| {
        // First thing, before the body is read or parsed: the fake's own work stays out of the gap a test measures.
        let arrived = Instant::now();
        let shared = Arc::clone(&shared);
        async move { Ok::<_, Infallible>(respond(&shared, request, arrived).await) }
    });
    // R20 reason: a cut reply ends its connection with an error on purpose and a client may hang up at any time;
    // neither is the fake's to report.
    http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await
        .ok();
}

/// Reads one request to its end and answers it.
///
/// A request whose body cannot be read (the client went away) is not recorded: there is no one to answer.
async fn respond(
    shared: &Arc<Shared>,
    request: Request<Incoming>,
    arrived: Instant,
) -> Response<ScriptedBody> {
    let (head, body) = request.into_parts();
    let body = match body.collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(source) => {
            let error =
                ApiError::invalid_request(format!("the body could not be read: {source}"), None);
            let tap = Tap::new(Arc::clone(shared), usize::MAX, 0, Departure::default());
            return delivery::error_response(&error, shared.config.dialect, tap);
        }
    };
    let departure = Departure::default();
    let mut state = shared.lock();
    let served = serve_request(
        shared,
        &mut state,
        &departure,
        (&head.method, &head.headers),
        head.uri.path(),
        &body,
    );
    state.departures.push(departure);
    state.requests.push(RecordedRequest {
        method: head.method.to_string(),
        path: head.uri.path().to_owned(),
        body: String::from_utf8_lossy(&body).into_owned(),
        status: served.response.status(),
        prompt_tokens: served.measured.map(|measured| measured.prompt),
        cached_tokens: served.measured.map(|measured| measured.cached),
        images: served.images,
        answer: Vec::new(),
        first_byte_at: arrived,
        answer_last_byte_at: None,
        deltas_sent: 0,
        // The departure is read from `departures` by `requests()`: a body dropped under the state lock cannot write here.
        client_left_at: None,
    });
    served.response
}

/// An answer ready to send, with the counts it was given.
struct Served {
    response: Response<ScriptedBody>,
    measured: Option<Measured>,
    /// The images the request carried, as decoded.
    images: Vec<SeenImage>,
}

impl Served {
    fn of(response: Response<ScriptedBody>) -> Self {
        Self {
            response,
            measured: None,
            images: Vec::new(),
        }
    }
}

/// Routes one request and builds its answer.
fn serve_request(
    shared: &Arc<Shared>,
    state: &mut State,
    departure: &Departure,
    (method, headers): (&Method, &HeaderMap),
    path: &str,
    body: &[u8],
) -> Served {
    // This request's record is pushed at the end of the list, under the lock that is held here.
    let tap = Tap::new(
        Arc::clone(shared),
        state.requests.len(),
        state.held.epoch(),
        departure.clone(),
    );
    let config = &shared.config;
    let dialect = config.dialect;
    if let Some(refusal) = gate(config, state.requests.len(), headers) {
        return refuse(&refusal, dialect, tap);
    }
    match path {
        CHAT_PATH if method == Method::POST => chat(shared, state, departure, body, tap),
        MODELS_PATH if method == Method::GET => {
            match read_routes::models_body(dialect, config.models_route, &config.models) {
                Some(models) => Served::of(delivery::json_ok(models, dialect, tap)),
                None => refuse(&ApiError::not_found(path), dialect, tap),
            }
        }
        PROPS_PATH if method == Method::GET => {
            let model = config.models.first().map_or(DEFAULT_MODEL, String::as_str);
            match read_routes::props_json(
                dialect,
                config.props,
                &config.declares,
                model,
                config.props_window,
            ) {
                Some(props) => Served::of(delivery::json_ok(props, dialect, tap)),
                None => refuse(&ApiError::not_found(path), dialect, tap),
            }
        }
        HEALTH_PATH if method == Method::GET => match read_routes::health_json(dialect) {
            Some(health) => Served::of(delivery::json_ok(health, dialect, tap)),
            None => refuse(&ApiError::not_found(path), dialect, tap),
        },
        CHAT_PATH => refuse(
            &ApiError::method_not_allowed(method.as_str(), "POST"),
            dialect,
            tap,
        ),
        MODELS_PATH if config.models_route != ModelsRoute::Absent => refuse(
            &ApiError::method_not_allowed(method.as_str(), "GET"),
            dialect,
            tap,
        ),
        PROPS_PATH if config.props != PropsRoute::Absent => refuse(
            &ApiError::method_not_allowed(method.as_str(), "GET"),
            dialect,
            tap,
        ),
        HEALTH_PATH if read_routes::health_json(dialect).is_some() => refuse(
            &ApiError::method_not_allowed(method.as_str(), "GET"),
            dialect,
            tap,
        ),
        _ => refuse(&ApiError::not_found(path), dialect, tap),
    }
}

/// The refusal a gated server answers this request with, if it does: `seen` is how many requests came before it.
fn gate(config: &Config, seen: usize, headers: &HeaderMap) -> Option<ApiError> {
    let unavailable = |message: &str, retry_after: Option<RetryAfter>| {
        ApiError::scripted(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorObject::new("unavailable_error", message).with_code(ErrorCode::Number(503)),
            retry_after,
        )
    };
    match config.gate.as_ref()? {
        Gate::Loading { requests } => {
            (seen < *requests).then(|| unavailable("Loading model", None))
        }
        Gate::Busy { retry_after } => Some(unavailable(
            "all slots are busy",
            Some(Duration::from_secs(*retry_after).into()),
        )),
        Gate::Key(key) => {
            let sent = headers
                .get(AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "));
            (sent != Some(key.as_str())).then(|| {
                ApiError::scripted(
                    StatusCode::UNAUTHORIZED,
                    ErrorObject::new("authentication_error", "invalid api key")
                        .with_code(ErrorCode::Text("invalid_api_key".to_owned())),
                    None,
                )
            })
        }
    }
}

fn refuse(error: &ApiError, dialect: Dialect, tap: Tap) -> Served {
    Served::of(delivery::error_response(error, dialect, tap))
}

/// Answers a chat request with the next scripted reply.
fn chat(
    shared: &Arc<Shared>,
    state: &mut State,
    departure: &Departure,
    body: &[u8],
    tap: Tap,
) -> Served {
    let config = &shared.config;
    let dialect = config.dialect;
    let request = match ChatRequest::parse(body, dialect, config.images) {
        Ok(request) => request,
        Err(error) => return refuse(&error, dialect, tap),
    };
    let Some(reply) = state.replies.pop_front() else {
        return refuse(&ApiError::script_exhausted(state.script_len), dialect, tap);
    };
    let (answer, ending) = match reply {
        Reply::Error {
            status,
            error,
            retry_after,
        } => {
            return refuse(
                &ApiError::scripted(status, error, retry_after),
                dialect,
                tap,
            );
        }
        Reply::EchoImages => (Answer::text(request.echo_images()), Ending::Finish),
        Reply::Answer(answer) => (answer, Ending::Finish),
        Reply::Cut(answer) => (answer, Ending::Cut),
        Reply::Stall(answer) => (answer, Ending::Stall),
        Reply::StreamError { answer, error } => (answer, Ending::StreamError(error)),
    };
    let prompt = Prompt::of(&request, config.echo.past_reasoning);
    let measured = state.held.measure(&prompt, config);
    let answer = Arc::new(answer);
    // The prompt is held from here on; the answer joins it as its stream's deltas go out.
    let pieces = answer.pieces(dialect.first_call_delta());
    let Sequence { epoch, start } = state.held.replace(prompt, Arc::clone(&answer), pieces);
    let tap = Tap::new(
        Arc::clone(shared),
        state.requests.len(),
        epoch,
        departure.clone(),
    );
    let meta = Meta {
        id: format!("chatcmpl-fake-{}", state.requests.len() + 1),
        model: config
            .answers_as
            .clone()
            .unwrap_or_else(|| Meta::model_or_default(request.model.as_deref())),
        measured,
        completion: answer.completion_tokens(),
        counts: config.counts,
        dialect,
        spoken: config.spoken,
        prompt_rate: match start {
            Start::Cold => config.start_up_rate.or(config.prompt_rate),
            Start::Warm => config.prompt_rate,
        },
    };
    match delivery::answer_response(&request, &meta, &answer, ending, tap) {
        Ok(response) => Served {
            response,
            measured: Some(measured),
            images: request.images,
        },
        Err(source) => {
            let tap = Tap::new(
                Arc::clone(shared),
                state.requests.len(),
                epoch,
                departure.clone(),
            );
            refuse(&ApiError::internal(&source), dialect, tap)
        }
    }
}
