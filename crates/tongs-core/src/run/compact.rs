use std::sync::Arc;

use super::error::RunError;
use super::input::{RunEnd, Stop};
use super::retry::spent;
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

const WRITTEN_AS_TEXT: &str = "written as text";

// PIN(2026-12-11): design value: a refusal is one row; a model that calls a dozen tools in a summary is not worth a longer one.
const NAMED_TOOLS: usize = 4;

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

pub(super) enum Summarized {
    Written(Arc<Entry>),
    Cancelled,
}

impl Run<'_, '_> {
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
                lost: None,
            },
            Summarized::Cancelled => RunEnd {
                stop: Stop::Cancelled,
                turns: 0,
                last,
                lost: None,
            },
        })
    }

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

    pub(super) async fn summarized(
        &mut self,
        cut: Cut,
        limit: Option<Tokens>,
        trigger: CompactTrigger,
        cancel: &CancellationToken,
    ) -> Result<Summarized, RunError> {
        let taken = self.state.journal.take_back_images(cut.tail_start).await;
        let ended = match taken {
            Ok(()) => self.summary_written(cut, limit, trigger, cancel).await,
            Err(error) => Err(error.into()),
        };
        if !matches!(ended, Ok(Summarized::Written(_))) {
            self.state.journal.release_refused_move();
        }
        ended
    }

    async fn summary_written(
        &mut self,
        cut: Cut,
        limit: Option<Tokens>,
        trigger: CompactTrigger,
        cancel: &CancellationToken,
    ) -> Result<Summarized, RunError> {
        if cancel.is_cancelled() {
            return Ok(Summarized::Cancelled);
        }
        self.sendable_to_engine()?;
        let extra = self.run_pre_compact_hooks(&cut, trigger, cancel).await;
        if cancel.is_cancelled() {
            return Ok(Summarized::Cancelled);
        }
        let mut fields = self.state.fields.clone().with_least_reasoning();
        if let Some(limit) = limit {
            fields.max_tokens = Some(fields.max_tokens.map_or(limit, |own| own.min(limit)));
        }
        let mut attempt = SummaryTry::First;
        loop {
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
                Sending::Failed(error) if spent(&error) => {
                    return Err(RunError::QuotaSpent {
                        error: Box::new(error),
                    });
                }
                Sending::Failed(error) => {
                    return Err(RunError::SummaryFailed { said: said(&error) });
                }
                Sending::GaveUp { error, why } => {
                    return Err(RunError::SummaryFailed {
                        said: said(&RunError::gave_up(error, why)),
                    });
                }
                Sending::ContextFull(too_long) => {
                    return Err(RunError::SummaryTooLong {
                        said: too_long.error.message,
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
                (Judged::Mendable { error, .. } | Judged::Refused(error), SummaryTry::Again(_))
                | (Judged::Refused(error), SummaryTry::First) => return Err(error),
            }
        }
    }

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

enum Judged {
    Summary(Completion),
    Mendable {
        again: Again,
        error: RunError,
        usage: Usage,
    },
    Refused(RunError),
}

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

fn refusal_of(why: NotASummary) -> RunError {
    match why {
        NotASummary::Marked => RunError::SummaryCalled {
            tools: WRITTEN_AS_TEXT.to_owned(),
        },
        NotASummary::Short { chars } => RunError::SummaryShort { chars },
    }
}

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

fn said(error: &dyn std::fmt::Display) -> String {
    let refusal = Refusal::of(error);
    match refusal.name() {
        Some(name) => format!("{name}: {}", refusal.what()),
        None => refusal.what().to_owned(),
    }
}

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
