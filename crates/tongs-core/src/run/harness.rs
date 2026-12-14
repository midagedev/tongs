//! The harness: the host's seats, engines, facts and limits, and the sessions it makes and opens (design §6.1).

use std::collections::BTreeMap;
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
    AllPermit, ApprovalGate, ApprovalPolicy, Approver, Executor, FileLimits, ModeSeat, NoExecutor,
    PageSeat, Protected, Registry, Rules, ShellConfig, StopChecks, ToolCx, Toolbox,
};
use crate::tree::{Listed, SessionCard, TreeView};
use crate::units::{Millis, Tokens};
use crate::wire::{ExtraField, Reasoning, RenderSettings, Temperature, WireProfile};
use crate::workfolder::WorkFolder;

/// How many events a reader may fall behind before it loses the oldest: from 1 to [`EventCapacity::MAX`]. The ring
/// rounds it up to a power of two.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EventCapacity(usize);

/// PIN(2026-12-09): 4096 events — design value: a 100k-token answer streams about 25k deltas, so a reader keeps
/// several seconds of a fast stream; a reader past that re-reads the journal.
const EVENTS: usize = 4_096;

impl EventCapacity {
    /// The largest capacity: 2²⁰ events.
    pub const MAX: usize = 1 << 20;

    /// A capacity of `events`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::EventCapacity`] for 0 or more than [`EventCapacity::MAX`].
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

    /// The capacity.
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

/// How far a run may go, and how the event stream and retries behave (design §6.2, §6.3, §12).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Model turns a run may take before it ends [`super::Stop::TurnLimit`]. When the last of them still called tools,
    /// the run asks once more, after a `limit` note and with no call allowed, so it takes one request past this.
    pub turns: u32,
    /// Turns in a row with no usable call where one was due before the run ends [`super::Stop::SlipLimit`].
    pub slips: u32,
    /// Identical results of one identical call in a row before the call is not run again; the next identical call
    /// after that ends the run [`super::Stop::RepeatLimit`].
    pub repeats: u32,
    /// The event ring's capacity.
    pub events: EventCapacity,
    /// The retry rule.
    pub retries: Retries,
    /// Answers cut at the server's length limit in a row that the run asks to go on from, after a `length` note, before
    /// the next such answer ends it [`super::Stop::Length`] (design §6.3). Each go-on is a request, and a turn.
    pub cuts: u32,
    /// The longest a stream may say nothing between two deltas, from its first on, before the attempt ends as
    /// [`crate::engine::EngineError::StreamStalled`] and the request is sent again under [`Limits::retries`] (design §6.3);
    /// `None` sets no limit, and a stream that stalls is waited for until the run's token fires. The default is `None`:
    /// what is silent too long depends on what serves, so a host sets the number ([`STREAM_IDLE`] is the one `tongs` starts
    /// from; its `idle_timeout` moves it). It never bounds the wait for the first delta, which has the first-token limit
    /// and the transport's.
    pub idle: Option<Millis>,
}

/// PIN(2026-12-13): 300 s, a design value, unmeasured, for what a host sets as [`Limits::idle`]: the longest a stream that began may
/// say nothing before the run stops the attempt and sends the request again (design §6.3). It stands between a server
/// that is stuck (947 s of silence was seen) and one that generates slowly without sending a piece for a while (a tool call
/// a server holds until its arguments are whole, at a slow decode rate); no run has measured the longest silence of a
/// healthy server, so the number is a guess and the person's `idle_timeout` moves it. The harness's own
/// default is none: a host that wants the limit names it.
pub const STREAM_IDLE: Millis = Millis::new(300_000);

/// PIN(2026-12-12): 100 turns, design value (design §6.2); it was 24 before, a bound meant for a short job. At the limit
/// a run asks the model once more with no tool call allowed ([`super::Stop::TurnLimit`]).
const TURNS: u32 = 100;
/// PIN(2026-12-09): 2 slips, design value (design §6.2).
const SLIPS: u32 = 2;
/// PIN(2026-12-09): 2 repeats, design value (design §6.2).
const REPEATS: u32 = 2;
/// PIN(2026-12-13): 2 go-ons after a cut answer, design value (design §6.3): a second cut in a row is a model that writes
/// more than the server's limit holds at once, and a third request the same way would most likely be cut again.
const CUTS: u32 = 2;

impl Default for Limits {
    /// Design §6.2's limits (100 turns, 2 slips, 2 repeats), 4096 events, §6.3's retries and 2 go-ons after a cut answer.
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

/// What a [`Harness`] is built from (design §6.1). It reads no environment (R18): the host passes every seat.
pub struct HarnessConfig {
    /// Where journals live.
    store: Arc<dyn Store>,
    /// Where entry and session ids come from.
    ids: Arc<dyn Ids>,
    /// Where `at` and every event's instant come from.
    clock: Arc<dyn Clock>,
    /// Where the run waits.
    timer: Arc<dyn Timer>,
    /// Where a retry's wait is spread from.
    jitter: Arc<dyn Jitter>,
    /// The engines; the first is the default.
    engines: Vec<Arc<dyn Engine>>,
    /// The configured facts, per engine.
    facts: Facts,
    /// Where engines' facts are kept, when anywhere.
    fact_store: Option<Arc<dyn FactStore>>,
    /// Where sessions' images are kept, when anywhere.
    blobs: Option<Arc<dyn BlobStore>>,
    /// What the host configured of each engine's taking images (`vision`), where it said anything.
    vision: BTreeMap<EngineId, bool>,
    /// The run's limits.
    limits: Limits,
    /// The tools sessions may list, and how their calls are approved and run.
    tools: Option<Toolset>,
    /// Lifecycle hooks supplied by the host (default: [`NoHooks`]).
    hooks: Arc<dyn Hooks>,
}

/// The tools a harness offers its sessions and how their calls are approved and run (design §7, §11.1): the registry
/// a session's tool names are taken from, the host's approver and policy, the executor seat `shell` starts commands
/// on, and the tools' limits. A session lists some of the tools by name ([`SessionSpec::tools`]); each session has
/// its own approval gate, so an "always" answer covers that session only.
pub struct Toolset {
    /// The tools, in the order a session's list keeps when it names them in that order.
    registry: Registry,
    /// Who decides what asks.
    approver: Arc<dyn Approver>,
    /// Which effects ask.
    policy: ApprovalPolicy,
    /// Where commands run.
    executor: Arc<dyn Executor>,
    /// The file tools' limits.
    files: FileLimits,
    /// The shell's environment, timeouts and output cap.
    shell: ShellConfig,
    /// The approval mode every session's gate reads.
    mode: Arc<ModeSeat>,
    /// The allow and deny rules every session's gate holds.
    rules: Arc<Rules>,
    /// The places every session's gate asks about a write to, whatever the mode and the rules say.
    protected: Arc<Protected>,
    /// The browser `page` and the stop check open pages in, and their bounds.
    page: PageSeat,
    /// The stop checks the person configured: commands the stop check runs before a turn ends. None by default.
    stop: StopChecks,
    /// The home folder a path that starts with `~` means in every session's work folder; none by default.
    home: Option<String>,
}

impl Toolset {
    /// The tools of `registry`, approved by `approver` under the default policy (a `Read` inside a granted root runs,
    /// every other effect asks), commands run on `executor`, with the default limits and an empty shell environment.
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
            page: PageSeat::default(),
            stop: StopChecks::default(),
            home: None,
        }
    }

    /// The tools of `registry`, approved by `approver` under the default policy, without a command executor
    /// ([`NoExecutor`]): for hosts whose tools do not spawn shell commands. Calling `shell` or
    /// [`Session::run_command`] fails cleanly with [`crate::tools::ExecError::NoExecutor`].
    #[must_use]
    pub fn without_executor(registry: Registry, approver: Arc<dyn Approver>) -> Self {
        Self::new(registry, approver, Arc::new(NoExecutor))
    }

    /// Sets the seat every session's gate reads its approval mode from: the host keeps a clone to switch it. Without
    /// one the mode is `ask` and `all` cannot be chosen.
    #[must_use]
    pub fn mode(mut self, mode: Arc<ModeSeat>) -> Self {
        self.mode = mode;
        self
    }

    /// Sets the allow and deny rules every session's gate holds.
    #[must_use]
    pub fn rules(mut self, rules: Rules) -> Self {
        self.rules = Arc::new(rules);
        self
    }

    /// Sets the protected places every session's gate asks about a write to ([`Protected`]); without them only `.git` is
    /// protected.
    #[must_use]
    pub fn protected(mut self, protected: Protected) -> Self {
        self.protected = Arc::new(protected);
        self
    }

    /// Sets which effects ask.
    #[must_use]
    pub fn policy(mut self, policy: ApprovalPolicy) -> Self {
        self.policy = policy;
        self
    }

    /// Sets the file tools' limits.
    #[must_use]
    pub fn file_limits(mut self, files: FileLimits) -> Self {
        self.files = files;
        self
    }

    /// Sets the shell's environment, timeouts and output cap.
    #[must_use]
    pub fn shell(mut self, shell: ShellConfig) -> Self {
        self.shell = shell;
        self
    }

    /// Sets the browser `page` and the stop check open pages in ([`PageSeat`]); without it none was looked for, `page`
    /// says so and the stop check says the pages were not checked.
    #[must_use]
    pub fn page(mut self, page: PageSeat) -> Self {
        self.page = page;
        self
    }

    /// Sets the stop checks the harness runs before it accepts the end of a turn ([`StopChecks`]): each a command the
    /// person named, run as a `shell` call when a file it names changed. Without them the stop check opens pages only.
    #[must_use]
    pub fn stop_checks(mut self, checks: StopChecks) -> Self {
        self.stop = checks;
        self
    }

    /// Sets the home folder of the person the host runs for: a path a file tool gets whose first component is `~` is
    /// placed under it ([`WorkFolder::with_home`]) in every session. Without one such a path is refused as `no_home`.
    #[must_use]
    pub fn home(mut self, home: impl Into<String>) -> Self {
        self.home = Some(home.into());
        self
    }

    /// The registry the session's tools are taken from.
    pub(crate) fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The context a call runs in over `work`: the executor, the file tools' limits and the shell's environment,
    /// timeouts and output cap. A person's own command runs in the same one ([`super::Session::run_command`]); it
    /// returns no image, so the context's sight is the unknown one until [`ToolCx::with_sight`] sets the session's.
    pub(crate) fn cx(&self, work: WorkFolder) -> ToolCx {
        let work = match &self.home {
            Some(home) => work.with_home(home),
            None => work,
        };
        ToolCx::new(work, Arc::clone(&self.executor))
            .with_file_limits(self.files.clone())
            .with_shell(self.shell.clone())
            .with_page(self.page.clone())
            .with_stop_checks(self.stop.clone())
    }

    /// A toolbox of `registry` over `work`, with a fresh gate: no "always" answer yet, and the session's `sight` for the
    /// tools that return images.
    pub(crate) fn toolbox(&self, registry: Registry, work: WorkFolder, sight: Sight) -> Toolbox {
        Toolbox::new(
            registry,
            self.cx(work).with_sight(sight),
            ApprovalGate::new(Arc::clone(&self.approver), self.policy)
                .with_mode(Arc::clone(&self.mode))
                .with_rules(Arc::clone(&self.rules))
                .with_protected(Arc::clone(&self.protected)),
        )
    }

    /// The `policy` entry a session's calls run under (design §3.1, §7.5): the approver, and the names, never the
    /// values, of the variables `shell` gets.
    fn start(&self) -> Result<PolicyEvent, ConfigError> {
        let env = self
            .shell
            .env
            .names()
            .map(EnvName::new)
            .collect::<Result<Vec<_>, _>>()?;
        // The approver kinds a `policy` entry names: an allow-all approver, or one that asks the host. The label is
        // the approver's own word for itself (`allow_all`, `terminal`, ...).
        let approver = if self.approver.label() == ALLOW_ALL {
            ApproverKind::AllowAll
        } else {
            ApproverKind::Ask
        };
        Ok(PolicyEvent::Start { approver, env })
    }
}

/// The label of [`crate::tools::AllowAll`].
const ALLOW_ALL: &str = "allow_all";

/// What a harness keeps of its [`Toolset`].
pub(crate) struct ToolSeat {
    /// The tools and their seats.
    pub(crate) set: Toolset,
    /// The `policy` entry their calls run under.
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
    /// A configuration with `store` and `ids`, the system clock, tokio's timer, the operating system's jitter, no engine
    /// yet, no facts and the default limits.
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

    /// Sets the lifecycle hooks runner for sessions built by this harness. Without it [`NoHooks`] is used, starting no
    /// processes and leaving requests and journals byte-identical.
    #[must_use]
    pub fn hooks(mut self, hooks: Arc<dyn Hooks>) -> Self {
        self.hooks = hooks;
        self
    }

    /// Sets the tools sessions may list (from M2a). Without it a session lists none, and every call the model makes
    /// is answered `unknown_tool`.
    #[must_use]
    pub fn tools(mut self, tools: Toolset) -> Self {
        self.tools = Some(tools);
        self
    }

    /// Adds an engine; the first added is the default a session runs on.
    #[must_use]
    pub fn engine(mut self, engine: Arc<dyn Engine>) -> Self {
        self.engines.push(engine);
        self
    }

    /// Sets the clock seat.
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Sets the timer seat.
    #[must_use]
    pub fn timer(mut self, timer: Arc<dyn Timer>) -> Self {
        self.timer = timer;
        self
    }

    /// Sets the jitter seat: where a retry's wait is spread from.
    #[must_use]
    pub fn jitter(mut self, jitter: Arc<dyn Jitter>) -> Self {
        self.jitter = jitter;
        self
    }

    /// Sets `engine`'s configured facts.
    #[must_use]
    pub fn facts(mut self, engine: EngineId, facts: EngineFacts) -> Self {
        self.facts.set(engine, facts);
        self
    }

    /// Sets where engines' facts are kept (design §4.2, M1): every session reads its engine's stored facts there, under
    /// the configured ones ([`EngineFacts::over`]). With none, a session has the configured facts only.
    #[must_use]
    pub fn fact_store(mut self, store: Arc<dyn FactStore>) -> Self {
        self.fact_store = Some(store);
        self
    }

    /// Sets where sessions keep the images their entries name (the vision design §b): one blob file per image, beside
    /// the journal. With none, a session keeps no image: a tool that returns one is answered `no_blob_store`, and a
    /// journal that names one opens with it unavailable.
    #[must_use]
    pub fn blob_store(mut self, store: Arc<dyn BlobStore>) -> Self {
        self.blobs = Some(store);
        self
    }

    /// Sets whether `engine` takes images, as the host's configuration says it (the CLI's `vision` key of an engine): a
    /// session on it decides its [`crate::sight::Sight`] from this and from what the server declared
    /// ([`Engine::declared_vision`]). An engine this is not called for has no configured say, and its sight is the
    /// server's declaration, or [`crate::sight::Sight::Unknown`].
    #[must_use]
    pub fn vision(mut self, engine: EngineId, vision: bool) -> Self {
        self.vision.insert(engine, vision);
        self
    }

    /// Sets the limits.
    #[must_use]
    pub fn limits(mut self, limits: Limits) -> Self {
        self.limits = limits;
        self
    }
}

/// What a new session is made with (design §6.1): the header's system text, render settings and wire profile, the
/// engine, the request fields every turn sends, the tools it lists and the folders they may touch.
#[derive(Clone, Debug, Default)]
pub struct SessionSpec {
    /// The system text; empty sends no system message.
    system: String,
    /// `chat_template_kwargs`, as the host gives them.
    settings: Option<RenderSettings>,
    /// The engine; `None` is the harness's first.
    engine: Option<EngineId>,
    /// The wire version and reasoning rule of the session's first series.
    wire: WireProfile,
    /// `max_tokens` for every request.
    max_tokens: Option<Tokens>,
    /// `temperature` for every request.
    temperature: Option<Temperature>,
    /// The reasoning fields of every request, when set.
    reasoning: Reasoning,
    /// Host-supplied extra top-level JSON request fields (`output_lang`, `cache`, `timings_per_token`,
    /// `response_format`, …).
    extra: BTreeMap<ExtraField, serde_json::Value>,
    /// The harness's tools the session lists, in header order.
    tools: Vec<String>,
    /// The granted folders; `None` grants none.
    work: Option<WorkFolder>,
}

impl SessionSpec {
    /// A spec with no system text, no settings, the default engine and wire profile, and no sampling fields.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the system text.
    #[must_use]
    pub fn system(mut self, text: impl Into<String>) -> Self {
        self.system = text.into();
        self
    }

    /// Sets the render settings.
    #[must_use]
    pub fn settings(mut self, settings: RenderSettings) -> Self {
        self.settings = Some(settings);
        self
    }

    /// Runs the session on `engine` rather than the harness's first.
    #[must_use]
    pub fn engine(mut self, engine: EngineId) -> Self {
        self.engine = Some(engine);
        self
    }

    /// Sets the wire profile.
    #[must_use]
    pub fn wire(mut self, wire: WireProfile) -> Self {
        self.wire = wire;
        self
    }

    /// Sets `max_tokens`.
    #[must_use]
    pub fn max_tokens(mut self, max_tokens: Tokens) -> Self {
        self.max_tokens = Some(max_tokens);
        self
    }

    /// Sets `temperature`.
    #[must_use]
    pub fn temperature(mut self, temperature: Temperature) -> Self {
        self.temperature = Some(temperature);
        self
    }

    /// Asks for `reasoning` in every request's fields (`reasoning_effort`, `thinking`).
    #[must_use]
    pub fn reasoning(mut self, reasoning: Reasoning) -> Self {
        self.reasoning = reasoning;
        self
    }

    /// Sets one host-supplied extra top-level JSON field on every request (`output_lang`, `cache`,
    /// `timings_per_token`, `response_format`, …). Never enters the prefix digest.
    #[must_use]
    pub fn extra_field(mut self, name: ExtraField, value: serde_json::Value) -> Self {
        self.extra.insert(name, value);
        self
    }

    /// Replaces the host-supplied extra top-level JSON fields sent on every request.
    #[must_use]
    pub fn extra_fields(mut self, extra: BTreeMap<ExtraField, serde_json::Value>) -> Self {
        self.extra = extra;
        self
    }

    /// Lists the harness's tools named `names`, in this order: the header's `tools`, fixed for the session's life
    /// (design §7.6). A tool not listed is unknown to the model.
    #[must_use]
    pub fn tools<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.tools = names.into_iter().map(Into::into).collect();
        self
    }

    /// Grants `work`'s folders to the session's tools, and records the first of them in the session's first header as
    /// the folder the session was started in ([`crate::entry::Folder`]). Without it no folder is granted: a file
    /// tool's call and a command are refused `not_granted`, listed all the same (design §7.6), and the journal records
    /// no folder.
    #[must_use]
    pub fn work(mut self, work: WorkFolder) -> Self {
        self.work = Some(work);
        self
    }
}

/// Makes and opens sessions over one set of seats and engines (design §6.1). Cloning shares them.
#[derive(Clone)]
pub struct Harness {
    /// What every session of this harness uses.
    seats: Arc<Seats>,
}

impl std::fmt::Debug for Harness {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Harness").finish_non_exhaustive()
    }
}

impl Harness {
    /// A harness over `config`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::NoEngine`]; [`ConfigError::DuplicateEngine`] when two engines share an `EngineId`;
    /// [`ConfigError::Name`] for a shell variable name a `policy` entry cannot hold.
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

    /// Makes a session from `spec`: its journal holds one `header` (`why: start`) with the listed tools' specs and the
    /// work folder the spec grants (none recorded when it grants none), and the session holds its lock.
    ///
    /// # Errors
    ///
    /// [`SessionError::UnknownEngine`] when the spec names an engine the harness lacks; [`SessionError::Tools`] for a
    /// tool name the harness lacks or lists twice; [`SessionError::Wire`] when an extra request field collides with
    /// the spec's active `budget_field`; [`SessionError::Journal`] when the store refuses.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the session exists whole or not at all (the store writes it under a temporary name and renames it
    /// into place), and no lock is held.
    pub async fn new_session(&self, spec: SessionSpec) -> Result<Session, SessionError> {
        let engine = match &spec.engine {
            Some(id) => self
                .seats
                .engine(id)
                .ok_or_else(|| SessionError::UnknownEngine { engine: id.clone() })?,
            None => self.seats.default_engine(),
        };
        let work = spec.work.unwrap_or_else(WorkFolder::none);
        let folder = Folder::started_in(&work);
        let sight = self.seats.sight_of(engine.as_ref());
        let tools = SessionTools::listed(self.seats.tools.as_ref(), &spec.tools, work, sight)?;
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
        Session::create(
            &self.seats,
            self.seats.ids.session(),
            header,
            engine,
            fields,
            tools,
            sight,
        )
        .await
    }

    /// Opens session `id`: takes its lock, reads its journal and repairs it (design §3.3). The session runs on the
    /// engine of its last request when the harness has it, else on the harness's first; every run says which in
    /// [`crate::events::Event::RunStarted`]. A repair is the first event of the session's first reader.
    ///
    /// # Errors
    ///
    /// [`SessionError::Locked`] while another client has it open, [`SessionError::HeldHere`] while this process does;
    /// [`SessionError::Wire`] when the journal's last request fields carry a colliding extra/budget field;
    /// [`SessionError::Journal`] when it cannot be read or repaired.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the lock is released; the repair is idempotent, so the next open finishes it.
    pub async fn open_session(&self, id: &SessionId) -> Result<Session, SessionError> {
        Session::open(&self.seats, *id, WorkFolder::none()).await
    }

    /// Opens session `id` as [`Harness::open_session`] does, granting `work`'s folders to its tools: what a grant
    /// holds is the host's to say each time, so a host that reopens a session with tools names its folders again. The
    /// journal records the folder the session was started in ([`crate::tree::SessionCard::folder`]); this call does
    /// not read it, write it or compare it with `work`: a host that keeps a session to its folder checks it first
    /// ([`crate::entry::Folder::standing`]). The session's tools are the ones its header lists, by name, out of the
    /// harness's (a name the harness lacks is answered `unknown_tool`); the "always" answers its `policy` entries hold
    /// are given again.
    ///
    /// # Errors
    ///
    /// As [`Harness::open_session`].
    ///
    /// # Cancel safety
    ///
    /// As [`Harness::open_session`]: dropped, the lock is released and nothing is granted; the repair is idempotent.
    pub async fn open_session_with(
        &self,
        id: &SessionId,
        work: WorkFolder,
    ) -> Result<Session, SessionError> {
        Session::open(&self.seats, *id, work).await
    }
}

impl Harness {
    /// Reads session `id`'s tree without taking its lock and without writing (design §6.1, M1): a viewer while another
    /// client has the session open. A torn last line, or a line another client is writing, is left out and counted
    /// in the card's `pending`; calls without results stay so (no repair). One read and one pass: O(journal).
    ///
    /// # Errors
    ///
    /// [`SessionError::Journal`]: the store's `not_found`, a line that is not an entry or breaks the tree, or a
    /// journal with no whole line.
    ///
    /// # Cancel safety
    ///
    /// It writes nothing; dropped, nothing happened.
    pub async fn view_session(&self, id: &SessionId) -> Result<TreeView, SessionError> {
        let (tree, pending) = Journal::peek(self.seats.store.as_ref(), *id).await?;
        Ok(TreeView::new(*id, tree, pending).map_err(JournalError::from)?)
    }

    /// Every session in the store, in id order (the order they were made in), each with its resume card read as
    /// [`Harness::view_session`] reads it: no lock, no write. A journal that cannot be read is listed with its error,
    /// so one damaged session hides no other. One read and one pass a session.
    ///
    /// # Errors
    ///
    /// [`SessionError::Journal`] when the store cannot list its sessions.
    ///
    /// # Cancel safety
    ///
    /// It writes nothing; dropped, nothing happened.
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

    /// `engine`'s facts as a session on it reads them: the configured ones over the fact store's
    /// ([`EngineFacts::over`]); the defaults (no reuse fact) where neither has one. A host prices a viewed tree with
    /// them ([`crate::run::price`]).
    ///
    /// # Errors
    ///
    /// [`SessionError::Journal`] with the store's `bad_facts` for a fact file that does not read, or its `io`.
    ///
    /// # Cancel safety
    ///
    /// It writes nothing; dropped, nothing happened.
    pub async fn facts(&self, engine: &EngineId) -> Result<EngineFacts, SessionError> {
        Ok(self.seats.facts_of(engine).await?)
    }

    /// Adds `engine`, connected after the harness was made, with its configured `facts` and whether the host's
    /// configuration says it takes images (`vision`, as [`HarnessConfig::vision`] says it for an engine the harness was
    /// made with; `None` when the configuration says nothing, and the server's declaration decides alone). An engine
    /// already held under the same [`EngineId`] is replaced (a new connection to the same server), with its facts and its
    /// `vision`. Nothing runs on it yet:
    /// a session is moved onto it with [`Session::use_engine`], and sessions made or opened later take it as their
    /// default once [`Harness::make_default`] says so.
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
        // A default that was this engine's id is the replaced connection: it follows the new one.
        if engines.first.id() == engine.id() {
            engines.first = engine;
        }
    }

    /// Makes the held engine `engine` the harness's default: sessions made, and sessions opened whose journals name no
    /// held engine, run on it from now on.
    ///
    /// # Errors
    ///
    /// [`SwitchError::UnknownEngine`] when the harness does not hold it ([`Harness::adopt`] first); nothing changes.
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

    /// Keeps `budget`, how `engine` takes a thinking budget, in its stored facts, over what is stored there: every other stored
    /// fact stays as it was, and the facts the host configured for the run are not written (a flag given for one run is not
    /// what the server is). A stored budget is replaced.
    ///
    /// # Errors
    ///
    /// [`SessionError::NoFactStore`] when the harness has no fact store; [`SessionError::Journal`] when the store's file does
    /// not read or cannot be written.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the file was replaced whole or not at all.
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

    /// Replaces `engine`'s stored facts with `facts` (what a probe measured: `tongs doctor --save` is the command that does). Sessions opened
    /// after read them; one open now keeps the facts it read.
    ///
    /// # Errors
    ///
    /// [`SessionError::NoFactStore`] when the harness has no fact store; [`SessionError::Journal`] when the store
    /// refuses.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the file was replaced whole or not at all.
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

impl Seats {
    /// `engine`'s facts: the configured ones over the fact store's, when the harness has one.
    pub(crate) async fn facts_of(&self, engine: &EngineId) -> Result<EngineFacts, JournalError> {
        // The lock is let go before the store is read: it is never held across an await.
        let configured = self.engines().facts.get(engine).clone();
        let stored = match &self.fact_store {
            Some(store) => store.read_facts(engine).await?,
            None => None,
        };
        Ok(stored.map_or_else(|| configured.clone(), |stored| configured.over(&stored)))
    }

    /// The sight of `engine`: the host's configured `vision` for it and what its server declared, decided as
    /// [`Sight::decide`] does. Read when a session starts or opens on the engine.
    pub(crate) fn sight_of(&self, engine: &dyn Engine) -> Sight {
        Sight::decide(
            self.engines().vision.get(engine.id()).copied(),
            engine.declared_vision(),
        )
    }

    /// The engine serving `id`.
    pub(crate) fn engine(&self, id: &EngineId) -> Option<Arc<dyn Engine>> {
        self.engines()
            .all
            .iter()
            .find(|engine| engine.id() == id)
            .map(Arc::clone)
    }

    /// The harness's default engine.
    pub(crate) fn default_engine(&self) -> Arc<dyn Engine> {
        Arc::clone(&self.engines().first)
    }

    /// The engines, read. Every holder of the lock does a copy or a push and nothing that can panic, so a poisoned lock
    /// still holds whole data and is read as it is.
    fn engines(&self) -> std::sync::RwLockReadGuard<'_, Engines> {
        self.engines.read().unwrap_or_else(PoisonError::into_inner)
    }
}
