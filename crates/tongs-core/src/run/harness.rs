use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, PoisonError, RwLock};

use super::error::{ConfigError, SessionError, SwitchError};
use super::jitter::{Jitter, RandomJitter};
use super::retry::Retries;
use super::session::{Engines, Seats, Session};
use super::timer::{Timer, TokioTimer};
use super::tools::SessionTools;
use crate::clock::{Clock, SystemClock};
use crate::engine::{Engine, EngineId};
use crate::entry::{ApproverKind, EnvName, Folder, HeaderEntry, PolicyEvent, Why};
use crate::facts::{EngineFacts, Fact, Facts, ThinkingBudget};
use crate::hooks::{Hooks, NoHooks};
use crate::ids::{Ids, SessionId};
use crate::journal::{Journal, JournalError};
use crate::sight::Sight;
use crate::store::{BlobStore, FactStore, Store};
use crate::tools::{
    AllPermit, ApprovalGate, ApprovalPolicy, Approver, Executor, FileLimits, FrozenBounds,
    FrozenMode, Jobs, ModeSeat, NoExecutor, Protected, Registry, Rules, ShellConfig, StopChecks,
    ToolCx, Toolbox,
};
use crate::tree::{Listed, SessionCard, TreeView};
use crate::units::{Millis, Tokens};
use crate::wire::{ExtraField, Reasoning, RenderSettings, Temperature, WireProfile};
use crate::workfolder::{OutsideReads, WorkFolder};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventCapacity(usize);

// PIN(2026-12-09): 4096 events — design value: a 100k-token answer streams about 25k deltas, so a reader keeps
// several seconds of a fast stream; a reader past that re-reads the journal.
const EVENTS: usize = 4_096;

impl EventCapacity {
    pub const MAX: usize = 1 << 20;

    pub const fn new(events: usize) -> Result<Self, ConfigError> {
        if events == 0 || events > Self::MAX {
            Err(ConfigError::EventCapacity {
                given: events,
                max: Self::MAX,
            })
        } else {
            Ok(Self(events))
        }
    }

    #[must_use]
    pub const fn get(self) -> usize {
        self.0
    }
}

impl Default for EventCapacity {
    fn default() -> Self {
        Self(EVENTS)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    pub turns: u32,
    pub slips: u32,
    pub repeats: u32,
    pub events: EventCapacity,
    pub retries: Retries,
    pub cuts: u32,
    pub idle: Option<Millis>,
}

// PIN(2026-12-13): 300 s, a design value, unmeasured, for what a host sets as [`Limits::idle`]: the longest a stream that began may
// say nothing before the run stops the attempt and sends the request again (design §6.3). It stands between a server
// that is stuck (947 s of silence was seen) and one that generates slowly without sending a piece for a while (a tool call
// a server holds until its arguments are whole, at a slow decode rate); no run has measured the longest silence of a
// healthy server, so the number is a guess and the person's `idle_timeout` moves it. The harness's own
// default is none: a host that wants the limit names it.
pub const STREAM_IDLE: Millis = Millis::new(300_000);

// PIN(2026-12-16): 500 turns (design §6.2); it was 100 before, and 24 before that. On the Harness Leaderboard's
// Terminal-Bench 2.1 rows for Qwen4-35B-A3B (21 harnesses, 5,481 scored attempts) 221 attempts (4.0 %) made more than
// 100 model calls and 127 of those passed, 11 made more than 200, 4 more than 300, 3 more than 500, the most 604
// [r: Harness Leaderboard, harness-hub/traj-analyser, 2026-12-16]; 2 of 66 trials of ours stopped at 100 with 42 % and
// 72 % of the task's time left [m: our run, 2026-12-16]. 500 still ends a runaway loop. At the limit a run asks the
// model once more with no tool call allowed ([`super::Stop::TurnLimit`]).
const TURNS: u32 = 500;
// PIN(2026-12-09): 2 slips, design value (design §6.2).
const SLIPS: u32 = 2;
// PIN(2026-12-09): 2 repeats, design value (design §6.2).
const REPEATS: u32 = 2;
// PIN(2026-12-13): 2 go-ons after a cut answer, design value (design §6.3): a second cut in a row is a model that writes
// more than the server's limit holds at once, and a third request the same way would most likely be cut again.
const CUTS: u32 = 2;

impl Default for Limits {
    fn default() -> Self {
        Self {
            turns: TURNS,
            slips: SLIPS,
            repeats: REPEATS,
            events: EventCapacity::default(),
            retries: Retries::default(),
            cuts: CUTS,
            idle: None,
        }
    }
}

pub struct HarnessConfig {
    store: Arc<dyn Store>,
    ids: Arc<dyn Ids>,
    clock: Arc<dyn Clock>,
    timer: Arc<dyn Timer>,
    jitter: Arc<dyn Jitter>,
    engines: Vec<Arc<dyn Engine>>,
    facts: Facts,
    fact_store: Option<Arc<dyn FactStore>>,
    blobs: Option<Arc<dyn BlobStore>>,
    vision: BTreeMap<EngineId, bool>,
    limits: Limits,
    tools: Option<Toolset>,
    hooks: Arc<dyn Hooks>,
}

pub struct Toolset {
    registry: Registry,
    approver: Arc<dyn Approver>,
    policy: ApprovalPolicy,
    executor: Arc<dyn Executor>,
    files: FileLimits,
    shell: ShellConfig,
    mode: Arc<ModeSeat>,
    rules: Arc<Rules>,
    protected: Arc<Protected>,
    stop: StopChecks,
    home: Option<String>,
    outside_reads: OutsideReads,
    shared_temp: Option<PathBuf>,
    frozen_mode: FrozenMode,
    frozen_bounds: FrozenBounds,
    jobs: Arc<Jobs>,
}

impl Toolset {
    #[must_use]
    pub fn new(
        registry: Registry,
        approver: Arc<dyn Approver>,
        executor: Arc<dyn Executor>,
    ) -> Self {
        Self {
            registry,
            approver,
            policy: ApprovalPolicy::default(),
            executor,
            files: FileLimits::default(),
            shell: ShellConfig::default(),
            mode: Arc::new(ModeSeat::new(AllPermit::Withheld)),
            rules: Arc::new(Rules::none()),
            protected: Arc::new(Protected::git_only()),
            stop: StopChecks::default(),
            home: None,
            outside_reads: OutsideReads::default(),
            shared_temp: None,
            frozen_mode: FrozenMode::default(),
            frozen_bounds: FrozenBounds::default(),
            jobs: Arc::new(Jobs::default()),
        }
    }

    #[must_use]
    pub fn without_executor(registry: Registry, approver: Arc<dyn Approver>) -> Self {
        Self::new(registry, approver, Arc::new(NoExecutor))
    }

    #[must_use]
    pub fn mode(mut self, mode: Arc<ModeSeat>) -> Self {
        self.mode = mode;
        self
    }

    #[must_use]
    pub fn rules(mut self, rules: Rules) -> Self {
        self.rules = Arc::new(rules);
        self
    }

    #[must_use]
    pub fn protected(mut self, protected: Protected) -> Self {
        self.protected = Arc::new(protected);
        self
    }

    #[must_use]
    pub fn policy(mut self, policy: ApprovalPolicy) -> Self {
        self.policy = policy;
        self
    }

    #[must_use]
    pub fn file_limits(mut self, files: FileLimits) -> Self {
        self.files = files;
        self
    }

    #[must_use]
    pub fn shell(mut self, shell: ShellConfig) -> Self {
        self.shell = shell;
        self
    }

    #[must_use]
    pub fn stop_checks(mut self, checks: StopChecks) -> Self {
        self.stop = checks;
        self
    }

    #[must_use]
    pub fn home(mut self, home: impl Into<String>) -> Self {
        self.home = Some(home.into());
        self
    }

    #[must_use]
    pub const fn outside_reads(mut self, outside_reads: OutsideReads) -> Self {
        self.outside_reads = outside_reads;
        self
    }

    #[must_use]
    pub fn shared_temp(mut self, dir: Option<PathBuf>) -> Self {
        self.shared_temp = dir;
        self
    }

    #[must_use]
    pub const fn frozen_mode(mut self, mode: FrozenMode) -> Self {
        self.frozen_mode = mode;
        self
    }

    #[must_use]
    pub const fn frozen_bounds(mut self, bounds: FrozenBounds) -> Self {
        self.frozen_bounds = bounds;
        self
    }

    pub(crate) fn protected_places(&self) -> &Arc<Protected> {
        &self.protected
    }

    pub(crate) const fn frozen_mode_setting(&self) -> FrozenMode {
        self.frozen_mode
    }

    pub(crate) const fn frozen_bounds_setting(&self) -> FrozenBounds {
        self.frozen_bounds
    }
    pub(crate) fn registry(&self) -> &Registry {
        &self.registry
    }

    pub(crate) fn cx(&self, work: WorkFolder) -> ToolCx {
        let work = match &self.home {
            Some(home) => work.with_home(home),
            None => work,
        }
        .with_outside_reads(self.outside_reads);
        let work = match &self.shared_temp {
            Some(dir) => work.with_shared_temp(dir),
            None => work,
        };
        ToolCx::new(work, Arc::clone(&self.executor))
            .with_file_limits(self.files.clone())
            .with_shell(self.shell.clone())
            .with_stop_checks(self.stop.clone())
            .with_jobs(Arc::clone(&self.jobs))
    }

    pub(crate) const fn jobs(&self) -> &Arc<Jobs> {
        &self.jobs
    }

    pub(crate) fn toolbox(
        &self,
        registry: Registry,
        work: WorkFolder,
        sight: Sight,
        window: Option<Tokens>,
    ) -> Toolbox {
        Toolbox::new(
            registry,
            self.cx(work).with_sight(sight).with_window(window),
            ApprovalGate::new(Arc::clone(&self.approver), self.policy)
                .with_mode(Arc::clone(&self.mode))
                .with_rules(Arc::clone(&self.rules))
                .with_protected(Arc::clone(&self.protected)),
        )
    }

    fn start(&self) -> Result<PolicyEvent, ConfigError> {
        let env = self
            .shell
            .env
            .names()
            .map(EnvName::new)
            .collect::<Result<Vec<_>, _>>()?;
        let approver = if self.approver.label() == ALLOW_ALL {
            ApproverKind::AllowAll
        } else {
            ApproverKind::Ask
        };
        Ok(PolicyEvent::Start { approver, env })
    }
}

const ALLOW_ALL: &str = "allow_all";

pub(crate) struct ToolSeat {
    pub(crate) set: Toolset,
    pub(crate) start: PolicyEvent,
}

impl std::fmt::Debug for HarnessConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HarnessConfig")
            .field(
                "engines",
                &self.engines.iter().map(|e| e.id()).collect::<Vec<_>>(),
            )
            .field("facts", &self.facts)
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl HarnessConfig {
    #[must_use]
    pub fn new(store: Arc<dyn Store>, ids: Arc<dyn Ids>) -> Self {
        Self {
            store,
            ids,
            clock: Arc::new(SystemClock),
            timer: Arc::new(TokioTimer),
            jitter: Arc::new(RandomJitter::new()),
            engines: Vec::new(),
            facts: Facts::new(),
            fact_store: None,
            blobs: None,
            vision: BTreeMap::new(),
            limits: Limits::default(),
            tools: None,
            hooks: Arc::new(NoHooks),
        }
    }

    #[must_use]
    pub fn hooks(mut self, hooks: Arc<dyn Hooks>) -> Self {
        self.hooks = hooks;
        self
    }

    #[must_use]
    pub fn tools(mut self, tools: Toolset) -> Self {
        self.tools = Some(tools);
        self
    }

    #[must_use]
    pub fn engine(mut self, engine: Arc<dyn Engine>) -> Self {
        self.engines.push(engine);
        self
    }

    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    #[must_use]
    pub fn timer(mut self, timer: Arc<dyn Timer>) -> Self {
        self.timer = timer;
        self
    }

    #[must_use]
    pub fn jitter(mut self, jitter: Arc<dyn Jitter>) -> Self {
        self.jitter = jitter;
        self
    }

    #[must_use]
    pub fn facts(mut self, engine: EngineId, facts: EngineFacts) -> Self {
        self.facts.set(engine, facts);
        self
    }

    #[must_use]
    pub fn fact_store(mut self, store: Arc<dyn FactStore>) -> Self {
        self.fact_store = Some(store);
        self
    }

    #[must_use]
    pub fn blob_store(mut self, store: Arc<dyn BlobStore>) -> Self {
        self.blobs = Some(store);
        self
    }

    #[must_use]
    pub fn vision(mut self, engine: EngineId, vision: bool) -> Self {
        self.vision.insert(engine, vision);
        self
    }

    #[must_use]
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
}

#[derive(Clone, Debug, Default)]
pub struct SessionSpec {
    system: String,
    settings: Option<RenderSettings>,
    engine: Option<EngineId>,
    wire: WireProfile,
    max_tokens: Option<Tokens>,
    temperature: Option<Temperature>,
    reasoning: Reasoning,
    extra: BTreeMap<ExtraField, serde_json::Value>,
    tools: Vec<String>,
    work: Option<WorkFolder>,
}

impl SessionSpec {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    #[must_use]
    pub fn system(mut self, text: impl Into<String>) -> Self {
        self.system = text.into();
        self
    }

    #[must_use]
    pub fn settings(mut self, settings: RenderSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    #[must_use]
    pub fn engine(mut self, engine: EngineId) -> Self {
        self.engine = Some(engine);
        self
    }

    #[must_use]
    pub fn wire(mut self, wire: WireProfile) -> Self {
        self.wire = wire;
        self
    }

    #[must_use]
    pub fn max_tokens(mut self, max_tokens: Tokens) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    #[must_use]
    pub fn temperature(mut self, temperature: Temperature) -> Self {
        self.temperature = Some(temperature);
        self
    }

    #[must_use]
    pub fn reasoning(mut self, reasoning: Reasoning) -> Self {
        self.reasoning = reasoning;
        self
    }

    #[must_use]
    pub fn extra_field(mut self, name: ExtraField, value: serde_json::Value) -> Self {
        self.extra.insert(name, value);
        self
    }

    #[must_use]
    pub fn extra_fields(mut self, extra: BTreeMap<ExtraField, serde_json::Value>) -> Self {
        self.extra = extra;
        self
    }

    #[must_use]
    pub fn tools<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.tools = names.into_iter().map(Into::into).collect();
        self
    }

    #[must_use]
    pub fn work(mut self, work: WorkFolder) -> Self {
        self.work = Some(work);
        self
    }
}

#[derive(Clone)]
pub struct Harness {
    seats: Arc<Seats>,
}

impl std::fmt::Debug for Harness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Harness").finish_non_exhaustive()
    }
}

impl Harness {
    pub fn new(config: HarnessConfig) -> Result<Self, ConfigError> {
        let Some(first) = config.engines.first().map(Arc::clone) else {
            return Err(ConfigError::NoEngine);
        };
        for (at, engine) in config.engines.iter().enumerate() {
            let later = config.engines.get(at + 1..).unwrap_or_default();
            if later.iter().any(|other| other.id() == engine.id()) {
                return Err(ConfigError::DuplicateEngine {
                    engine: engine.id().clone(),
                });
            }
        }
        let tools = match config.tools {
            Some(set) => Some(ToolSeat {
                start: set.start()?,
                set,
            }),
            None => None,
        };
        Ok(Self {
            seats: Arc::new(Seats {
                store: config.store,
                ids: config.ids,
                clock: config.clock,
                timer: config.timer,
                jitter: config.jitter,
                engines: RwLock::new(Engines {
                    first,
                    all: config.engines,
                    facts: config.facts,
                    vision: config.vision,
                }),
                fact_store: config.fact_store,
                blobs: config.blobs,
                limits: config.limits,
                tools,
                hooks: config.hooks,
            }),
        })
    }

    pub async fn new_session(&self, spec: SessionSpec) -> Result<Session, SessionError> {
        let engine = match &spec.engine {
            Some(id) => self
                .seats
                .engine(id)
                .ok_or_else(|| SessionError::UnknownEngine { engine: id.clone() })?,
            None => self.seats.default_engine(),
        };
        let id = self.seats.ids.session();
        let work = spec.work.unwrap_or_else(WorkFolder::none);
        let folder = Folder::started_in(&work);
        let work = self.seats.logged(work, &id);
        let sight = self.seats.sight_of(engine.as_ref());
        let tools = SessionTools::listed(
            self.seats.tools.as_ref(),
            &spec.tools,
            work,
            sight,
            engine.context_window(),
        )?;
        let header = HeaderEntry {
            system: spec.system,
            tools: tools.specs()?,
            settings: spec.settings,
            wire: spec.wire,
            why: Why::Start,
            folder,
        };
        let fields = super::session::fields(
            engine.id(),
            spec.max_tokens,
            spec.temperature,
            spec.reasoning,
            spec.extra,
        )?;
        Session::create(&self.seats, id, header, engine, fields, tools, sight).await
    }

    pub async fn open_session(&self, id: &SessionId) -> Result<Session, SessionError> {
        Session::open(&self.seats, *id, WorkFolder::none()).await
    }

    pub async fn open_session_with(
        &self,
        id: &SessionId,
        work: WorkFolder,
    ) -> Result<Session, SessionError> {
        Session::open(&self.seats, *id, work).await
    }
}

impl Harness {
    pub async fn view_session(&self, id: &SessionId) -> Result<TreeView, SessionError> {
        let (tree, pending) = Journal::peek(self.seats.store.as_ref(), *id).await?;
        Ok(TreeView::new(*id, tree, pending).map_err(JournalError::from)?)
    }

    pub async fn sessions(&self) -> Result<Vec<Listed>, SessionError> {
        let store = self.seats.store.as_ref();
        let ids = store.list().await.map_err(JournalError::from)?;
        let mut listed = Vec::with_capacity(ids.len());
        for session in ids {
            let card = Journal::peek(store, session)
                .await
                .map(|(tree, pending)| SessionCard::read(session, &tree, pending));
            listed.push(Listed { session, card });
        }
        Ok(listed)
    }

    pub async fn facts(&self, engine: &EngineId) -> Result<EngineFacts, SessionError> {
        Ok(self.seats.facts_of(engine).await?)
    }

    pub fn adopt(&self, engine: Arc<dyn Engine>, facts: EngineFacts, vision: Option<bool>) {
        let mut engines = self
            .seats
            .engines
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let id = engine.id().clone();
        engines.all.retain(|held| held.id() != &id);
        engines.all.push(Arc::clone(&engine));
        engines.facts.set(id.clone(), facts);
        match vision {
            Some(vision) => engines.vision.insert(id, vision),
            None => engines.vision.remove(&id),
        };
        if engines.first.id() == engine.id() {
            engines.first = engine;
        }
    }

    pub fn make_default(&self, engine: &EngineId) -> Result<(), SwitchError> {
        let mut engines = self
            .seats
            .engines
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let held = engines
            .all
            .iter()
            .find(|held| held.id() == engine)
            .map(Arc::clone)
            .ok_or_else(|| SwitchError::UnknownEngine {
                engine: engine.clone(),
            })?;
        engines.first = held;
        Ok(())
    }

    pub async fn record_budget(
        &self,
        engine: &EngineId,
        budget: Fact<ThinkingBudget>,
    ) -> Result<(), SessionError> {
        let Some(store) = &self.seats.fact_store else {
            return Err(SessionError::NoFactStore);
        };
        let mut stored = store
            .read_facts(engine)
            .await
            .map_err(JournalError::from)?
            .unwrap_or_default();
        stored.budget = Some(budget);
        store
            .write_facts(engine, &stored)
            .await
            .map_err(JournalError::from)?;
        Ok(())
    }

    pub async fn record_facts(
        &self,
        engine: &EngineId,
        facts: &EngineFacts,
    ) -> Result<(), SessionError> {
        let Some(store) = &self.seats.fact_store else {
            return Err(SessionError::NoFactStore);
        };
        store
            .write_facts(engine, facts)
            .await
            .map_err(JournalError::from)?;
        Ok(())
    }
}

fn absolute_logs(dir: PathBuf) -> PathBuf {
    // WHY: a folder whose path cannot be made whole is left as given; a relative one is then refused by the file tools.
    std::path::absolute(&dir).unwrap_or(dir)
}

impl Seats {
    pub(crate) fn logged(&self, work: WorkFolder, id: &SessionId) -> WorkFolder {
        match self.store.logs(id) {
            Some(dir) => work.with_logs(absolute_logs(dir)),
            None => work,
        }
    }

    pub(crate) async fn facts_of(&self, engine: &EngineId) -> Result<EngineFacts, JournalError> {
        let configured = self.engines().facts.get(engine).clone();
        let stored = match &self.fact_store {
            Some(store) => store.read_facts(engine).await?,
            None => None,
        };
        Ok(stored.map_or_else(|| configured.clone(), |stored| configured.over(&stored)))
    }

    pub(crate) fn sight_of(&self, engine: &dyn Engine) -> Sight {
        Sight::decide(
            self.engines().vision.get(engine.id()).copied(),
            engine.declared_vision(),
        )
    }

    pub(crate) fn engine(&self, id: &EngineId) -> Option<Arc<dyn Engine>> {
        self.engines()
            .all
            .iter()
            .find(|engine| engine.id() == id)
            .map(Arc::clone)
    }

    pub(crate) fn default_engine(&self) -> Arc<dyn Engine> {
        Arc::clone(&self.engines().first)
    }

    fn engines(&self) -> std::sync::RwLockReadGuard<'_, Engines> {
        self.engines.read().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_relative_logs_folder_is_made_whole_against_the_process_folder_once() {
        let made = absolute_logs(PathBuf::from("state/sessions/one/logs"));
        assert!(
            made.is_absolute(),
            "the file tools take only a whole path: {}",
            made.display()
        );
        assert!(
            made.ends_with("state/sessions/one/logs"),
            "the same folder, from where tongs started: {}",
            made.display()
        );
        let whole = PathBuf::from("/s/sessions/one/logs");
        assert_eq!(
            absolute_logs(whole.clone()),
            whole,
            "a whole path stays as given"
        );
    }
}
