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

use super::convert;
use super::endpoint::{Bearer, Endpoint, SetupError};
use super::error::{OpenAiError, ServerError};
use super::identity::{IdentityError, identify, identify_unlisted};
use super::props::Props;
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
            ConnectError::Refused { status, .. } => Some(Self::Refused { status: *status }),
            ConnectError::NotOpenAi { .. } => Some(Self::NotAList),
            ConnectError::Setup(_)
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
    /// A failure of the model list request at `endpoint`. Every variant of the wire error is named, as in `convert::error`.
    fn of_models(endpoint: &Endpoint, failure: OpenAiError) -> Self {
        let endpoint = endpoint.to_string();
        match failure {
            OpenAiError::Connect { url: _, detail } => Self::Unreachable { endpoint, detail },
            OpenAiError::Http { status, error, .. } => Self::Refused {
                endpoint,
                status,
                error,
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

/// What a person does about a refusal of the model list request with this status.
fn refused_step(status: u16) -> &'static str {
    match status {
        401 | 403 => {
            "the server wants a credential: put the key in an environment variable and name it (tongs run --key-env NAME)"
        }
        404 => {
            "give a server's address alone (tongs asks it for /v1/models and /v1/chat/completions), or a hosted API's base as its documentation gives it, ending in its version (https://host/api/v4); a server that has no model list needs the model named (tongs run --model NAME)"
        }
        500..=599 => "the server failed; ask again, or look at its log",
        _ => "the server will not take this request as it is",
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
        Ok(Self {
            id,
            transport,
            context,
            vision,
            unlisted,
        })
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
                    Some(Cancelled::Whole(done)) => Ok(convert::completion(done)),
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
