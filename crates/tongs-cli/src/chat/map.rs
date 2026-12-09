//! The core's events in the UI's words: the one place a [`tongs_core::events::Event`] becomes [`tongs_tui::UiEvent`]s
//! (design §11.4: the UI is a pure function of the core's events, and the CLI maps them in one place).
//!
//! The mapping is pure: an event and the two clocks' readings in, UI events out. It keeps only what the events
//! themselves name later by reference: the calls of the run, so a `CallFinished` can name the row its `CallStarted`
//! opened.
//!
//! | core | UI |
//! |---|---|
//! | `TurnStarted` | `TurnStarted` |
//! | `Waiting` | `Wait` (request sent: first token, or the engine re-reading the estimate; retry; approval; tool) |
//! | `FirstToken` | an empty `TextDelta`, which ends the wait without text |
//! | `TextDelta`, `ThoughtDelta` | `TextDelta`, `ReasoningDelta` |
//! | `TurnEnded` | `Usage` when the counts came (never invented: none came, no meter), then `TurnEnded` |
//! | `ApprovalRequested` | `ApprovalRequested` (the command, or what the effects would do) |
//! | `CallStarted`, `CallFinished` with an output | `ToolStarted`, `ToolFinished` with the exit |
//! | a call that failed, was rejected or could not be used | a refusal row: its name, what, and the next step |
//! | `RunEnded` other than `end_turn`, `RunFailed`, `Lagged` | a refusal row naming the stop or the error |
//! | `RunStarted`, `CallStart`, `CallArgs`, `CallPlanned`, `Slip`, `ApprovalDecided`, `RepeatBlocked`, `JournalRepaired` | nothing seen: each is shown by the event that follows it, or by the restored transcript |

use tongs_core::engine::{CallId, ServerError};
use tongs_core::entry::Ended;
use tongs_core::events::{CallOutcome, Event, Refusal, TurnEnd, Wait};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::Stop;
use tongs_core::tools::Effect;
use tongs_tui::{Mono, Tokens, UiEvent, UiVerdict, WaitKind};

/// The two clocks at the instant an event is mapped: the UI's monotonic one and the wall clock the core stamps its
/// waits with, so a wait's start lands on the UI's clock where it really began.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Now {
    /// The UI's clock.
    pub(crate) mono: Mono,
    /// Milliseconds since the Unix epoch, as the core's clock seat counts them.
    pub(crate) unix: u64,
}

impl Now {
    /// The UI instant of the wall-clock instant `unix`: as far before `self.mono` as it is before `self.unix`.
    fn mono_of(self, unix: u64) -> Mono {
        Mono(self.mono.0.saturating_sub(self.unix.saturating_sub(unix)))
    }
}

/// A call of the run, as its events named it.
#[derive(Debug)]
struct Call {
    /// The id the server gave it; ids repeat across turns, so a finished call leaves the table.
    core: CallId,
    /// The id the UI's rows know it by, unique in the chat.
    ui: u64,
    /// The tool's name.
    tool: String,
    /// What its row shows beside the tool: the command, or the first path it names.
    detail: Option<String>,
    /// What it would do, in a few words: the command, or each effect described.
    summary: String,
}

/// The mapping and the little it remembers.
#[derive(Debug, Default)]
pub(crate) struct Mapper {
    /// The calls planned and not yet finished, in order.
    calls: Vec<Call>,
    /// The UI id the next call gets.
    next: u64,
}

impl Mapper {
    /// A mapper that has seen nothing.
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// The open call the server named `id`.
    fn call(&self, id: &CallId) -> Option<&Call> {
        self.calls.iter().rev().find(|call| &call.core == id)
    }

    /// Appends the UI events `event` means to `out`.
    pub(crate) fn map(&mut self, event: &Event, now: Now, out: &mut Vec<UiEvent>) {
        match event {
            Event::TurnStarted { .. } => out.push(UiEvent::TurnStarted),
            Event::Waiting { wait, since } => {
                if let Some(kind) = self.wait_kind(wait) {
                    out.push(UiEvent::Wait {
                        kind,
                        since: now.mono_of(since.get()),
                    });
                }
            }
            Event::FirstToken { .. } => out.push(UiEvent::TextDelta {
                text: String::new(),
            }),
            Event::TextDelta { text } => out.push(UiEvent::TextDelta {
                text: text.to_string(),
            }),
            Event::ThoughtDelta { text } => out.push(UiEvent::ReasoningDelta {
                text: text.to_string(),
            }),
            Event::TurnEnded {
                usage,
                verdict,
                end,
                ..
            } => {
                out.extend(meter(usage, verdict));
                out.push(UiEvent::TurnEnded);
                if let TurnEnd::Refused { error } = end {
                    out.push(unreadable(error, "tongs asks the model once more"));
                }
            }
            Event::CallPlanned {
                call,
                tool,
                effects,
            } => self.plan(call, tool.as_str(), effects),
            Event::ApprovalRequested { call, request } => {
                if let Some(call) = self.call(call) {
                    out.push(UiEvent::ApprovalRequested {
                        id: call.ui,
                        tool: call.tool.clone(),
                        summary: call.summary.clone(),
                    });
                } else {
                    // A request for a call no `CallPlanned` named: shown from the request itself.
                    self.next += 1;
                    out.push(UiEvent::ApprovalRequested {
                        id: self.next,
                        tool: request.tool().as_str().to_owned(),
                        summary: request.describe().replace('\n', "; "),
                    });
                }
            }
            Event::CallStarted { call, .. } => {
                if let Some(call) = self.call(call) {
                    out.push(UiEvent::ToolStarted {
                        id: call.ui,
                        name: call.tool.clone(),
                        command: call.detail.clone(),
                    });
                }
            }
            Event::CallFinished {
                call: id,
                tool,
                outcome,
                ..
            } => {
                let position = self.calls.iter().rposition(|call| &call.core == id);
                let call = position.map(|at| self.calls.remove(at));
                finished(call.as_ref(), tool.as_str(), outcome, out);
            }
            Event::RunEnded { stop, turns } => {
                self.calls.clear();
                out.push(match stopped(*stop, *turns) {
                    Some(refusal) => refusal,
                    None => UiEvent::TurnEnded,
                });
            }
            Event::RunFailed { refusal } => {
                self.calls.clear();
                out.push(refusal_of(refusal));
            }
            Event::Lagged { dropped } => out.push(UiEvent::Refusal {
                reason: format!("lagged: {dropped} events came faster than the screen and were not shown"),
                next_step: "the journal holds every entry: reopen the session with --session ID to read it whole"
                    .to_owned(),
            }),
            // A branch or a switch changes the tree, which the mapper does not hold.
            Event::RunStarted { .. }
            | Event::CallStart { .. }
            | Event::CallArgs { .. }
            | Event::Slip { .. }
            | Event::ApprovalDecided { .. }
            | Event::RepeatBlocked { .. }
            | Event::JournalRepaired { .. }
            | Event::Branched { .. }
            | Event::HeadSwitched { .. } => {}
        }
    }

    /// Remembers a planned call: its row's id, its tool, and what it would do.
    fn plan(&mut self, call: &CallId, tool: &str, effects: &[Effect]) {
        let command = effects.iter().find_map(|effect| match effect {
            Effect::Process { command, .. } => Some(command.clone()),
            Effect::Read(_)
            | Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Host { .. } => None,
        });
        let path = effects.iter().find_map(|effect| match effect {
            Effect::Read(path) | Effect::Write(path) | Effect::Move { from: path, .. } => {
                Some(path.requested().to_owned())
            }
            Effect::Process { .. } | Effect::Network { .. } | Effect::Host { .. } => None,
        });
        let summary = command.clone().unwrap_or_else(|| {
            effects
                .iter()
                .map(Effect::describe)
                .collect::<Vec<_>>()
                .join("; ")
        });
        self.next += 1;
        self.calls.push(Call {
            core: call.clone(),
            ui: self.next,
            tool: tool.to_owned(),
            detail: command.or(path),
            summary,
        });
    }

    /// What the UI waits for, in its words; `None` for a call the mapper never saw planned.
    fn wait_kind(&self, wait: &Wait) -> Option<WaitKind> {
        Some(match wait {
            Wait::RequestSent {
                reread_estimate, ..
            } => match reread_estimate {
                Some(tokens) => WaitKind::Engine {
                    reread: Tokens(tokens.get()),
                },
                None => WaitKind::FirstToken,
            },
            // The core counts retries from 1; the UI names the attempt about to be made, counted from 2.
            Wait::Retry { attempt, .. } => WaitKind::Retry {
                attempt: attempt.saturating_add(1),
            },
            Wait::Approval { call } => {
                let call = self.call(call)?;
                WaitKind::Approval {
                    what: format!("{} {}", call.tool, call.summary),
                }
            }
            Wait::Tool { call } => WaitKind::Tool {
                name: self.call(call)?.tool.clone(),
            },
        })
    }
}

/// The meter of a turn: the counts the response reported and the verdict beside them. `None` when no counts came
/// (a cancelled or cut turn, a server that says nothing): an absent count is shown as absent, never as a zero.
pub(crate) fn meter(usage: &Usage, verdict: &Verdict) -> Option<UiEvent> {
    let Reused::Reported { cached, .. } = usage.reused else {
        return None;
    };
    let reread = usage.reused.reread()?;
    Some(UiEvent::Usage {
        reused: Tokens(cached.get()),
        reread: Tokens(reread.get()),
        verdict: match verdict {
            Verdict::Met { .. } => UiVerdict::Met,
            Verdict::Missed { .. } => UiVerdict::Missed,
            Verdict::Displaced { why, .. } => UiVerdict::Displaced { why: why.clone() },
            Verdict::Unknown { .. } => UiVerdict::Unknown,
            Verdict::NoFloor => without_word(),
            Verdict::NotReported => UiVerdict::NotReported,
        },
    })
}

/// The verdict of a meter that carries the measured counts and no word: with no floor there is nothing to judge the
/// counts against. The UI's meter has no verdict-less form yet; `Met` is the one it draws without a word.
const fn without_word() -> UiVerdict {
    UiVerdict::Met
}

/// The refusal row of a model turn whose call the engine could not read (the core asks once more, then stops).
pub(crate) fn unreadable(error: &ServerError, next_step: &str) -> UiEvent {
    UiEvent::Refusal {
        reason: format!(
            "unreadable_call: the engine could not read the model's call ({})",
            error.kind.as_deref().unwrap_or("no type")
        ),
        next_step: next_step.to_owned(),
    }
}

/// A refusal row from an error's text `<name>: <what> — <next step>`.
pub(crate) fn refusal_of(refusal: &Refusal) -> UiEvent {
    UiEvent::Refusal {
        reason: match refusal.name() {
            Some(name) => format!("{name}: {}", refusal.what()),
            None => refusal.what().to_owned(),
        },
        next_step: refusal
            .next_step()
            .unwrap_or("the journal holds what happened")
            .to_owned(),
    }
}

/// What a finished call shows: the end of its row, or a refusal row when it did not give an output.
fn finished(call: Option<&Call>, tool: &str, outcome: &CallOutcome, out: &mut Vec<UiEvent>) {
    let what = call.map_or_else(
        || tool.to_owned(),
        |call| format!("{tool} {}", call.summary),
    );
    match outcome {
        CallOutcome::Output { exit, .. } => {
            if let Some(call) = call {
                out.push(UiEvent::ToolFinished {
                    id: call.ui,
                    exit: *exit,
                });
            }
        }
        CallOutcome::Failed { refusal, .. } => out.push(refusal_of(refusal)),
        CallOutcome::Rejected { why, remembered } => out.push(UiEvent::Refusal {
            reason: if *remembered {
                format!("rejected: {what} (rejected always earlier)")
            } else {
                format!("rejected: {what}")
            },
            next_step: if why.is_empty() {
                "the model is told and goes on".to_owned()
            } else {
                format!("the model is told: {why}")
            },
        }),
        // A cancelled call ends with its run, whose end marks it (a running tool's row closes as interrupted); a call
        // that was not run never began.
        CallOutcome::Cancelled { .. } | CallOutcome::NotRun => {}
    }
}

/// The refusal row of a run that stopped by its own rule or by the token; `None` for an answer that simply ended.
pub(crate) fn stopped(stop: Stop, turns: u32) -> Option<UiEvent> {
    let (reason, next_step) = match stop {
        Stop::EndTurn => return None,
        Stop::Cancelled => (
            "cancelled: the answer so far is kept as it was".to_owned(),
            "send a message to go on",
        ),
        Stop::Length => (
            "length: the answer reached the server's token limit".to_owned(),
            "ask it to go on, or for less",
        ),
        Stop::TurnLimit => (
            format!("turn_limit: the run took {turns} model turns, its limit"),
            "send a message to let it go on",
        ),
        Stop::SlipLimit => (
            "slip_limit: twice in a row the model's calls could not be used".to_owned(),
            "say what to do differently, or try another model",
        ),
        Stop::RepeatLimit => (
            "repeat_limit: the model repeated a call whose result it already had".to_owned(),
            "say what to do differently",
        ),
    };
    Some(UiEvent::Refusal {
        reason,
        next_step: next_step.to_owned(),
    })
}

/// The refusal row of an answer that did not finish, as a journal's `partial` entry names its end.
pub(crate) fn partial_end(ended: &Ended) -> UiEvent {
    let (reason, next_step) = match ended {
        Ended::Cancelled => return stopped(Stop::Cancelled, 0).unwrap_or(UiEvent::TurnEnded),
        Ended::Cut => (
            "cut: the answer stopped before its end".to_owned(),
            "send a message to go on",
        ),
        Ended::StreamError { error } => (
            format!(
                "stream_error: {} ({})",
                error.message,
                error.kind.as_deref().unwrap_or("no type")
            ),
            "send a message to go on",
        ),
        Ended::Malformed { what } => (
            format!("malformed: the server sent bytes that are not a chat stream: {what}"),
            "check the endpoint",
        ),
        Ended::FirstTokenTimeout { waited } => (
            format!("first_token_timeout: no first token in {} ms", waited.get()),
            "send a message to try again",
        ),
    };
    UiEvent::Refusal {
        reason,
        next_step: next_step.to_owned(),
    }
}

#[cfg(test)]
mod tests;
