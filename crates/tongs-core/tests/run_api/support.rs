#![cfg(test)]

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};

use tongs_core::BoxFuture;
use tongs_core::clock::{Clock, FixedClock};
use tongs_core::digest::PrefixDigest;
use tongs_core::engine::{
    Answer, Call, CallId, CancellationToken, Completion, Delta, Engine, EngineError, EngineId,
    ModelName, ReleaseError, Released, RetryAfter, ServerError, Sink, ToolName,
};
use tongs_core::entry::{Entry, EntryBody};
use tongs_core::events::{Event, EventStream};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::hooks::Hooks;
use tongs_core::ids::{CacheKey, Ids, SeqIds, SessionId};
use tongs_core::journal::Journal;
use tongs_core::outcome::{Counts, TimingCounts, Usage, UsageCounts};
use tongs_core::projection::Projection;
use tongs_core::run::{
    FixedJitter, FixedTimer, Harness, HarnessConfig, Jitter, Limits, Session, SessionSpec, Stop,
    Timer, Toolset, UserInput,
};
use tongs_core::sight::Declared;
use tongs_core::speed::Told;
use tongs_core::store::{Durability, FactStore, MemStore, Store, StoreError, StoreLock, StoreOp};
use tongs_core::tools::{
    ApprovalError, ApprovalRequest, Approver, Decision, LocalExecutor, SchemaSubset, ShellConfig,
    ShellEnv, Toolbox,
};
use tongs_core::units::{Millis, Tokens, UnixMillis};
use tongs_core::workfolder::WorkFolder;

pub(crate) fn engine_id() -> EngineId {
    EngineId {
        backend: "scripted".into(),
        served_model: ModelName::new("m"),
        fingerprint: "test".into(),
    }
}

pub(crate) enum End {
    Finish {
        finish: &'static str,
        counts: Counts,
        cache_refused: Option<&'static str>,
    },
    Refuse(EngineError),
    Cut,
    Error(ServerError),
    Hang,
}

pub(crate) struct Step {
    reasoning: Vec<&'static str>,
    text: Vec<&'static str>,
    calls: Vec<(&'static str, &'static str, String)>,
    end: End,
    pacing: Pacing,
}

#[derive(Clone, Copy, Default)]
struct Pacing {
    wait: u64,
    gap: u64,
    tail: u64,
    completion: Option<u64>,
    told: Told,
}

impl Step {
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
            pacing: Pacing::default(),
        }
    }

    pub(crate) fn paced(mut self, wait: u64, gap: u64, tail: u64) -> Self {
        self.pacing.wait = wait;
        self.pacing.gap = gap;
        self.pacing.tail = tail;
        self
    }

    pub(crate) fn completion(mut self, tokens: u64) -> Self {
        self.pacing.completion = Some(tokens);
        self
    }

    pub(crate) fn told(mut self, told: Told) -> Self {
        self.pacing.told = told;
        self
    }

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

    pub(crate) fn finish(mut self, reason: &'static str) -> Self {
        if let End::Finish { finish, .. } = &mut self.end {
            *finish = reason;
        }
        self
    }

    pub(crate) fn cache_refused(mut self, why: &'static str) -> Self {
        if let End::Finish { cache_refused, .. } = &mut self.end {
            *cache_refused = Some(why);
        }
        self
    }

    pub(crate) fn reasoning(mut self, pieces: &[&'static str]) -> Self {
        self.reasoning = pieces.to_vec();
        self
    }

    pub(crate) fn calls(mut self, calls: &[(&'static str, &'static str)]) -> Self {
        self.calls = calls
            .iter()
            .map(|&(id, name)| (id, name, format!(r#"{{"path":"{id}.txt"}}"#)))
            .collect();
        self.finish("tool_calls")
    }

    pub(crate) fn call(
        mut self,
        id: &'static str,
        tool: &'static str,
        arguments: &serde_json::Value,
    ) -> Self {
        self.calls.push((id, tool, arguments.to_string()));
        self.finish("tool_calls")
    }

    pub(crate) fn call_raw(mut self, id: &'static str, tool: &'static str, raw: &str) -> Self {
        self.calls.push((id, tool, raw.to_owned()));
        self.finish("tool_calls")
    }

    pub(crate) fn ending(mut self, end: End) -> Self {
        self.end = end;
        self
    }

    pub(crate) fn refuse(error: EngineError) -> Self {
        Self::reply(&[]).ending(End::Refuse(error))
    }

    pub(crate) fn hang(pieces: &[&'static str]) -> Self {
        Self::reply(pieces).ending(End::Hang)
    }
}

pub(crate) fn http(status: u16, kind: &str, retry_after: Option<u64>) -> EngineError {
    http_hint(
        status,
        kind,
        retry_after.map(|ms| RetryAfter::Delay(Millis::new(ms))),
    )
}

pub(crate) fn http_hint(status: u16, kind: &str, retry_after: Option<RetryAfter>) -> EngineError {
    EngineError::Http {
        status,
        error: server_error(kind, "refused"),
        retry_after,
    }
}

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Seen {
    pub(crate) digest: PrefixDigest,
    pub(crate) messages: usize,
    pub(crate) last: String,
    pub(crate) body: Vec<u8>,
}

pub(crate) struct Scripted {
    id: EngineId,
    steps: Mutex<VecDeque<Step>>,
    seen: Mutex<Vec<Seen>>,
    pub(crate) live: Arc<AtomicUsize>,
    pub(crate) dropped: Arc<AtomicUsize>,
    declared: Mutex<Option<Declared>>,
    clock: Mutex<Option<Arc<FixedClock>>>,
    releases: AtomicBool,
    released: Mutex<Vec<CacheKey>>,
}

impl Scripted {
    pub(crate) fn new(steps: Vec<Step>) -> Arc<Self> {
        Self::serving(engine_id(), steps)
    }

    pub(crate) fn serving(id: EngineId, steps: Vec<Step>) -> Arc<Self> {
        Arc::new(Self {
            id,
            steps: Mutex::new(steps.into()),
            seen: Mutex::new(Vec::new()),
            live: Arc::new(AtomicUsize::new(0)),
            dropped: Arc::new(AtomicUsize::new(0)),
            declared: Mutex::new(None),
            clock: Mutex::new(None),
            releases: AtomicBool::new(false),
            released: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn release_on(&self) {
        self.releases.store(true, Ordering::SeqCst);
    }

    pub(crate) fn released(&self) -> Vec<CacheKey> {
        self.released.lock().unwrap().clone()
    }

    pub(crate) fn clocked(&self, clock: Arc<FixedClock>) {
        *self.clock.lock().unwrap() = Some(clock);
    }

    pub(crate) fn declare(&self, declared: Declared) {
        *self.declared.lock().unwrap() = Some(declared);
    }

    pub(crate) fn push(&self, steps: Vec<Step>) {
        self.steps.lock().unwrap().extend(steps);
    }

    pub(crate) fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub(crate) fn left(&self) -> usize {
        self.steps.lock().unwrap().len()
    }
}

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

    fn declared_vision(&self) -> Option<Declared> {
        *self.declared.lock().unwrap()
    }

    fn releases_cache(&self) -> bool {
        self.releases.load(Ordering::SeqCst)
    }

    fn release_cache(
        &self,
        key: CacheKey,
        _within: std::time::Duration,
    ) -> BoxFuture<'_, Result<Released, ReleaseError>> {
        self.released.lock().unwrap().push(key);
        Box::pin(async { Ok(Released::default()) })
    }

    fn complete<'a>(
        &'a self,
        request: &'a tongs_core::wire::ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async move {
            if cancel.is_cancelled() {
                return Err(EngineError::Cancelled {
                    partial: Box::default(),
                });
            }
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
            let clock = self.clock.lock().unwrap().clone();
            let result = stream(step, sink, cancel, clock.as_deref()).await;
            alive.returned = true;
            result
        })
    }
}

async fn stream(
    step: Step,
    sink: &mut (dyn Sink + Send),
    cancel: &CancellationToken,
    clock: Option<&FixedClock>,
) -> Result<Completion, EngineError> {
    let mut answer = Answer::default();
    if let End::Refuse(error) = step.end {
        return Err(error);
    }
    let mut waits = std::iter::once(step.pacing.wait).chain(std::iter::repeat(step.pacing.gap));
    let mut tick = || {
        if let (Some(clock), Some(ms)) = (clock, waits.next()) {
            clock.advance(Millis::new(ms));
        }
    };
    for piece in &step.reasoning {
        tick();
        sink.delta(Delta::Reasoning(piece));
        answer.reasoning.push_str(piece);
        YieldOnce::default().await;
    }
    for piece in &step.text {
        tick();
        sink.delta(Delta::Text(piece));
        answer.text.push_str(piece);
        YieldOnce::default().await;
    }
    for (index, (id, name, arguments)) in step.calls.iter().enumerate() {
        let index = u32::try_from(index).unwrap();
        tick();
        sink.delta(Delta::CallStart { index, id, name });
        sink.delta(Delta::CallArgs {
            index,
            piece: arguments,
        });
        answer.calls.push(Call {
            id: CallId::new(*id),
            name: ToolName::new(*name),
            arguments: arguments.clone(),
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
            if let Some(clock) = clock {
                clock.advance(Millis::new(step.pacing.tail));
            }
            Ok(Completion {
                answer,
                usage: Usage {
                    reused: counts.reused().expect("the script's counts read"),
                    completion: step.pacing.completion.map(Tokens::new),
                },
                cache_refused: cache_refused.map(Into::into),
                told: step.pacing.told,
                model: None,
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

    pub(crate) fn fire_on(&self, n: usize, token: CancellationToken) {
        *self.fire.lock().unwrap() = Some((n, token));
    }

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

pub(crate) struct Failing {
    inner: MemStore,
    appends: Mutex<Vec<(usize, Durability)>>,
    fail: Mutex<Option<usize>>,
}

impl Failing {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemStore::new(),
            appends: Mutex::new(Vec::new()),
            fail: Mutex::new(None),
        })
    }

    pub(crate) fn fail_on(&self, n: usize) {
        *self.fail.lock().unwrap() = Some(n);
    }

    pub(crate) fn appends(&self) -> Vec<(usize, Durability)> {
        self.appends.lock().unwrap().clone()
    }
}

impl Store for Failing {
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
        let mut fail = self.fail.lock().unwrap();
        if let Some(n) = fail.as_mut() {
            *n -= 1;
            if *n == 0 {
                *fail = None;
                return Box::pin(std::future::ready(Err(StoreError::Io {
                    op: StoreOp::Append,
                    path: std::path::PathBuf::from("journal"),
                    source: std::io::Error::other("no space left on device"),
                })));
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

pub(crate) struct NeverTimer;

pub(crate) struct FiringTimer {
    token: CancellationToken,
}

impl FiringTimer {
    pub(crate) fn new(token: CancellationToken) -> Arc<Self> {
        Arc::new(Self { token })
    }
}

impl Timer for FiringTimer {
    fn sleep(&self, _duration: Millis) -> BoxFuture<'_, ()> {
        Box::pin(async move { self.token.cancel() })
    }
}

impl Timer for NeverTimer {
    fn sleep(&self, _duration: Millis) -> BoxFuture<'_, ()> {
        Box::pin(std::future::pending())
    }
}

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
    fact_store: Option<Arc<dyn FactStore>>,
    limits: Limits,
    timer: Option<Arc<dyn Timer>>,
    jitter: Option<Arc<dyn Jitter>>,
    tools: Option<Toolset>,
    hooks: Option<Arc<dyn Hooks>>,
    ids: Option<Arc<dyn Ids>>,
    vision: Option<bool>,
}

impl RigBuilder {
    pub(crate) fn vision(mut self, vision: bool) -> Self {
        self.vision = Some(vision);
        self
    }

    pub(crate) fn store(mut self, store: Arc<dyn Store>) -> Self {
        self.store = store;
        self
    }

    pub(crate) fn facts(mut self, facts: EngineFacts) -> Self {
        self.facts = Some(facts);
        self
    }

    pub(crate) fn fact_store(mut self, store: Arc<dyn FactStore>) -> Self {
        self.fact_store = Some(store);
        self
    }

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

    pub(crate) fn jitter(mut self, jitter: Arc<dyn Jitter>) -> Self {
        self.jitter = Some(jitter);
        self
    }

    pub(crate) fn tools(mut self, approver: Arc<dyn Approver>) -> Self {
        self.tools = Some(toolset(approver));
        self
    }

    pub(crate) fn toolset(mut self, toolset: Toolset) -> Self {
        self.tools = Some(toolset);
        self
    }

    pub(crate) fn hooks(mut self, hooks: Arc<dyn Hooks>) -> Self {
        self.hooks = Some(hooks);
        self
    }

    pub(crate) fn ids(mut self, ids: Arc<dyn Ids>) -> Self {
        self.ids = Some(ids);
        self
    }

    pub(crate) fn build(self, steps: Vec<Step>) -> Rig {
        let clock = Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000)));
        let timer = Arc::new(FixedTimer::new(Arc::clone(&clock)));
        let engine = Scripted::new(steps);
        engine.clocked(Arc::clone(&clock));
        let ids = self.ids.unwrap_or_else(|| Arc::new(SeqIds::new()));
        let mut config = HarnessConfig::new(Arc::clone(&self.store), ids)
            .clock(Arc::clone(&clock) as Arc<dyn Clock>)
            .timer(
                self.timer
                    .unwrap_or_else(|| Arc::clone(&timer) as Arc<dyn Timer>),
            )
            .jitter(
                self.jitter
                    .unwrap_or_else(|| Arc::new(FixedJitter::middle()) as Arc<dyn Jitter>),
            )
            .engine(Arc::clone(&engine) as Arc<dyn Engine>)
            .limits(self.limits);
        if let Some(facts) = self.facts {
            config = config.facts(engine_id(), facts);
        }
        if let Some(tools) = self.tools {
            config = config.tools(tools);
        }
        if let Some(hooks) = self.hooks {
            config = config.hooks(hooks);
        }
        if let Some(store) = self.fact_store {
            config = config.fact_store(store);
        }
        if let Some(vision) = self.vision {
            config = config.vision(engine_id(), vision);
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
        fact_store: None,
        limits: Limits::default(),
        timer: None,
        jitter: None,
        tools: None,
        hooks: None,
        ids: None,
        vision: None,
    }
}

pub(crate) const TEST_GRACE: Millis = Millis::new(300);

pub(crate) fn toolset(approver: Arc<dyn Approver>) -> Toolset {
    let registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    Toolset::new(registry, approver, Arc::new(LocalExecutor::new(TEST_GRACE))).shell(ShellConfig {
        env: ShellEnv::new([("PATH", "/usr/bin:/bin")]),
        ..ShellConfig::default()
    })
}

pub(crate) const ALL_TOOLS: [&str; 6] = ["read", "list", "grep", "write", "edit", "shell"];

pub(crate) fn tool_spec(dir: &TempDir) -> SessionSpec {
    SessionSpec::new()
        .tools(ALL_TOOLS)
        .work(WorkFolder::new([dir.path()]).expect("grant the test directory"))
}

pub(crate) struct TempDir {
    path: std::path::PathBuf,
}

impl TempDir {
    pub(crate) fn new(test: &str) -> Self {
        let raw = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("run-{test}-{}", std::process::id()));
        std::fs::remove_dir_all(&raw).ok();
        std::fs::create_dir_all(&raw).expect("create the test directory");
        Self {
            path: std::fs::canonicalize(&raw).expect("resolve the test directory"),
        }
    }

    pub(crate) fn path(&self) -> &std::path::Path {
        &self.path
    }

    pub(crate) fn join(&self, rel: &str) -> std::path::PathBuf {
        self.path.join(rel)
    }

    pub(crate) fn file(&self, rel: &str, content: &str) {
        std::fs::write(self.join(rel), content).expect("write a file");
    }

    pub(crate) fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.join(rel)).ok()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.path).ok();
    }
}

#[derive(Default)]
pub(crate) struct Holding {
    pub(crate) asked: AtomicUsize,
    pub(crate) withdrawn: Arc<AtomicUsize>,
}

struct Withdrawn(Arc<AtomicUsize>);

impl Drop for Withdrawn {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl Approver for Holding {
    fn label(&self) -> &'static str {
        "holding"
    }

    fn decide<'a>(
        &'a self,
        _request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        let guard = Withdrawn(Arc::clone(&self.withdrawn));
        Box::pin(async move {
            let _guard = guard;
            std::future::pending().await
        })
    }
}

impl Rig {
    pub(crate) async fn entries(&self, session: SessionId) -> Vec<Arc<Entry>> {
        Journal::view(self.store.as_ref(), session)
            .await
            .unwrap()
            .entries_all()
            .unwrap()
    }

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

pub(crate) const GUARD: std::time::Duration = std::time::Duration::from_secs(10);

pub(crate) async fn within<T>(future: impl Future<Output = T>) -> T {
    tokio::time::timeout(GUARD, future)
        .await
        .expect("the run reached the awaited event within the guard")
}

pub(crate) fn kinds(entries: &[Arc<Entry>]) -> Vec<&'static str> {
    entries.iter().map(|entry| entry.kind().as_str()).collect()
}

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

pub(crate) fn drain(stream: &mut EventStream) -> Vec<Event> {
    let mut events = Vec::new();
    while let Some(event) = stream.try_next() {
        events.push(event);
    }
    events
}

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

pub(crate) async fn cancel_after(session: &Session, text: &str, deltas: usize) {
    let mut events = session.events();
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

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test looks for one kind and passes over the rest"
)]
pub(crate) fn result_of(entries: &[Arc<Entry>], call: &str) -> tongs_core::entry::ToolResult {
    entries
        .iter()
        .find_map(|entry| match &entry.body {
            EntryBody::Tool(tool) if tool.call.as_str() == call => Some(tool.result.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no tool entry answers {call}"))
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "a test reads the call events and passes over the rest"
)]
pub(crate) fn call_events(events: &[Event]) -> Vec<String> {
    use tongs_core::events::{CallOutcome, Wait};
    events
        .iter()
        .filter_map(|event| match event {
            Event::Slip { call, error, .. } => Some(format!("slip {call} {error}")),
            Event::CallPlanned { call, .. } => Some(format!("planned {call}")),
            Event::ApprovalRequested { call, .. } => Some(format!("asked {call}")),
            Event::ApprovalDecided { call, .. } => Some(format!("decided {call}")),
            Event::CallStarted { call, .. } => Some(format!("started {call}")),
            Event::RepeatBlocked { call, .. } => Some(format!("repeat {call}")),
            Event::Waiting {
                wait: Wait::Approval { call },
                ..
            } => Some(format!("wait-approval {call}")),
            Event::Waiting {
                wait: Wait::Tool { call },
                ..
            } => Some(format!("wait-tool {call}")),
            Event::CallFinished { call, outcome, .. } => Some(format!(
                "finished {call} {}",
                match outcome {
                    CallOutcome::Output { .. } => "output".to_owned(),
                    CallOutcome::Failed { error, .. } => error.to_string(),
                    CallOutcome::Rejected { .. } => "rejected".to_owned(),
                    CallOutcome::Cancelled { .. } => "cancelled".to_owned(),
                    CallOutcome::NotRun => "not_run".to_owned(),
                }
            )),
            _ => None,
        })
        .collect()
}

pub(crate) async fn wait_for(events: &mut EventStream, wanted: impl Fn(&Event) -> bool) -> Event {
    within(async {
        loop {
            if let Some(event) = events.next().await
                && wanted(&event)
            {
                return event;
            }
        }
    })
    .await
}

pub(crate) struct Stalling {
    inner: MemStore,
    stall: Mutex<Option<usize>>,
    stalled: tokio::sync::Notify,
}

impl Stalling {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: MemStore::new(),
            stall: Mutex::new(None),
            stalled: tokio::sync::Notify::new(),
        })
    }

    pub(crate) fn stall_on(&self, n: usize) {
        *self.stall.lock().unwrap() = Some(n);
    }

    pub(crate) async fn held(&self) {
        within(self.stalled.notified()).await;
    }
}

impl Store for Stalling {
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
        let mut stall = self.stall.lock().unwrap();
        if let Some(n) = stall.as_mut() {
            *n -= 1;
            if *n == 0 {
                *stall = None;
                self.stalled.notify_one();
                return Box::pin(std::future::pending());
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
