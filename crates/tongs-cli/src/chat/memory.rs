use tongs_core::events::Refusal;
use tongs_core::memory::{MemoryError, Notebook};
use tongs_tui::UiEvent;

use super::map::note_of;
use crate::memory::listing;

const OFF: &str = "memory is off, so no notes file is read or written in this chat. The config file's `memory` set to `on`, and starting the chat without --no-memory, turn it on; `tongs memory` lists the files either way.";

pub(super) fn shown(notebook: Option<&Notebook>) -> Result<String, MemoryError> {
    match notebook {
        Some(book) => listing(book.places()),
        None => Ok(OFF.to_owned()),
    }
}

pub(super) fn memory_event(result: Result<String, MemoryError>) -> UiEvent {
    match result {
        Ok(text) => UiEvent::MemoryListed { text },
        Err(error) => note_of(
            &Refusal::of(&error.to_string()),
            "fix the file with `tongs memory --edit`",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_with_memory_off_says_so_and_reads_nothing() {
        let said = shown(None).unwrap();
        assert!(
            said.starts_with("memory is off")
                && said.contains("`memory`")
                && said.contains("--no-memory"),
            "{said}"
        );
    }

    #[test]
    fn the_end_of_a_read_is_the_listing_or_a_row_naming_the_file_and_the_way_out() {
        assert!(matches!(
            memory_event(Ok("notes".to_owned())),
            UiEvent::MemoryListed { text } if text == "notes"
        ));
        let UiEvent::Note {
            id,
            reason,
            next_step,
        } = memory_event(Err(MemoryError::NotText {
            file: "/s/user.md".to_owned(),
        }))
        else {
            panic!("a refusal is a note row");
        };
        assert_eq!(id.as_deref(), Some("memory_not_text"));
        assert!(
            reason.starts_with("/s/user.md is not UTF-8 text"),
            "{reason}"
        );
        assert!(!next_step.is_empty(), "it says what to do");
    }
}
