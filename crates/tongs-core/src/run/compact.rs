//! The compaction run (design §8): one summary request over the projection of the entries before the kept turn, and when
//! the model answers with a summary, one `header` entry that carries it.
//!
//! ```text
//!   Ready ── request sent ──▶ Summary wait ── answered with text ──▶ header written (synced) ──▶ Compacted
//!                                  │ token fires, or a retry's wait is cut ───────────────────▶ Cancelled
//!                                  │ failed · too long · calls · no text · cut at the length limit ─▶ RunError
//! ```
//!
//! Every way out but `Compacted` writes nothing: no `header`, and no `partial` for the cut request (a rule that replaced
//! design §8's earlier line on a cancelled request). The path, its projection and the tally are as they were, so the next
//! prompt sends what it would have sent.

use std::sync::Arc;

use super::error::RunError;
use super::input::{RunEnd, Stop};
use super::session::State;
use super::turn::{Asking, Ctx, Run, Sending};
use crate::compaction::{self, Cut};
use crate::engine::{CancellationToken, Completion, EngineError};
use crate::entry::{Compaction, Entry, EntryBody, Folder, HeaderEntry, Why};
use crate::events::{Event, Refusal};
use crate::journal::JournalError;
use crate::projection::Projection;
use crate::store::Durability;
use crate::units::Tokens;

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
    cancel: &CancellationToken,
) -> Result<RunEnd, RunError> {
    let mut run = Run::new(state, ctx);
    let ended = run.compaction(cut, limit, cancel).await;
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
        cancel: &CancellationToken,
    ) -> Result<RunEnd, RunError> {
        let last = self.tip_entry()?;
        Ok(match self.summarized(cut, limit, cancel).await? {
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

    /// The summary request of `cut`, and on a summary the header ([`Event::Compacted`]): the compaction run's, and a
    /// run's own between two rounds of its tool loop. `limit` bounds the summary's `max_tokens` when set.
    pub(super) async fn summarized(
        &mut self,
        cut: Cut,
        limit: Option<Tokens>,
        cancel: &CancellationToken,
    ) -> Result<Summarized, RunError> {
        if cancel.is_cancelled() {
            return Ok(Summarized::Cancelled);
        }
        // The summary reads the path's images too: an engine that takes none cannot be asked to.
        self.sendable_to_engine()?;
        let mut fields = self.state.fields.clone();
        if let Some(limit) = limit {
            fields.max_tokens = Some(fields.max_tokens.map_or(limit, |own| own.min(limit)));
        }
        // The entries before the kept turn and the instruction: the kept turn is not asked about, whether it ended on its
        // answer or is the unfinished one a refused run left.
        let request = cut
            .request_with_images(
                self.state.projection.path(),
                self.state.journal.tree().images(),
                fields,
            )
            .map_err(JournalError::from)?;
        match self.complete(&request, cancel, Asking::Summary).await {
            Sending::Answered(heard) => self.written(cut, heard.0).await.map(Summarized::Written),
            Sending::Cancelled | Sending::Failed(EngineError::Cancelled { .. }) => {
                Ok(Summarized::Cancelled)
            }
            Sending::Failed(error) => Err(RunError::SummaryFailed { said: said(&error) }),
            Sending::GaveUp { error, why } => Err(RunError::SummaryFailed {
                said: said(&RunError::gave_up(error, why)),
            }),
            Sending::ContextFull(error) => Err(RunError::SummaryTooLong {
                said: error.message,
            }),
            Sending::Unreadable { answer, .. } => Err(called(&answer.calls)),
        }
    }

    /// Writes the compaction header for the summary `completion` holds, or names why it is not one.
    async fn written(&mut self, cut: Cut, completion: Completion) -> Result<Arc<Entry>, RunError> {
        let Completion {
            answer,
            usage,
            cache_refused: _,
            told: _,
            model: _,
        } = completion;
        if !answer.calls.is_empty() {
            return Err(called(&answer.calls));
        }
        if answer.finish.as_deref() == Some("length") {
            return Err(RunError::SummaryCut);
        }
        if compaction::body(&answer.text).is_empty() {
            return Err(RunError::SummaryEmpty);
        }
        let header = self.header(&cut, &answer.text, usage);
        // The path with the header is projected before anything is written: a path this build cannot send is refused
        // with the journal as it was (the cut came from this path, so it can).
        let mut path: Vec<Arc<Entry>> = self.state.projection.path().to_vec();
        path.push(Arc::new(self.entry(EntryBody::Header(header.clone()))));
        Projection::with_images(path, self.state.journal.tree().images())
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

    /// The compaction header: the series' last header as it stands (its system text, tools, settings and wire profile,
    /// so the request's start does not move), with the summary, the cut and the instruction as `why`.
    fn header(&self, cut: &Cut, text: &str, usage: crate::outcome::Usage) -> HeaderEntry {
        let last = self
            .state
            .projection
            .path()
            .iter()
            .rev()
            .find_map(|entry| match &entry.body {
                EntryBody::Header(header) => Some(header),
                EntryBody::User(_)
                | EntryBody::Command(_)
                | EntryBody::Note(_)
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
                | EntryBody::Policy(_) => None,
            });
        let why = Why::Compaction(Compaction {
            summary: compaction::marked(text),
            tail_start: cut.tail_start,
            instruction: compaction::INSTRUCTION.to_owned(),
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
