//! The `OpenAi` adapter: the wire client behind the engine contract (design §4.1, §4.2). It builds a request's body by
//! concatenating the bytes the projection already holds, sends it, hands each delta to the run's sink as it arrives, and
//! reads the counts the server reports. It keeps no session state and journals nothing; the run owns both.
//!
//! What it knows about the server it reads once, when it attaches ([`OpenAi::connect`]): `GET /v1/models` and, where
//! the server has one, `GET /props`. Nothing is probed inside a turn (design §12: the first token is the engine's).
//!
//! ```text
//!   run ── &ChatRequest ──▶ OpenAi::complete ── body bytes ──▶ Transport::chat ──▶ ChatStream::read
//!          Sink ◀── Relay ◀── deltas ◀────────────────────────────────────────────────┘
//!          Completion / EngineError ◀── convert (one to one)
//! ```

use std::fmt;
use std::time::Duration;

use bytes::Bytes;

use super::answer::{Completion as Sampled, Delta, Sink as WireSink};
use super::convert;
use super::endpoint::{Bearer, Endpoint, SetupError};
use super::error::{OpenAiError, RetryAfter, ServerError, ServerState, refusal_step};
use super::identity::{IdentityError, identify, identify_unlisted};
use super::props::{Declaration, Props};
use super::stream::{Cancelled, already_read};
use super::transport::{Timeouts, Transport};
use super::units::Millis;
use crate::BoxFuture;
use crate::engine::{
    CancellationToken, Completion, Engine, EngineError, EngineId, ModelName, Sink,
};
use crate::sight::Declared;
use crate::units::Tokens;
use crate::wire::ChatRequest;

/// Where the server is and how to ask it: everything [`OpenAi::connect`] needs, and nothing it reads from the
/// environment (R18).
#[derive(Clone, Debug)]
pub struct OpenAiConfig {
    /// The server's base URL.
    endpoint: Endpoint,
    /// The credential, when the server wants one.
    bearer: Option<Bearer>,
    /// The model to ask for; `None` takes the one the server declares or lists.
    model: Option<ModelName>,
    /// How long the client waits for the server.
    timeouts: Timeouts,
}

impl OpenAiConfig {
    /// A configuration for the server at `endpoint`: no credential, the server's model, the default limits.
    #[must_use]
    pub fn new(endpoint: Endpoint) -> Self {
        Self {
            endpoint,
            bearer: None,
            model: None,
            timeouts: Timeouts::default(),
        }
    }

    /// Sends `bearer` as `Authorization: Bearer` on every request.
    #[must_use]
    pub fn bearer(mut self, bearer: Bearer) -> Self {
        self.bearer = Some(bearer);
        self
    }

    /// Asks for `model`. A server that lists its models must list it; a server whose list cannot be read has the model
    /// used as named ([`OpenAi::unlisted`]).
    #[must_use]
    pub fn model(mut self, model: ModelName) -> Self {
        self.model = Some(model);
        self
    }

    /// Sets the limits on how long the server may be silent.
    #[must_use]
    pub fn timeouts(mut self, timeouts: Timeouts) -> Self {
        self.timeouts = timeouts;
        self
    }

    /// The server's base URL.
    #[must_use]
    pub const fn endpoint(&self) -> &Endpoint {
        &self.endpoint
    }

    /// How long the client waits for a silent server's first byte: the longest a wait for a server that is loading its
    /// model lasts unless the host bounds it shorter.
    #[must_use]
    pub fn first_byte_limit(&self) -> crate::units::Millis {
        crate::units::Millis::new(
            u64::try_from(self.timeouts.first_byte.as_millis()).unwrap_or(u64::MAX),
        )
    }
}

/// Why the adapter could not attach to a server. Each `Display` is `<name>: <what> — <next step>` (R3, design §12), and
/// each names the endpoint, which the wire layer's own errors do not (they name the route).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConnectError {
    /// The endpoint or the credential is not usable, or TLS could not start.
    Setup(SetupError),
    /// Nothing answered at the endpoint.
    Unreachable {
        /// The endpoint, as given.
        endpoint: String,
        /// The causes, as the layers below report them.
        detail: String,
    },
    /// The server answered the model list with a status other than 200.
    Refused {
        /// The endpoint, as given.
        endpoint: String,
        /// The status.
        status: u16,
        /// The server's error, or the start of its body.
        error: ServerError,
    },
    /// The server answered the model list with a refusal that names what it is doing: loading its model, without a free
    /// slot, or wanting another credential. The words and the next step are the state's own.
    Named {
        /// The endpoint, as given.
        endpoint: String,
        /// What the server is doing.
        state: ServerState,
        /// The status.
        status: u16,
        /// The server's error, or the start of its body. Boxed so that a failure holding this one stays small: the state
        /// is a part of it that the other refusals have no use for.
        error: Box<ServerError>,
    },
    /// The model list did not come within the first-byte limit.
    TimedOut {
        /// The endpoint, as given.
        endpoint: String,
        /// How long the client waited.
        waited: Millis,
    },
    /// The endpoint answered, but not with a model list.
    NotOpenAi {
        /// The endpoint, as given.
        endpoint: String,
        /// What was wrong.
        what: String,
    },
    /// The served model could not be settled.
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

/// Why the server's model list was not read when the person named the model, so the session goes on with the model as
/// named. A new case beside [`ConnectError`] because it is not a failure: the list is how a client learns what a server
/// serves, and a person who names the model has said it, but what the list would have told (that the name is served)
/// is unchecked, and a host says so.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoList {
    /// The list route answered with a status other than 200: a server that has none (404), keeps it to itself (401, 403)
    /// or failed (5xx).
    Refused {
        /// The status.
        status: u16,
    },
    /// It answered, but not with a model list.
    NotAList,
}

impl NoList {
    /// The case a refusal of the model list is, or `None` for one a named model does not excuse: a server that did not
    /// answer, or sent nothing in the first-byte limit, would meet the first request the same way.
    fn of(refusal: &ConnectError) -> Option<Self> {
        match refusal {
            // A busy server or a refused key is kept like any refusal of the list.
            ConnectError::Refused { status, .. }
            | ConnectError::Named {
                state: ServerState::Busy { .. } | ServerState::Unauthorized,
                status,
                ..
            } => Some(Self::Refused { status: *status }),
            ConnectError::NotOpenAi { .. } => Some(Self::NotAList),
            // A server loading its model would meet the first request the same way: that is the wait of the attach, and
            // the first request is sent when it is over.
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

/// The name the refusal of the list has, as a person reads it: `http_404`, `not_openai`.
impl fmt::Display for NoList {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused { status } => write!(f, "http_{status}"),
            Self::NotAList => f.write_str("not_openai"),
        }
    }
}

/// What the attach knows of the models: the ids the server lists, or the model the person named with why no list.
enum Known {
    /// The server's list.
    Listed(Vec<String>),
    /// No list was read, and this model was named.
    Unlisted {
        /// The model named.
        model: ModelName,
        /// Why there is no list.
        why: NoList,
    },
}

impl ConnectError {
    /// What the server is doing, when its refusal said so: the state the chat and `tongs run` wait on or name.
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

    /// A failure of the model list request at `endpoint`. Every variant of the wire error is named, as in `convert::error`.
    fn of_models(endpoint: &Endpoint, failure: OpenAiError) -> Self {
        let endpoint = endpoint.to_string();
        match failure {
            OpenAiError::Connect { url: _, detail } => Self::Unreachable { endpoint, detail },
            OpenAiError::Http {
                status,
                error,
                retry_after,
            } => match ServerState::of_refusal(status, &error, retry_after) {
                Some(state) => Self::Named {
                    endpoint,
                    state,
                    status,
                    error: Box::new(error),
                },
                None => Self::Refused {
                    endpoint,
                    status,
                    error,
                },
            },
            OpenAiError::FirstTokenTimeout { waited } => Self::TimedOut { endpoint, waited },
            OpenAiError::Malformed { what, .. } => Self::NotOpenAi { endpoint, what },
            OpenAiError::StreamCut { why, .. } => Self::NotOpenAi {
                endpoint,
                what: why,
            },
            OpenAiError::StreamError { error, .. } => Self::NotOpenAi {
                endpoint,
                what: error.to_string(),
            },
        }
    }
}

/// What a person does about a refusal of the model list request with this status that names no state: the one table's
/// row, except a 404, which here means the address is wrong.
fn refused_step(status: u16) -> &'static str {
    match status {
        404 => {
            "give a server's address alone (tongs asks it for /v1/models and /v1/chat/completions), or a hosted API's base as its documentation gives it, ending in its version (https://host/api/v4); a server that has no model list needs the model named (tongs run --model NAME)"
        }
        _ => refusal_step(status, None),
    }
}

/// `<name>: <what> — <next step>` (R3, design §12).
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

/// A named state's line: its name, what it is, the server's own words, and what to do.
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

/// A `Retry-After` as a person reads it: whole seconds, rounded up, the unit it is written in; a date is not turned into
/// a wait here, since that needs the clock (R18), so it is said as the date the server named.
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

/// An OpenAI-compatible chat endpoint as an [`Engine`] (design §4.1): the baseline adapter for any server that streams
/// `chat/completions`. Cloning is not offered; a host shares it behind an `Arc` as the harness does.
#[derive(Debug)]
pub struct OpenAi {
    /// What serves here.
    id: EngineId,
    /// The wire client, with its connection pool.
    transport: Transport,
    /// The context window the server declared at `/props`, in tokens.
    context: Option<Tokens>,
    /// What the server declared of taking images at `/props`, read when it attached.
    vision: Option<Declared>,
    /// Why the model list was not read, when the model was named and used as named without it.
    unlisted: Option<NoList>,
    /// What the server declared at `/props` when it attached; `None` for a server with no such document.
    declared: Option<Declaration>,
}

impl OpenAi {
    /// Attaches to the server: reads its model list and, where it has one, its `/props`, and settles the [`EngineId`]
    /// from them (design §4.2). A server without a `/props` route is the baseline case, not a failure: its backend and
    /// fingerprint are `unknown`.
    ///
    /// A hosted API often has no model list (`/v1/models` is a 404, or a document that is no list). With the model
    /// named in `config`, that is no failure: the model is used as named, the engine is the one of that name (as for a
    /// server that lists none and declares nothing), and [`OpenAi::unlisted`] says why the list is missing, so a host can
    /// say what it could not learn. A server that did not answer at all is refused whether or not a model is named.
    ///
    /// # Errors
    ///
    /// [`ConnectError::Setup`] for an endpoint, token or TLS set-up that is not usable; [`ConnectError::Unreachable`]
    /// and [`ConnectError::TimedOut`] for a server that did not answer the model list, whatever is named;
    /// [`ConnectError::Refused`] and [`ConnectError::NotOpenAi`] for a model list that is not there or not a list, when
    /// no model is named; and [`ConnectError::Identity`] when the model asked for is not served or none can be chosen.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: it only reads. Dropped at an await, its connections close and nothing is kept.
    pub async fn connect(config: OpenAiConfig) -> Result<Self, ConnectError> {
        let OpenAiConfig {
            endpoint,
            bearer,
            model,
            timeouts,
        } = config;
        let transport = Transport::new(&endpoint, bearer, timeouts)?;
        let known = match transport.models().await {
            Ok(listed) => Known::Listed(listed),
            Err(failure) => {
                let refusal = ConnectError::of_models(&endpoint, failure);
                match (model.clone(), NoList::of(&refusal)) {
                    (Some(model), Some(why)) => Known::Unlisted { model, why },
                    (Some(_) | None, None) | (None, Some(_)) => return Err(refusal),
                }
            }
        };
        let props = Self::props(&transport, &endpoint).await?;
        let (id, unlisted) = match known {
            Known::Listed(listed) => (identify(model.as_ref(), &listed, props.as_ref())?, None),
            Known::Unlisted { model, why } => {
                (identify_unlisted(&model, props.as_ref()), Some(why))
            }
        };
        let context = props.as_ref().and_then(Props::context);
        let vision = props.as_ref().and_then(Props::vision);
        let declared = props.as_ref().map(Props::declaration);
        Ok(Self {
            id,
            transport,
            context,
            vision,
            unlisted,
            declared,
        })
    }

    /// Attaches without probing `/v1/models` or `/props`: for a host that already knows the server's [`EngineId`]
    /// (its backend, served model, and fingerprint) and wants to send chat requests without discovery round-trips
    /// (design §4.2). Any `model` set on `config` is ignored because `id.served_model` names the served model.
    ///
    /// # Errors
    ///
    /// [`SetupError`] when the endpoint, bearer token, or TLS client cannot be constructed.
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
            context: None,
            vision: None,
            unlisted: None,
            declared: None,
        })
    }

    /// Records the context window a host already knows for this engine (for example when constructed via
    /// [`OpenAi::direct`] without probing `/props`).
    #[must_use]
    pub const fn with_context_window(mut self, tokens: Tokens) -> Self {
        self.context = Some(tokens);
        self
    }

    /// Records the vision capability declaration a host already knows for this engine (for example when constructed
    /// via [`OpenAi::direct`] without probing `/props`).
    #[must_use]
    pub const fn with_declared_vision(mut self, vision: Declared) -> Self {
        self.vision = Some(vision);
        self
    }

    /// Why the model list was not read, when it was not and the model named was used as named; `None` for a server
    /// whose list was read. What the list would have told (that the name is served) is unchecked until the first request.
    #[must_use]
    pub const fn unlisted(&self) -> Option<NoList> {
        self.unlisted
    }

    /// The context window in tokens the server declared when this attached (`default_generation_settings.n_ctx` of its
    /// `/props`, which llama-server and bloomery both answer), or `None` when it declared none. It is what the server
    /// ran with then: a server restarted with another `-c` is another window, read at the next attach.
    #[must_use]
    pub const fn context_window(&self) -> Option<Tokens> {
        self.context
    }

    /// What the server declared at `/props` when this attached, or `None` for a server that does not answer it as a
    /// document. A part it did not say is `None` inside, never a guess.
    #[must_use]
    pub const fn declared(&self) -> Option<&Declaration> {
        self.declared.as_ref()
    }

    /// One request outside any session, and what the server reported of it: the answer, the counts as they came and the
    /// prompt's reuse. `tongs doctor` asks a server small questions this way; nothing is journaled and no session sees it.
    ///
    /// # Errors
    ///
    /// The [`OpenAiError`] the request or its stream raised, as [`Engine::complete`] would convert it.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: dropped at an await, the connection closes and nothing is kept.
    pub async fn sample(&self, request: &ChatRequest) -> Result<Sampled, OpenAiError> {
        /// The deltas are not wanted: only the finished answer and its counts.
        struct Unheard;
        impl WireSink for Unheard {
            fn delta(&mut self, _delta: Delta<'_>) {}
        }
        let mut stream = self.transport.chat(Bytes::from(request.body())).await?;
        stream.read(&mut Unheard).await
    }

    /// What the server declares at `/props`, or `None` for a server that does not answer it as a document.
    async fn props(
        transport: &Transport,
        endpoint: &Endpoint,
    ) -> Result<Option<Props>, ConnectError> {
        match transport.props().await {
            // R4 reason: a body that is no props document is what a server without the route may answer; the engine is
            // then the baseline one, and its `unknown` backend and fingerprint say so.
            Ok(body) => Ok(Props::parse(&body).ok()),
            // R4 reason: a status other than 200 is a server without the route (404), or one that keeps it to itself
            // (401, 403, 501): the baseline engine, the same.
            Err(OpenAiError::Http { .. } | OpenAiError::Malformed { .. }) => Ok(None),
            // The server answered the model list a moment ago and not this: it went away, which the run would meet next.
            Err(
                failure @ (OpenAiError::Connect { .. }
                | OpenAiError::FirstTokenTimeout { .. }
                | OpenAiError::StreamCut { .. }
                | OpenAiError::StreamError { .. }),
            ) => Err(ConnectError::of_models(endpoint, failure)),
        }
    }

    /// The same adapter with another first-byte limit, sharing the connection pool: design §6.3 sets the limit per
    /// request, a base plus the predicted re-read of its prompt.
    #[must_use]
    pub fn with_first_byte(&self, limit: Duration) -> Self {
        Self {
            id: self.id.clone(),
            transport: self.transport.with_first_byte(limit),
            context: self.context,
            vision: self.vision,
            unlisted: self.unlisted,
            declared: self.declared.clone(),
        }
    }
}

impl Engine for OpenAi {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn declared_vision(&self) -> Option<Declared> {
        self.vision
    }

    fn complete<'a>(
        &'a self,
        request: &'a ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async move {
            // The one copy of the request's bytes, made at the exact size; `Bytes` takes the vector without another.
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
                // A token that fires after `[DONE]`, while the stream waits for the body's closing bytes, finds the
                // answer whole: it is the answer, not a partial one.
                None => match stream.cancelled() {
                    Some(Cancelled::Whole(done)) => Ok(convert::completion(*done)),
                    Some(Cancelled::Partial(answer)) => Err(EngineError::Cancelled {
                        partial: Box::new(convert::answer(answer)),
                    }),
                    // A cancelled read never leaves the stream spent; were it, it is refused as a read of it is.
                    None => Err(convert::error(already_read())),
                },
            }
        })
    }
}
