//! The session handle (design §6.1): a cloneable handle over one open journal. Its state sits in a slot that a run
//! takes whole and puts back when it ends or its future is dropped; a call that finds the slot empty is `busy`, never
//! queued. The slot's lock is held only to take or put the state, so no event is ever sent, and no await happens,
//! while a lock is held: events go through the session's channel, which never waits.

use std::sync::{Arc, Mutex, PoisonError};

use super::error::{RunError, SessionError};
use super::harness::{Limits, ToolSeat};
use super::input::{RunEnd, UserInput};
use super::price::{self, Cached, Price};
use super::requests::Requests;
use super::timer::Timer;
use super::tools::SessionTools;
use super::turn::{self, Ctx};
use crate::clock::Clock;
use crate::engine::{CancellationToken, Engine, EngineId};
use crate::entry::{Entry, EntryBody, HeadEntry, HeadName, HeaderEntry, Kind};
use crate::events::{Channel, Event, EventStream, Refusal, RunStart};
use crate::facts::{EngineFacts, Facts};
use crate::ids::{EntryId, Ids, SessionId};
use crate::journal::{Journal, JournalError, Repair};
use crate::projection::Projection;
use crate::store::{Durability, FactStore, Store};
use crate::tree::{Tree, TreeView};
use crate::units::{Bytes, Tokens};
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
    /// Where engines' facts are kept, when anywhere.
    pub(crate) fact_store: Option<Arc<dyn FactStore>>,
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
        facts: EngineFacts,
        tools: SessionTools,
    ) -> Result<Self, JournalError> {
        let projection = Projection::new(journal.tree().path())?;
        let requests = Requests::from_tree(journal.tree());
        Ok(Self {
            journal,
            projection,
            requests,
            engine,
            facts,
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

    /// Reads the journal again and repairs it, then rebuilds what the state keeps from it.
    async fn settle(&mut self, seats: &Seats) -> Result<Repair, JournalError> {
        let repair = self
            .journal
            .settle(seats.clock.as_ref(), seats.ids.as_ref())
            .await?;
        let projection = Projection::new(self.journal.tree().path())?;
        self.rebuild(seats, projection);
        Ok(repair)
    }

    /// Takes `projection`, the active path's, and rebuilds from the journal the requests (whose tip tally follows
    /// the active path) and the tools' gate (whose "always" answers are the journal's).
    fn rebuild(&mut self, seats: &Seats, projection: Projection) {
        self.projection = projection;
        self.requests = Requests::from_tree(self.journal.tree());
        self.tools = SessionTools::opened(
            seats.tools.as_ref(),
            self.journal.tree(),
            self.tools.work().clone(),
        );
    }

    /// Makes head `name` name path entry `to` and active, with a synced `head` entry off the active head's entry,
    /// and rebuilds the state on its path. `to`'s path is projected before anything is written, so a path this build
    /// cannot send is refused with nothing written.
    async fn move_head(
        &mut self,
        seats: &Seats,
        name: HeadName,
        to: EntryId,
    ) -> Result<Arc<Entry>, JournalError> {
        let path = self.journal.tree().path_to(to).unwrap_or_default();
        let projection = Projection::new(path)?;
        let entry = Entry {
            id: seats.ids.entry(),
            parent: Some(self.journal.tree().active_entry()),
            at: seats.clock.now(),
            body: EntryBody::Head(HeadEntry { name, to }),
        };
        let entry = self.journal.append(entry, Durability::Synced).await?;
        self.rebuild(seats, projection);
        Ok(entry)
    }

    /// The price of the next request on the active path, before any new input.
    fn price(&self) -> Price {
        price::projected(
            self.journal.tree(),
            &self.projection,
            self.requests.tip(),
            &self.requests.cached(self.engine.id()),
            &self.facts,
            price::LastPath::Project,
        )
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
        let facts = seats.facts_of(engine.id()).await?;
        let state = State::new(journal, engine, fields, facts, tools)?;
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
        let facts = seats.facts_of(engine.id()).await?;
        let state = State::new(journal, engine, fields, facts, tools)?;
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
        let mut taken = Taken::take(&self.inner.slot);
        let Some(state) = taken.state.as_mut() else {
            return Err(SessionError::Busy { session });
        };
        self.settle_interrupted(state).await?;
        let tree = state.journal.tree();
        if let Some(existing) = tree.head(&name) {
            return Err(SessionError::HeadExists {
                head: name,
                at: existing,
            });
        }
        let Some(kind) = tree.get(at).map(|entry| entry.kind()) else {
            return Err(SessionError::UnknownEntry { session, entry: at });
        };
        if !tree.is_branch_point(at) {
            return Err(SessionError::NotABranchPoint { entry: at, kind });
        }
        let written = state
            .move_head(self.inner.seats.as_ref(), name.clone(), at)
            .await?;
        let price = state.price();
        drop(taken);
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
        let mut taken = Taken::take(&self.inner.slot);
        let Some(state) = taken.state.as_mut() else {
            return Err(SessionError::Busy { session });
        };
        self.settle_interrupted(state).await?;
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
        drop(taken);
        self.inner.events.send(Event::HeadSwitched {
            from,
            head: head.clone(),
            to,
            entry: written.id,
            price,
        });
        Ok(())
    }

    /// The session's tree now, with each node's values and the resume card's facts (design §6.1); a copy, so it
    /// stays as read while the session goes on. The state is held only to copy the tree (O(entries) pointers); the
    /// view is built after, so a prompt from another task meanwhile is not refused. O(entries).
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on: the run holds the tree. [`crate::run::Harness::view_session`] reads
    /// the journal meanwhile.
    pub fn tree(&self) -> Result<TreeView, SessionError> {
        let (tree, _, _) = self.snapshot()?;
        Ok(TreeView::new(self.inner.id, tree, Bytes::new(0)))
    }

    /// The price of a request on `target` against what the session's engine holds, under its facts
    /// ([`crate::run::price`]); `None` when `target` is not a branch point. O(the target's path), after the state is
    /// held only to copy what the price reads, as [`Session::tree`] does.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn price(&self, target: EntryId) -> Result<Option<Price>, SessionError> {
        let (tree, cached, facts) = self.snapshot()?;
        Ok(price::price(&tree, target, &cached, &facts))
    }

    /// The price of every branch point of the session's tree ([`crate::run::prices`]), in journal order, after the
    /// state is held only to copy what the prices read, as [`Session::tree`] does.
    ///
    /// # Errors
    ///
    /// [`SessionError::Busy`] while a run is on.
    pub fn prices(&self) -> Result<Vec<(EntryId, Price)>, SessionError> {
        let (tree, cached, facts) = self.snapshot()?;
        Ok(price::prices(&tree, &cached, &facts))
    }

    /// Copies of what a read of the state needs: the tree, what the session's engine holds and its facts. The slot
    /// is locked for the copies only and the state stays in it.
    fn snapshot(&self) -> Result<(Tree, Cached, EngineFacts), SessionError> {
        let slot = self
            .inner
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let Some(state) = slot.as_ref() else {
            return Err(SessionError::Busy {
                session: self.inner.id,
            });
        };
        Ok((
            state.journal.tree().clone(),
            state.requests.cached(state.engine.id()),
            state.facts.clone(),
        ))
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
        self.settle_interrupted(state).await?;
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
