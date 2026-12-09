//! The turns of one run (design §6.2): render, send with retries, decide, answer the calls, and again.

use std::sync::Arc;

use super::error::RunError;
use super::input::{RunEnd, Stop, UserInput};
use super::requests::{ThisRequest, reported};
use super::retry::{self, Next};
use super::session::{Seats, State};
use crate::clock::Clock;
use crate::engine::{
    Call, CallId, CancellationToken, Completion, Delta, EngineError, ServerError, Sink, ToolName,
};
use crate::entry::{
    AssistantEntry, Ended, Entry, EntryBody, PartialEntry, Sent, ToolEntry, ToolResult,
};
use crate::events::{Channel, Event, Refusal, TurnEnd, Wait};
use crate::ids::{EntryId, SessionId};
use crate::journal::JournalError;
use crate::outcome::{Prior, Reused, Usage, Verdict};
use crate::projection::ProjectionError;
use crate::store::Durability;
use crate::units::{Millis, UnixMillis};
use crate::wire::ChatRequest;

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
    if let Some(input) = input {
        for part in input.into_parts() {
            last = run.append_path(EntryBody::User(part)).await?;
        }
    }
    let limits = &ctx.seats.limits;
    let mut turns: u32 = 0;
    let mut slips: u32 = 0;
    let stop = loop {
        if cancel.is_cancelled() {
            break Stop::Cancelled;
        }
        if turns >= limits.turns {
            break Stop::TurnLimit;
        }
        turns = turns.saturating_add(1);
        ctx.events.send(Event::TurnStarted { turn: turns });
        let request = run
            .state
            .projection
            .request(run.state.fields.clone())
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
            Sending::ContextFull(error) => {
                run.sync().await?;
                return Err(RunError::ContextFull { error });
            }
            Sending::Cancelled => break Stop::Cancelled,
        };
        last = decided.entry;
        if decided.calls.is_empty() {
            break if decided.length {
                Stop::Length
            } else {
                Stop::EndTurn
            };
        }
        for call in decided.calls {
            let result = if cancel.is_cancelled() {
                ToolResult::Cancelled
            } else {
                ctx.events.send(Event::Slip {
                    call: call.id.clone(),
                    tool: call.name.clone(),
                    error: ctx.seats.unknown_tool.clone(),
                });
                ToolResult::Error {
                    name: ctx.seats.unknown_tool.clone(),
                    message: format!(
                        "unknown_tool: no tool named `{}` is registered — answer without calling it",
                        call.name
                    ),
                }
            };
            last = run
                .append_path(EntryBody::Tool(ToolEntry {
                    call: call.id,
                    result,
                }))
                .await?;
        }
        if cancel.is_cancelled() {
            break Stop::Cancelled;
        }
        // M0 registers no tool, so no call of the turn was usable: the turn is a slip (design §6.2).
        slips = slips.saturating_add(1);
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
struct Run<'s, 'c> {
    /// The session's state.
    state: &'s mut State,
    /// What the run reads besides.
    ctx: &'c Ctx<'c>,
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
        let entry = self.entry(body);
        let entry = self
            .state
            .journal
            .append(entry, Durability::Written)
            .await?;
        self.wrote = true;
        self.state.projection.push(Arc::clone(&entry))?;
        self.state.requests.advance(&entry);
        Ok(entry)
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
        loop {
            let since = seats.clock.now();
            self.ctx.events.send(Event::Waiting {
                wait: Wait::RequestSent {
                    reread_estimate: None,
                    first_token_limit: None,
                },
                since,
            });
            let mut sink = Events {
                channel: self.ctx.events,
                clock: seats.clock.as_ref(),
                since,
                first: true,
            };
            let error = match engine.complete(request, &mut sink, cancel).await {
                Ok(completion) => return Sending::Answered(Box::new(completion)),
                Err(error) => error,
            };
            let after = match retry::next(&error, retried, &seats.limits.retries) {
                Next::Retry(after) => after,
                Next::ContextFull(error) => return Sending::ContextFull(error),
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
}

impl Sink for Events<'_> {
    fn delta(&mut self, delta: Delta<'_>) {
        if self.first {
            self.first = false;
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
