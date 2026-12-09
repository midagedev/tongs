//! The turns of one run (design §6.2): render, send with retries, decide, answer the calls, and again.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::calls::Halt;
use super::error::RunError;
use super::input::{RunEnd, Stop, UserInput};
use super::price;
use super::repeats::Repeats;
use super::requests::{ThisRequest, reported};
use super::retry::{self, Next};
use super::session::{Seats, State};
use crate::BoxFuture;
use crate::clock::Clock;
use crate::engine::{
    Answer, Call, CallId, CancellationToken, Completion, Delta, EngineError, ServerError, Sink,
    ToolName,
};
use crate::entry::{
    AssistantEntry, Ended, Entry, EntryBody, Origin, PartialEntry, PolicyEntry, PolicyEvent,
    RefusedEntry, Sent, UserEntry,
};
use crate::events::{Channel, Event, Refusal, TurnEnd, Wait};
use crate::facts::EngineFacts;
use crate::ids::{EntryId, SessionId};
use crate::journal::JournalError;
use crate::outcome::{Prior, Reused, Usage, Verdict};
use crate::projection::ProjectionError;
use crate::store::Durability;
use crate::units::{Millis, Tokens, UnixMillis};
use crate::wire::{ChatRequest, ToolChoice};

/// What a run reads besides its state.
pub(crate) struct Ctx<'a> {
    /// The harness's seats.
    pub(crate) seats: &'a Seats,
    /// The session's events.
    pub(crate) events: &'a Channel,
    /// The session.
    pub(crate) session: SessionId,
}

/// The finish reason of an answer cut at its length limit.
const LENGTH: &str = "length";

/// The context note a run adds when the engine could not read the model's call and not every tool can be forced
/// (design §6.3): one user message, which the next request ends with.
// PIN(2026-12-09): design value, design §6.3 ("else with one context note").
const UNREADABLE_NOTE: &str = "Your last answer held a tool call the server could not read. Call the tool again, \
     with its arguments as one JSON object that matches its schema.";

/// Runs `input` (or the path's end, for a resume) to the run's end.
pub(crate) async fn drive(
    state: &mut State,
    ctx: &Ctx<'_>,
    input: Option<UserInput>,
    cancel: &CancellationToken,
) -> Result<RunEnd, RunError> {
    let mut run = Run {
        state,
        ctx,
        wrote: false,
    };
    let mut last = run.tip_entry()?;
    run.policy_start().await?;
    if let Some(input) = input {
        for part in input.into_parts() {
            last = run.append_path(EntryBody::User(part)).await?;
        }
    }
    let limits = &ctx.seats.limits;
    let mut turns: u32 = 0;
    let mut slips: u32 = 0;
    let mut repeats = Repeats::new(limits.repeats);
    // Whether the last answer was unreadable: the next request is its one retry (design §6.3).
    let mut unreadable = false;
    let mut force = false;
    let stop = loop {
        if cancel.is_cancelled() {
            break Stop::Cancelled;
        }
        if turns >= limits.turns {
            break Stop::TurnLimit;
        }
        turns = turns.saturating_add(1);
        ctx.events.send(Event::TurnStarted { turn: turns });
        let mut fields = run.state.fields.clone();
        if std::mem::take(&mut force) {
            fields.tool_choice = Some(ToolChoice::Required);
        }
        let request = run
            .state
            .projection
            .request(fields)
            .map_err(JournalError::from)?;
        let sent = run.sent(&request);
        let decided = match run.complete(&request, cancel).await {
            Sending::Answered(completion) => {
                run.answered(turns, &request, sent, *completion).await?
            }
            Sending::Failed(error) => {
                let partial = run.partial(turns, sent, &error).await?;
                run.sync().await?;
                if let EngineError::Cancelled { .. } = error {
                    return Ok(RunEnd {
                        stop: Stop::Cancelled,
                        turns,
                        last: partial.unwrap_or(last),
                    });
                }
                return Err(RunError::Engine(error));
            }
            Sending::Unreadable { error, answer } => {
                last = run.refused(turns, sent, answer, &error).await?;
                if std::mem::replace(&mut unreadable, true) {
                    run.sync().await?;
                    return Err(RunError::Unreadable { error });
                }
                if run.state.tools.all_constrainable() {
                    force = true;
                } else {
                    last = run
                        .append_path(EntryBody::User(UserEntry {
                            text: UNREADABLE_NOTE.to_owned(),
                            origin: Origin::Note,
                        }))
                        .await?;
                }
                continue;
            }
            Sending::ContextFull(error) => {
                run.sync().await?;
                return Err(RunError::ContextFull { error });
            }
            Sending::Cancelled => break Stop::Cancelled,
        };
        unreadable = false;
        last = Arc::clone(&decided.entry);
        if decided.calls.is_empty() {
            break if decided.length {
                Stop::Length
            } else {
                Stop::EndTurn
            };
        }
        let calls = run
            .calls(&decided.entry, decided.calls, cancel, &mut repeats)
            .await?;
        last = calls.last;
        match calls.halt {
            Some(Halt::Stop(stop)) => break stop,
            Some(Halt::Fail(error)) => {
                run.sync().await?;
                return Err(error);
            }
            Some(Halt::Turn) | None => {}
        }
        if cancel.is_cancelled() {
            break Stop::Cancelled;
        }
        // A turn whose every call was `unknown_tool` or `bad_arguments` is a slip (design §6.2).
        slips = if calls.usable {
            0
        } else {
            slips.saturating_add(1)
        };
        if slips >= limits.slips {
            break Stop::SlipLimit;
        }
    };
    run.sync().await?;
    Ok(RunEnd { stop, turns, last })
}

/// How sending one request ended.
enum Sending {
    /// The engine answered.
    Answered(Box<Completion>),
    /// The engine refused or failed, after the retries it gets.
    Failed(EngineError),
    /// The engine could not read the model's call (design §6.3).
    Unreadable {
        /// The engine's error, as sent.
        error: ServerError,
        /// What arrived before it.
        answer: Answer,
    },
    /// The engine refused the request as longer than its context.
    ContextFull(ServerError),
    /// The token fired during a retry's wait; nothing more was sent.
    Cancelled,
}

/// An answer journaled, as the loop reads it on.
struct Decided {
    /// Its `assistant` entry.
    entry: Arc<Entry>,
    /// Its calls, in order.
    calls: Vec<Call>,
    /// Whether it ended at its length limit.
    length: bool,
}

/// One run over a session's state.
pub(super) struct Run<'s, 'c> {
    /// The session's state.
    pub(super) state: &'s mut State,
    /// What the run reads besides.
    pub(super) ctx: &'c Ctx<'c>,
    /// Whether the run wrote an entry not yet synced.
    wrote: bool,
}

impl Run<'_, '_> {
    /// The active path's last entry.
    fn tip_entry(&self) -> Result<Arc<Entry>, JournalError> {
        // A projection's path holds at least its root header; an empty one fails to project, as here.
        self.state
            .projection
            .path()
            .last()
            .map(Arc::clone)
            .ok_or(JournalError::Path(ProjectionError::NoHeader))
    }

    /// The active path's last entry's id.
    fn tip(&self) -> EntryId {
        self.state.projection.path().last().map_or_else(
            || self.state.journal.tree().active_entry(),
            |entry| entry.id,
        )
    }

    /// An entry hanging off the tip, made now.
    fn entry(&self, body: EntryBody) -> Entry {
        Entry {
            id: self.ctx.seats.ids.entry(),
            parent: Some(self.tip()),
            at: self.ctx.seats.clock.now(),
            body,
        }
    }

    /// Appends a path entry at the tip and moves the projection and the tally over it.
    async fn append_path(&mut self, body: EntryBody) -> Result<Arc<Entry>, JournalError> {
        self.append_path_as(body, Durability::Written).await
    }

    /// Appends a path entry as [`Run::append_path`] does, with `durability`: a synced append makes every earlier
    /// line durable too.
    pub(super) async fn append_path_as(
        &mut self,
        body: EntryBody,
        durability: Durability,
    ) -> Result<Arc<Entry>, JournalError> {
        let entry = self.entry(body);
        let entry = self.state.journal.append(entry, durability).await?;
        self.wrote = durability == Durability::Written;
        self.state.projection.push(Arc::clone(&entry))?;
        self.state.requests.advance(&entry);
        Ok(entry)
    }

    /// Appends a side entry (`started`, `policy`) off the tip, synced: it and every line before it are durable.
    pub(super) async fn append_side(
        &mut self,
        body: EntryBody,
    ) -> Result<Arc<Entry>, JournalError> {
        let entry = self.entry(body);
        let entry = self.state.journal.append(entry, Durability::Synced).await?;
        self.wrote = false;
        Ok(entry)
    }

    /// Writes the `policy` entry the session's calls run under (design §3.1, §7.5), when it lists tools and its
    /// journal's last start entry says otherwise: the first run, or a harness with another approver or environment.
    async fn policy_start(&mut self) -> Result<(), JournalError> {
        let Some(seat) = &self.ctx.seats.tools else {
            return Ok(());
        };
        if self.state.tools.toolbox().is_none() {
            return Ok(());
        }
        let recorded = self
            .state
            .journal
            .tree()
            .entries()
            .iter()
            .rev()
            .find_map(|entry| {
                if let EntryBody::Policy(policy) = &entry.body
                    && let PolicyEvent::Start { .. } = &policy.event
                {
                    return Some(&policy.event);
                }
                None
            });
        if recorded == Some(&seat.start) {
            return Ok(());
        }
        self.append_side(EntryBody::Policy(PolicyEntry {
            event: seat.start.clone(),
        }))
        .await?;
        Ok(())
    }

    /// Syncs the run's last entry, when it wrote one not yet synced (design §6.2: the run's last entry is synced
    /// however the run ends). An empty synced append is the store's sync of what is already written.
    async fn sync(&mut self) -> Result<(), JournalError> {
        if self.wrote {
            self.ctx
                .seats
                .store
                .append(&self.ctx.session, &[], Durability::Synced)
                .await?;
            self.wrote = false;
        }
        Ok(())
    }

    /// The tokens the engine is predicted to read again for the request the active path sends now: the price's
    /// upper bound (design §4.3), when counts and the reuse fact back one; `None` otherwise, never a guess.
    fn reread_estimate(&self) -> Option<Tokens> {
        let state = &self.state;
        price::projected(
            state.journal.tree(),
            &state.projection,
            state.requests.tip(),
            &state.requests.cached(state.engine.id()),
            &state.facts,
            price::LastPath::Project,
        )
        .reread()
    }

    /// What the journal records of `request`.
    fn sent(&self, request: &ChatRequest) -> Sent {
        Sent {
            digest: request.digest(),
            messages: u32::try_from(request.messages().len()).unwrap_or(u32::MAX),
            engine: self.state.engine.id().clone(),
            fields: request.fields().clone(),
        }
    }

    /// Sends `request`, with the retries design §6.3 gives a refusal before any stream began.
    async fn complete(&self, request: &ChatRequest, cancel: &CancellationToken) -> Sending {
        let seats = self.ctx.seats;
        let engine = Arc::clone(&self.state.engine);
        let mut retried: usize = 0;
        let reread_estimate = self.reread_estimate();
        let limit = first_token_limit(request, &self.state.facts);
        loop {
            let since = seats.clock.now();
            self.ctx.events.send(Event::Waiting {
                wait: Wait::RequestSent {
                    reread_estimate,
                    first_token_limit: limit,
                },
                since,
            });
            let arrived = AtomicBool::new(false);
            let mut sink = Events {
                channel: self.ctx.events,
                clock: seats.clock.as_ref(),
                since,
                first: true,
                arrived: &arrived,
            };
            let call = engine.complete(request, &mut sink, cancel);
            let answered = match limit {
                None => call.await,
                Some(limit) => {
                    first_token_within(call, &arrived, seats.timer.sleep(limit), limit).await
                }
            };
            let error = match answered {
                Ok(completion) => return Sending::Answered(Box::new(completion)),
                Err(error) => error,
            };
            let after = match retry::next(&error, retried, &seats.limits.retries) {
                Next::Retry(after) => after,
                Next::ContextFull(error) => return Sending::ContextFull(error),
                Next::Unreadable(sent) => {
                    return Sending::Unreadable {
                        answer: error.partial().cloned().unwrap_or_default(),
                        error: sent,
                    };
                }
                Next::Fail => return Sending::Failed(error),
            };
            retried = retried.saturating_add(1);
            self.ctx.events.send(Event::Waiting {
                wait: Wait::Retry {
                    attempt: u32::try_from(retried).unwrap_or(u32::MAX),
                    after,
                    why: Refusal::of(&error),
                },
                since: seats.clock.now(),
            });
            if cancel
                .run_until_cancelled(seats.timer.sleep(after))
                .await
                .is_none()
            {
                return Sending::Cancelled;
            }
        }
    }

    /// Journals a completed answer with its verdict (Deciding), and records the request for later floors.
    async fn answered(
        &mut self,
        turn: u32,
        request: &ChatRequest,
        sent: Sent,
        completion: Completion,
    ) -> Result<Decided, RunError> {
        let Completion {
            answer,
            usage,
            cache_refused,
        } = completion;
        let state = &*self.state;
        let verdict = state.requests.verdict(
            &ThisRequest {
                projection: &state.projection,
                messages: sent.messages,
                tree: state.journal.tree(),
            },
            state.engine.id(),
            &state.facts,
            usage.reused,
            cache_refused.as_deref(),
        );
        let tally = state.requests.tip();
        let parent = self.tip();
        let prior = Prior {
            digest: sent.digest,
            messages: sent.messages,
            prompt: reported(usage.reused),
            reasoning_after_user: tally.reasoning_after_user,
            users: tally.users,
        };
        let engine = sent.engine.clone();
        let finish = answer.finish.clone();
        let calls = answer.calls.clone();
        let length = finish.as_deref() == Some(LENGTH);
        let entry = self
            .append_path(EntryBody::Assistant(AssistantEntry {
                answer,
                request: sent,
                usage,
                verdict: verdict.clone(),
            }))
            .await?;
        // The list plus its answer: the chain one message past the request, now that the answer closed it.
        let held = self
            .state
            .projection
            .digest_at(request.messages().len().saturating_add(1));
        self.state.requests.record(&engine, prior, parent, held);
        self.ctx.events.send(Event::TurnEnded {
            turn,
            entry: entry.id,
            end: TurnEnd::Answered { finish },
            usage,
            reread: usage.reused.reread(),
            verdict,
        });
        Ok(Decided {
            entry,
            calls,
            length,
        })
    }

    /// Journals what arrived of an answer that did not finish as a synced `partial` entry, and records the request;
    /// `None` for an error no stream began on, which writes nothing.
    async fn partial(
        &mut self,
        turn: u32,
        sent: Sent,
        error: &EngineError,
    ) -> Result<Option<Arc<Entry>>, RunError> {
        let ended = match error {
            EngineError::Cancelled { .. } => Ended::Cancelled,
            EngineError::StreamCut { .. } => Ended::Cut,
            EngineError::StreamError { error, .. } => Ended::StreamError {
                error: error.clone(),
            },
            EngineError::Malformed { what, .. } => Ended::Malformed { what: what.clone() },
            EngineError::FirstTokenTimeout { waited } => {
                Ended::FirstTokenTimeout { waited: *waited }
            }
            EngineError::Connect { .. } | EngineError::Http { .. } => return Ok(None),
        };
        let answer = error.partial().cloned().unwrap_or_default();
        let tally = self.state.requests.tip();
        let parent = self.tip();
        let prior = Prior {
            digest: sent.digest,
            messages: sent.messages,
            prompt: None,
            reasoning_after_user: tally.reasoning_after_user,
            users: tally.users,
        };
        let engine = sent.engine.clone();
        let entry = self.entry(EntryBody::Partial(PartialEntry {
            request: sent,
            answer,
            ended: ended.clone(),
        }));
        let entry = self.state.journal.append(entry, Durability::Synced).await?;
        self.wrote = false;
        self.state.requests.record(&engine, prior, parent, None);
        self.ctx.events.send(Event::TurnEnded {
            turn,
            entry: entry.id,
            end: TurnEnd::Partial { ended },
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
            reread: None,
            verdict: Verdict::NotReported,
        });
        Ok(Some(entry))
    }
}

impl Run<'_, '_> {
    /// Journals an answer the engine could not read as a `refused` entry, off the path (design §3.1, §6.3), and
    /// records its request; its turn ends [`TurnEnd::Refused`].
    async fn refused(
        &mut self,
        turn: u32,
        sent: Sent,
        answer: Answer,
        error: &ServerError,
    ) -> Result<Arc<Entry>, RunError> {
        let tally = self.state.requests.tip();
        let parent = self.tip();
        let prior = Prior {
            digest: sent.digest,
            messages: sent.messages,
            prompt: None,
            reasoning_after_user: tally.reasoning_after_user,
            users: tally.users,
        };
        let engine = sent.engine.clone();
        let entry = self.entry(EntryBody::Refused(RefusedEntry {
            request: sent,
            answer,
            error: error.clone(),
        }));
        let entry = self
            .state
            .journal
            .append(entry, Durability::Written)
            .await?;
        self.wrote = true;
        self.state.requests.record(&engine, prior, parent, None);
        self.ctx.events.send(Event::TurnEnded {
            turn,
            entry: entry.id,
            end: TurnEnd::Refused {
                error: error.clone(),
            },
            usage: Usage {
                reused: Reused::NotReported,
                completion: None,
            },
            reread: None,
            verdict: Verdict::NotReported,
        });
        Ok(entry)
    }
}

/// The sink a turn streams into: each delta becomes an event, the first preceded by [`Event::FirstToken`].
struct Events<'a> {
    /// The session's events.
    channel: &'a Channel,
    /// The clock seat.
    clock: &'a dyn Clock,
    /// When the request was sent.
    since: UnixMillis,
    /// Whether no delta has come yet.
    first: bool,
    /// Set by the first delta, for the first-token limit, which reads it while the engine holds this sink.
    arrived: &'a AtomicBool,
}

impl Sink for Events<'_> {
    fn delta(&mut self, delta: Delta<'_>) {
        if self.first {
            self.first = false;
            self.arrived.store(true, Ordering::Release);
            let waited = self.clock.now().get().saturating_sub(self.since.get());
            self.channel.send(Event::FirstToken {
                waited: Millis::new(waited),
            });
        }
        self.channel.send(match delta {
            Delta::Text(text) => Event::TextDelta { text: text.into() },
            Delta::Reasoning(text) => Event::ThoughtDelta { text: text.into() },
            Delta::CallStart { index, id, name } => Event::CallStart {
                index,
                id: CallId::new(id),
                name: ToolName::new(name),
            },
            Delta::CallArgs { index, piece } => Event::CallArgs {
                index,
                piece: piece.into(),
            },
        });
    }
}

/// The base of design §6.3's first-token limit, before the time to read the prompt is added.
// PIN(2026-12-09): design §6.3's 30 s.
const FIRST_TOKEN_BASE: Millis = Millis::new(30_000);

/// Design §6.3's first-token limit, when the engine's slowest prefill rate is known: [`FIRST_TOKEN_BASE`] plus the time
/// to read the whole request cold at that rate. A give-up limit may err long, never short, so it does not assume the
/// engine still holds anything, and the request's bytes (header and messages) stand for its tokens: a derived bound,
/// since a byte-level vocabulary never has more tokens than bytes and the template's markup is shorter than the JSON
/// around each message.
fn first_token_limit(request: &ChatRequest, facts: &EngineFacts) -> Option<Millis> {
    let rate = facts.prefill.as_ref()?.value;
    let bytes = request
        .messages()
        .iter()
        .fold(request.header().as_bytes().len(), |sum, message| {
            sum.saturating_add(message.as_bytes().len())
        });
    let read = rate.time(Tokens::new(u64::try_from(bytes).unwrap_or(u64::MAX)));
    Some(Millis::new(
        FIRST_TOKEN_BASE.get().saturating_add(read.get()),
    ))
}

/// `call`'s answer, or [`EngineError::FirstTokenTimeout`] when `timer` (`limit` long) ends before its first delta set
/// `arrived`. The limit bounds only the wait for the first delta; after it the answer streams as long as it takes.
/// Cancel safety: dropped, `call` is dropped with it, as the run drops an engine call.
async fn first_token_within(
    call: BoxFuture<'_, Result<Completion, EngineError>>,
    arrived: &AtomicBool,
    timer: BoxFuture<'_, ()>,
    limit: Millis,
) -> Result<Completion, EngineError> {
    let mut call = call;
    tokio::select! {
        biased;
        answered = &mut call => return answered,
        () = timer => {}
    }
    if arrived.load(Ordering::Acquire) {
        call.await
    } else {
        Err(EngineError::FirstTokenTimeout { waited: limit })
    }
}
