//! The turns of one run (design §6.2): render, send with retries, decide, answer the calls, and again.
//!
//! The loop's state between two requests is explicit: what the next request is ([`Ask`]: a fresh one, or the one
//! retry of an unreadable answer), how many turns in a row slipped ([`Slips`]), the repeat rule's streak
//! ([`Repeats`]) and the run's last entry. The run's closing sync is one step after the loop, on every way out of it
//! ([`Run::end`]), and the journal knows whether a line waits for it.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use super::calls::{Answering, Halt, Open, TurnCalls};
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
use crate::ids::EntryId;
use crate::journal::JournalError;
use crate::outcome::{Prior, Reused, Usage, Verdict};
use crate::projection::ProjectionError;
use crate::store::Durability;
use crate::units::{Millis, Tokens, UnixMillis};
use crate::wire::{ChatRequest, RequestFields, ToolChoice};

/// What a run reads besides its state.
pub(crate) struct Ctx<'a> {
    /// The harness's seats.
    pub(crate) seats: &'a Seats,
    /// The session's events.
    pub(crate) events: &'a Channel,
}

/// The finish reason of an answer cut at its length limit.
const LENGTH: &str = "length";

/// The context note a run adds when the engine could not read the model's call and not every tool can be forced
/// (design §6.3): one user message, which the next request ends with.
// PIN(2026-12-09): design value, design §6.3 ("else with one context note").
const UNREADABLE_NOTE: &str = "Your last answer held a tool call the server could not read. Call the tool again, \
     with its arguments as one JSON object that matches its schema.";

/// Runs `input` (or the path's end, for a resume) to the run's end, then syncs the journal: however the run ends, its
/// last entry is durable (design §3.3).
pub(crate) async fn drive(
    state: &mut State,
    ctx: &Ctx<'_>,
    input: Option<UserInput>,
    cancel: &CancellationToken,
) -> Result<RunEnd, RunError> {
    let mut run = Run { state, ctx };
    let ended = run.turns(input, cancel).await;
    run.end(ended).await
}

/// What the next request is (design §6.3): the loop's one state between two requests that decides what it sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ask {
    /// The run's first request, or one after a readable answer.
    Fresh,
    /// The one retry of an unreadable answer.
    Retry(Retry),
}

/// How the one retry of an unreadable answer goes (design §6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Retry {
    /// With `tool_choice: "required"`: every tool can be forced (§7.2).
    Forced,
    /// After the context note, which the path ends with: not every tool can be forced.
    Noted,
}

impl Ask {
    /// The fields the request goes with: the session's `fields`, with a call required for the forced retry.
    fn fields(self, fields: RequestFields) -> RequestFields {
        match self {
            Self::Fresh | Self::Retry(Retry::Noted) => fields,
            Self::Retry(Retry::Forced) => {
                let mut fields = fields;
                fields.tool_choice = Some(ToolChoice::Required);
                fields
            }
        }
    }

    /// The retry an unreadable answer to this request gets: forced when every tool can be constrained
    /// (`all_constrainable`), else noted; `None` when this request was the retry, whose unreadable answer ends the run.
    const fn after_unreadable(self, all_constrainable: bool) -> Option<Retry> {
        match self {
            Self::Fresh if all_constrainable => Some(Retry::Forced),
            Self::Fresh => Some(Retry::Noted),
            Self::Retry(Retry::Forced | Retry::Noted) => None,
        }
    }
}

/// Turns in a row with no usable call where one was due (design §6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Slips(u32);

impl Slips {
    /// The count the run starts with, and goes back to after a turn with a usable call.
    const NONE: Self = Self(0);

    /// The count after one more turn whose every call was a slip.
    const fn one_more(self) -> Self {
        Self(self.0.saturating_add(1))
    }

    /// Whether the count reached `limit`, which ends the run [`Stop::SlipLimit`].
    const fn reached(self, limit: u32) -> bool {
        self.0 >= limit
    }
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

/// What a journaled answer leaves the loop to do.
enum Then {
    /// It made no call: the run ends, [`Stop::Length`] when the answer hit its length limit, else [`Stop::EndTurn`].
    Stop(Stop),
    /// Its calls, to answer in order.
    Calls(TurnCalls),
}

impl Then {
    /// What an answer with `calls` and `finish` leaves to do.
    fn of(calls: Vec<Call>, finish: Option<&str>) -> Self {
        match TurnCalls::of(calls) {
            Some(calls) => Self::Calls(calls),
            None if finish == Some(LENGTH) => Self::Stop(Stop::Length),
            None => Self::Stop(Stop::EndTurn),
        }
    }
}

/// An answer journaled, as the loop reads it on.
struct Decided {
    /// Its `assistant` entry.
    entry: Arc<Entry>,
    /// What it leaves to do.
    then: Then,
}

/// One run over a session's state.
pub(super) struct Run<'s, 'c> {
    /// The session's state.
    pub(super) state: &'s mut State,
    /// What the run reads besides.
    pub(super) ctx: &'c Ctx<'c>,
}

impl Run<'_, '_> {
    /// The run from its input to its end, before the closing sync: the input appended, then turn after turn until an
    /// answer without calls, a limit, the token or a failure.
    async fn turns(
        &mut self,
        input: Option<UserInput>,
        cancel: &CancellationToken,
    ) -> Result<RunEnd, RunError> {
        let mut last = self.tip_entry()?;
        self.policy_start().await?;
        if let Some(input) = input {
            for part in input.into_parts() {
                last = self.append_path(EntryBody::User(part)).await?;
            }
        }
        let ctx = self.ctx;
        let limits = &ctx.seats.limits;
        let mut turns: u32 = 0;
        let mut slips = Slips::NONE;
        let mut repeats = Repeats::new(limits.repeats);
        let mut ask = Ask::Fresh;
        let stop = loop {
            if cancel.is_cancelled() {
                break Stop::Cancelled;
            }
            if turns >= limits.turns {
                break Stop::TurnLimit;
            }
            turns = turns.saturating_add(1);
            ctx.events.send(Event::TurnStarted { turn: turns });
            let request = self
                .state
                .projection
                .request(ask.fields(self.state.fields.clone()))
                .map_err(JournalError::from)?;
            let sent = self.sent(&request);
            let decided = match self.complete(&request, cancel).await {
                Sending::Answered(completion) => {
                    self.answered(turns, &request, sent, *completion).await?
                }
                Sending::Failed(error) => {
                    let partial = self.partial(turns, sent, &error).await?;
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
                    last = self.refused(turns, sent, answer, &error).await?;
                    let all_constrainable = self.state.tools.all_constrainable();
                    let Some(retry) = ask.after_unreadable(all_constrainable) else {
                        return Err(RunError::Unreadable { error });
                    };
                    match retry {
                        Retry::Forced => {}
                        Retry::Noted => {
                            last = self
                                .append_path(EntryBody::User(UserEntry {
                                    text: UNREADABLE_NOTE.to_owned(),
                                    origin: Origin::Note,
                                }))
                                .await?;
                        }
                    }
                    ask = Ask::Retry(retry);
                    continue;
                }
                Sending::ContextFull(error) => return Err(RunError::ContextFull { error }),
                Sending::Cancelled => break Stop::Cancelled,
            };
            ask = Ask::Fresh;
            last = Arc::clone(&decided.entry);
            let calls = match decided.then {
                Then::Stop(stop) => break stop,
                Then::Calls(calls) => calls,
            };
            let answered = self
                .calls(&decided.entry, calls, cancel, &mut repeats)
                .await?;
            last = answered.last;
            // A turn whose every call was `unknown_tool` or `bad_arguments` is a slip (design §6.2).
            match answered.came {
                Answering::Halted(Halt::Cancelled) => break Stop::Cancelled,
                Answering::Halted(Halt::RepeatLimit) => break Stop::RepeatLimit,
                Answering::Halted(Halt::Fail(error)) => return Err(error),
                Answering::Halted(Halt::Rejected) | Answering::Open(Open::Usable) => {
                    slips = Slips::NONE;
                }
                Answering::Open(Open::Slipping) => slips = slips.one_more(),
            }
            if cancel.is_cancelled() {
                break Stop::Cancelled;
            }
            if slips.reached(limits.slips) {
                break Stop::SlipLimit;
            }
        };
        Ok(RunEnd { stop, turns, last })
    }

    /// Ends the run `ended` with the journal synced (design §3.3: a run's last entry is synced however the run
    /// ends): `ended`, or the sync's error when the sync fails. A journal a failed write left unsettled is not
    /// synced: `ended` is that failure, and the session's next call settles the journal first.
    async fn end(&mut self, ended: Result<RunEnd, RunError>) -> Result<RunEnd, RunError> {
        if self.state.journal.is_unsettled() {
            return ended;
        }
        self.state.journal.sync().await?;
        ended
    }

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
        self.state.journal.append(entry, Durability::Synced).await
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
        let then = Then::of(answer.calls.clone(), finish.as_deref());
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
        Ok(Decided { entry, then })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_answer_gets_one_retry_whichever_answer_came_before_it() {
        // A first request, or one after a readable answer: one retry, forced when every tool can be.
        assert_eq!(Ask::Fresh.after_unreadable(true), Some(Retry::Forced));
        assert_eq!(Ask::Fresh.after_unreadable(false), Some(Retry::Noted));
        // The retry's own unreadable answer ends the run, however the retry was made.
        for retry in [Retry::Forced, Retry::Noted] {
            for all_constrainable in [true, false] {
                assert_eq!(Ask::Retry(retry).after_unreadable(all_constrainable), None);
            }
        }
    }

    #[test]
    fn slips_reach_the_limit_only_in_a_row() {
        let one = Slips::NONE.one_more();
        assert!(!one.reached(2));
        assert!(one.one_more().reached(2));
        assert!(Slips::NONE.reached(0), "a limit of zero is reached at once");
    }
}
