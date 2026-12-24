use std::collections::VecDeque;
use std::convert::Infallible;
use std::future::{Future, ready};
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper::header::AUTHORIZATION;
use hyper::http::request::Parts;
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
    Config, CountRoute, CountsMode, DEFAULT_MODEL, Declares, Echo, Gate, ImageInput, ModelsRoute,
    Page, Profile, PropsRoute, Spoken, WindowRoute,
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
use crate::script::{ErrorCode, ErrorObject, Pacing, Reply, RetryAfter};
use crate::state::{Departure, Shared, State, Tap};
use crate::units::Prompt;
use crate::units::Tokens;
use crate::wire::Meta;

const CHAT_PATH: &str = "/v1/chat/completions";

const MODELS_PATH: &str = "/v1/models";

const PROPS_PATH: &str = "/props";

const HEALTH_PATH: &str = "/health";

const EXCEEDS_CONTEXT: &str = "exceed_context_size_error";

#[derive(Debug, Clone)]
#[must_use = "a builder does nothing until it is started"]
pub struct FakeBuilder {
    config: Config,
    replies: VecDeque<Reply>,
}

impl FakeBuilder {
    pub fn reuse(mut self, model: ReuseModel) -> Self {
        self.config.reuse = Some(model);
        self
    }

    pub fn no_reuse(mut self) -> Self {
        self.config.reuse = None;
        self
    }

    pub fn counts(mut self, mode: CountsMode) -> Self {
        self.config.counts = mode;
        self
    }

    pub fn spoken(mut self, spoken: Spoken) -> Self {
        self.config.spoken = spoken;
        self
    }

    pub fn echo(mut self, echo: Echo) -> Self {
        self.config.echo = echo;
        self
    }

    pub fn images(mut self, input: ImageInput) -> Self {
        self.config.images = input;
        self
    }

    pub fn props(mut self, route: PropsRoute) -> Self {
        self.config.props = route;
        self
    }

    pub fn props_window(mut self, tokens: u64) -> Self {
        self.config.props_window = Some(tokens);
        self
    }

    pub fn window(mut self, route: WindowRoute) -> Self {
        self.config.window = Some(route);
        self
    }

    pub fn count_route(mut self, route: CountRoute) -> Self {
        self.config.count_route = route;
        self
    }

    pub fn declares(mut self, declares: Declares) -> Self {
        self.config.declares = declares;
        self
    }

    pub fn loading(mut self, requests: usize) -> Self {
        self.config.gate = Some(Gate::Loading { requests });
        self
    }

    pub fn busy(mut self, retry_after: u64) -> Self {
        self.config.gate = Some(Gate::Busy { retry_after });
        self
    }

    pub fn requires_key(mut self, key: impl Into<String>) -> Self {
        self.config.gate = Some(Gate::Key(key.into()));
        self
    }

    pub fn prompt_rate(mut self, tokens_per_second: u64) -> Self {
        self.config.prompt_rate = Some(tokens_per_second);
        self
    }

    pub fn start_up_rate(mut self, tokens_per_second: u64) -> Self {
        self.config.start_up_rate = Some(tokens_per_second);
        self
    }

    pub fn mounted(mut self, prefix: &str) -> Self {
        prefix.clone_into(&mut self.config.mount);
        self
    }

    pub fn read_delay(mut self, delay: std::time::Duration) -> Self {
        self.config.read_delay = Some(delay);
        self
    }

    pub fn cache_release(mut self, version: u64) -> Self {
        self.config.declares.cache_release = Some(version);
        if self.config.props == PropsRoute::Absent {
            self.config.props = PropsRoute::Silent;
        }
        self
    }

    pub fn release_answer(mut self, page: Page) -> Self {
        self.config.release = Some(page);
        self
    }

    pub fn page(mut self, path: &str, page: Page) -> Self {
        self.config.pages.insert(path.to_owned(), page);
        self
    }

    pub fn answers_as(mut self, model: impl Into<String>) -> Self {
        self.config.answers_as = Some(model.into());
        self
    }

    pub fn models(mut self, ids: impl IntoIterator<Item = impl Into<String>>) -> Self {
        self.config.models = ids.into_iter().map(Into::into).collect();
        self
    }

    pub fn models_route(mut self, route: ModelsRoute) -> Self {
        self.config.models_route = route;
        self
    }

    pub fn looped(mut self) -> Self {
        self.config.looped = true;
        self
    }

    pub fn without_texts(mut self) -> Self {
        self.config.keeps_texts = false;
        self
    }

    pub fn port(mut self, port: u16) -> Self {
        self.config.port = Some(port);
        self
    }

    pub fn replies(mut self, replies: impl IntoIterator<Item = Reply>) -> Self {
        self.replies.extend(replies);
        self
    }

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
        let listener = match self.config.port {
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                .await
                .map_err(FakeError::Bind)?,
            Some(port) => TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                .await
                .map_err(|source| FakeError::BindPort { port, source })?,
        };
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

#[derive(Debug)]
pub struct FakeServer {
    addr: SocketAddr,
    shared: Arc<Shared>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<(), FakeError>>,
}

impl FakeServer {
    pub fn builder(profile: Profile) -> FakeBuilder {
        FakeBuilder {
            config: Config::of(profile),
            replies: VecDeque::new(),
        }
    }

    pub async fn start(replies: impl IntoIterator<Item = Reply>) -> Result<Self, FakeError> {
        Self::builder(Profile::default())
            .replies(replies)
            .start()
            .await
    }

    #[must_use]
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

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

    pub fn displace(&self) {
        self.shared.lock().held.displace();
    }

    pub async fn shutdown(self) -> Result<(), FakeError> {
        self.shutdown_after(ready(())).await
    }

    pub async fn shutdown_after(self, end: impl Future<Output = ()>) -> Result<(), FakeError> {
        let Self { stop, mut task, .. } = self;
        tokio::select! {
            ended = &mut task => return ended.map_err(FakeError::Task)?,
            () = end => {}
        }
        // WHY: a closed receiver means the serving task already ended; its result is read just below either way.
        stop.send(()).ok();
        task.await.map_err(FakeError::Task)?
    }
}

async fn serve(
    listener: TcpListener,
    shared: Arc<Shared>,
    mut stopped: oneshot::Receiver<()>,
) -> Result<(), FakeError> {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            _ = &mut stopped => return Ok(()),
            accepted = listener.accept() => {
                let (stream, _peer) = accepted.map_err(FakeError::Accept)?;
                connections.spawn(serve_connection(stream, Arc::clone(&shared)));
            }
            Some(_) = connections.join_next() => {}
        }
    }
}

async fn serve_connection(stream: TcpStream, shared: Arc<Shared>) {
    let service = service_fn(move |request| {
        let arrived = Instant::now();
        let shared = Arc::clone(&shared);
        async move { Ok::<_, Infallible>(respond(&shared, request, arrived).await) }
    });
    // WHY: a cut reply ends its connection with an error on purpose and a client may hang up at any time;
    // neither is the fake's to report.
    http1::Builder::new()
        .serve_connection(TokioIo::new(stream), service)
        .await
        .ok();
}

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
    if let Some(delay) = shared.config.read_delay
        && head.uri.path() != CHAT_PATH
    {
        tokio::time::sleep(delay).await;
    }
    let (response, first_byte) = record(shared, &head, &body, arrived);
    if !first_byte.is_zero() {
        tokio::time::sleep(first_byte).await;
    }
    response
}

fn record(
    shared: &Arc<Shared>,
    head: &Parts,
    body: &Bytes,
    arrived: Instant,
) -> (Response<ScriptedBody>, Duration) {
    let departure = Departure::default();
    let mut state = shared.lock();
    let served = serve_request(
        shared,
        &mut state,
        &departure,
        (&head.method, &head.headers),
        routed(&shared.config.mount, head.uri.path()),
        body,
    );
    state.departures.push(departure);
    state.requests.push(RecordedRequest {
        method: head.method.to_string(),
        path: head.uri.path().to_owned(),
        body: if shared.config.keeps_texts {
            String::from_utf8_lossy(body).into_owned()
        } else {
            String::new()
        },
        status: served.response.status(),
        prompt_tokens: served.measured.map(|measured| measured.prompt),
        cached_tokens: served.measured.map(|measured| measured.cached),
        images: served.images,
        answer: Vec::new(),
        first_byte_at: arrived,
        answer_last_byte_at: None,
        deltas_sent: 0,
        client_left_at: None,
    });
    (served.response, served.first_byte)
}

fn routed<'a>(mount: &str, path: &'a str) -> &'a str {
    path.strip_prefix(mount).unwrap_or_default()
}

struct Served {
    response: Response<ScriptedBody>,
    measured: Option<Measured>,
    images: Vec<SeenImage>,
    first_byte: Duration,
}

impl Served {
    fn of(response: Response<ScriptedBody>) -> Self {
        Self {
            response,
            measured: None,
            images: Vec::new(),
            first_byte: Duration::ZERO,
        }
    }

    fn after(mut self, first_byte: Duration) -> Self {
        self.first_byte = first_byte;
        self
    }
}

enum Plan {
    Refuse(ApiError),
    Say(Answer, Ending),
}

fn plan(reply: Reply, request: &ChatRequest) -> (Plan, Pacing) {
    let plan = match reply {
        Reply::Paced(paced) => {
            let (reply, pacing) = paced.into_parts();
            return (plan(reply, request).0, pacing);
        }
        Reply::Error {
            status,
            error,
            retry_after,
        } => Plan::Refuse(ApiError::scripted(status, error, retry_after)),
        Reply::EchoImages => Plan::Say(Answer::text(request.echo_images()), Ending::Finish),
        Reply::Answer(answer) => Plan::Say(answer, Ending::Finish),
        Reply::Cut(answer) => Plan::Say(answer, Ending::Cut),
        Reply::Stall(answer) => Plan::Say(answer, Ending::Stall),
        Reply::StreamError { answer, error } => Plan::Say(answer, Ending::StreamError(error)),
    };
    (plan, Pacing::default())
}

fn serve_request(
    shared: &Arc<Shared>,
    state: &mut State,
    departure: &Departure,
    (method, headers): (&Method, &HeaderMap),
    path: &str,
    body: &[u8],
) -> Served {
    let tap = Tap::new(
        Arc::clone(shared),
        state.requests.len(),
        state.held.epoch(),
        departure.clone(),
    );
    let config = &shared.config;
    let dialect = config.dialect;
    // WHY: a loading server is ready after n polls of the model list or the chat route; a client that asks a
    // second route beside the list in the same round (concurrently) must not spend the poll count.
    let polled = state
        .requests
        .iter()
        .filter(|request| {
            matches!(
                routed(&config.mount, &request.path),
                MODELS_PATH | CHAT_PATH
            )
        })
        .count();
    if let Some(refusal) = gate(config, polled, headers) {
        return refuse(&refusal, dialect, tap);
    }
    if method == Method::GET
        && let Some(page) = config.pages.get(path)
    {
        return Served::of(delivery::scripted_page(page, dialect, tap));
    }
    if let Some(window) = read_routes::window_body(config, method, path) {
        return Served::of(delivery::json_ok(window, dialect, tap));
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
                read_routes::props_window(config),
            ) {
                Some(props) => Served::of(delivery::json_ok(props, dialect, tap)),
                None => refuse(&ApiError::not_found(path), dialect, tap),
            }
        }
        read_routes::INPUT_TOKENS_PATH if method == Method::POST => match &config.count_route {
            CountRoute::InputTokens => count(config, body, dialect, tap),
            CountRoute::Absent => refuse(&ApiError::not_found(path), dialect, tap),
            CountRoute::Stall => Served::of(delivery::scripted_page(&Page::Hold, dialect, tap)),
            CountRoute::Page(page) => Served::of(delivery::scripted_page(page, dialect, tap)),
        },
        read_routes::RELEASE_PATH if method == Method::POST => {
            match (&config.release, config.declares.cache_release) {
                (Some(page), _) => Served::of(delivery::scripted_page(page, dialect, tap)),
                (None, Some(_)) => Served::of(delivery::json_ok(
                    read_routes::released_json(),
                    dialect,
                    tap,
                )),
                (None, None) => refuse(&ApiError::not_found(path), dialect, tap),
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

fn count(config: &Config, body: &[u8], dialect: Dialect, tap: Tap) -> Served {
    let request = match ChatRequest::parse(body, dialect, config.images) {
        Ok(request) => request,
        Err(error) => return refuse(&error, dialect, tap),
    };
    let tokens = Prompt::of(&request, config.echo.past_reasoning).tokens();
    let counted = serde_json::json!({
        "object": "response.input_tokens",
        "input_tokens": tokens.get(),
    });
    Served {
        response: delivery::json_ok(Bytes::from(counted.to_string()), dialect, tap),
        measured: Some(Measured {
            prompt: tokens,
            cached: Tokens::new(0),
        }),
        images: Vec::new(),
        first_byte: Duration::ZERO,
    }
}

fn refuse(error: &ApiError, dialect: Dialect, tap: Tap) -> Served {
    Served::of(delivery::error_response(error, dialect, tap))
}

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
    if let Some(limit) = config.window.map(WindowRoute::tokens) {
        let prompt = Prompt::of(&request, config.echo.past_reasoning).tokens();
        if prompt > limit {
            let error = ErrorObject::new(
                EXCEEDS_CONTEXT,
                format!(
                    "request ({} tokens) exceeds the available context size ({} tokens), try increasing it",
                    prompt.get(),
                    limit.get()
                ),
            )
            .with_code(ErrorCode::Number(400))
            .with_number("n_prompt_tokens", u64::try_from(prompt.get()).unwrap_or(u64::MAX))
            .with_number("n_ctx", u64::try_from(limit.get()).unwrap_or(u64::MAX));
            return refuse(
                &ApiError::scripted(StatusCode::BAD_REQUEST, error, None),
                dialect,
                tap,
            );
        }
    }
    let Some(reply) = state.next_reply(config.looped) else {
        return refuse(&ApiError::script_exhausted(state.script_len), dialect, tap);
    };
    let (answer, ending, pacing) = match plan(reply, &request) {
        (Plan::Refuse(error), pacing) => {
            return refuse(&error, dialect, tap).after(pacing.first_byte);
        }
        (Plan::Say(answer, ending), pacing) => (answer, ending, pacing),
    };
    let prompt = Prompt::of(&request, config.echo.past_reasoning);
    let measured = state.held.measure(&prompt, config);
    let answer = Arc::new(answer);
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
    let delivered =
        delivery::answer_response(&request, &meta, &answer, ending, pacing.between_deltas, tap);
    match delivered {
        Ok(response) => Served {
            response,
            measured: Some(measured),
            images: request.images,
            first_byte: pacing.first_byte,
        },
        Err(source) => {
            let tap = Tap::new(
                Arc::clone(shared),
                state.requests.len(),
                epoch,
                departure.clone(),
            );
            refuse(&ApiError::internal(&source), dialect, tap).after(pacing.first_byte)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::future::pending;
    use std::io;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_server_that_can_accept_no_more_ends_the_wait_for_its_end_with_the_cause() {
        let (stop, _stopped) = oneshot::channel();
        let server = FakeServer {
            addr: SocketAddr::from((Ipv4Addr::LOCALHOST, 0)),
            shared: Arc::new(Shared::new(Config::of(Profile::Plain), VecDeque::new())),
            stop,
            task: tokio::spawn(async { Err(FakeError::Accept(io::Error::other("no descriptor"))) }),
        };
        let ended =
            tokio::time::timeout(Duration::from_secs(1), server.shutdown_after(pending())).await;
        assert!(
            matches!(ended, Ok(Err(FakeError::Accept(_)))),
            "nobody asked it to end, and it does not wait on as a server that serves nothing: {ended:?}"
        );
    }
}
