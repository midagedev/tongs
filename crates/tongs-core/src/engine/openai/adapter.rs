use std::fmt;
use std::time::Duration;

use bytes::Bytes;

use super::answer::Completion as Sampled;
use super::convert;
use super::endpoint::{Bearer, Endpoint, SetupError};
use super::error::{LoadProgress, OpenAiError, RetryAfter, ServerError, ServerState, refusal_step};
use super::identity::{IdentityError, identify, identify_unlisted};
use super::pages::{
    Declaration, InputTokens, Models, PageError, Props, Reading, Unreachable, Unreadable,
};
use super::status::Route;
use super::stream::{Cancelled, already_read};
use super::transport::{Timeouts, Transport};
use super::units::Millis;
use super::window::{self, Loaded, WindowRoute};
use crate::BoxFuture;
use crate::engine::{
    CancellationToken, Completion, CountRefusal, Counted, Delta, Engine, EngineError, EngineId,
    ModelName, ReleaseError, Released, Sink,
};
use crate::ids::CacheKey;
use crate::sight::Declared;
use crate::units::Tokens;
use crate::wire::ChatRequest;

#[derive(Clone, Debug)]
pub struct OpenAiConfig {
    endpoint: Endpoint,
    bearer: Option<Bearer>,
    model: Option<ModelName>,
    timeouts: Timeouts,
}

impl OpenAiConfig {
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            bearer: None,
            model: None,
            timeouts: Timeouts::default(),
        }
    }

    #[must_use]
    pub fn bearer(mut self, bearer: Bearer) -> Self {
        self.bearer = Some(bearer);
        self
    }

    #[must_use]
    pub fn model(mut self, model: ModelName) -> Self {
        self.model = Some(model);
        self
    }

    #[must_use]
    pub fn timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    #[must_use]
    pub const fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    #[must_use]
    pub const fn named_model(&self) -> Option<&ModelName> {
        self.model.as_ref()
    }

    pub fn status_transport(&self) -> Result<Transport, SetupError> {
        Transport::new(&self.endpoint, self.bearer.clone(), self.timeouts)
    }

    #[must_use]
    pub fn first_byte_limit(&self) -> crate::units::Millis {
        crate::units::Millis::new(
            u64::try_from(self.timeouts.first_byte.as_millis()).unwrap_or(u64::MAX),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectError {
    Setup(SetupError),
    Unreachable {
        endpoint: String,
        detail: String,
    },
    Refused {
        endpoint: String,
        status: u16,
        error: ServerError,
    },
    Named {
        endpoint: String,
        state: ServerState,
        status: u16,
        error: Box<ServerError>,
        progress: Option<LoadProgress>,
    },
    TimedOut {
        endpoint: String,
        waited: Millis,
    },
    NotOpenAi {
        endpoint: String,
        what: String,
    },
    Identity(IdentityError),
}

impl From<SetupError> for ConnectError {
    fn from(error: SetupError) -> Self {
        Self::Setup(error)
    }
}

impl From<IdentityError> for ConnectError {
    fn from(error: IdentityError) -> Self {
        Self::Identity(error)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoList {
    Refused { status: u16 },
    NotAList,
}

impl NoList {
    fn of(refusal: &ConnectError) -> Option<Self> {
        match refusal {
            ConnectError::Refused { status, .. }
            | ConnectError::Named {
                state: ServerState::Busy { .. } | ServerState::Unauthorized,
                status,
                ..
            } => Some(Self::Refused { status: *status }),
            ConnectError::NotOpenAi { .. } => Some(Self::NotAList),
            ConnectError::Named {
                state: ServerState::Loading,
                ..
            }
            | ConnectError::Setup(_)
            | ConnectError::Unreachable { .. }
            | ConnectError::TimedOut { .. }
            | ConnectError::Identity(_) => None,
        }
    }
}

impl fmt::Display for NoList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { status } => write!(f, "http_{status}"),
            Self::NotAList => f.write_str("not_openai"),
        }
    }
}

enum Known {
    Listed(Vec<String>),
    Unlisted { model: ModelName, why: NoList },
}

impl ConnectError {
    #[must_use]
    pub const fn state(&self) -> Option<ServerState> {
        match self {
            Self::Named { state, .. } => Some(*state),
            Self::Setup(_)
            | Self::Unreachable { .. }
            | Self::Refused { .. }
            | Self::TimedOut { .. }
            | Self::NotOpenAi { .. }
            | Self::Identity(_) => None,
        }
    }

    #[must_use]
    pub const fn progress(&self) -> Option<&LoadProgress> {
        match self {
            Self::Named { progress, .. } => progress.as_ref(),
            Self::Setup(_)
            | Self::Unreachable { .. }
            | Self::Refused { .. }
            | Self::TimedOut { .. }
            | Self::NotOpenAi { .. }
            | Self::Identity(_) => None,
        }
    }

    fn of_models_page(endpoint: &Endpoint, failure: PageError) -> Self {
        let endpoint = endpoint.to_string();
        match failure {
            PageError::Unreachable(Unreachable::Connect { detail }) => {
                Self::Unreachable { endpoint, detail }
            }
            PageError::Unreachable(Unreachable::TimedOut { waited }) => {
                Self::TimedOut { endpoint, waited }
            }
            PageError::Unreachable(Unreachable::Cut { what })
            | PageError::Unreadable {
                why: Unreadable::Body { what },
            } => Self::NotOpenAi { endpoint, what },
            PageError::Refused {
                status,
                error,
                retry_after,
                progress,
            } => match ServerState::of_refusal(status, &error, retry_after) {
                Some(state) => Self::Named {
                    endpoint,
                    state,
                    status,
                    error,
                    progress,
                },
                None => Self::Refused {
                    endpoint,
                    status,
                    error: *error,
                },
            },
            PageError::NotOffered { status, error } => Self::Refused {
                endpoint,
                status,
                error: *error,
            },
            PageError::Unreadable { why } => Self::NotOpenAi {
                endpoint,
                what: format!("the body is not a model list ({why})"),
            },
        }
    }
}

fn refused_step(status: u16) -> &'static str {
    match status {
        404 => {
            "give a server's address alone (tongs asks it for /v1/models and /v1/chat/completions), or a hosted API's base as its documentation gives it, ending in its version (https://host/api/v4); a server that has no model list needs the model named (tongs run --model NAME)"
        }
        _ => refusal_step(status, None),
    }
}

impl fmt::Display for ConnectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Setup(error) => error.fmt(f),
            Self::Unreachable { endpoint, detail } => write!(
                f,
                "connect: no response from {endpoint} ({detail}) — check that the server is running and the URL is right"
            ),
            Self::Refused {
                endpoint,
                status,
                error,
            } => write!(
                f,
                "http_{status}: {endpoint} refused the request for its model list: {error} — {}",
                refused_step(*status)
            ),
            Self::Named {
                endpoint,
                state,
                status,
                error,
                ..
            } => state_line(f, endpoint, *state, *status, error),
            Self::TimedOut { endpoint, waited } => write!(
                f,
                "first_byte_timeout: {endpoint} sent nothing in {waited} — check that the server is up and has finished loading its model, then run again"
            ),
            Self::NotOpenAi { endpoint, what } => write!(
                f,
                "not_openai: {endpoint} did not answer the request for its model list with one: {what} — check that the URL is an OpenAI-compatible server's; a server whose model list cannot be read needs the model named (tongs run --model NAME)"
            ),
            Self::Identity(error) => error.fmt(f),
        }
    }
}

fn state_line(
    f: &mut fmt::Formatter<'_>,
    endpoint: &str,
    state: ServerState,
    status: u16,
    error: &ServerError,
) -> fmt::Result {
    write!(f, "{}: ", state.name())?;
    match state {
        ServerState::Loading => write!(
            f,
            "{endpoint} is loading its model ({error}) — {}",
            state.next_step()
        ),
        ServerState::Busy { retry_after } => write!(
            f,
            "{endpoint} is busy ({error}; it asks to wait {}) — {}",
            Asked(retry_after),
            state.next_step()
        ),
        ServerState::Unauthorized => write!(
            f,
            "{endpoint} refused the key with {status} ({error}) — {}",
            state.next_step()
        ),
    }
}

struct Asked(RetryAfter);

impl fmt::Display for Asked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            RetryAfter::Delay(delay) => write!(f, "{} s", delay.get().div_ceil(1_000)),
            RetryAfter::At(_) => f.write_str("until the date it named"),
        }
    }
}

impl std::error::Error for ConnectError {}

#[derive(Debug)]
pub struct OpenAi {
    id: EngineId,
    transport: Transport,
    window: Option<Loaded>,
    vision: Option<Declared>,
    unlisted: Option<NoList>,
    declared: Option<Declaration>,
}

impl OpenAi {
    // WHY: boxed and never inlined, so its future is built once, here, and not again in each crate that awaits it.
    #[inline(never)]
    pub fn connect(config: OpenAiConfig) -> BoxFuture<'static, Result<Self, ConnectError>> {
        Box::pin(Self::connect_now(config))
    }

    async fn connect_now(config: OpenAiConfig) -> Result<Self, ConnectError> {
        let OpenAiConfig {
            endpoint,
            bearer,
            model,
            timeouts,
        } = config;
        let transport = Transport::new(&endpoint, bearer, timeouts)?;
        let reading = Reading::new(&transport);
        let (known, props) = reading
            .connect(|listed| Self::settle_models(&endpoint, model.as_ref(), listed))
            .await?;
        let props = Self::settle_props(&endpoint, props)?;
        let (id, unlisted) = match known {
            Known::Listed(listed) => (identify(model.as_ref(), &listed, props.as_ref())?, None),
            Known::Unlisted { model, why } => {
                (identify_unlisted(&model, props.as_ref()), Some(why))
            }
        };
        let vision = props.as_ref().and_then(Props::vision);
        let declared = props.as_ref().map(Props::declaration);
        let window = match props.as_ref().and_then(Props::context) {
            Some(tokens) => Some(Loaded {
                tokens,
                route: WindowRoute::Props,
            }),
            None => Self::loaded(&reading, &id.served_model).await,
        };
        Ok(Self {
            id,
            transport,
            window,
            vision,
            unlisted,
            declared,
        })
    }

    fn settle_models(
        endpoint: &Endpoint,
        model: Option<&ModelName>,
        listed: Result<Models, PageError>,
    ) -> Result<Known, ConnectError> {
        match listed {
            Ok(Models(listed)) => Ok(Known::Listed(listed)),
            Err(failure) => {
                let refusal = ConnectError::of_models_page(endpoint, failure);
                match (model.cloned(), NoList::of(&refusal)) {
                    (Some(model), Some(why)) => Ok(Known::Unlisted { model, why }),
                    (Some(_) | None, None) | (None, Some(_)) => Err(refusal),
                }
            }
        }
    }

    // WHY: `/props` carries the engine's identity and fingerprint, so an unreachable server fails connect while a
    // refusal, missing route or non-props body leaves the baseline `unknown` identity.
    fn settle_props(
        endpoint: &Endpoint,
        fetched: Result<Props, PageError>,
    ) -> Result<Option<Props>, ConnectError> {
        match fetched {
            Ok(props) => Ok(Some(props)),
            Err(
                PageError::NotOffered { .. }
                | PageError::Refused { .. }
                | PageError::Unreadable { .. },
            ) => Ok(None),
            Err(failure @ PageError::Unreachable(_)) => {
                Err(ConnectError::of_models_page(endpoint, failure))
            }
        }
    }

    pub fn direct(config: OpenAiConfig, id: EngineId) -> Result<Self, SetupError> {
        let OpenAiConfig {
            endpoint,
            bearer,
            model: _,
            timeouts,
        } = config;
        let transport = Transport::new(&endpoint, bearer, timeouts)?;
        Ok(Self {
            id,
            transport,
            window: None,
            vision: None,
            unlisted: None,
            declared: None,
        })
    }

    #[must_use]
    pub const fn with_loaded_window(mut self, loaded: Loaded) -> Self {
        self.window = Some(loaded);
        self
    }

    #[must_use]
    pub const fn with_declared_vision(mut self, vision: Declared) -> Self {
        self.vision = Some(vision);
        self
    }

    #[must_use]
    pub const fn unlisted(&self) -> Option<NoList> {
        self.unlisted
    }

    #[must_use]
    pub fn count_path(&self) -> &str {
        self.transport.path(Route::InputTokens)
    }

    #[must_use]
    pub fn context_window(&self) -> Option<Tokens> {
        self.window.map(|loaded| loaded.tokens)
    }

    #[must_use]
    pub const fn loaded_window(&self) -> Option<Loaded> {
        self.window
    }

    #[must_use]
    pub const fn declared(&self) -> Option<&Declaration> {
        self.declared.as_ref()
    }

    // WHY: boxed and never inlined, so its future is built once, here, and not again in each crate that awaits it.
    #[inline(never)]
    pub fn sample<'a>(
        &'a self,
        request: &'a ChatRequest,
    ) -> BoxFuture<'a, Result<Sampled, OpenAiError>> {
        Box::pin(self.sample_now(request))
    }

    async fn sample_now(&self, request: &ChatRequest) -> Result<Sampled, OpenAiError> {
        struct Unheard;
        impl Sink for Unheard {
            fn delta(&mut self, _delta: Delta<'_>) {}
        }
        let mut stream = self.transport.chat(Bytes::from(request.body())).await?;
        stream
            .read(&mut convert::Relay { sink: &mut Unheard })
            .await
    }

    // WHY: window probes are optional and never fail connect; LM Studio is only asked when Ollama's /api/ps is not offered.
    async fn loaded(reading: &Reading<'_>, model: &ModelName) -> Option<Loaded> {
        match reading.ollama_ps().await {
            Ok(ps) => match window::from_ps(&ps, model) {
                Some(loaded) => Some(loaded),
                None => reading
                    .show(model)
                    .await
                    .ok()
                    .and_then(|show| window::from_show(&show)),
            },
            Err(PageError::Unreadable { .. }) => reading
                .show(model)
                .await
                .ok()
                .and_then(|show| window::from_show(&show)),
            Err(PageError::NotOffered { .. }) => reading
                .lmstudio()
                .await
                .ok()
                .and_then(|page| window::from_lmstudio(&page, model)),
            Err(PageError::Unreachable(_) | PageError::Refused { .. }) => None,
        }
    }

    #[must_use]
    pub fn with_first_byte(&self, limit: Duration) -> Self {
        Self {
            id: self.id.clone(),
            transport: self.transport.with_first_byte(limit),
            window: self.window,
            vision: self.vision,
            unlisted: self.unlisted,
            declared: self.declared.clone(),
        }
    }
}

fn refused_page(error: PageError) -> CountRefusal {
    match error {
        PageError::Unreachable(Unreachable::Connect { detail }) => {
            CountRefusal::Unreachable { detail }
        }
        PageError::Unreachable(Unreachable::TimedOut { waited }) => CountRefusal::TimedOut {
            waited: crate::units::Millis::new(waited.get()),
        },
        PageError::Unreachable(Unreachable::Cut { what }) => {
            CountRefusal::Unreachable { detail: what }
        }
        PageError::Unreadable {
            why: Unreadable::Body { what },
        } => CountRefusal::Malformed { what },
        PageError::Refused { status, .. } | PageError::NotOffered { status, .. } => {
            CountRefusal::Status(status)
        }
        PageError::Unreadable {
            why: Unreadable::NotJson(source),
        } => CountRefusal::Malformed {
            what: format!("the count is not JSON ({source})"),
        },
        PageError::Unreadable {
            why:
                Unreadable::NotText
                | Unreadable::Shape { .. }
                | Unreadable::Missing { .. }
                | Unreadable::NotProps(_)
                | Unreadable::NoMetrics
                | Unreadable::NoReadableMetrics { .. },
        } => CountRefusal::NoCount,
    }
}

fn refused_release(error: PageError) -> ReleaseError {
    match error {
        PageError::Unreachable(
            Unreachable::Connect { detail } | Unreachable::Cut { what: detail },
        ) => ReleaseError::Unreachable { detail },
        PageError::Unreachable(Unreachable::TimedOut { waited }) => ReleaseError::TimedOut {
            waited: crate::units::Millis::new(waited.get()),
        },
        PageError::Refused { status, .. } | PageError::NotOffered { status, .. } => {
            ReleaseError::Status(status)
        }
        PageError::Unreadable { why } => ReleaseError::Malformed {
            what: why.to_string(),
        },
    }
}

impl Engine for OpenAi {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn declared_vision(&self) -> Option<Declared> {
        self.vision
    }

    fn context_window(&self) -> Option<Tokens> {
        Self::context_window(self)
    }

    fn releases_cache(&self) -> bool {
        self.declared
            .as_ref()
            .is_some_and(Declaration::releases_cache)
    }

    fn release_cache(
        &self,
        key: CacheKey,
        within: Duration,
    ) -> BoxFuture<'_, Result<Released, ReleaseError>> {
        Box::pin(async move {
            if !self.releases_cache() {
                return Err(ReleaseError::NotOffered);
            }
            let until = tokio::time::Instant::now() + within;
            let body = Bytes::from(format!("{{\"cache_key\":\"{key}\"}}"));
            Reading::new(&self.transport)
                .release(body, until)
                .await
                .map(|answer| answer.0)
                .map_err(refused_release)
        })
    }

    fn count_input<'a>(
        &'a self,
        request: &'a ChatRequest,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Counted> {
        Box::pin(async move {
            let body = Bytes::from(request.body_without_cache_key());
            let reading = Reading::new(&self.transport);
            let Some(counted) = cancel.run_until_cancelled(reading.input_tokens(body)).await else {
                return Counted::Refused(CountRefusal::Cancelled);
            };
            match counted {
                Ok(InputTokens(Some(tokens))) if tokens == Tokens::new(0) => {
                    Counted::Refused(CountRefusal::Malformed {
                        what: "the count is `input_tokens: 0`, and a request holds at least its header's tokens"
                            .to_owned(),
                    })
                }
                Ok(InputTokens(Some(tokens))) => Counted::Tokens(tokens),
                Ok(InputTokens(None)) => Counted::Refused(CountRefusal::NoCount),
                Err(error) => Counted::Refused(refused_page(error)),
            }
        })
    }

    fn complete<'a>(
        &'a self,
        request: &'a ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async move {
            let body = Bytes::from(request.body());
            let Some(opened) = cancel.run_until_cancelled(self.transport.chat(body)).await else {
                return Err(EngineError::Cancelled {
                    partial: Box::default(),
                });
            };
            let mut stream = opened.map_err(convert::error)?;
            let mut relay = convert::Relay { sink };
            match cancel.run_until_cancelled(stream.read(&mut relay)).await {
                Some(read) => read.map(convert::completion).map_err(convert::error),
                None => match stream.cancelled() {
                    Some(Cancelled::Whole(done)) => Ok(convert::completion(*done)),
                    Some(Cancelled::Partial(answer)) => Err(EngineError::Cancelled {
                        partial: Box::new(convert::answer(answer)),
                    }),
                    None => Err(convert::error(already_read())),
                },
            }
        })
    }
}
