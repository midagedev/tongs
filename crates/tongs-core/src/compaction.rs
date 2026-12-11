//! Compaction: the summary request and where its cut falls (design §8).
//!
//! A compaction is one `header` entry with `why: compaction`, appended at the end of the active path. It holds the
//! summary, [`Cut::tail_start`] (the first entry of the turn the cut keeps) and the instruction that asked for the
//! summary; the projection (design §3.4) then sends the system text, the summary, and the entries from the tail on.
//! Nothing before the cut is rewritten or removed: the journal keeps every entry, and a path that branches from before
//! the compaction does not hold it, so it sends its own history.
//!
//! # The cut
//!
//! A turn starts at a `user` entry a person or the host wrote (not a note) that does not continue a user run
//! ([`crate::tree::Node::turn`] counts turns by the same rule). A cut is made only *before* such an entry, and keeps the
//! last turn whole, so a call and its result are never apart: by guarantee 1 (design §3.3) no call waits for its result
//! at a `user` entry, so every call of the kept turn has its `tool` entry in the tail, and every call of the covered
//! history has its entry before the cut.
//!
//! The turns the projection already sends count: after a compaction the cut can only move later than its `tail_start`,
//! and a path with fewer than two turns in what is sent has nothing to compact ([`cut`] is `None`), because the kept
//! turn would be all of it.

use std::sync::Arc;

use crate::entry::{Entry, EntryBody, Why};
use crate::ids::EntryId;
use crate::tree::opens_turn;

/// The instruction a compaction's request ends with: one user message after the projection, so the request is a prefix
/// hit on an engine that reuses (design §8). Fixed text: it is stored in the compaction header as sent, and the request
/// can be rebuilt from it (design §3.3, guarantee 3).
// PIN(2026-12-11): the lead's decision: a fixed prompt owned by tongs-core. The 600 words are a design value for a
// summary a small model can keep; the request's own `max_tokens` is what bounds its length.
pub const INSTRUCTION: &str = "Summarize the conversation so far, so that it can go on from your summary alone. \
Keep what the user asked for and why, the decisions made and their reasons, the state of the work (files read or \
changed, commands run and what they showed), the open problems and the next step, and every name, path, number and \
exact value that is still needed. Leave out greetings and whatever is finished and no longer needed. Write plain \
text in the order things happened, in at most 600 words. Do not call any tool.";

/// What the stored summary starts with, so the model reads the message as a summary and not as something the person
/// said: the first line of the user message that stands for the covered history (design §3.4).
pub const MARK: &str = "[Summary of the earlier conversation. Those messages were left out to free context; the \
messages after this one are kept as they were.]";

/// The summary as the compaction header keeps it and the projection sends it: [`MARK`], a blank line, then the model's
/// text without the white space around it.
#[must_use]
pub fn marked(text: &str) -> String {
    format!("{MARK}\n\n{}", text.trim())
}

/// Where a compaction cuts the active path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cut {
    /// The first entry kept: a `user` entry that opens a turn, on the path before the compaction header.
    pub tail_start: EntryId,
    /// The turns the summary covers: the turns the projection sends before the kept one.
    pub summarized: u32,
}

/// Where the compaction of `path` (root first) cuts: before the start of its last turn. `None` when the projection holds
/// fewer than two turns, so nothing earlier than the kept turn would be summarized.
///
/// The turns counted are the ones the projection sends: from the last compaction's `tail_start`, else from the root.
#[must_use]
pub fn cut(path: &[Arc<Entry>]) -> Option<Cut> {
    let starts = turn_starts(path, floor(path), path.len());
    let (&last, earlier) = starts.split_last()?;
    if earlier.is_empty() {
        return None;
    }
    let tail_start = path.get(last)?.id;
    Some(Cut {
        tail_start,
        summarized: u32::try_from(earlier.len()).unwrap_or(u32::MAX),
    })
}

/// The turns the compaction header at `path[at]` summarized: those the projection sent just before it, from the
/// compaction before it (its `tail_start`) or the root, up to this one's `tail_start`. `None` when `path[at]` is not a
/// compaction header whose `tail_start` is on the path before it. A journal's header does not store the count (the
/// format is unchanged), so a replay reads it from the path, with the rule [`cut`] made it by.
#[must_use]
pub fn covered(path: &[Arc<Entry>], at: usize) -> Option<u32> {
    let before = path.get(..at)?;
    let EntryBody::Header(header) = &path.get(at)?.body else {
        return None;
    };
    let Why::Compaction(compaction) = &header.why else {
        return None;
    };
    let tail = before
        .iter()
        .position(|earlier| earlier.id == compaction.tail_start)?;
    let from = floor(before);
    Some(u32::try_from(turn_starts(before, from, tail).len()).unwrap_or(u32::MAX))
}

/// The index in `path` the projection starts from: the last compaction's `tail_start`, else the root.
fn floor(path: &[Arc<Entry>]) -> usize {
    path.iter()
        .enumerate()
        .rev()
        .find_map(|(at, entry)| match &entry.body {
            EntryBody::Header(header) => match &header.why {
                Why::Compaction(compaction) => Some(
                    path.get(..at)
                        .and_then(|before| {
                            before
                                .iter()
                                .position(|earlier| earlier.id == compaction.tail_start)
                        })
                        .unwrap_or(at),
                ),
                Why::Start | Why::Tools | Why::System | Why::Settings | Why::Wire => None,
            },
            EntryBody::User(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => None,
        })
        .unwrap_or(0)
}

/// The indexes in `path[from..to]` of the entries that open a turn.
fn turn_starts(path: &[Arc<Entry>], from: usize, to: usize) -> Vec<usize> {
    path.iter()
        .enumerate()
        .take(to)
        .skip(from)
        .filter(|&(at, entry)| match &entry.body {
            EntryBody::User(user) => {
                let before = at
                    .checked_sub(1)
                    .and_then(|earlier| path.get(earlier))
                    .map(|earlier| earlier.kind());
                opens_turn(user.origin, before)
            }
            EntryBody::Header(_)
            | EntryBody::Assistant(_)
            | EntryBody::Tool(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_) => false,
        })
        .map(|(at, _)| at)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_is_marked_and_its_text_trimmed() {
        assert_eq!(
            marked("  The user asked for X.\n"),
            format!("{MARK}\n\nThe user asked for X."),
            "the mark, a blank line, the text without the white space around it"
        );
    }

    #[test]
    fn an_empty_path_has_nothing_to_compact() {
        assert_eq!(cut(&[]), None, "no entry, no turn");
    }
}
