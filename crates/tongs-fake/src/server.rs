//! The server: the accept loop, the routes, the script and the record of what was asked.

use std::collections::VecDeque;
use std::convert::Infallible;
use std::net::{Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use http_body_util::BodyExt as _;
use hyper::body::Incoming;
use hyper::header::{ALLOW, CONTENT_TYPE, HeaderValue};
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;
use tokio::task::{JoinHandle, JoinSet};

use crate::body::ScriptedBody;
use crate::delivery::Delivery;
use crate::error::FakeError;
use crate::prefix::{Counts, PrefixModel, Prompt, Tokens};
use crate::request::ChatRequest;
use crate::script::Reply;
use crate::wire::ApiError;

/// The one route the fake serves.
const CHAT_PATH: &str = "/v1/chat/completions";

/// What the fake saw of one request and how it answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    /// The HTTP method.
    pub method: String,
    /// The request path, without the query.
    pub path: String,
    /// The body as received. A body that is not UTF-8 is recorded with replacement characters (it is answered 400).
    pub body: String,
    /// The HTTP status of the answer (a cut reply records the 200 it started with).
    pub status: StatusCode,
    /// The prompt's tokens by the prefix model; `None` when no prompt was read or the answer was a scripted error.
    pub prompt_tokens: Option<Tokens>,
    /// The prompt's tokens already held by the prefix model; `None` exactly when `prompt_tokens` is.
    pub cached_tokens: Option<Tokens>,
}

/// The state every connection shares: what is left of the script, the prefix model and the record.
#[derive(Debug)]
struct State {
    replies: VecDeque<Reply>,
    scripted: usize,
    prefix: PrefixModel,
    requests: Vec<RecordedRequest>,
}

/// An answer ready to send, with the counts it reported.
struct Served {
    response: Response<ScriptedBody>,
    counts: Option<Counts>,
}

impl Served {
    fn error(error: &ApiError) -> Self {
        let mut response = Response::new(ScriptedBody::whole(error.body()));
        *response.status_mut() = error.status;
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        if let Some(allow) = error.allow {
            response
                .headers_mut()
                .insert(ALLOW, HeaderValue::from_static(allow));
        }
        Self {
            response,
            counts: None,
        }
    }
}

/// An in-process OpenAI-compatible server bound to `127.0.0.1` on a port the system chose.
///
/// Dropping it stops the accept loop and the connections; [`FakeServer::shutdown`] does the same and reports how the
/// serving task ended.
#[derive(Debug)]
pub struct FakeServer {
    addr: SocketAddr,
    state: Arc<Mutex<State>>,
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<(), FakeError>>,
}

impl FakeServer {
    /// Binds `127.0.0.1:0` and starts serving; each chat request takes the next of `replies`.
    ///
    /// # Errors
    ///
    /// [`FakeError::Bind`] when the listener cannot bind or report its address.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: nothing is spawned before the last await, so a dropped future leaves nothing running.
    pub async fn start(replies: impl IntoIterator<Item = Reply>) -> Result<Self, FakeError> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
            .await
            .map_err(FakeError::Bind)?;
        let addr = listener.local_addr().map_err(FakeError::Bind)?;
        let replies: VecDeque<Reply> = replies.into_iter().collect();
        let scripted = replies.len();
        let state = Arc::new(Mutex::new(State {
            replies,
            scripted,
            prefix: PrefixModel::default(),
            requests: Vec::new(),
        }));
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(serve(listener, Arc::clone(&state), stopped));
        Ok(Self {
            addr,
            state,
            stop,
            task,
        })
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

    /// Every request received so far, oldest first, whatever its answer was.
    #[must_use]
    pub fn requests(&self) -> Vec<RecordedRequest> {
        lock(&self.state).requests.clone()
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

/// Locks the state; a poisoned lock still holds a consistent record (nothing panics while it is held).
fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The accept loop: one task a connection, all owned by this task's `JoinSet` and aborted when it ends.
async fn serve(
    listener: TcpListener,
    state: Arc<Mutex<State>>,
    mut stopped: oneshot::Receiver<()>,
) -> Result<(), FakeError> {
    let mut connections = JoinSet::new();
    loop {
        tokio::select! {
            // Either a stop signal or a dropped `FakeServer` ends the loop.
            _ = &mut stopped => return Ok(()),
            accepted = listener.accept() => {
                let (stream, _peer) = accepted.map_err(FakeError::Accept)?;
                connections.spawn(serve_connection(stream, Arc::clone(&state)));
            }
            // Reap finished connections so the set does not grow with the number served.
            Some(_) = connections.join_next() => {}
        }
    }
}

/// Serves one connection until it ends.
async fn serve_connection(stream: TcpStream, state: Arc<Mutex<State>>) {
    let service = service_fn(move |request| {
        let state = Arc::clone(&state);
        async move { Ok::<_, Infallible>(respond(&state, request).await) }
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
async fn respond(state: &Mutex<State>, request: Request<Incoming>) -> Response<ScriptedBody> {
    let (head, body) = request.into_parts();
    let body = match body.collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(source) => {
            return Served::error(&ApiError::invalid_request(format!(
                "the body could not be read: {source}"
            )))
            .response;
        }
    };
    let mut state = lock(state);
    let served = serve_request(&mut state, &head.method, head.uri.path(), &body);
    state.requests.push(RecordedRequest {
        method: head.method.to_string(),
        path: head.uri.path().to_owned(),
        body: String::from_utf8_lossy(&body).into_owned(),
        status: served.response.status(),
        prompt_tokens: served.counts.map(|counts| counts.prompt),
        cached_tokens: served.counts.map(|counts| counts.cached),
    });
    served.response
}

/// Routes one request and builds its answer, taking a scripted reply for a valid chat request.
fn serve_request(state: &mut State, method: &Method, path: &str, body: &[u8]) -> Served {
    if path != CHAT_PATH {
        return Served::error(&ApiError::not_found(path));
    }
    if method != Method::POST {
        return Served::error(&ApiError::method_not_allowed(method.as_str(), "POST"));
    }
    let request = match ChatRequest::parse(body) {
        Ok(request) => request,
        Err(error) => return Served::error(&error),
    };
    let Some(reply) = state.replies.pop_front() else {
        return Served::error(&ApiError::script_exhausted(state.scripted));
    };
    let delivery = match Delivery::of(reply) {
        Ok(delivery) => delivery,
        Err(scripted_error) => return Served::error(&scripted_error),
    };
    let prompt = Prompt::of(&request);
    let counts = state.prefix.count(&prompt);
    state.prefix.remember(prompt);
    let id = format!("chatcmpl-fake-{}", state.requests.len() + 1);
    match delivery.response(&request, id, counts) {
        Ok(response) => Served {
            response,
            counts: Some(counts),
        },
        Err(source) => Served::error(&ApiError::internal(&source)),
    }
}
