use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use super::check;
use super::compact;
use super::counting::Countings;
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
use crate::compaction::{self, Cut, Fitted, Fitting, Kept, Line, NoCut, Part, SummaryTry, Upkeep};
use crate::engine::{CancellationToken, Engine, EngineId, ReleaseError, Released};
use crate::entry::{
    Entry, EntryBody, HeadEntry, HeadName, HeaderEntry, Kind, PolicyEntry, PolicyEvent, TodoEntry,
};
use crate::events::{Channel, Event, EventStream, HookOutcome, Refusal, RunStart};
use crate::facts::{EngineFacts, Facts};
use crate::hooks::{
    CompactTrigger, HookContext, HookEvent, Hooks, NotifyInput, NotifyKind, SessionEndInput,
    SessionEndReason, SessionStartSource, head_line,
};
use crate::ids::{CacheKey, EntryId, Ids, SessionId};
use crate::image::ImageRoom;
use crate::inbox::{Inbox, Start};
use crate::journal::{Journal, JournalError, Repair};
use crate::projection::{PathImages, Projection, ProjectionError};
use crate::sight::Sight;
use crate::store::{BlobStore, Durability, FactStore, Store};
use crate::todo::{Nudge, TodoEdit, TodoList, TodoTracker};
use crate::tools::{ApprovalMode, Jobs, JobsLeft, Recorded, recorded_mode};
use crate::tree::{
    ActiveWindow, FLAG_CHECK_RELEVANT, FLAG_POLICY_ALWAYS, FLAG_TODO_RELEVANT, SessionCard, Tree,
    TreeError, TreeView,
};
use crate::units::{Bytes, Tokens};
use crate::wire::{ExtraField, Reasoning, RenderSettings, RequestFields, Temperature, WireError};
use crate::workfolder::WorkFolder;

pub(crate) struct Engines {
    pub(crate) first: Arc<dyn Engine>,
    pub(crate) all: Vec<Arc<dyn Engine>>,
    pub(crate) facts: Facts,
    pub(crate) vision: BTreeMap<EngineId, bool>,
}

pub(crate) struct Seats {
    pub(crate) store: Arc<dyn Store>,
    pub(crate) ids: Arc<dyn Ids>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) timer: Arc<dyn Timer>,
    pub(crate) jitter: Arc<dyn Jitter>,
    pub(crate) engines: std::sync::RwLock<Engines>,
    pub(crate) fact_store: Option<Arc<dyn FactStore>>,
    pub(crate) blobs: Option<Arc<dyn BlobStore>>,
    pub(crate) limits: Limits,
    pub(crate) tools: Option<ToolSeat>,
    pub(crate) hooks: Arc<dyn Hooks>,
}

pub(crate) struct State {
    pub(crate) journal: Journal,
    pub(crate) projection: Projection,
    pub(crate) requests: Requests,
    pub(crate) engine: Arc<dyn Engine>,
    pub(crate) facts: EngineFacts,
    pub(crate) fields: RequestFields,
    pub(crate) tools: SessionTools,
    pub(crate) sight: Sight,
    pub(crate) recorded: Recorded,
    pub(crate) inbox: Wiring,
    pub(crate) upkeep: Upkeep,
    pub(crate) window: Option<Tokens>,
    pub(crate) countings: Countings,
    pub(crate) timing: Timing,
    pub(crate) nudge: Nudge,
    pub(crate) jobs_nudge: bool,
    pub(crate) todo: TodoTracker,
    pub(crate) checks: check::Record,
    pub(crate) start_hook: Option<SessionStartSource>,
    pub(crate) cache_key: CacheKey,
    pub(crate) shown: ImageRoom,
}

impl State {
    pub(super) fn window(&self) -> Option<Tokens> {
        self.window.or(match self.upkeep {
            Upkeep::Armed(line) => Some(line.window()),
            Upkeep::Off => None,
        })
    }

    pub(super) fn fitted(&self, cut: Cut, line: Line, last: Option<Tokens>) -> Option<Fitted> {
        let fitting = Fitting {
            path: self.projection.path(),
            uncounted: Some(last.unwrap_or_else(|| line.window())),
            line: line.at(),
            window: line.window(),
            limit: line.limit(),
        };
        fitting.of(cut, |part| self.weight(part))
    }

    fn fitted_when_known(&self, cut: Cut, limit: Option<Tokens>) -> (Cut, Option<Tokens>) {
        let fitted = self.window().zip(limit).and_then(|(window, limit)| {
            let fitting = Fitting {
                path: self.projection.path(),
                uncounted: None,
                line: window,
                window,
                limit,
            };
            fitting.of(cut, |part| self.weight(part))
        });
        fitted.map_or((cut, limit), |fitted| (fitted.cut, Some(fitted.limit)))
    }

    fn weight(&self, part: Part) -> Option<usize> {
        let fields = self.fields.clone();
        let request = match part {
            Part::Head | Part::Whole => self.projection.request(fields).ok()?,
            Part::Before(tail_start) => {
                let cut = Cut {
                    tail_start,
                    summarized: 0,
                    kept: Kept::Round,
                };
                let images = self.journal.tree().images();
                self.projection
                    .summary_request(&cut, images, fields, SummaryTry::First, &[])
                    .ok()?
            }
        };
        Some(match part {
            Part::Head => request.head_weight(),
            Part::Whole | Part::Before(_) => request.weight(),
        })
    }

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
        let cache_key = CacheKey::of(journal.session(), journal.tree().root_id());
        let shown = ImageRoom::answered(projection.path());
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
            window: None,
            countings: Countings::default(),
            timing: Timing::Open,
            nudge: Nudge::Off,
            jobs_nudge: false,
            todo,
            checks,
            start_hook: Some(start_hook),
            cache_key,
            shown,
        })
    }

    pub(crate) fn hook_work_folder(&self) -> PathBuf {
        self.tools.base_work().start().map_or_else(
            || PathBuf::from("."),
            |folder| PathBuf::from(folder.as_str()),
        )
    }

    fn interrupted(&self) -> bool {
        self.journal.is_unsettled() || self.projection.waiting().is_some()
    }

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
            self.engine.context_window(),
        );
        self.todo = TodoTracker::from_active(self.journal.tree());
        self.checks = check::Record::from_active(self.journal.tree());
        self.journal.shed_inactive();
        Ok(repair)
    }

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
            self.engine.context_window(),
        );
        self.todo = next_todo;
        self.checks = next_checks;
        Ok(entry)
    }

    async fn write_head_move(
        &mut self,
        seats: &Seats,
        name: HeadName,
        to: EntryId,
        window: ActiveWindow,
    ) -> Result<(Arc<Entry>, Projection), JournalError> {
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

pub(crate) fn fields(
    engine: &EngineId,
    max_tokens: Option<Tokens>,
    temperature: Option<Temperature>,
    reasoning: Reasoning,
    extra: BTreeMap<ExtraField, serde_json::Value>,
) -> Result<RequestFields, WireError> {
    let mut fields = RequestFields::model(engine.served_model.clone());
    fields.max_tokens = max_tokens;
    fields.temperature = temperature;
    fields.reasoning(reasoning).replace_extras(extra)
}

struct Inner {
    id: SessionId,
    work_folder: PathBuf,
    seats: Arc<Seats>,
    events: Channel,
    door: door::Door,
}

mod command;
mod engine;

pub use command::CommandOutcome;
pub use engine::{Moved, Unrecorded};

struct Busy;

mod door {
    use std::sync::{Mutex, PoisonError};

    use super::{Busy, State};

    pub(super) struct Door {
        state: tokio::sync::Mutex<State>,
        tries: Mutex<()>,
    }

    impl Door {
        pub(super) fn new(state: State) -> Self {
            Self {
                state: tokio::sync::Mutex::new(state),
                tries: Mutex::new(()),
            }
        }

        pub(super) fn hold(&self) -> Result<tokio::sync::MutexGuard<'_, State>, Busy> {
            let _order = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
            self.state.try_lock().map_err(|_held| Busy)
        }

        pub(super) fn read<T>(&self, read: impl FnOnce(&State) -> T) -> Result<T, Busy> {
            let _order = self.tries.lock().unwrap_or_else(PoisonError::into_inner);
            let state = self.state.try_lock().map_err(|_held| Busy)?;
            Ok(read(&state))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndHooks {
    Ended,
    Cut,
}

#[derive(Clone)]
pub struct Session {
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

    pub(crate) async fn open(
        seats: &Arc<Seats>,
        id: SessionId,
        work: WorkFolder,
    ) -> Result<Self, SessionError> {
        let work = seats.logged(work, &id);
        let (journal, repair) = Journal::open_with_blobs(
            Arc::clone(&seats.store),
            seats.blobs.clone(),
            id,
            seats.clock.as_ref(),
            seats.ids.as_ref(),
        )
        .await?;
        let tree = journal.tree();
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
                .map(|last| last.extra_fields().clone())
                .unwrap_or_default(),
        )?;
        let sight = seats.sight_of(engine.as_ref());
        let tools = SessionTools::opened(
            seats.tools.as_ref(),
            journal.tree(),
            work,
            sight,
            engine.context_window(),
        );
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

    #[must_use]
    pub fn id(&self) -> SessionId {
        self.inner.id
    }

    #[must_use]
    pub fn events(&self) -> EventStream {
        self.inner.events.subscribe()
    }

    pub async fn prompt(
        &self,
        input: UserInput,
        cancel: CancellationToken,
    ) -> Result<RunEnd, RunError> {
        self.run(RunStart::Prompt, Some(input), &cancel).await
    }

    pub async fn wake(&self, cancel: CancellationToken) -> Option<Result<RunEnd, RunError>> {
        if self.jobs()?.news(self.inner.id) == 0 {
            return None;
        }
        Some(
            self.run(RunStart::Prompt, Some(UserInput::woken()), &cancel)
                .await,
        )
    }

    pub async fn resume_run(&self, cancel: CancellationToken) -> Result<RunEnd, RunError> {
        self.run(RunStart::Resume, None, &cancel).await
    }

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
        let cut = match compaction::unread_round_or_turn_cut(state.projection.path()) {
            Ok(cut) => cut,
            Err(NoCut::Short) => return Err(RunError::NothingToCompact { session }),
            Err(NoCut::AloneUnfinished) => return Err(RunError::LastTurnAlone { session }),
        };
        let (cut, limit) = state.fitted_when_known(cut, limit);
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

    #[must_use]
    pub fn jobs(&self) -> Option<Arc<Jobs>> {
        self.inner
            .seats
            .tools
            .as_ref()
            .map(|seat| Arc::clone(seat.set.jobs()))
    }

    pub async fn end_session(
        &self,
        reason: SessionEndReason,
        cancel: CancellationToken,
    ) -> (JobsLeft, Result<EndHooks, SessionError>) {
        let hooked = self.end_hooks(reason, cancel).await;
        let left = match &self.inner.seats.tools {
            Some(seat) => seat.set.jobs().end(self.inner.id).await,
            None => JobsLeft::default(),
        };
        (left, hooked)
    }

    pub async fn release_cache(
        &self,
        within: std::time::Duration,
    ) -> Result<Released, ReleaseError> {
        let state = self.inner.door.hold().map_err(|Busy| ReleaseError::Busy)?;
        if !state.engine.releases_cache() {
            return Err(ReleaseError::NotOffered);
        }
        let released = state.engine.release_cache(state.cache_key, within).await;
        drop(state);
        released
    }

    async fn end_hooks(
        &self,
        reason: SessionEndReason,
        cancel: CancellationToken,
    ) -> Result<EndHooks, SessionError> {
        let hooks = &self.inner.seats.hooks;
        if !hooks.has_hooks(HookEvent::SessionEnd) {
            return Ok(EndHooks::Ended);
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
        let ended = if cancel.is_cancelled() {
            EndHooks::Cut
        } else {
            EndHooks::Ended
        };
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
        Ok(ended)
    }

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

    pub fn reasoning(&self) -> Result<Reasoning, SessionError> {
        self.inner
            .door
            .read(|state| state.fields.reasoning_of())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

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

    pub fn extra_fields(&self) -> Result<BTreeMap<ExtraField, serde_json::Value>, SessionError> {
        self.inner
            .door
            .read(|state| state.fields.extra_fields().clone())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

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

    pub fn set_window(&self, window: Option<Tokens>) -> Result<(), RunError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| RunError::Busy { session })?;
        state.window = window;
        Ok(())
    }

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

    pub fn wakes_on_jobs(&self) {
        if let Some(jobs) = self.jobs() {
            jobs.wakes(self.inner.id);
        }
    }

    pub fn nudge_jobs(&self) -> Result<(), RunError> {
        let session = self.inner.id;
        let mut state = self
            .inner
            .door
            .hold()
            .map_err(|Busy| RunError::Busy { session })?;
        state.jobs_nudge = true;
        Ok(())
    }

    pub fn todo(&self) -> Result<TodoList, SessionError> {
        self.inner
            .door
            .read(|state| state.todo.standing().list().clone())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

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

    pub fn recorded_mode(&self) -> Result<Recorded, SessionError> {
        self.inner
            .door
            .read(|state| state.recorded)
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    pub fn path_notes(&self) -> Result<PathNotes, RunError> {
        self.inner
            .door
            .read(|state| PathNotes::of(state.projection.told()))
            .map_err(|Busy| RunError::Busy {
                session: self.inner.id,
            })
    }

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

    pub async fn price(&self, target: EntryId) -> Result<Option<Price>, SessionError> {
        let snapshot = self.snapshot()?;
        Ok(snapshot.price(target).await?)
    }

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

    pub fn sight(&self) -> Result<Sight, SessionError> {
        self.inner
            .door
            .read(|state| state.sight)
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    pub fn path_images(&self) -> Result<PathImages, SessionError> {
        self.inner
            .door
            .read(|state| state.projection.images())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    pub fn unavailable_tools(&self) -> Result<Vec<String>, SessionError> {
        self.inner
            .door
            .read(|state| state.tools.unavailable().to_vec())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    pub fn tool_names(&self) -> Result<Vec<String>, SessionError> {
        self.inner
            .door
            .read(|state| state.tools.names().to_vec())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    pub fn changed_tools(&self) -> Result<Vec<String>, SessionError> {
        self.inner
            .door
            .read(|state| state.tools.changed().to_vec())
            .map_err(|Busy| SessionError::Busy {
                session: self.inner.id,
            })
    }

    async fn settle_interrupted(&self, state: &mut State) -> Result<(), JournalError> {
        if state.interrupted() {
            let repair = state.settle(self.inner.seats.as_ref()).await?;
            if !repair.is_clean() {
                self.inner.events.send(repaired(repair));
            }
        }
        Ok(())
    }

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
            let path = state.projection.path();
            let last = path
                .last()
                .map(|entry| entry.kind())
                .ok_or(JournalError::Path(ProjectionError::NoHeader))?;
            // WHY: what the next request ends with decides, and a header adds no message to it: the last entry that is not a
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

pub struct Snapshot {
    session: SessionId,
    store: Arc<dyn Store>,
    tree: Tree,
    cached: Cached,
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
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    #[must_use]
    pub fn card(&self) -> SessionCard {
        SessionCard::read(self.session, &self.tree, Bytes::new(0))
    }

    #[must_use]
    pub const fn live_tree(&self) -> &Tree {
        &self.tree
    }

    #[must_use]
    pub fn is_hydrated(&self) -> bool {
        self.tree.is_hydrated()
    }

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

    pub async fn tree(&self) -> Result<TreeView, JournalError> {
        let tree =
            crate::journal::hydrate_tree(self.store.as_ref(), self.session, &self.tree).await?;
        Ok(TreeView::new(self.session, tree, Bytes::new(0))?)
    }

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

    pub async fn prices(&self) -> Result<Vec<(EntryId, Price)>, JournalError> {
        if self.tree.is_hydrated() {
            return Ok(price::prices(&self.tree, &self.cached, &self.facts));
        }
        let tree =
            crate::journal::hydrate_tree(self.store.as_ref(), self.session, &self.tree).await?;
        Ok(price::prices(&tree, &self.cached, &self.facts))
    }
}

#[derive(Debug)]
pub struct HydratedSnapshot {
    session: SessionId,
    tree: Tree,
    cached: Cached,
    facts: EngineFacts,
}

impl HydratedSnapshot {
    #[must_use]
    pub const fn session(&self) -> SessionId {
        self.session
    }

    pub fn tree(&self) -> Result<TreeView, TreeError> {
        TreeView::new(self.session, self.tree.clone(), Bytes::new(0))
    }

    #[must_use]
    pub fn price(&self, target: EntryId) -> Option<Price> {
        price::price(&self.tree, target, &self.cached, &self.facts)
    }

    #[must_use]
    pub fn prices(&self) -> Vec<(EntryId, Price)> {
        price::prices(&self.tree, &self.cached, &self.facts)
    }
}

impl Kind {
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

fn repaired(repair: Repair) -> Event {
    Event::JournalRepaired {
        cut: repair.cut,
        calls: repair.calls,
        blobs_removed: repair.blobs_removed,
    }
}
