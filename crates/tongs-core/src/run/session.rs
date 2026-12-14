//! The session handle (design §6.1): a cloneable handle over one open journal. Its state sits behind an async lock
//! that a call holds for its whole length, across its awaits, and that its guard gives back when the call ends or its
//! future is dropped. The lock is only ever tried, never waited for: a call that finds the state held is `busy`, never
//! queued. A second, plain lock orders the tries, held for one try (and a read's copies) and never across an await, so
//! a call and a read that meet wait the moment it takes instead of finding each other busy; both locks sit in one
//! private door, so nothing tries the state outside that order. Events go through the session's channel, which never
//! waits.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::check;
use super::compact;
use super::deadline::{Deadline, Timing};
use super::error::{RunError, SessionError};
use super::harness::{Limits, ToolSeat};
use super::input::{RunEnd, UserInput};
use super::jitter::Jitter;
use super::mail::Wiring;
use super::price::{self, Cached, Price};
use super::requests::Requests;
use super::timer::Timer;
use super::told::PathNotes;
use super::tools::SessionTools;
use super::turn::{self, Ctx};
use crate::clock::Clock;
use crate::compaction::{self, NoCut, Upkeep};
use crate::engine::{CancellationToken, Engine, EngineId};
use crate::entry::{
    Entry, EntryBody, HeadEntry, HeadName, HeaderEntry, Kind, PolicyEntry, PolicyEvent, TodoEntry,
};
use crate::events::{Channel, Event, EventStream, HookOutcome, Refusal, RunStart};
use crate::facts::{EngineFacts, Facts};
use crate::hooks::{
    CompactTrigger, HookContext, HookEvent, Hooks, NotifyInput, NotifyKind, SessionEndInput,
    SessionEndReason, SessionStartSource, head_line,
};
use crate::ids::{EntryId, Ids, SessionId};
use crate::inbox::{Inbox, Start};
use crate::journal::{Journal, JournalError, Repair};
use crate::projection::{PathImages, Projection, ProjectionError};
use crate::sight::Sight;
use crate::store::{BlobStore, Durability, FactStore, Store};
use crate::todo::{Nudge, TodoEdit, TodoList, TodoTracker};
use crate::tools::{ApprovalMode, Recorded, recorded_mode};
use crate::tree::{
    ActiveWindow, FLAG_CHECK_RELEVANT, FLAG_POLICY_ALWAYS, FLAG_TODO_RELEVANT, SessionCard, Tree,
    TreeError, TreeView,
};
use crate::units::{Bytes, Tokens};
use crate::wire::{ExtraField, Reasoning, RenderSettings, RequestFields, Temperature, WireError};
use crate::workfolder::WorkFolder;

/// The engines a harness holds: the default, every one, and the configured facts and `vision` of each. A harness is made with its
/// engines, and a host that connects another later adopts it ([`super::Harness::adopt`]); the default is then that one.
pub(crate) struct Engines {
    /// The default engine, also one of `all`: what a session made, or opened with no request of a held engine's, runs on.
    pub(crate) first: Arc<dyn Engine>,
    /// Every engine.
    pub(crate) all: Vec<Arc<dyn Engine>>,
    /// The configured facts.
    pub(crate) facts: Facts,
    /// What the host configured of each engine's taking images (`vision`), where it said anything.
    pub(crate) vision: BTreeMap<EngineId, bool>,
}

/// What every session of a harness uses.
pub(crate) struct Seats {
    /// Where journals live.
    pub(crate) store: Arc<dyn Store>,
    /// Where ids come from.
    pub(crate) ids: Arc<dyn Ids>,
    /// Where instants come from.
    pub(crate) clock: Arc<dyn Clock>,
    /// Where the run waits.
    pub(crate) timer: Arc<dyn Timer>,
    /// Where a retry's wait is spread from.
    pub(crate) jitter: Arc<dyn Jitter>,
    /// The engines, which [`super::Harness::adopt`] adds to while sessions are open.
    pub(crate) engines: std::sync::RwLock<Engines>,
    /// Where engines' facts are kept, when anywhere.
    pub(crate) fact_store: Option<Arc<dyn FactStore>>,
    /// Where sessions' images are kept, when anywhere.
    pub(crate) blobs: Option<Arc<dyn BlobStore>>,
    /// The run's limits.
    pub(crate) limits: Limits,
    /// The tools sessions may list.
    pub(crate) tools: Option<ToolSeat>,
    /// Host-supplied lifecycle hooks.
    pub(crate) hooks: Arc<dyn Hooks>,
}

/// A session's state: its journal, the active path's projection, what it sent, and what its requests go with.
pub(crate) struct State {
    /// The journal, open under its lock.
    pub(crate) journal: Journal,
    /// The active path's projection, kept in step with the journal.
    pub(crate) projection: Projection,
    /// The requests sent, for floors.
    pub(crate) requests: Requests,
    /// The engine requests go to.
    pub(crate) engine: Arc<dyn Engine>,
    /// Its facts.
    pub(crate) facts: EngineFacts,
    /// The fields every request sends.
    pub(crate) fields: RequestFields,
    /// The tools the session lists.
    pub(crate) tools: SessionTools,
    /// Whether the engine takes images: decided when the session started or opened, from the host's configuration
    /// and what the server declared.
    pub(crate) sight: Sight,
    /// What the journal records of the mode the session was left in: kept here so a call's record of its mode is a
    /// comparison, not a scan of the tree. Read from the tree when the state is made or rebuilt, set when a mode is
    /// written.
    pub(crate) recorded: Recorded,
    /// The inbox the host attached, and how far the journal says it was read.
    pub(crate) inbox: Wiring,
    /// Whether a run compacts its own tool loop, as the host last said ([`Session::set_upkeep`]); not journaled.
    pub(crate) upkeep: Upkeep,
    /// The runs' time limit and what the model has been told of it, as the host last said ([`Session::set_deadline`]); not
    /// journaled.
    pub(crate) timing: Timing,
    /// Whether a run the model ends with todo items left asks it once more, as the host last said
    /// ([`Session::set_todo_nudge`]); not journaled.
    pub(crate) nudge: Nudge,
    /// Incremental todo standing on the active path (survives shedding across compactions).
    pub(crate) todo: TodoTracker,
    /// Incremental stop-check record on the active path (survives shedding across compactions).
    pub(crate) checks: check::Record,
    /// Pending `session_start` hook source for this session handle (`New` or `Continue`); consumed once on the first
    /// prompt or compaction, never journaled and never fired on open/replay.
    pub(crate) start_hook: Option<SessionStartSource>,
}

impl State {
    /// The state of an open journal, read whole once and then shed to its active projection window.
    fn new(
        mut journal: Journal,
        engine: Arc<dyn Engine>,
        fields: RequestFields,
        facts: EngineFacts,
        tools: SessionTools,
        sight: Sight,
        start_hook: SessionStartSource,
    ) -> Result<Self, JournalError> {
        let projection = Projection::open(journal.tree().path(), journal.tree().images())?;
        let requests = Requests::from_tree(journal.tree());
        let recorded = recorded_mode(journal.tree());
        let todo = TodoTracker::from_active(journal.tree());
        let checks = check::Record::from_active(journal.tree());
        journal.shed_inactive();
        Ok(Self {
            journal,
            projection,
            requests,
            engine,
            facts,
            fields,
            tools,
            sight,
            recorded,
            inbox: Wiring::Off,
            upkeep: Upkeep::Off,
            timing: Timing::Open,
            nudge: Nudge::Off,
            todo,
            checks,
            start_hook: Some(start_hook),
        })
    }

    /// Primary work folder passed to lifecycle hooks (`"."` when no root was granted).
    pub(crate) fn hook_work_folder(&self) -> PathBuf {
        self.tools.base_work().start().map_or_else(
            || PathBuf::from("."),
            |folder| PathBuf::from(folder.as_str()),
        )
    }

    /// Whether the last run's future was dropped before the journal was whole again: inside a write (the journal is
    /// unsettled), or while a call of the path's last answer had no `tool` entry yet (waiting for its approval or
    /// running).
    fn interrupted(&self) -> bool {
        self.journal.is_unsettled() || self.projection.waiting().is_some()
    }

    /// Reads the journal again and repairs it, rebuilds what the state keeps from it, then sheds inactive entries.
    async fn settle(&mut self, seats: &Seats) -> Result<Repair, JournalError> {
        let repair = self
            .journal
            .settle(seats.clock.as_ref(), seats.ids.as_ref())
            .await?;
        let projection =
            Projection::open(self.journal.tree().path(), self.journal.tree().images())?;
        self.projection = projection;
        self.recorded = recorded_mode(self.journal.tree());
        self.requests = Requests::from_tree(self.journal.tree());
        self.tools = SessionTools::opened(
            seats.tools.as_ref(),
            self.journal.tree(),
            self.tools.base_work().clone(),
            self.sight,
        );
        self.todo = TodoTracker::from_active(self.journal.tree());
        self.checks = check::Record::from_active(self.journal.tree());
        self.journal.shed_inactive();
        Ok(repair)
    }

    /// Makes head `name` name path entry `to` and active, with a synced `head` entry off the active head's entry,
    /// and rebuilds the state on its path. `to`'s live window and flagged entries are reloaded from the journal and
    /// projected before anything is written, so a damaged or unsendable path is refused with nothing written.
    async fn move_head(
        &mut self,
        seats: &Seats,
        name: HeadName,
        to: EntryId,
    ) -> Result<Arc<Entry>, JournalError> {
        let session = self.journal.session();
        let store = Arc::clone(self.journal.store());
        let path_slots = self
            .journal
            .tree()
            .path_slot_indices(to)
            .unwrap_or_default();
        let Some((window, _)) =
            crate::journal::load_window(store.as_ref(), session, self.journal.tree(), to).await?
        else {
            return Err(JournalError::Path(ProjectionError::NoHeader));
        };
        let policy_slots =
            self.journal
                .tree()
                .flagged_slots_for_path(&path_slots, FLAG_POLICY_ALWAYS, true);
        let todo_slots =
            self.journal
                .tree()
                .flagged_slots_for_path(&path_slots, FLAG_TODO_RELEVANT, true);
        let check_slots =
            self.journal
                .tree()
                .flagged_slots_for_path(&path_slots, FLAG_CHECK_RELEVANT, false);
        let mut all_flagged =
            Vec::with_capacity(policy_slots.len() + todo_slots.len() + check_slots.len());
        all_flagged.extend_from_slice(&policy_slots);
        all_flagged.extend_from_slice(&todo_slots);
        all_flagged.extend_from_slice(&check_slots);
        crate::sort::ord(&mut all_flagged);
        all_flagged.dedup();
        let reloaded_flagged = crate::journal::reload_slots(
            store.as_ref(),
            session,
            self.journal.tree(),
            &all_flagged,
        )
        .await?;
        let policies: Vec<Arc<Entry>> = self
            .journal
            .tree()
            .resolve_slots(&policy_slots, &reloaded_flagged)
            .into_iter()
            .map(|(_, entry)| entry)
            .collect();
        let todo_entries = self
            .journal
            .tree()
            .resolve_slots(&todo_slots, &reloaded_flagged);
        let check_entries = self
            .journal
            .tree()
            .resolve_slots(&check_slots, &reloaded_flagged);
        let next_todo = TodoTracker::from_flagged(self.journal.tree(), &path_slots, &todo_entries);
        let next_checks = check::Record::from_flagged(&path_slots, &check_entries);

        let moved = self.write_head_move(seats, name, to, window).await;
        let (entry, projection) = match moved {
            Ok(done) => done,
            Err(error) => {
                // A move that is refused writes nothing, and the images it read stay held unless they are let go here:
                // the active path's request keeps its own and the rest are trimmed to the bound, so a session never holds
                // more than twice the bound (the PIN of `HELD_BYTES`).
                self.journal.release_refused_move();
                return Err(error);
            }
        };
        self.projection = projection;
        self.recorded = recorded_mode(self.journal.tree());
        self.requests.set_tip(self.journal.tree().active_tally());
        self.tools = SessionTools::opened_with_policies(
            seats.tools.as_ref(),
            self.journal.tree(),
            &policies,
            self.tools.work().clone(),
            self.sight,
        );
        self.todo = next_todo;
        self.checks = next_checks;
        Ok(entry)
    }

    /// The images of `window` read, `window` projected, and the `head` entry that moves head `name` to `to` appended:
    /// the entry and the projection to rebuild on. A refusal at any step leaves the images read held, for the caller to
    /// let go.
    async fn write_head_move(
        &mut self,
        seats: &Seats,
        name: HeadName,
        to: EntryId,
        window: ActiveWindow,
    ) -> Result<(Arc<Entry>, Projection), JournalError> {
        // The images of the path it moves to are read now, and only these: the other branches' stay in their blob files.
        self.journal.load_path_images(window.entries()).await?;
        let projection = Projection::with_images_window(window, self.journal.tree().images())?;
        let entry = Entry {
            id: seats.ids.entry(),
            parent: Some(self.journal.tree().active_entry()),
            at: seats.clock.now(),
            body: EntryBody::Head(HeadEntry { name, to }),
        };
        let entry = self.journal.append(entry, Durability::Synced).await?;
        Ok((entry, projection))
    }

    /// Writes the mode a session's calls run under as a synced `policy` entry off the active head's entry, when the
    /// journal's last record of one says another (a session that never recorded one is in `ask`): what a reopened
    /// session is put back in.
    pub(super) async fn record_mode(
        &mut self,
        seats: &Seats,
        mode: ApprovalMode,
    ) -> Result<(), JournalError> {
        if self.recorded.mode() == mode {
            return Ok(());
        }
        let entry = Entry {
            id: seats.ids.entry(),
            parent: Some(self.journal.tree().active_entry()),
            at: seats.clock.now(),
            body: EntryBody::Policy(PolicyEntry {
                event: PolicyEvent::Mode { mode },
            }),
        };
        self.journal.append(entry, Durability::Synced).await?;
        self.recorded = Recorded::Was(mode);
        Ok(())
    }

    /// The price of the next request on the active path, before any new input.
    fn price(&self) -> Price {
        price::projected(
            self.journal.tree(),
            &self.projection,
            self.requests.tip(),
            &self.requests.cached(self.engine.id()),
            &self.facts,
        )
    }
}

/// The request fields for `engine`: its served model, the sampling fields, and any host-supplied extra fields.
pub(crate) fn fields(
    engine: &EngineId,
    max_tokens: Option<Tokens>,
    temperature: Option<Temperature>,
    reasoning: Reasoning,
    extra: BTreeMap<ExtraField, serde_json::Value>,
) -> Result<RequestFields, WireError> {
    RequestFields {
        max_tokens,
        temperature,
        ..RequestFields::model(engine.served_model.clone())
    }
    .reasoning(reasoning)
    .replace_extras(extra)
}

/// One shared session.
struct Inner {
    /// The session's id.
    id: SessionId,
    /// Primary work folder captured at session open for non-blocking hook inputs (e.g. detached `notify`).
    work_folder: PathBuf,
    /// The harness's seats.
    seats: Arc<Seats>,
    /// The event channel, outside the state's lock.
    events: Channel,
    /// The state, behind its one door.
    door: door::Door,
}

mod command;
mod engine;

pub use command::CommandOutcome;
pub use engine::{Moved, Unrecorded};

/// The state was held by another call.
struct Busy;

/// The state's one door (the module's doc). A call holds the state and a read copies from it, and both try it inside
/// the order of the tries, which nothing outside this module can reach: so of a call and a read that meet, the first
/// to take the order goes first, by rule, and the other finds the state as that one left it. A read leaves it free (a
/// call that meets it waits for its copies); a call leaves it held until its guard drops (a read or call that meets it
/// is [`Busy`]). Two calls: the first holds it, the second is [`Busy`]. Two reads: one after the other.
mod door {
    use std::sync::{Mutex, PoisonError};

    use super::{Busy, State};

    /// The state and the order of its tries.
    pub(super) struct Door {
        /// The state, held by one call at a time; only ever tried, never waited for.
        state: tokio::sync::Mutex<State>,
        /// Orders the tries of `state`: held for one try, or one read's copies, never across an await.
        tries: Mutex<()>,
    }

    impl Door {
        /// A door over `state`, free.
        pub(super) fn new(state: State) -> Self {
            Self {
                state: tokio::sync::Mutex::new(state),
                tries: Mutex::new(()),
            }
        }

        /// The state, held for one call until the guard drops, which gives it back whether the call ends or its
        /// future is dropped; [`Busy`] while another call holds it.
        pub(super) fn hold(&self) -> Result<tokio::sync::MutexGuard<'_, State>, Busy> {
            let _order = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
            self.state.try_lock().map_err(|_held| Busy)
        }

        /// `read` of the state, which is held for it only, inside the order; [`Busy`] while a call holds the state.
        pub(super) fn read<T>(&self, read: impl FnOnce(&State) -> T) -> Result<T, Busy> {
            let _order = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
            let state = self.state.try_lock().map_err(|_held| Busy)?;
            Ok(read(&state))
        }
    }
}

/// An open session (design §6.1): a cloneable handle. The host's UI, an ACP agent and a job runner each hold a clone;
/// calls serialise inside, and a call while a run is on is [`RunError::Busy`], never queued. The session's lock on
/// its journal is held until the last clone, and any run future, is dropped.
#[derive(Clone)]
pub struct Session {
    /// The shared session.
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Session {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Session")
            .field("id", &self.inner.id)
            .finish_non_exhaustive()
    }
}

impl Session {
    /// Makes session `id` with `header` as its root and opens it.
    pub(crate) async fn create(
        seats: &Arc<Seats>,
        id: SessionId,
        header: HeaderEntry,
        engine: Arc<dyn Engine>,
        fields: RequestFields,
        tools: SessionTools,
        sight: Sight,
    ) -> Result<Self, SessionError> {
        let root = Entry {
            id: seats.ids.entry(),
            parent: None,
            at: seats.clock.now(),
            body: EntryBody::Header(header),
        };
        let journal = Journal::create(Arc::clone(&seats.store), id, root)
            .await?
            .with_blobs(seats.blobs.clone());
        let facts = seats.facts_of(engine.id()).await?;
        let state = State::new(
            journal,
            engine,
            fields,
            facts,
            tools,
            sight,
            SessionStartSource::New,
        )?;
        Ok(Self::with(seats, id, state))
    }

    /// Opens session `id`, repairing it, its tools over `work`; a repair is the first event the first reader reads.
    pub(crate) async fn open(
        seats: &Arc<Seats>,
        id: SessionId,
        work: WorkFolder,
    ) -> Result<Self, SessionError> {
        let (journal, repair) = Journal::open_with_blobs(
            Arc::clone(&seats.store),
            seats.blobs.clone(),
            id,
            seats.clock.as_ref(),
            seats.ids.as_ref(),
        )
        .await?;
        let tree = journal.tree();
        // The engine the chat last moved the session onto, else the engine of its last request, when the harness holds it;
        // else the harness's default.
        let engine = tree
            .engine_entry()
            .and_then(|moved| seats.engine(&moved.engine))
            .or_else(|| {
                tree.last_request_engine()
                    .and_then(|last| seats.engine(last))
            })
            .unwrap_or_else(|| seats.default_engine());
        let last_fields = tree.last_request_fields();
        let fields = fields(
            engine.id(),
            last_fields.and_then(|last| last.max_tokens),
            last_fields.and_then(|last| last.temperature),
            last_fields
                .map(RequestFields::reasoning_of)
                .unwrap_or_default(),
            last_fields
                .map(|last| last.extra.clone())
                .unwrap_or_default(),
        )?;
        let sight = seats.sight_of(engine.as_ref());
        let tools = SessionTools::opened(seats.tools.as_ref(), journal.tree(), work, sight);
        let facts = seats.facts_of(engine.id()).await?;
        let state = State::new(
            journal,
            engine,
            fields,
            facts,
            tools,
            sight,
            SessionStartSource::Continue,
        )?;
        let session = Self::with(seats, id, state);
        if !repair.is_clean() {
            session.inner.events.send(repaired(repair));
        }
        Ok(session)
    }

    /// The handle over `state`.
    fn with(seats: &Arc<Seats>, id: SessionId, state: State) -> Self {
        let work_folder = state.hook_work_folder();
        Self {
            inner: Arc::new(Inner {
                id,
                work_folder,
                seats: Arc::clone(seats),
                events: Channel::new(seats.limits.events.get()),
                door: door::Door::new(state),
            }),
        }
    }

    /// The session's id: its journal's name in the store.
    #[must_use]
    pub fn id(&self) -> SessionId {
        self.inner.id
    }

    /// A reader of the session's events (design §12). The first call gets every event since the session was made or
    /// opened, a repair at open among them, up to the ring's capacity; later calls get the events sent from their call
    /// on. A reader that falls behind loses its oldest events and reads [`Event::Lagged`]; the run never waits for it.
    #[must_use]
    pub fn events(&self) -> EventStream {
        self.inner.events.subscribe()
    }

    /// Appends `input` at the active path's end (merged into a user message there, design §3.4) and runs it to its end:
    /// model turns, each answer's calls answered in order, until an answer without calls, a limit or the token.
    ///
    /// # Errors
    ///
    /// [`RunError::Busy`] while another run is on (nothing is written); [`RunError::Engine`],
    /// [`RunError::ContextFull`], [`RunError::Unreadable`], [`RunError::ApprovalTransport`] and
    /// [`RunError::Journal`] when the run fails, after journaling what it wrote and answering every call of the last
    /// answer.
    ///
    /// A prompt that follows an answer the person stopped with text in it first writes a `cut` entry (design §3.1) that
    /// carries what arrived: the request after it lists that text as an assistant message and a note that it was stopped,
    /// joined to the prompt's text. Nothing else carries one ([`crate::entry::CutEntry::carrying`]).
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires, the run ends [`super::Stop::Cancelled`] with what is journaled per state (the module's
    /// table): before a request nothing more; while waiting or streaming a `partial` entry; after an answer its entry,
    /// with its calls answered `cancelled`; while the host is asked, the request withdrawn and the calls `cancelled`;
    /// while a tool runs, its process group ended and the calls `cancelled`. Dropped at any await, nothing more is
    /// written than what had been, a write in flight lands whole, torn or not at all, a host's request is dropped and a
    /// running command's process group is ended; the session's next call (or the next open) repairs the journal before
    /// it runs, a call with a `started` entry settled `interrupted` and never run again. Dropped between a `cut` entry
    /// and the prompt's own entry, the journal ends in the `cut`: the next prompt does not write a second one, and the
    /// request it sends carries that cut.
    pub async fn prompt(
        &self,
        input: UserInput,
        cancel: CancellationToken,
    ) -> Result<RunEnd, RunError> {
        self.run(RunStart::Prompt, Some(input), &cancel).await
    }

    /// Runs on from the active path's end, which must be a `user` or `tool` entry (the path a cancelled, cut or
    /// failed run left): its request is sent again. A `header` after it does not change that: a header adds no message,
    /// so the compaction of a turn left unfinished (design §8) leaves it resumable, and the request sent is the summary
    /// and the kept turn.
    ///
    /// # Errors
    ///
    /// [`RunError::NothingToResume`] for any other end; [`RunError::Busy`]; the errors of [`Session::prompt`].
    ///
    /// # Cancel safety
    ///
    /// As [`Session::prompt`]'s.
    pub async fn resume_run(&self, cancel: CancellationToken) -> Result<RunEnd, RunError> {
        self.run(RunStart::Resume, None, &cancel).await
    }

    /// Asks the session's engine for a summary of the conversation and, when it answers with one, appends one `header`
    /// entry with `why: compaction` at the active path's end (design §8): from then on the request sends the system
    /// text, the summary and the entries from the kept turn on, and the journal keeps every earlier entry. `limit` bounds
    /// the summary's `max_tokens` when set (the smaller of it and the session's own).
    ///
    /// The kept turn is the last one, whole ([`crate::compaction::cut`]), so no call is parted from its result. It is kept
    /// as it stands: a turn that has no answer yet (the path ends in the person's message or in a tool result, as a run
    /// the engine refused as too long leaves it) is the kept turn, and stays unfinished ([`crate::compaction::Kept`]);
    /// the summary covers the turns before it, and its request holds those and the instruction, not the kept turn
    /// ([`crate::compaction::Cut::request`]). After it the path ends in the compaction header, and the next prompt
    /// goes on from there. The request is a run of no model turn: [`Event::RunStarted`] with [`RunStart::Compaction`], a
    /// [`crate::events::Wait::Summary`], [`Event::Compacted`], then [`Event::RunEnded`] with [`super::Stop::Compacted`];
    /// a first answer that was a call with no text, a call written as text, a text too short, or was cut at its length
    /// limit, adds [`Event::SummaryAgain`] and a second `Summary` wait ([`crate::compaction::SummaryTry`]).
    ///
    /// # Errors
    ///
    /// [`RunError::Busy`] while another run is on; [`RunError::NothingToCompact`] and [`RunError::LastTurnAlone`]
    /// before anything is sent; [`RunError::SummaryFailed`], [`RunError::SummaryTooLong`],
    /// [`RunError::SummaryCalled`], [`RunError::SummaryEmpty`], [`RunError::SummaryShort`] and [`RunError::SummaryCut`]
    /// when the summary request gives no summary, the second ask's answer being the one that is named (nothing is
    /// written); [`RunError::Journal`] when the journal fails.
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires the run ends [`super::Stop::Cancelled`] and nothing is written. Dropped at an await, nothing is
    /// written but what a write in flight leaves (whole, torn or absent); the session's next call repairs the journal
    /// as it does after any dropped run.
    pub async fn compact(
        &self,
        limit: Option<Tokens>,
        cancel: CancellationToken,
    ) -> Result<RunEnd, RunError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| RunError::Busy { session })?;
        let seats = self.inner.seats.as_ref();
        self.settle_interrupted(&mut state).await?;
        let cut = match compaction::cut(state.projection.path()) {
            Ok(cut) => cut,
            Err(NoCut::Short) => return Err(RunError::NothingToCompact { session }),
            Err(NoCut::AloneUnfinished) => return Err(RunError::LastTurnAlone { session }),
        };
        self.inner.events.send(Event::RunStarted {
            how: RunStart::Compaction,
            engine: state.engine.id().clone(),
        });
        let ctx = Ctx {
            seats,
            events: &self.inner.events,
        };
        let result = compact::drive(
            &mut state,
            &ctx,
            cut,
            limit,
            CompactTrigger::Manual,
            &cancel,
        )
        .await;
        drop(state);
        self.inner.events.send(match &result {
            Ok(end) => Event::RunEnded {
                stop: end.stop,
                turns: end.turns,
            },
            Err(error) => Event::RunFailed {
                refusal: Refusal::of_run(error),
            },
        });
        result
    }

    /// Runs `session_end` hooks (observe only) for this session.
    ///
    /// Does nothing and does not acquire the session state lock when no `session_end` hooks are configured. Writes
    /// nothing to the journal. Any non-fatal hook failures are emitted as [`Event::Hooked`].
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    ///
    /// # Cancel safety
    ///
    /// Cancelling `cancel` or dropping the returned future stops any running hook process group and leaves the session
    /// and journal untouched.
    pub async fn end_session(
        &self,
        reason: SessionEndReason,
        cancel: CancellationToken,
    ) -> Result<(), SessionError> {
        let hooks = &self.inner.seats.hooks;
        if !hooks.has_hooks(HookEvent::SessionEnd) {
            return Ok(());
        }
        let work_folder = self
            .inner
            .door
            .read(State::hook_work_folder)
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })?;
        let input = SessionEndInput {
            ctx: HookContext {
                session_id: self.inner.id,
                work_folder,
            },
            reason,
        };
        let report = hooks.session_end(&input, &cancel).await;
        for record in report.failures {
            self.inner.events.send(Event::Hooked {
                event: HookEvent::SessionEnd,
                hook: record.hook,
                origin: record.origin,
                tool: None,
                entry: None,
                outcome: HookOutcome::Failed {
                    error: record.failure.kind,
                    detail: record.failure.detail,
                },
            });
        }
        Ok(())
    }

    /// Fires `notify` hooks detached from any turn (non-blocking): used when a turn ends with the terminal unfocused
    /// or when a host asks the person a question. Output is ignored; failures (including timeout) arrive on the
    /// session's event stream as [`Event::Hooked`].
    pub fn notify_detached(&self, kind: NotifyKind, session_name: String, reason: &str) {
        if !self.inner.seats.hooks.has_hooks(HookEvent::Notify) {
            return;
        }
        let input = NotifyInput {
            ctx: HookContext {
                session_id: self.inner.id,
                work_folder: self.inner.work_folder.clone(),
            },
            kind,
            session_name: if session_name.trim().is_empty() {
                self.inner.id.to_string()
            } else {
                session_name
            },
            reason: head_line(reason),
        };
        self.inner
            .events
            .spawn_notify(Arc::clone(&self.inner.seats.hooks), input);
    }

    /// Runs `notify` hooks and awaits their completion (bounded by each hook's short timeout, default 5 s), reporting
    /// any failures on the session's event stream. Used at headless run end before the process exits.
    ///
    /// # Cancel safety
    ///
    /// Cancelling `cancel` or dropping the returned future ends the running notify hook's process group immediately
    /// and leaves the session and journal untouched.
    pub async fn notify(
        &self,
        kind: NotifyKind,
        session_name: String,
        reason: &str,
        cancel: CancellationToken,
    ) {
        let hooks = &self.inner.seats.hooks;
        if !hooks.has_hooks(HookEvent::Notify) {
            return;
        }
        let input = NotifyInput {
            ctx: HookContext {
                session_id: self.inner.id,
                work_folder: self.inner.work_folder.clone(),
            },
            kind,
            session_name: if session_name.trim().is_empty() {
                self.inner.id.to_string()
            } else {
                session_name
            },
            reason: head_line(reason),
        };
        let report = hooks.notify(&input, &cancel).await;
        for record in report.failures {
            self.inner.events.send(Event::Hooked {
                event: HookEvent::Notify,
                hook: record.hook,
                origin: record.origin,
                tool: None,
                entry: None,
                outcome: HookOutcome::Failed {
                    error: record.failure.kind,
                    detail: record.failure.detail,
                },
            });
        }
    }

    /// Makes head `name` at entry `at` and makes it active (design §6.1): the next prompt or resume runs from `at`.
    /// `at` is where the conversation stands whole: a `header`, a `user` entry, an answer without calls, or the
    /// `tool` entry answering its turn's last call. Edit-and-resend branches at [`crate::tree::Tree::edit_point`] of
    /// the user entry and prompts the new text; a retry branches at [`crate::tree::Tree::retry_point`] of the answer
    /// and resumes. One synced `head` entry is appended; no earlier byte is written. Sends [`Event::Branched`].
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on; [`SessionError::HeadExists`] for a name a head has;
    /// [`SessionError::UnknownEntry`]; [`SessionError::NotABranchPoint`]; [`SessionError::Journal`] when the store
    /// fails or `at`'s path is not one this build can send. On an error nothing is written but a repair.
    ///
    /// # Cancel safety
    ///
    /// Dropped while its `head` entry is written, the line lands whole, torn or not at all and the journal is
    /// unsettled: the session's next call reads it again, cuts a torn line and rebuilds on the active head the
    /// journal then names (the old one, or the new one when the line landed whole). Its repair of a run dropped
    /// earlier is idempotent. It takes no token: nothing it does waits on the engine or a person.
    pub async fn branch(&self, at: EntryId, name: HeadName) -> Result<(), SessionError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SessionError::Busy { session })?;
        self.settle_interrupted(&mut state).await?;
        let tree = state.journal.tree();
        if let Some(existing) = tree.head(&name) {
            return Err(SessionError::HeadExists {
                head: name,
                at: existing,
            });
        }
        let Some(kind) = tree.meta(at).map(|meta| meta.kind) else {
            return Err(SessionError::UnknownEntry { session, entry: at });
        };
        if !tree.is_branch_point(at) {
            return Err(SessionError::NotABranchPoint { entry: at, kind });
        }
        let written = state
            .move_head(self.inner.seats.as_ref(), name.clone(), at)
            .await?;
        let price = state.price();
        drop(state);
        self.inner.events.send(Event::Branched {
            head: name,
            at,
            entry: written.id,
            price,
        });
        Ok(())
    }

    /// Makes head `head` active (design §6.1): the next prompt or resume runs on its path. One synced `head` entry is
    /// appended; no earlier byte is written. A switch to the active head writes and sends nothing; any other sends
    /// [`Event::HeadSwitched`].
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on; [`SessionError::UnknownHead`]; [`SessionError::Journal`] when the
    /// store fails or the head's path is not one this build can send. On an error nothing is written but a repair.
    ///
    /// # Cancel safety
    ///
    /// As [`Session::branch`]'s: dropped while its `head` entry is written, the session's next call reads the journal
    /// again and goes on from the head it names.
    pub async fn switch(&self, head: &HeadName) -> Result<(), SessionError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SessionError::Busy { session })?;
        self.settle_interrupted(&mut state).await?;
        let tree = state.journal.tree();
        let Some(to) = tree.head(head) else {
            return Err(SessionError::UnknownHead {
                session,
                head: head.clone(),
            });
        };
        let from = tree.active().clone();
        if from == *head {
            return Ok(());
        }
        let written = state
            .move_head(self.inner.seats.as_ref(), head.clone(), to)
            .await?;
        let price = state.price();
        drop(state);
        self.inner.events.send(Event::HeadSwitched {
            from,
            head: head.clone(),
            to,
            entry: written.id,
            price,
        });
        Ok(())
    }

    /// Records `mode` as the one the session was left in, as a synced `policy` entry, when the journal's last record
    /// says another: a host calls it when the person switches mode, so a session reopened later starts in the mode it was
    /// left in (design §7.3); the run records the mode of each call it judges itself. Writes nothing when the record
    /// already says `mode` (a comparison with what the state keeps, no scan of the journal).
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on (the run records the mode it started a call under itself);
    /// [`SessionError::Journal`] when the store fails.
    ///
    /// # Cancel safety
    ///
    /// As [`Session::branch`]: dropped while its entry is written, the line lands whole, torn or not at all and the
    /// session's next call repairs the journal.
    pub async fn record_mode(&self, mode: ApprovalMode) -> Result<(), SessionError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SessionError::Busy { session })?;
        self.settle_interrupted(&mut state).await?;
        state.record_mode(self.inner.seats.as_ref(), mode).await?;
        Ok(())
    }

    /// The reasoning fields the session's next request carries: what its last request carried when it was opened, or what
    /// the host set since.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a call of the session is running.
    pub fn reasoning(&self) -> Result<Reasoning, SessionError> {
        self.inner
            .door
            .read(|state| state.fields.reasoning_of())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// The render settings (`chat_template_kwargs`) of the active path's last header, as written; `None` when it has
    /// none. A header is never made again, so a host that needs a setting to be there asks the session what it holds.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn render_settings(&self) -> Result<Option<RenderSettings>, SessionError> {
        self.inner
            .door
            .read(|state| {
                state
                    .journal
                    .tree()
                    .active_header()
                    .and_then(|entry| match &entry.body {
                        EntryBody::Header(header) => header.settings.clone(),
                        EntryBody::User(_)
                        | EntryBody::Assistant(_)
                        | EntryBody::Tool(_)
                        | EntryBody::Command(_)
                        | EntryBody::Cut(_)
                        | EntryBody::Note(_)
                        | EntryBody::Hook(_)
                        | EntryBody::Partial(_)
                        | EntryBody::Refused(_)
                        | EntryBody::Empty(_)
                        | EntryBody::Head(_)
                        | EntryBody::Started(_)
                        | EntryBody::Fact(_)
                        | EntryBody::Engine(_)
                        | EntryBody::Inbox(_)
                        | EntryBody::Todo(_)
                        | EntryBody::HookEffect(_)
                        | EntryBody::Policy(_) => None,
                    })
            })
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// Puts the session's requests under `reasoning` from the next one on (the default sends neither `reasoning_effort` nor
    /// `thinking`): what a host that reopens a session with a reasoning ask of its own says, since a reopened session
    /// otherwise carries the one its last request was sent with. Nothing is written: each `assistant` entry records the
    /// fields of its request, so a change is in the journal from the request that carried it.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a call of the session is running; [`SessionError::Wire`] when the reasoning
    /// budget's wire field name collides with one of the session's extra request fields.
    pub fn set_reasoning(&self, reasoning: Reasoning) -> Result<(), SessionError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SessionError::Busy { session })?;
        state.fields = state.fields.clone().try_reasoning(reasoning)?;
        Ok(())
    }

    /// The host-supplied extra top-level JSON request fields carried by every request of this session.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a call of the session is running.
    pub fn extra_fields(&self) -> Result<BTreeMap<ExtraField, serde_json::Value>, SessionError> {
        self.inner
            .door
            .read(|state| state.fields.extra.clone())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// Replaces the host-supplied extra top-level JSON request fields carried by every request from the next run on.
    /// Never enters the prefix digest.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a call of the session is running; [`SessionError::Wire`] when a key collides with
    /// the session's active `budget_field`.
    pub fn set_extra_fields(
        &self,
        extra: BTreeMap<ExtraField, serde_json::Value>,
    ) -> Result<(), SessionError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SessionError::Busy { session })?;
        state.fields = state.fields.clone().replace_extras(extra)?;
        Ok(())
    }

    /// Says whether the session's runs compact their own tool loop when the context fills (design §8, "Inside a run"),
    /// from the next run on: [`Upkeep::Armed`] with the engine's window and the share at which a compaction is due, or
    /// [`Upkeep::Off`], what a session starts with. A host that knows no window, or whose policy is off or stopped,
    /// leaves it off. Nothing is written: a compaction a run makes is its `header` entry.
    ///
    /// # Errors
    ///
    /// [`RunError::Busy`] while a call of the session is running: what a run started then would answer.
    pub fn set_upkeep(&self, upkeep: Upkeep) -> Result<(), RunError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| RunError::Busy { session })?;
        state.upkeep = upkeep;
        Ok(())
    }

    /// Says whether a run the model ends with todo items left asks it once more ([`Nudge::Once`]) or not
    /// ([`Nudge::Off`], what a session starts with), from the next run on. Nothing is written: the nudge a run makes is
    /// its `todo_nudge` note.
    ///
    /// # Errors
    ///
    /// [`RunError::Busy`] while a call of the session is running.
    pub fn set_todo_nudge(&self, nudge: Nudge) -> Result<(), RunError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| RunError::Busy { session })?;
        state.nudge = nudge;
        Ok(())
    }

    /// The todo list on the active path: the last list-changing entry on it, a model's call or a person's edit. O(1).
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on: the run holds the tree.
    pub fn todo(&self) -> Result<TodoList, SessionError> {
        self.inner
            .door
            .read(|state| state.todo.standing().list().clone())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// Applies the person's `edit` to the todo list on the active path and records it as a synced `todo` side entry
    /// that holds the edit and the whole list after it (design §3.1); the list after it. The model is told at the tail
    /// of the next message ([`crate::todo::Due::Edited`]).
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on; [`SessionError::Todo`] for a number the list does not have or a list
    /// over a bound (nothing is written); [`SessionError::Journal`] when the store fails.
    ///
    /// # Cancel safety
    ///
    /// As [`Session::record_mode`]: dropped while its entry is written, the line lands whole, torn or not at all and the
    /// session's next call repairs the journal.
    pub async fn edit_todo(&self, edit: TodoEdit) -> Result<TodoList, SessionError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SessionError::Busy { session })?;
        self.settle_interrupted(&mut state).await?;
        let list = state.todo.standing().list().edited(&edit)?;
        let todo_entry = TodoEntry {
            edit,
            items: list.items(),
        };
        let seats = self.inner.seats.as_ref();
        let entry = Entry {
            id: seats.ids.entry(),
            parent: Some(state.journal.tree().active_entry()),
            at: seats.clock.now(),
            body: EntryBody::Todo(todo_entry.clone()),
        };
        state.journal.append(entry, Durability::Synced).await?;
        state.todo.observe_edit(&todo_entry);
        Ok(list)
    }

    /// Puts the session's runs under a time limit, from the next run on: `Some(deadline)` tells the model the limit in the
    /// run's first note and, once, that a quarter of it is left, by `deadline` notes (design §7.6); `None`, what a session
    /// starts with, tells it nothing. The model has been told nothing of a limit set here, so it is told of each one: set
    /// the same deadline again and its start is told again. What the model was told is kept for the life of the handle and
    /// not journaled, so a session another process opens again is told by its own limit. The host stops the run at the
    /// same [`Deadline`]; the core never cancels one.
    ///
    /// # Errors
    ///
    /// [`RunError::Busy`] while a call of the session is running: what a run started then would answer.
    pub fn set_deadline(&self, deadline: Option<Deadline>) -> Result<(), RunError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| RunError::Busy { session })?;
        state.timing = Timing::of(deadline);
        Ok(())
    }

    /// Attaches `inbox` (design §7.8): from the next turn boundary on, the run delivers the messages that arrive in it as
    /// `message` notes. The journal says which file the session reads and how far: an inbox the session already reads is
    /// attached where the journal left it, and any other is recorded with the position `start` says, so a session opened
    /// again reads on from where it was and never delivers a line twice.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on; [`SessionError::Inbox`] when `start` asks for the file's end and the file
    /// cannot be read; [`SessionError::Journal`] when the store fails.
    ///
    /// # Cancel safety
    ///
    /// As [`Session::branch`]: dropped while its `inbox` entry is written, the line lands whole, torn or not at all and
    /// the session's next call repairs the journal; attach again to take the seat.
    pub async fn attach_inbox(
        &self,
        inbox: Arc<dyn Inbox>,
        start: Start,
    ) -> Result<(), SessionError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| SessionError::Busy { session })?;
        self.settle_interrupted(&mut state).await?;
        state
            .attach_inbox(self.inner.seats.as_ref(), inbox, start)
            .await
    }

    /// What the session's journal records of the mode it was left in ([`Recorded::Never`] for a session that never
    /// recorded one).
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn recorded_mode(&self) -> Result<Recorded, SessionError> {
        self.inner
            .door
            .read(|state| state.recorded)
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// The notes on the path the next request sends, and whether anyone has spoken on it ([`PathNotes`]): what a host
    /// reads to decide which notes are due before a prompt (design §7.6). A path a compaction covers is read from its
    /// kept tail on, so a note the summary stands for is not on it.
    ///
    /// # Errors
    ///
    /// [`RunError::Busy`] while a run is on: a host reads this to settle the notes before it prompts.
    pub fn path_notes(&self) -> Result<PathNotes, RunError> {
        self.inner
            .door
            .read(|state| PathNotes::of(state.projection.told()))
            .map_err(|Busy| RunError::Busy {
                session: self.inner.id,
            })
    }

    /// The session's tree now, with each node's values and the resume card's facts (design §6.1); a copy, so it
    /// stays as read while the session goes on. The state is held only to copy the snapshot; any shed entries are
    /// reloaded from the journal afterwards without holding the session lock.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on: the run holds the tree. [`crate::run::Harness::view_session`] reads
    /// the journal meanwhile. [`SessionError::Journal`] ([`JournalError::EntryUnavailable`]) when a shed entry's
    /// journal line cannot be reloaded.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the session and journal unchanged.
    pub async fn tree(&self) -> Result<TreeView, SessionError> {
        let mut snapshot = self.snapshot()?;
        crate::journal::hydrate_tree_in_place(
            snapshot.store.as_ref(),
            snapshot.session,
            &mut snapshot.tree,
        )
        .await?;
        Ok(
            TreeView::new(snapshot.session, snapshot.tree, Bytes::new(0))
                .map_err(JournalError::from)?,
        )
    }

    /// The price of a request on `target` against what the session's engine holds, under its facts
    /// ([`crate::run::price`]); `None` when `target` is not a branch point. Reloads only `target`'s live projection
    /// window when shed, without holding the session lock.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on; [`SessionError::Journal`] ([`JournalError::EntryUnavailable`]) when
    /// a shed entry on `target`'s live window cannot be reloaded.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the session and journal unchanged.
    pub async fn price(&self, target: EntryId) -> Result<Option<Price>, SessionError> {
        let snapshot = self.snapshot()?;
        Ok(snapshot.price(target).await?)
    }

    /// The price of every branch point of the session's tree ([`crate::run::prices`]), in journal order, reloading any
    /// shed entries from the journal without holding the session lock.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on; [`SessionError::Journal`] ([`JournalError::EntryUnavailable`]) when
    /// a shed entry cannot be reloaded.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the session and journal unchanged.
    pub async fn prices(&self) -> Result<Vec<(EntryId, Price)>, SessionError> {
        let mut snapshot = self.snapshot()?;
        crate::journal::hydrate_tree_in_place(
            snapshot.store.as_ref(),
            snapshot.session,
            &mut snapshot.tree,
        )
        .await?;
        Ok(price::prices(
            &snapshot.tree,
            &snapshot.cached,
            &snapshot.facts,
        ))
    }

    /// Copies of what a read of the state needs, as one state of the journal: the tree (with any inactive entries still
    /// shed), the store handle for on-demand reloads, what the session's engine holds and its facts. The snapshot holds
    /// no handle on the session, so it holds no lock on the journal, and its tree, prices and card are worked out from
    /// it wherever the host likes while the session is dropped, reopened or run.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn snapshot(&self) -> Result<Snapshot, SessionError> {
        self.inner
            .door
            .read(|state| Snapshot {
                session: self.inner.id,
                store: Arc::clone(state.journal.store()),
                tree: state.journal.tree().clone(),
                cached: state.requests.cached(state.engine.id()),
                facts: state.facts.clone(),
            })
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// Whether the session's engine takes images, as it was decided when the session started or opened (the vision
    /// design §d): what a host reads to say why an image is not shown.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn sight(&self) -> Result<Sight, SessionError> {
        self.inner
            .door
            .read(|state| state.sight)
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// The images the next request carries on the active path, and the entry at which the first joins it (what the
    /// chat's meter and compaction policy count).
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn path_images(&self) -> Result<PathImages, SessionError> {
        self.inner
            .door
            .read(|state| state.projection.images())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// The tools the session's header lists that this harness has no tool for, in the header's order: the session keeps
    /// them in the bytes it sends (the header is the session's list, never made again) and a call to one is answered
    /// `unknown_tool`. Empty for a session made now.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn unavailable_tools(&self) -> Result<Vec<String>, SessionError> {
        self.inner
            .door
            .read(|state| state.tools.unavailable().to_vec())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// Every tool the session's header lists, in its order: the tools the session was made with, whatever this harness
    /// has now. Empty for a session that lists none.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn tool_names(&self) -> Result<Vec<String>, SessionError> {
        self.inner
            .door
            .read(|state| state.tools.names().to_vec())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// The tools the header lists that this harness has too, whose bytes in the header are not what the harness's tool
    /// of that name lists now, in the header's order: the model reads the header's description and schema (the header is
    /// never made again) while a call goes to the tool as it is now. Empty for a session made now.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn changed_tools(&self) -> Result<Vec<String>, SessionError> {
        self.inner
            .door
            .read(|state| state.tools.changed().to_vec())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    /// Repairs the journal when the last call did not finish: a run future dropped inside a write, or while a call
    /// waited for its approval or ran, left it unsettled or a call without its `tool` entry (design §3.3: the repair
    /// at the next call). Sends [`Event::JournalRepaired`] when the repair changed anything.
    async fn settle_interrupted(&self, state: &mut State) -> Result<(), JournalError> {
        if state.interrupted() {
            let repair = state.settle(self.inner.seats.as_ref()).await?;
            if !repair.is_clean() {
                self.inner.events.send(repaired(repair));
            }
        }
        Ok(())
    }

    /// One run: the state held, a repair when the last run did not finish, then the turns.
    async fn run(
        &self,
        how: RunStart,
        input: Option<UserInput>,
        cancel: &CancellationToken,
    ) -> Result<RunEnd, RunError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| RunError::Busy { session })?;
        let seats = self.inner.seats.as_ref();
        self.settle_interrupted(&mut state).await?;
        if how == RunStart::Resume {
            // A projection's path holds at least its root header; an empty one fails to project, as here.
            let path = state.projection.path();
            let last = path
                .last()
                .map(|entry| entry.kind())
                .ok_or(JournalError::Path(ProjectionError::NoHeader))?;
            // What the next request ends with decides, and a header adds no message to it: the last entry that is not a
            // header. A path of headers alone ends in the last one, which cannot be resumed.
            let sends = path
                .iter()
                .rev()
                .map(|entry| entry.kind())
                .find(|kind| *kind != Kind::Header)
                .unwrap_or(last);
            if !sends.can_resume() {
                return Err(RunError::NothingToResume { session, last });
            }
        }
        self.inner.events.send(Event::RunStarted {
            how,
            engine: state.engine.id().clone(),
        });
        let ctx = Ctx {
            seats,
            events: &self.inner.events,
        };
        let result = turn::drive(&mut state, &ctx, input, cancel).await;
        drop(state);
        self.inner.events.send(match &result {
            Ok(end) => Event::RunEnded {
                stop: end.stop,
                turns: end.turns,
            },
            Err(error) => Event::RunFailed {
                refusal: Refusal::of_run(error),
            },
        });
        result
    }
}

/// One state of a session's journal, copied out of it ([`Session::snapshot`]): the tree (possibly with inactive
/// entries shed), the store handle for verified on-demand reloads, what the session's engine holds of it, and the
/// engine's facts. It owns its copies and no handle on the session, so it cannot hold the journal's lock: a read built
/// from it, however long it takes and wherever it runs, never keeps a dropped session locked, and the tree, the prices
/// and the card it gives are of one state by construction.
pub struct Snapshot {
    /// The session the copies are of.
    session: SessionId,
    /// The store to reload shed entries from on demand.
    store: Arc<dyn Store>,
    /// The journal's tree as it was copied.
    tree: Tree,
    /// What the session's engine held then.
    cached: Cached,
    /// The engine's facts.
    facts: EngineFacts,
}

impl std::fmt::Debug for Snapshot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Snapshot")
            .field("session", &self.session)
            .field("entries", &self.tree.len())
            .field("resident", &self.tree.resident_len())
            .finish_non_exhaustive()
    }
}

impl Snapshot {
    /// The session the snapshot is of.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    /// The session's resume card, computed in O(1) from tracked tree facts without disk I/O.
    #[must_use]
    pub fn card(&self) -> SessionCard {
        SessionCard::read(self.session, &self.tree, Bytes::new(0))
    }

    /// The copied tree as it stands in memory (entries outside the active projection window may be shed).
    #[must_use]
    pub const fn live_tree(&self) -> &Tree {
        &self.tree
    }

    /// Whether every entry in this snapshot's tree is already resident in memory.
    #[must_use]
    pub fn is_hydrated(&self) -> bool {
        self.tree.is_hydrated()
    }

    /// Reloads every shed entry from the journal store, returning a [`HydratedSnapshot`] whose `tree`, `price`, and
    /// `prices` methods are synchronous and suitable for `spawn_blocking`. Does zero store reads if already hydrated.
    ///
    /// # Errors
    ///
    /// [`JournalError::EntryUnavailable`] when a shed entry's journal line is missing, changed, malformed, or
    /// mismatched; [`JournalError::Store`] on other store failures.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the snapshot and store unchanged.
    pub async fn hydrate(&self) -> Result<HydratedSnapshot, JournalError> {
        let tree =
            crate::journal::hydrate_tree(self.store.as_ref(), self.session, &self.tree).await?;
        Ok(HydratedSnapshot {
            session: self.session,
            tree,
            cached: self.cached.clone(),
            facts: self.facts.clone(),
        })
    }

    /// The tree with each node's values and the resume card's facts, as [`Session::tree`] reads it. Reloads shed
    /// entries from the journal on demand.
    ///
    /// # Errors
    ///
    /// [`JournalError::EntryUnavailable`] or [`JournalError::Store`] if a shed entry cannot be reloaded.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the snapshot and store unchanged.
    pub async fn tree(&self) -> Result<TreeView, JournalError> {
        let tree =
            crate::journal::hydrate_tree(self.store.as_ref(), self.session, &self.tree).await?;
        Ok(TreeView::new(self.session, tree, Bytes::new(0))?)
    }

    /// The price of a request on `target`, as [`Session::price`] reads it; `None` when `target` is not a branch point.
    /// Reloads only `target`'s live projection window when shed.
    ///
    /// # Errors
    ///
    /// [`JournalError::EntryUnavailable`] or [`JournalError::Store`] if a shed entry on `target`'s live window cannot
    /// be reloaded.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the snapshot and store unchanged.
    pub async fn price(&self, target: EntryId) -> Result<Option<Price>, JournalError> {
        let Some(tally) = self.tree.tally_at(target) else {
            return Ok(None);
        };
        let Some((window, _)) =
            crate::journal::load_window(self.store.as_ref(), self.session, &self.tree, target)
                .await?
        else {
            return Ok(None);
        };
        Ok(price::price_window(
            &self.tree,
            window,
            tally,
            &self.cached,
            &self.facts,
        ))
    }

    /// The price of every branch point, in journal order, as [`Session::prices`] reads them. Reloads shed entries on
    /// demand.
    ///
    /// # Errors
    ///
    /// [`JournalError::EntryUnavailable`] or [`JournalError::Store`] if a shed entry cannot be reloaded.
    ///
    /// # Cancel safety
    ///
    /// Read-only; dropping this future leaves the snapshot and store unchanged.
    pub async fn prices(&self) -> Result<Vec<(EntryId, Price)>, JournalError> {
        if self.tree.is_hydrated() {
            return Ok(price::prices(&self.tree, &self.cached, &self.facts));
        }
        let tree =
            crate::journal::hydrate_tree(self.store.as_ref(), self.session, &self.tree).await?;
        Ok(price::prices(&tree, &self.cached, &self.facts))
    }
}

/// A [`Snapshot`] whose tree has been hydrated from its journal ([`Snapshot::hydrate`]), ready for synchronous
/// full-tree reads (`tree`, `price`, `prices`) on a blocking thread.
#[derive(Debug)]
pub struct HydratedSnapshot {
    /// The session the snapshot is of.
    session: SessionId,
    /// The fully hydrated tree.
    tree: Tree,
    /// What the session's engine held then.
    cached: Cached,
    /// The engine's facts.
    facts: EngineFacts,
}

impl HydratedSnapshot {
    /// The session the snapshot is of.
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    /// The full [`TreeView`] over the hydrated tree.
    ///
    /// # Errors
    ///
    /// [`TreeError::EntryShed`] if the tree is not hydrated (never happens for a [`HydratedSnapshot`]).
    pub fn tree(&self) -> Result<TreeView, TreeError> {
        TreeView::new(self.session, self.tree.clone(), Bytes::new(0))
    }

    /// The price of a request on `target`; `None` when `target` is not a branch point.
    #[must_use]
    pub fn price(&self, target: EntryId) -> Option<Price> {
        price::price(&self.tree, target, &self.cached, &self.facts)
    }

    /// The price of every branch point, in journal order.
    #[must_use]
    pub fn prices(&self) -> Vec<(EntryId, Price)> {
        price::prices(&self.tree, &self.cached, &self.facts)
    }
}

/// Which path ends a run can go on from. A method of the enum that lives beside its one caller: a kind added to
/// [`Kind`] stops this build until it is placed here, not silently on the side that cannot resume.
impl Kind {
    /// Whether a path whose last entry is of this kind can be resumed (design §6.1): the input or a tool result is
    /// the end a cancelled, cut or failed run leaves, and the next request is built from it. A note ends a path only
    /// where its run failed or was dropped before the request it was written for: the `limit` note's request, mostly.
    const fn can_resume(self) -> bool {
        match self {
            Self::User | Self::Tool | Self::Note | Self::Hook => true,
            Self::Header
            | Self::Command
            | Self::Cut
            | Self::Assistant
            | Self::Partial
            | Self::Refused
            | Self::Empty
            | Self::Head
            | Self::Started
            | Self::Fact
            | Self::Policy
            | Self::Engine
            | Self::Inbox
            | Self::Todo
            | Self::HookEffect => false,
        }
    }
}

/// The event for a repair.
fn repaired(repair: Repair) -> Event {
    Event::JournalRepaired {
        cut: repair.cut,
        calls: repair.calls,
        blobs_removed: repair.blobs_removed,
    }
}
