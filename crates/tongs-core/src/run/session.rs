//! The session handle (design §6.1): a cloneable handle over one open journal. Its state sits in a slot that a run
//! takes whole and puts back when it ends or its future is dropped; a call that finds the slot empty is `busy`, never
//! queued. The slot's lock is held only to take or put the state, so no event is ever sent, and no await happens,
//! while a lock is held: events go through the session's channel, which never waits.

use std::sync::{Arc, Mutex, PoisonError};

use super::error::{RunError, SessionError};
use super::harness::{Limits, ToolSeat};
use super::input::{RunEnd, UserInput};
use super::requests::Requests;
use super::timer::Timer;
use super::tools::SessionTools;
use super::turn::{self, Ctx};
use crate::clock::Clock;
use crate::engine::{CancellationToken, Engine, EngineId};
use crate::entry::{Entry, EntryBody, HeaderEntry, Kind};
use crate::events::{Channel, Event, EventStream, Refusal, RunStart};
use crate::facts::{EngineFacts, Facts};
use crate::ids::{Ids, SessionId};
use crate::journal::{Journal, JournalError, Repair};
use crate::projection::Projection;
use crate::store::Store;
use crate::units::Tokens;
use crate::wire::{RequestFields, Temperature};
use crate::workfolder::WorkFolder;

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
    /// The default engine, also the first of `engines`.
    pub(crate) first: Arc<dyn Engine>,
    /// Every engine.
    pub(crate) engines: Vec<Arc<dyn Engine>>,
    /// The configured facts.
    pub(crate) facts: Facts,
    /// The run's limits.
    pub(crate) limits: Limits,
    /// The tools sessions may list.
    pub(crate) tools: Option<ToolSeat>,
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
}

impl State {
    /// The state of an open journal, read whole once.
    fn new(
        journal: Journal,
        engine: Arc<dyn Engine>,
        fields: RequestFields,
        facts: &Facts,
        tools: SessionTools,
    ) -> Result<Self, JournalError> {
        let projection = Projection::new(journal.tree().path())?;
        let requests = Requests::from_tree(journal.tree());
        Ok(Self {
            facts: facts.get(engine.id()).clone(),
            journal,
            projection,
            requests,
            engine,
            fields,
            tools,
        })
    }

    /// Whether the last run's future was dropped before the journal was whole again: inside a write (the journal is
    /// unsettled), or while a call of the path's last answer had no `tool` entry yet (waiting for its approval or
    /// running).
    fn interrupted(&self) -> bool {
        self.journal.is_unsettled() || self.projection.waiting().is_some()
    }

    /// Reads the journal again and repairs it, then rebuilds the projection, the requests and the tools' gate (whose
    /// "always" answers are the journal's) from it.
    async fn settle(&mut self, seats: &Seats) -> Result<Repair, JournalError> {
        let repair = self
            .journal
            .settle(seats.clock.as_ref(), seats.ids.as_ref())
            .await?;
        self.projection = Projection::new(self.journal.tree().path())?;
        self.requests = Requests::from_tree(self.journal.tree());
        self.tools = SessionTools::opened(
            seats.tools.as_ref(),
            self.journal.tree(),
            self.tools.work().clone(),
        );
        Ok(repair)
    }
}

/// The request fields for `engine`: its served model, and the sampling fields given.
pub(crate) fn fields(
    engine: &EngineId,
    max_tokens: Option<Tokens>,
    temperature: Option<Temperature>,
) -> RequestFields {
    RequestFields {
        max_tokens,
        temperature,
        ..RequestFields::model(engine.served_model.clone())
    }
}

/// One shared session.
struct Inner {
    /// The session's id.
    id: SessionId,
    /// The harness's seats.
    seats: Arc<Seats>,
    /// The event channel, outside the state's lock.
    events: Channel,
    /// The state while no run holds it.
    slot: Mutex<Option<State>>,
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
    ) -> Result<Self, SessionError> {
        let root = Entry {
            id: seats.ids.entry(),
            parent: None,
            at: seats.clock.now(),
            body: EntryBody::Header(header),
        };
        let journal = Journal::create(Arc::clone(&seats.store), id, root).await?;
        let state = State::new(journal, engine, fields, &seats.facts, tools)?;
        Ok(Self::with(seats, id, state))
    }

    /// Opens session `id`, repairing it, its tools over `work`; a repair is the first event the first reader reads.
    pub(crate) async fn open(
        seats: &Arc<Seats>,
        id: SessionId,
        work: WorkFolder,
    ) -> Result<Self, SessionError> {
        let (journal, repair) = Journal::open(
            Arc::clone(&seats.store),
            id,
            seats.clock.as_ref(),
            seats.ids.as_ref(),
        )
        .await?;
        let tree = journal.tree();
        let engine = Requests::from_tree(tree)
            .last_engine()
            .and_then(|last| seats.engine(last))
            .unwrap_or_else(|| Arc::clone(&seats.first));
        let last_fields = tree
            .entries()
            .iter()
            .rev()
            .find_map(|entry| match &entry.body {
                EntryBody::Assistant(assistant) => Some(&assistant.request.fields),
                EntryBody::Partial(partial) => Some(&partial.request.fields),
                EntryBody::Refused(refused) => Some(&refused.request.fields),
                EntryBody::Header(_)
                | EntryBody::User(_)
                | EntryBody::Tool(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Policy(_) => None,
            });
        let fields = fields(
            engine.id(),
            last_fields.and_then(|last| last.max_tokens),
            last_fields.and_then(|last| last.temperature),
        );
        let tools = SessionTools::opened(seats.tools.as_ref(), journal.tree(), work);
        let state = State::new(journal, engine, fields, &seats.facts, tools)?;
        let session = Self::with(seats, id, state);
        if !repair.is_clean() {
            session.inner.events.send(repaired(repair));
        }
        Ok(session)
    }

    /// The handle over `state`.
    fn with(seats: &Arc<Seats>, id: SessionId, state: State) -> Self {
        Self {
            inner: Arc::new(Inner {
                id,
                seats: Arc::clone(seats),
                events: Channel::new(seats.limits.events.get()),
                slot: Mutex::new(Some(state)),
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
    /// # Cancel safety
    ///
    /// When `cancel` fires, the run ends [`super::Stop::Cancelled`] with what is journaled per state (the module's
    /// table): before a request nothing more; while waiting or streaming a `partial` entry; after an answer its entry,
    /// with its calls answered `cancelled`; while the host is asked, the request withdrawn and the calls `cancelled`;
    /// while a tool runs, its process group ended and the calls `cancelled`. Dropped at any await, nothing more is
    /// written than what had been, a write in flight lands whole, torn or not at all, a host's request is dropped and a
    /// running command's process group is ended; the session's next call (or the next open) repairs the journal before
    /// it runs, a call with a `started` entry settled `interrupted` and never run again.
    pub async fn prompt(
        &self,
        input: UserInput,
        cancel: CancellationToken,
    ) -> Result<RunEnd, RunError> {
        self.run(RunStart::Prompt, Some(input), &cancel).await
    }

    /// Runs on from the active path's end, which must be a `user` or `tool` entry (the path a cancelled, cut or
    /// failed run left): its request is sent again.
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

    /// One run: the state taken from the slot, a repair when the last run did not finish, then the turns.
    async fn run(
        &self,
        how: RunStart,
        input: Option<UserInput>,
        cancel: &CancellationToken,
    ) -> Result<RunEnd, RunError> {
        let session = self.inner.id;
        let mut taken = Taken::take(&self.inner.slot);
        let Some(state) = taken.state.as_mut() else {
            return Err(RunError::Busy { session });
        };
        let seats = self.inner.seats.as_ref();
        // A run future dropped inside a write, or while a call waited for its approval or ran, left the journal
        // unsettled or a call without its `tool` entry (design §3.3: the repair at the next call).
        if state.interrupted() {
            let repair = state.settle(seats).await?;
            if !repair.is_clean() {
                self.inner.events.send(repaired(repair));
            }
        }
        if how == RunStart::Resume {
            let last = state
                .projection
                .path()
                .last()
                .map_or(Kind::Header, |entry| entry.kind());
            if !matches!(last, Kind::User | Kind::Tool) {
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
            session,
        };
        let result = turn::drive(state, &ctx, input, cancel).await;
        drop(taken);
        self.inner.events.send(match &result {
            Ok(end) => Event::RunEnded {
                stop: end.stop,
                turns: end.turns,
            },
            Err(error) => Event::RunFailed {
                refusal: Refusal::of(error),
            },
        });
        result
    }
}

/// The state taken out of the slot for one run. Dropped, at the run's end or with its future, it puts the state back;
/// a run dropped inside a write leaves its journal unsettled, so the next run reads the journal again first.
struct Taken<'a> {
    /// The slot it came from.
    slot: &'a Mutex<Option<State>>,
    /// The state; `None` when a run held it, and then nothing is put back.
    state: Option<State>,
}

impl<'a> Taken<'a> {
    /// Takes the state; it is `None` while a run holds it.
    fn take(slot: &'a Mutex<Option<State>>) -> Self {
        let state = slot.lock().unwrap_or_else(PoisonError::into_inner).take();
        Self { slot, state }
    }
}

impl Drop for Taken<'_> {
    fn drop(&mut self) {
        if let Some(state) = self.state.take() {
            *self.slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(state);
        }
    }
}

/// The event for a repair.
fn repaired(repair: Repair) -> Event {
    Event::JournalRepaired {
        cut: repair.cut,
        calls: repair.calls,
    }
}
