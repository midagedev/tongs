//! The harness: the host's seats, engines, facts and limits, and the sessions it makes and opens (design §6.1).

use std::sync::Arc;

use super::error::{ConfigError, SessionError};
use super::retry::Retries;
use super::session::{Seats, Session};
use super::timer::{Timer, TokioTimer};
use crate::clock::{Clock, SystemClock};
use crate::engine::{Engine, EngineId};
use crate::entry::{ErrorName, HeaderEntry, Why};
use crate::facts::{EngineFacts, Facts};
use crate::ids::{Ids, SessionId};
use crate::store::Store;
use crate::units::Tokens;
use crate::wire::{RenderSettings, Temperature, WireProfile};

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
    /// Model turns a run may take before it ends [`super::Stop::TurnLimit`].
    pub turns: u32,
    /// Turns in a row with no usable call where one was due before the run ends [`super::Stop::SlipLimit`].
    pub slips: u32,
    /// Identical results of one identical call in a row before the call is not run again (from M2a).
    pub repeats: u32,
    /// The event ring's capacity.
    pub events: EventCapacity,
    /// The retry rule.
    pub retries: Retries,
}

/// PIN(2026-12-09): 24 turns, 2 slips, 2 repeats — the desktop app's limits (`desktop: crates/bot/src/job.rs:43-73`),
/// design §6.2.
const TURNS: u32 = 24;
/// See [`TURNS`].
const SLIPS: u32 = 2;
/// See [`TURNS`].
const REPEATS: u32 = 2;

impl Default for Limits {
    /// Design §6.2's limits (24 turns, 2 slips, 2 repeats), 4096 events and §6.3's retries.
    fn default() -> Self {
        Self {
            turns: TURNS,
            slips: SLIPS,
            repeats: REPEATS,
            events: EventCapacity::default(),
            retries: Retries::default(),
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
    /// The engines; the first is the default.
    engines: Vec<Arc<dyn Engine>>,
    /// The configured facts, per engine.
    facts: Facts,
    /// The run's limits.
    limits: Limits,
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
    /// A configuration with `store` and `ids`, the system clock, tokio's timer, no engine yet, no facts and the
    /// default limits.
    #[must_use]
    pub fn new(store: Arc<dyn Store>, ids: Arc<dyn Ids>) -> Self {
        Self {
            store,
            ids,
            clock: Arc::new(SystemClock),
            timer: Arc::new(TokioTimer),
            engines: Vec::new(),
            facts: Facts::new(),
            limits: Limits::default(),
        }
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

    /// Sets `engine`'s configured facts.
    #[must_use]
    pub fn facts(mut self, engine: EngineId, facts: EngineFacts) -> Self {
        self.facts.set(engine, facts);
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
/// engine, and the request fields every turn sends. Tools and granted roots come with M2a.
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

/// The name of the error a call to a tool that is not registered gets (design §6.2).
const UNKNOWN_TOOL: &str = "unknown_tool";

impl Harness {
    /// A harness over `config`.
    ///
    /// # Errors
    ///
    /// [`ConfigError::NoEngine`]; [`ConfigError::DuplicateEngine`] when two engines share an `EngineId`.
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
        Ok(Self {
            seats: Arc::new(Seats {
                store: config.store,
                ids: config.ids,
                clock: config.clock,
                timer: config.timer,
                first,
                engines: config.engines,
                facts: config.facts,
                limits: config.limits,
                unknown_tool: ErrorName::new(UNKNOWN_TOOL)?,
            }),
        })
    }

    /// Makes a session from `spec`: its journal holds one `header` (`why: start`), and the session holds its lock.
    ///
    /// # Errors
    ///
    /// [`SessionError::UnknownEngine`] when the spec names an engine the harness lacks; [`SessionError::Journal`]
    /// when the store refuses.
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
            None => Arc::clone(&self.seats.first),
        };
        let header = HeaderEntry {
            system: spec.system,
            tools: None,
            settings: spec.settings,
            wire: spec.wire,
            why: Why::Start,
        };
        let fields = super::session::fields(engine.id(), spec.max_tokens, spec.temperature);
        Session::create(
            &self.seats,
            self.seats.ids.session(),
            header,
            engine,
            fields,
        )
        .await
    }

    /// Opens session `id`: takes its lock, reads its journal and repairs it (design §3.3). The session runs on the
    /// engine of its last request when the harness has it, else on the harness's first; every run says which in
    /// [`crate::events::Event::RunStarted`]. A repair is the first event of the session's first reader.
    ///
    /// # Errors
    ///
    /// [`SessionError::Locked`] while another client has it open; [`SessionError::Journal`] when it cannot be read
    /// or repaired.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the lock is released; the repair is idempotent, so the next open finishes it.
    pub async fn open_session(&self, id: &SessionId) -> Result<Session, SessionError> {
        Session::open(&self.seats, *id).await
    }
}

impl Seats {
    /// The engine serving `id`.
    pub(crate) fn engine(&self, id: &EngineId) -> Option<Arc<dyn Engine>> {
        self.engines
            .iter()
            .find(|engine| engine.id() == id)
            .map(Arc::clone)
    }
}
