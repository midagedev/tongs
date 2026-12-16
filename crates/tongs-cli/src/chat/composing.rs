use tongs_core::events::Refusal;
use tongs_core::store::{ENTRY_MAX, Recalled, StoreError};
use tongs_core::tools::{Reach, ToolError, WorkFiles};
use tongs_tui::{Cut, FileListing, UiEvent};

use super::map::note_of;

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

pub(super) fn history_events(result: Result<Recalled, StoreError>) -> Vec<UiEvent> {
    match result {
        Ok(read) => {
            let mut events = vec![UiEvent::HistoryRead {
                entries: read.entries,
            }];
            if read.unreadable > 0 {
                events.push(UiEvent::Note {
                    id: Some("history_unreadable".to_owned()),
                    reason: format!(
                        "{} {} of the prompt history could not be read",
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

pub(super) fn kept_event(result: Result<usize, StoreError>) -> Option<UiEvent> {
    match result {
        Ok(0) => None,
        Ok(too_long) => Some(UiEvent::Note {
            id: Some("history_not_saved".to_owned()),
            reason: format!("the history did not take {}", left_out(too_long)),
            next_step: "it was sent as typed and this chat still recalls it; the history file keeps shorter prompts only"
                .to_owned(),
        }),
        Err(error) => Some(note_of(
            &Refusal::of(&error.to_string()),
            "the prompt was sent; set history to off in the config file to stop writing the file",
        )),
    }
}

pub(super) fn left_out(too_long: usize) -> String {
    format!(
        "{too_long} {} over {ENTRY_MAX} bytes",
        if too_long == 1 { "prompt" } else { "prompts" }
    )
}

fn count(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

#[cfg(test)]
mod tests;
