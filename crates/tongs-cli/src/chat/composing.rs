//! What the composer takes from the core: the work folder's files for the `@` mention and the project's prompt history.
//! Pure maps from the answer of a walk, a read or a write to what the UI is told; the one place that says which UI event
//! each answer is.

use tongs_core::events::Refusal;
use tongs_core::store::{ENTRY_MAX, Recalled, StoreError};
use tongs_core::tools::{Reach, ToolError, WorkFiles};
use tongs_tui::{Cut, FileListing, UiEvent};

use super::map::note_of;

/// What the UI is told of a walk's end: the list, with what a bound cut and what the walk left out counted, or why there
/// is none.
pub(super) fn files_event(result: Result<WorkFiles, ToolError>) -> UiEvent {
    match result {
        Ok(found) => UiEvent::FilesListed {
            listing: FileListing {
                files: found.files,
                cut: match found.reach {
                    Reach::Whole => Cut::Whole,
                    Reach::CutAtEntries | Reach::CutAtSetAside | Reach::CutAtDepth => Cut::Cut,
                },
                left_out: count(found.not_utf8)
                    .saturating_add(count(found.links))
                    .saturating_add(count(found.specials))
                    .saturating_add(count(found.unreadable)),
            },
        },
        Err(error) => UiEvent::FilesFailed {
            reason: error.to_string(),
        },
    }
}

/// What the UI is told of the history's read, in order: the prompts (an empty list too: the read is over), then a row
/// when lines of the file could not be read; or, when the file could not be read at all, that the read failed and the
/// row that says why.
pub(super) fn history_events(result: Result<Recalled, StoreError>) -> Vec<UiEvent> {
    match result {
        Ok(read) => {
            let mut events = vec![UiEvent::HistoryRead {
                entries: read.entries,
            }];
            if read.unreadable > 0 {
                events.push(UiEvent::Note {
                    reason: format!(
                        "history_unreadable: {} {} of the prompt history could not be read",
                        read.unreadable,
                        if read.unreadable == 1 {
                            "line"
                        } else {
                            "lines"
                        }
                    ),
                    next_step: "they are skipped; the other prompts are recalled as usual"
                        .to_owned(),
                });
            }
            events
        }
        Err(error) => vec![
            UiEvent::HistoryFailed,
            note_of(
                &Refusal::of(&error.to_string()),
                "this chat's own prompts are still recalled; set history to off in the config file to stop reading the file",
            ),
        ],
    }
}

/// What the UI is told of a write of prompts' end: nothing when every prompt was kept, else a row for the ones that were
/// not (`too_long` of them, by [`ENTRY_MAX`]) or for the write that failed.
pub(super) fn kept_event(result: Result<usize, StoreError>) -> Option<UiEvent> {
    match result {
        Ok(0) => None,
        Ok(too_long) => Some(UiEvent::Note {
            reason: format!("history_not_saved: {}", left_out(too_long)),
            next_step: "it was sent as typed and this chat still recalls it; the history file keeps shorter prompts only"
                .to_owned(),
        }),
        Err(error) => Some(note_of(
            &Refusal::of(&error.to_string()),
            "the prompt was sent; set history to off in the config file to stop writing the file",
        )),
    }
}

/// Why a write left prompts out of the history file, as the words that follow `history_not_saved: `: `too_long` of them
/// were over [`ENTRY_MAX`]. It is the reason of the row the loop has the UI draw ([`kept_event`]) and of what the chat's
/// end says of a write the loop never read ([`Flushed::line`](super::runtime::Flushed::line)), so the person reads the
/// same words from whichever of the two told them.
pub(super) fn left_out(too_long: usize) -> String {
    format!(
        "{too_long} {} over {ENTRY_MAX} bytes",
        if too_long == 1 { "prompt" } else { "prompts" }
    )
}

/// `count` as a `u32`, at most.
fn count(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
