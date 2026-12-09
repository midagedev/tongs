#![cfg(test)]
//! The run's test doubles: a scripted [`Engine`] (one step a model turn: text, reasoning, calls, counts in each mode,
//! a cut, an in-stream error, a refusal before any stream, a completion that never ends until its token fires), a
//! store that yields at every await and tears its appends in two, timers, and a harness builder.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tongs_core::BoxFuture;
use tongs_core::clock::{Clock, FixedClock};
use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{
    Answer, Call, CallId, CancellationToken, Completion, Delta, Engine, EngineError, EngineId,
    ModelName, ServerError, Sink, ToolName,
};
use tongs_core::entry::{Entry, EntryBody};
use tongs_core::events::{Event, EventStream};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::ids::{SeqIds, SessionId};
use tongs_core::journal::Journal;
use tongs_core::outcome::{Counts, TimingCounts, Usage, UsageCounts};
use tongs_core::projection::Projection;
use tongs_core::run::{
    FixedTimer, Harness, HarnessConfig, Limits, Session, Stop, Timer, UserInput,
};
use tongs_core::store::{Durability, MemStore, Store, StoreError, StoreLock};
use tongs_core::units::{Millis, Tokens, UnixMillis};

/// The engine every test runs on.
pub(crate) fn engine_id() -> EngineId {
    EngineId {
        backend: "scripted".into(),
        served_model: ModelName::new("m"),
        fingerprint: "test".into(),
    }
}

/// How a step's answer ends.
pub(crate) enum End {
    /// It finishes with this reason, these counts and this named cause for a shortfall.
    Finish {
        finish: &'static str,
        counts: Counts,
        cache_refused: Option<&'static str>,
    },
    /// The attempt is refused before any stream: no delta is sent.
    Refuse(EngineError),
    /// The body ends with neither a finish nor `[DONE]`.
    Cut,
    /// An `error` event after the stream began.
    Error(ServerError),
    /// The stream never ends: it waits for the token, then returns what arrived as `Cancelled`.
    Hang,
}

/// One model turn of the script.
pub(crate) struct Step {
    reasoning: Vec<&'static str>,
    text: Vec<&'static str>,
    calls: Vec<(&'static str, &'static str)>,
    end: End,
}

impl Step {
    /// An answer streamed as `pieces`, finished `stop`, with no counts.
    pub(crate) fn reply(pieces: &[&'static str]) -> Self {
        Self {
            reasoning: Vec::new(),
            text: pieces.to_vec(),
            calls: Vec::new(),
            end: End::Finish {
                finish: "stop",
                counts: Counts::default(),
                cache_refused: None,
            },
        }
    }

    /// The step with `usage` counts.
    pub(crate) fn usage(mut self, prompt: u64, cached: u64) -> Self {
        self.set_counts(Counts {
            usage: Some(UsageCounts {
                prompt: Tokens::new(prompt),
                cached: Some(Tokens::new(cached)),
            }),
            timings: None,
        });
        self
    }

    /// The step with `timings` counts only (`usage` without `cached_tokens`).
    pub(crate) fn timings(mut self, prompt_n: u64, cache_n: u64) -> Self {
        self.set_counts(Counts {
            usage: Some(UsageCounts {
                prompt: Tokens::new(prompt_n),
                cached: None,
            }),
            timings: Some(TimingCounts {
                prompt_n: Tokens::new(prompt_n),
                cache_n: Tokens::new(cache_n),
            }),
        });
        self
    }

    fn set_counts(&mut self, new: Counts) {
        if let End::Finish { counts, .. } = &mut self.end {
            *counts = new;
        }
    }

    /// The step finished with `reason`.
    pub(crate) fn finish(mut self, reason: &'static str) -> Self {
        if let End::Finish { finish, .. } = &mut self.end {
            *finish = reason;
        }
        self
    }

    /// The step's shortfall named by the engine.
    pub(crate) fn cache_refused(mut self, why: &'static str) -> Self {
        if let End::Finish { cache_refused, .. } = &mut self.end {
            *cache_refused = Some(why);
        }
        self
    }

    /// The step with reasoning streamed first.
    pub(crate) fn reasoning(mut self, pieces: &[&'static str]) -> Self {
        self.reasoning = pieces.to_vec();
        self
    }

    /// The step with calls `(id, tool)`, finished `tool_calls`.
    pub(crate) fn calls(mut self, calls: &[(&'static str, &'static str)]) -> Self {
        self.calls = calls.to_vec();
        self.finish("tool_calls")
    }

    /// The step's stream ends as `end` after its deltas.
    pub(crate) fn ending(mut self, end: End) -> Self {
        self.end = end;
        self
    }

    /// An attempt refused before any stream.
    pub(crate) fn refuse(error: EngineError) -> Self {
        Self::reply(&[]).ending(End::Refuse(error))
    }

    /// A stream of `pieces` that never ends until the token fires.
    pub(crate) fn hang(pieces: &[&'static str]) -> Self {
        Self::reply(pieces).ending(End::Hang)
    }
}

/// An `Http` refusal with `status`, an error `type` and a `Retry-After`.
pub(crate) fn http(status: u16, kind: &str, retry_after: Option<u64>) -> EngineError {
    EngineError::Http {
        status,
        error: server_error(kind, "refused"),
        retry_after: retry_after.map(Millis::new),
    }
}

/// A connection that could not be made.
pub(crate) fn connect() -> EngineError {
    EngineError::Connect {
        url: "http://engine.invalid/v1".into(),
        detail: "connection refused".into(),
    }
}

pub(crate) fn server_error(kind: &str, message: &str) -> ServerError {
    ServerError {
        kind: Some(kind.into()),
        code: None,
        message: message.into(),
    }
}

/// What the engine saw of one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) digest: PrefixDigest,
    pub(crate) messages: usize,
    pub(crate) last: String,
    /// The body as sent: the messages and the request's fields.
    pub(crate) body: Vec<u8>,
}

/// A scripted engine: each `complete` takes the next step. It yields after every delta, so a future dropped
/// mid-stream is dropped at a real await.
pub(crate) struct Scripted {
    id: EngineId,
    steps: Mutex<VecDeque<Step>>,
    seen: Mutex<Vec<Seen>>,
    /// `complete` futures alive now.
    pub(crate) live: Arc<AtomicUsize>,
    /// `complete` futures dropped before they returned: a connection the run closed.
    pub(crate) dropped: Arc<AtomicUsize>,
}

impl Scripted {
    pub(crate) fn new(steps: Vec<Step>) -> Arc<Self> {
        Self::serving(engine_id(), steps)
    }

    /// A scripted engine that serves `id`.
    pub(crate) fn serving(id: EngineId, steps: Vec<Step>) -> Arc<Self> {
        Arc::new(Self {
            id,
            steps: Mutex::new(steps.into()),
            seen: Mutex::new(Vec::new()),
            live: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicUsize::new(0)),
        })
    }

    /// Adds steps after the ones left.
    pub(crate) fn push(&self, steps: Vec<Step>) {
        self.steps.lock().unwrap().extend(steps);
    }

    /// The requests seen, in order.
    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// The steps not taken.
    pub(crate) fn left(&self) -> usize {
        self.steps.lock().unwrap().len()
    }
}

/// Counts a `complete` future alive, and as dropped when it ends before it returns.
struct Alive {
    live: Arc<AtomicUsize>,
    dropped: Arc<AtomicUsize>,
    returned: bool,
}

impl Drop for Alive {
    fn drop(&mut self) {
        self.live.fetch_sub(1, Ordering::SeqCst);
        if !self.returned {
            self.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }
}

impl Engine for Scripted {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn complete<'a>(
        &'a self,
        request: &'a tongs_core::wire::ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async move {
            self.live.fetch_add(1, Ordering::SeqCst);
            let mut alive = Alive {
                live: Arc::clone(&self.live),
                dropped: Arc::clone(&self.dropped),
                returned: false,
            };
            let last = request
                .messages()
                .last()
                .map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned())
                .unwrap_or_default();
            // The adapter's own work: the body on the wire.
            let body = request.body();
            self.seen.lock().unwrap().push(Seen {
                digest: request.digest(),
                messages: request.messages().len(),
                last,
                body,
            });
            let step = self
                .steps
                .lock()
                .unwrap()
                .pop_front()
                .expect("the script has a step for every request");
            let result = stream(step, sink, cancel).await;
            alive.returned = true;
            result
        })
    }
}

/// Streams a step into `sink` and ends it.
async fn stream(
    step: Step,
    sink: &mut (dyn Sink + Send),
    cancel: &CancellationToken,
) -> Result<Completion, EngineError> {
    let mut answer = Answer::default();
    if let End::Refuse(error) = step.end {
        return Err(error);
    }
    for piece in &step.reasoning {
        sink.delta(Delta::Reasoning(piece));
        answer.reasoning.push_str(piece);
        YieldOnce::default().await;
    }
    for piece in &step.text {
        sink.delta(Delta::Text(piece));
        answer.text.push_str(piece);
        YieldOnce::default().await;
    }
    for (index, (id, name)) in step.calls.iter().enumerate() {
        let index = u32::try_from(index).unwrap();
        let arguments = format!(r#"{{"path":"{id}.txt"}}"#);
        sink.delta(Delta::CallStart { index, id, name });
        sink.delta(Delta::CallArgs {
            index,
            piece: &arguments,
        });
        answer.calls.push(Call {
            id: CallId::new(*id),
            name: ToolName::new(*name),
            arguments,
        });
        YieldOnce::default().await;
    }
    match step.end {
        End::Finish {
            finish,
            counts,
            cache_refused,
        } => {
            answer.finish = Some(finish.into());
            Ok(Completion {
                answer,
                usage: Usage {
                    reused: counts.reused().expect("the script's counts read"),
                    completion: None,
                },
                cache_refused: cache_refused.map(Into::into),
            })
        }
        End::Refuse(error) => Err(error),
        End::Cut => Err(EngineError::StreamCut {
            partial: Box::new(answer),
        }),
        End::Error(error) => Err(EngineError::StreamError {
            error,
            partial: Box::new(answer),
        }),
        End::Hang => {
            cancel.cancelled().await;
            Err(EngineError::Cancelled {
                partial: Box::new(answer),
            })
        }
    }
}

/// A future that is pending once, waking itself: one await point.
#[derive(Default)]
pub(crate) struct YieldOnce {
    yielded: bool,
}

impl Future for YieldOnce {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.yielded {
            Poll::Ready(())
        } else {
            self.yielded = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

/// A store over `MemStore` that yields before every operation and writes each append in two halves with a yield
/// between, so a future dropped inside an append leaves a torn line.
pub(crate) struct Tearing {
    inner: MemStore,
}

impl Tearing {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemStore::new(),
        })
    }
}

impl Store for Tearing {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            YieldOnce::default().await;
            self.inner.create(id, lines).await
        })
    }

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async move {
            YieldOnce::default().await;
            self.inner.read(id).await
        })
    }

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            let (first, second) = lines.split_at(lines.len() / 2);
            self.inner.append(id, first, Durability::Written).await?;
            YieldOnce::default().await;
            self.inner.append(id, second, durability).await
        })
    }

    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: tongs_core::units::Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async move {
            YieldOnce::default().await;
            self.inner.truncate(id, len).await
        })
    }

    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        Box::pin(async move {
            YieldOnce::default().await;
            self.inner.lock(id).await
        })
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        self.inner.list()
    }
}

/// A store over `MemStore` that records each append's size and durability, and fires a token as its `n`-th append
/// lands (when armed): the token then fires while the run is Deciding.
pub(crate) struct Recording {
    inner: MemStore,
    appends: Mutex<Vec<(usize, Durability)>>,
    fire: Mutex<Option<(usize, CancellationToken)>>,
}

impl Recording {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemStore::new(),
            appends: Mutex::new(Vec::new()),
            fire: Mutex::new(None),
        })
    }

    /// Fires `token` as the `n`-th append from now lands.
    pub(crate) fn fire_on(&self, n: usize, token: CancellationToken) {
        *self.fire.lock().unwrap() = Some((n, token));
    }

    /// Every append so far: its bytes and its durability.
    pub(crate) fn appends(&self) -> Vec<(usize, Durability)> {
        self.appends.lock().unwrap().clone()
    }
}

impl Store for Recording {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.create(id, lines)
    }

    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        self.inner.read(id)
    }

    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.appends.lock().unwrap().push((lines.len(), durability));
        let mut fire = self.fire.lock().unwrap();
        if let Some((n, token)) = fire.as_mut() {
            *n -= 1;
            if *n == 0 {
                token.cancel();
                *fire = None;
            }
        }
        self.inner.append(id, lines, durability)
    }

    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: tongs_core::units::Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.truncate(id, len)
    }

    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        self.inner.lock(id)
    }

    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        self.inner.list()
    }
}

/// A timer whose waits never end: a retry's wait lasts until the token fires.
pub(crate) struct NeverTimer;

impl Timer for NeverTimer {
    fn sleep(&self, _duration: Millis) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
}

/// A harness over one scripted engine and its seats.
pub(crate) struct Rig {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) clock: Arc<FixedClock>,
    pub(crate) timer: Arc<FixedTimer>,
    pub(crate) engine: Arc<Scripted>,
    pub(crate) harness: Harness,
}

pub(crate) struct RigBuilder {
    store: Arc<dyn Store>,
    facts: Option<EngineFacts>,
    limits: Limits,
    timer: Option<Arc<dyn Timer>>,
}

impl RigBuilder {
    pub(crate) fn store(mut self, store: Arc<dyn Store>) -> Self {
        self.store = store;
        self
    }

    /// The engine's facts.
    pub(crate) fn facts(mut self, facts: EngineFacts) -> Self {
        self.facts = Some(facts);
        self
    }

    /// A configured `--reuse` fact and tenancy for the engine.
    pub(crate) fn reuse(mut self, reuse: &str, tenancy: Tenancy) -> Self {
        self.facts = Some(EngineFacts::from_flags(Some(reuse), Some(tenancy)).unwrap());
        self
    }

    pub(crate) fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }

    pub(crate) fn timer(mut self, timer: Arc<dyn Timer>) -> Self {
        self.timer = Some(timer);
        self
    }

    pub(crate) fn build(self, steps: Vec<Step>) -> Rig {
        let clock = Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000)));
        let timer = Arc::new(FixedTimer::new(Arc::clone(&clock)));
        let engine = Scripted::new(steps);
        let mut config = HarnessConfig::new(Arc::clone(&self.store), Arc::new(SeqIds::new()))
            .clock(Arc::clone(&clock) as Arc<dyn Clock>)
            .timer(
                self.timer
                    .unwrap_or_else(|| Arc::clone(&timer) as Arc<dyn Timer>),
            )
            .engine(Arc::clone(&engine) as Arc<dyn Engine>)
            .limits(self.limits);
        if let Some(facts) = self.facts {
            config = config.facts(engine_id(), facts);
        }
        Rig {
            store: self.store,
            clock,
            timer,
            engine,
            harness: Harness::new(config).unwrap(),
        }
    }
}

pub(crate) fn rig() -> RigBuilder {
    RigBuilder {
        store: Arc::new(MemStore::new()),
        facts: None,
        limits: Limits::default(),
        timer: None,
    }
}

impl Rig {
    /// The session's journal as a viewer reads it.
    pub(crate) async fn entries(&self, session: SessionId) -> Vec<Arc<Entry>> {
        Journal::view(self.store.as_ref(), session)
            .await
            .unwrap()
            .entries()
            .to_vec()
    }

    /// The session's active path projects, and no call on it waits for a result.
    pub(crate) async fn path_is_whole(&self, session: SessionId) {
        let tree = Journal::view(self.store.as_ref(), session).await.unwrap();
        let projection = Projection::new(tree.path()).unwrap();
        let waiting = projection
            .waiting()
            .map(|(_, calls)| calls)
            .unwrap_or_default();
        assert!(waiting.is_empty(), "calls without results: {waiting:?}");
    }
}

/// How long a test waits for an event before it fails rather than hangs.
pub(crate) const GUARD: std::time::Duration = std::time::Duration::from_secs(10);

/// `future`'s output, or a named failure after [`GUARD`]: a cancellation regression fails instead of hanging.
pub(crate) async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(GUARD, future)
        .await
        .expect("the run reached the awaited event within the guard")
}

/// The kinds of `entries`, as written.
pub(crate) fn kinds(entries: &[Arc<Entry>]) -> Vec<&'static str> {
    entries.iter().map(|entry| entry.kind().as_str()).collect()
}

/// The verdict names of the `assistant` entries.
pub(crate) fn verdicts(entries: &[Arc<Entry>]) -> Vec<&'static str> {
    entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Assistant(assistant) = &entry.body {
                Some(assistant.verdict.name())
            } else {
                None
            }
        })
        .collect()
}

/// Every event the stream holds now, without waiting.
pub(crate) fn drain(stream: &mut EventStream) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(event) = stream.try_next() {
        events.push(event);
    }
    events
}

/// The `TurnEnded` verdict names among `events`.
pub(crate) fn event_verdicts(events: &[Event]) -> Vec<&'static str> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::TurnEnded { verdict, .. } = event {
                Some(verdict.name())
            } else {
                None
            }
        })
        .collect()
}

/// Runs a prompt and cancels it by its token after `deltas` text deltas.
pub(crate) async fn cancel_after(session: &Session, text: &str, deltas: usize) {
    let mut events = session.events();
    // The first reader of a session gets its backlog: what came before this run is not counted.
    drain(&mut events);
    let cancel = CancellationToken::new();
    let run = tokio::spawn({
        let (session, cancel, text) = (session.clone(), cancel.clone(), text.to_owned());
        async move { session.prompt(UserInput::typed(text), cancel).await }
    });
    let counted = async {
        let mut seen = 0;
        while seen < deltas {
            if let Some(Event::TextDelta { .. }) = events.next().await {
                seen += 1;
            }
        }
    };
    within(counted).await;
    cancel.cancel();
    let end = run.await.unwrap().unwrap();
    assert_eq!((end.stop, end.turns), (Stop::Cancelled, 1));
}
