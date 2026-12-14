//! The compaction run (design §8): one summary request over the projection of the entries before the kept turn, and when
//! the model answers with a summary, one `header` entry that carries it.
//!
//! ```text
//!   Ready ── request sent ──▶ Summary wait ── answered with a summary ──▶ header written (synced) ──▶ Compacted
//!                                  │ a call with no text, a call written as text, a text too short, or cut at the length
//!                                  │   limit, on the first ask ──▶ the same request with one line more (and, but for the
//!                                  │   cut, `tool_choice` none), once (Event::SummaryAgain) ──▶ Summary wait
//!                                  │ token fires, or a retry's wait is cut ───────────────────────────▶ Cancelled
//!                                  │ failed · too long · calls · no text · too short · cut at the length limit ──▶ RunError
//! ```
//!
//! Every way out but `Compacted` writes nothing: no `header`, and no `partial` for the cut request (a rule that replaced
//! design §8's earlier line on a cancelled request). The path, its projection and the tally are as they were, so the next
//! prompt sends what it would have sent. A first answer that was no summary and that one more ask can mend is dropped
//! unjournaled (a call is never run; a cut text, a call written as text and a text too short are never kept) and the
//! compaction asks once more, the second answer's verdict being final: no compaction sends more than two summary
//! requests ([`SummaryTry`]). What the second ask is, and what a person is told of it, is design §8, "The second ask".

use std::sync::Arc;

use super::error::RunError;
use super::input::{RunEnd, Stop};
use super::session::State;
use super::turn::{Asking, Ctx, Run, Sending};
use crate::compaction::{self, Again, Cut, NotASummary, SummaryTry};
use crate::engine::{Answer, CancellationToken, Completion, EngineError};
use crate::entry::{Compaction, Entry, EntryBody, Folder, HeaderEntry, Why};
use crate::events::{Event, HookOutcome, Refusal};
use crate::hooks::{CompactTrigger, HookEvent, PreCompactInput, SessionStartSource, head_line};
use crate::ids::EntryId;
use crate::journal::JournalError;
use crate::outcome::{Reused, Usage};
use crate::store::Durability;
use crate::todo;
use crate::units::Tokens;

/// What [`RunError::SummaryCalled`] names for a call the model wrote as text: there is no tool name to read from markup, and
/// no template is read here.
const WRITTEN_AS_TEXT: &str = "written as text";

/// The longest list of tool names a refusal names; the rest is a count.
// PIN(2026-12-11): design value: a refusal is one row; a model that calls a dozen tools in a summary is not worth a longer one.
const NAMED_TOOLS: usize = 4;

/// Runs the compaction `cut` of the active path, then syncs the journal as every run's end does: `limit` bounds the
/// summary's `max_tokens` when set (the smaller of it and the session's own).
pub(super) async fn drive(
    state: &mut State,
    ctx: &Ctx<'_>,
    cut: Cut,
    limit: Option<Tokens>,
    trigger: CompactTrigger,
    cancel: &CancellationToken,
) -> Result<RunEnd, RunError> {
    let mut run = Run::new(state, ctx);
    let ended = run.compaction(cut, limit, trigger, cancel).await;
    run.end(ended).await
}

/// What a summary request came to, when it did not fail.
pub(super) enum Summarized {
    /// The compaction `header` was written: the entry.
    Written(Arc<Entry>),
    /// The token fired: nothing was written.
    Cancelled,
}

impl Run<'_, '_> {
    /// The compaction run: the summary request, and on a summary the header, as a run's end.
    async fn compaction(
        &mut self,
        cut: Cut,
        limit: Option<Tokens>,
        trigger: CompactTrigger,
        cancel: &CancellationToken,
    ) -> Result<RunEnd, RunError> {
        let last = self.tip_entry()?;
        Ok(match self.summarized(cut, limit, trigger, cancel).await? {
            Summarized::Written(entry) => RunEnd {
                stop: Stop::Compacted,
                turns: 0,
                last: entry,
            },
            Summarized::Cancelled => RunEnd {
                stop: Stop::Cancelled,
                turns: 0,
                last,
            },
        })
    }

    /// Runs `pre_compact` hooks when configured and collects any extra single-line summary instructions.
    async fn run_pre_compact_hooks(
        &self,
        cut: &Cut,
        trigger: CompactTrigger,
        cancel: &CancellationToken,
    ) -> Vec<String> {
        if !self.ctx.seats.hooks.has_hooks(HookEvent::PreCompact) {
            return Vec::new();
        }
        let input = PreCompactInput {
            ctx: self.hook_context(),
            trigger,
            summarized_turns: cut.summarized,
        };
        let report = self.ctx.seats.hooks.pre_compact(&input, cancel).await;
        self.emit_hook_failures(HookEvent::PreCompact, None, report.failures);
        if cancel.is_cancelled() {
            return Vec::new();
        }
        let mut lines = Vec::new();
        for item in report.verdict.instructions {
            if item.text.trim().is_empty() {
                continue;
            }
            self.ctx.events.send(Event::Hooked {
                event: HookEvent::PreCompact,
                hook: item.hook,
                origin: item.origin,
                tool: None,
                entry: None,
                outcome: HookOutcome::Added {
                    head: head_line(&item.text),
                },
            });
            lines.push(item.text);
        }
        lines
    }

    /// The summary request of `cut`, and on a summary the header ([`Event::Compacted`]): the compaction run's, and a
    /// run's own between two rounds of its tool loop. `limit` bounds the summary's `max_tokens` when set.
    ///
    /// A first answer that is a call with no text, a call written as text, a text too short, or is cut at the length
    /// limit, is asked again once ([`SummaryTry`]): the request is the same with one line after the instruction and, but
    /// after a cut, `tool_choice` `none` where it lists tools, and the second answer's verdict is final.
    pub(super) async fn summarized(
        &mut self,
        cut: Cut,
        limit: Option<Tokens>,
        trigger: CompactTrigger,
        cancel: &CancellationToken,
    ) -> Result<Summarized, RunError> {
        if cancel.is_cancelled() {
            return Ok(Summarized::Cancelled);
        }
        // The summary reads the path's images too: an engine that takes none cannot be asked to.
        self.sendable_to_engine()?;
        let extra = self.run_pre_compact_hooks(&cut, trigger, cancel).await;
        if cancel.is_cancelled() {
            return Ok(Summarized::Cancelled);
        }
        let mut fields = self.state.fields.clone();
        if let Some(limit) = limit {
            fields.max_tokens = Some(fields.max_tokens.map_or(limit, |own| own.min(limit)));
        }
        let mut attempt = SummaryTry::First;
        loop {
            // The entries before the kept turn and the instruction: the kept turn is not asked about, whether it ended
            // on its answer or is the unfinished one a refused run left.
            let request = self
                .state
                .projection
                .summary_request(
                    &cut,
                    self.state.journal.tree().images(),
                    fields.clone(),
                    attempt,
                    &extra,
                )
                .map_err(JournalError::from)?;
            let judged = match self.complete(&request, cancel, Asking::Summary).await {
                Sending::Answered(heard) => judge(heard.0),
                Sending::Cancelled | Sending::Failed(EngineError::Cancelled { .. }) => {
                    return Ok(Summarized::Cancelled);
                }
                Sending::Failed(error) => {
                    return Err(RunError::SummaryFailed { said: said(&error) });
                }
                Sending::GaveUp { error, why } => {
                    return Err(RunError::SummaryFailed {
                        said: said(&RunError::gave_up(error, why)),
                    });
                }
                Sending::ContextFull(error) => {
                    return Err(RunError::SummaryTooLong {
                        said: error.message,
                    });
                }
                Sending::Unreadable { answer, .. } => judge_unreadable(&answer),
            };
            match (judged, attempt) {
                (Judged::Summary(completion), _) => {
                    let entry = self.written(cut, completion, attempt, &extra).await?;
                    self.state.start_hook = None;
                    let tip = self
                        .run_session_start_hooks(SessionStartSource::Compact, entry, cancel)
                        .await?;
                    return Ok(Summarized::Written(tip));
                }
                (Judged::Mendable { again, usage, .. }, SummaryTry::First) => {
                    self.ctx
                        .events
                        .send(Event::SummaryAgain { why: again, usage });
                    if cancel.is_cancelled() {
                        return Ok(Summarized::Cancelled);
                    }
                    attempt = SummaryTry::Again(again);
                }
                // The second ask has no successor: its answer's verdict is the run's.
                (Judged::Mendable { error, .. } | Judged::Refused(error), SummaryTry::Again(_))
                | (Judged::Refused(error), SummaryTry::First) => return Err(error),
            }
        }
    }

    /// Writes the compaction header for the summary `completion` holds, asked as `attempt`.
    async fn written(
        &mut self,
        cut: Cut,
        completion: Completion,
        attempt: SummaryTry,
        extra: &[String],
    ) -> Result<Arc<Entry>, RunError> {
        let Completion {
            answer,
            usage,
            cache_refused: _,
            told: _,
            model: _,
        } = completion;
        let instruction = compaction::summary_instruction(attempt, extra);
        let header = self.header(&cut, &answer.text, usage, &instruction);
        // The path with the header is projected before anything is written: a path this build cannot send is refused
        // with the journal as it was (the cut came from this path, so it can).
        let mut dry_run = self.state.projection.clone();
        dry_run
            .push_with(
                Arc::new(self.entry(EntryBody::Header(header.clone()))),
                self.state.journal.tree().images(),
            )
            .map_err(JournalError::from)?;
        let entry = self
            .append_path_as(EntryBody::Header(header), Durability::Synced)
            .await?;
        self.ctx.events.send(Event::Compacted {
            entry: entry.id,
            summarized: cut.summarized,
            kept: cut.kept,
            usage,
        });
        Ok(entry)
    }

    /// The state tongs holds that the summary restates after the model's text, one block each, in order: what must not be
    /// lost to a cut and is not the model's to remember (design §8, "State restated after a summary"). The one place
    /// a summary is assembled with it is [`compaction::marked_restating`]. Today that is the todo list, when the session
    /// lists the tool and the kept tail from `tail_start` would not show the list otherwise ([`todo::restated_block`]).
    fn restated(&self, tail_start: EntryId) -> Vec<String> {
        if !self.state.tools.has(todo::TOOL) {
            return Vec::new();
        }
        let tail_depth = self
            .state
            .journal
            .tree()
            .path_depth(self.state.journal.tree().active_entry(), tail_start);
        self.state
            .todo
            .restated_block(tail_depth)
            .into_iter()
            .collect()
    }

    /// The compaction header: the series' last header as it stands (its system text, tools, settings and wire profile,
    /// so the request's start does not move), with the summary, the cut and the `instruction` the answering request
    /// carried as `why`.
    fn header(&self, cut: &Cut, text: &str, usage: Usage, instruction: &str) -> HeaderEntry {
        let last = self
            .state
            .journal
            .tree()
            .active_header()
            .and_then(|entry| match &entry.body {
                EntryBody::Header(header) => Some(header),
                EntryBody::User(_)
                | EntryBody::Command(_)
                | EntryBody::Note(_)
                | EntryBody::Hook(_)
                | EntryBody::Cut(_)
                | EntryBody::Assistant(_)
                | EntryBody::Tool(_)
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
            });
        let why = Why::Compaction(Compaction {
            summary: compaction::marked_restating(text, &self.restated(cut.tail_start)),
            tail_start: cut.tail_start,
            instruction: instruction.to_owned(),
            usage,
        });
        match last {
            Some(last) => HeaderEntry {
                system: last.system.clone(),
                tools: last.tools.clone(),
                settings: last.settings.clone(),
                wire: last.wire,
                why,
                folder: Folder::Unrecorded,
            },
            // A projection's path starts at a header, so this does not happen; the profile of the projection stands in.
            None => HeaderEntry {
                system: String::new(),
                tools: None,
                settings: None,
                wire: self.state.projection.profile(),
                why,
                folder: Folder::Unrecorded,
            },
        }
    }
}

/// What a summary request's answer came to.
enum Judged {
    /// Text and no call, finished: the summary.
    Summary(Completion),
    /// No summary, in a way one more ask can mend ([`Again`]): the error the run refuses with when it is the last ask's
    /// answer, and the request's counts.
    Mendable {
        /// Why it is no summary.
        again: Again,
        /// What the run refuses with when the answer is the second ask's.
        error: RunError,
        /// The counts of the request that gave it.
        usage: Usage,
    },
    /// No summary, and asking again does not mend it: a call beside a text, or an answer that is empty.
    Refused(RunError),
}

/// The verdict on an answer the engine read: a call, a cut, an empty text, a text that is no summary by the rule
/// ([`compaction::not_a_summary`]: a call written as text, or too short) or the summary, in that order.
///
/// A call beside a usable text is refused as it always was (one more ask is for an answer with nothing else in it). A cut
/// answer's text is never kept: what a summary says last is the state of the work and the next step. An empty text is
/// refused by its own name and not asked again: the rule's [`NotASummary::Short`] is for a text with something in it.
fn judge(completion: Completion) -> Judged {
    let usage = completion.usage;
    let answer = &completion.answer;
    let body = compaction::body(&answer.text);
    let usable = !body.is_empty();
    if !answer.calls.is_empty() {
        let error = called(&answer.calls);
        return if usable {
            Judged::Refused(error)
        } else {
            Judged::Mendable {
                again: Again::Called,
                error,
                usage,
            }
        };
    }
    if answer.finish.as_deref() == Some("length") {
        return Judged::Mendable {
            again: Again::Cut,
            error: RunError::SummaryCut,
            usage,
        };
    }
    if !usable {
        return Judged::Refused(RunError::SummaryEmpty);
    }
    if let Some(why) = compaction::not_a_summary(&body) {
        return Judged::Mendable {
            again: Again::from(why),
            error: refusal_of(why),
            usage,
        };
    }
    Judged::Summary(completion)
}

/// The refusal for a text that is no summary by the rule: what the run ends with when it is the second ask's answer.
fn refusal_of(why: NotASummary) -> RunError {
    match why {
        NotASummary::Marked => RunError::SummaryCalled {
            tools: WRITTEN_AS_TEXT.to_owned(),
        },
        NotASummary::Short { chars } => RunError::SummaryShort { chars },
    }
}

/// The verdict on an answer the engine could not read as a call: the same as a call, with no counts (an error carries
/// none).
fn judge_unreadable(answer: &Answer) -> Judged {
    let error = called(&answer.calls);
    if !compaction::body(&answer.text).is_empty() {
        return Judged::Refused(error);
    }
    Judged::Mendable {
        again: Again::Called,
        error,
        usage: Usage {
            reused: Reused::NotReported,
            completion: None,
        },
    }
}

/// An engine's error as a person reads it in a refusal's middle: its name and what happened, without its next step.
fn said(error: &dyn std::fmt::Display) -> String {
    let refusal = Refusal::of(error);
    match refusal.name() {
        Some(name) => format!("{name}: {}", refusal.what()),
        None => refusal.what().to_owned(),
    }
}

/// The refusal for a summary request the model answered with calls.
fn called(calls: &[crate::engine::Call]) -> RunError {
    let mut names: Vec<&str> = calls.iter().map(|call| call.name.as_str()).collect();
    let more = names.len().saturating_sub(NAMED_TOOLS);
    names.truncate(NAMED_TOOLS);
    let mut tools = names.join(", ");
    if tools.is_empty() {
        tools.push_str("one the engine could not read");
    }
    if more > 0 {
        tools = format!("{tools} and {more} more");
    }
    RunError::SummaryCalled { tools }
}
