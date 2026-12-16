use std::io;
use std::path::PathBuf;

use tongs_core::store::{ENTRY_MAX, Recalled, StoreError, StoreOp};
use tongs_core::tools::{Reach, ToolError, WorkFiles};
use tongs_tui::{Cut, FileListing, UiEvent};

use super::{files_event, history_events, kept_event};

fn found(reach: Reach) -> WorkFiles {
    WorkFiles {
        files: vec!["a.rs".to_owned(), "src/b.rs".to_owned()],
        reach,
        not_utf8: 1,
        links: 2,
        specials: 0,
        unreadable: 3,
    }
}

#[test]
fn a_named_pipe_a_socket_or_a_device_the_walk_left_out_is_counted_with_what_it_could_not_list() {
    let walked = WorkFiles {
        specials: 4,
        ..found(Reach::Whole)
    };
    assert_eq!(
        files_event(Ok(walked)),
        UiEvent::FilesListed {
            listing: FileListing {
                files: vec!["a.rs".to_owned(), "src/b.rs".to_owned()],
                cut: Cut::Whole,
                left_out: 10,
            },
        },
        "1 name not UTF-8, 2 links, 4 pipes, sockets or devices and 3 folders not read are all left out, so 10"
    );
}

fn disk_error() -> StoreError {
    StoreError::Io {
        op: StoreOp::AppendHistory,
        path: PathBuf::from("/state/history/x.jsonl"),
        source: io::Error::from(io::ErrorKind::PermissionDenied),
    }
}

#[test]
fn a_walk_that_reached_everything_is_a_whole_list_and_each_bound_is_a_cut_one() {
    for (reach, cut) in [
        (Reach::Whole, Cut::Whole),
        (Reach::CutAtEntries, Cut::Cut),
        (Reach::CutAtDepth, Cut::Cut),
    ] {
        assert_eq!(
            files_event(Ok(found(reach))),
            UiEvent::FilesListed {
                listing: FileListing {
                    files: vec!["a.rs".to_owned(), "src/b.rs".to_owned()],
                    cut,
                    left_out: 6,
                },
            },
            "{reach:?}: the names that are not UTF-8, the links and the folders not read are one count"
        );
    }
}

#[test]
fn a_walk_that_failed_is_told_with_its_reason_in_words() {
    let error = ToolError::Io {
        op: "list",
        path: ".".to_owned(),
        kind: io::ErrorKind::PermissionDenied,
    };
    let UiEvent::FilesFailed { reason } = files_event(Err(error)) else {
        panic!("a failed walk is a failure");
    };
    assert!(reason.starts_with("io_error: list"), "{reason}");
}

#[test]
fn a_read_history_is_the_prompts_and_then_a_row_only_when_lines_were_skipped() {
    let clean = history_events(Ok(Recalled {
        entries: vec!["one".to_owned()],
        unreadable: 0,
    }));
    assert_eq!(
        clean,
        [UiEvent::HistoryRead {
            entries: vec!["one".to_owned()]
        }]
    );
    let skipped = history_events(Ok(Recalled {
        entries: Vec::new(),
        unreadable: 2,
    }));
    assert_eq!(skipped.len(), 2, "{skipped:?}");
    assert_eq!(
        skipped[0],
        UiEvent::HistoryRead {
            entries: Vec::new()
        },
        "the read is over even with nothing in it"
    );
    let UiEvent::Note { id, reason, .. } = &skipped[1] else {
        panic!("a row follows");
    };
    // RE-PIN(2026-12-16): the reason led with the id (`history_unreadable: 2 lines …`); the id is its own field now, so
    // the chat draws the words first and `tongs run` keeps its line. FAIL-first: red against the id inside the reason.
    assert_eq!(id.as_deref(), Some("history_unreadable"));
    assert_eq!(reason, "2 lines of the prompt history could not be read");
}

#[test]
fn a_history_that_cannot_be_read_is_a_row_that_says_what_still_works() {
    let events = history_events(Err(disk_error()));
    let [
        UiEvent::HistoryFailed,
        UiEvent::Note {
            id,
            reason,
            next_step,
        },
    ] = events.as_slice()
    else {
        panic!("the read is over, failed, and a row says why: {events:?}");
    };
    // RE-PIN(2026-12-16): the reason led with the name (`io: cannot append …`); the name is its own field now.
    assert_eq!(id.as_deref(), Some("io"));
    assert!(
        reason.starts_with("cannot append to the prompt history"),
        "{reason}"
    );
    assert!(
        next_step.contains("check the path's permissions") || next_step.contains("history"),
        "{next_step}"
    );
}

#[test]
fn a_write_says_nothing_when_every_prompt_was_kept_and_something_when_one_was_not() {
    assert_eq!(kept_event(Ok(0)), None);
    let Some(UiEvent::Note { id, reason, .. }) = kept_event(Ok(1)) else {
        panic!("a row for a prompt over the bound");
    };
    // RE-PIN(2026-12-16): the reason was `history_not_saved: 1 prompt over N bytes`, a fragment led by its id; the id is its
    // own field and the words are a sentence. FAIL-first: red against the id inside the reason.
    assert_eq!(id.as_deref(), Some("history_not_saved"));
    assert_eq!(
        reason,
        format!("the history did not take 1 prompt over {ENTRY_MAX} bytes")
    );
    let Some(UiEvent::Note { reason, .. }) = kept_event(Ok(3)) else {
        panic!("a row");
    };
    assert!(reason.contains("3 prompts"), "{reason}");
    assert!(matches!(
        kept_event(Err(disk_error())),
        Some(UiEvent::Note { .. })
    ));
}
