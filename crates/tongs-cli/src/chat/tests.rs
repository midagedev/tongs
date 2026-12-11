//! What the chat's tests share: core events built as the core builds them, sessions with real journals, and a terminal
//! emulator to read frames.

pub(crate) mod fixtures;
pub(crate) mod journals;
pub(crate) mod screen;

#[test]
fn the_header_names_the_host_when_the_server_declares_no_backend() {
    use super::served_by;
    assert_eq!(served_by("bloomery", "http://127.0.0.1:8080"), "bloomery");
    assert_eq!(
        served_by("unknown", "https://api.example.com/api/v4"),
        "api.example.com",
        "a hosted API has no /props: its host says who serves"
    );
    assert_eq!(served_by("unknown", "http://127.0.0.1:8080"), "127.0.0.1");
}

#[test]
fn a_folder_the_person_named_is_repeated_by_the_exit_hint_and_the_current_directory_is_not() {
    use std::cell::Cell;
    use std::path::PathBuf;

    use super::{Chosen, work_folder};
    use crate::app::tests::dir::TempDir;

    // Through the seam: the folder the chat works in without `--work` is the one `here` gives, read once and never from
    // the process; the line the chat ends with repeats `--work` only for a folder that was named.
    let place = TempDir::new("chosen-here");
    let asked = Cell::new(0_u32);
    let here = || {
        asked.set(asked.get() + 1);
        Ok(place.path().to_path_buf())
    };
    let current = work_folder(None, &here).expect("the folder `here` gives is granted");
    assert!(
        matches!(current, Chosen::Current(_)),
        "no `--work`: the current directory, as such: {current:?}"
    );
    assert_eq!(asked.get(), 1, "`here` is asked once");
    assert_eq!(
        current.named(),
        None,
        "the hint repeats only what the person passed, so it has no `--work` for the current directory"
    );

    let named_place = TempDir::new("chosen-named");
    let not_asked = Cell::new(0_u32);
    let nowhere = || -> std::io::Result<PathBuf> {
        not_asked.set(not_asked.get() + 1);
        Err(std::io::Error::other("a command with `--work` never asks"))
    };
    let named = work_folder(Some(named_place.path()), &nowhere).expect("a folder that exists");
    assert!(
        matches!(named, Chosen::Named(_)),
        "`--work`: the folder named, as such: {named:?}"
    );
    assert_eq!(not_asked.get(), 0, "and the current directory is not read");
    assert_eq!(
        named.named().as_deref(),
        named.folder().roots().first().map(String::as_str),
        "the hint repeats the folder that was granted"
    );
}

#[test]
fn a_header_too_large_for_a_store_is_the_chats_own_refusal_and_no_other_session_failure_is() {
    use tongs_core::ids::SessionId;
    use tongs_core::journal::JournalError;
    use tongs_core::run::SessionError;
    use tongs_core::units::Bytes;

    use super::new_session_failure;
    use crate::failure::Failure;

    let session = SessionId::from_bytes([7; 16]);
    let too_large = SessionError::Journal(JournalError::HeaderTooLarge {
        session,
        size: Bytes::new(20_000_000),
        bound: Bytes::new(16_777_216),
        system: Bytes::new(1_000),
        tools: Bytes::new(19_990_000),
    });
    assert!(
        matches!(new_session_failure(too_large), Failure::SessionTooLarge(_)),
        "the tools of the MCP servers are in the header, so the way out through them is the chat's to name"
    );
    assert!(
        matches!(
            new_session_failure(SessionError::Busy { session }),
            Failure::Session(SessionError::Busy { .. })
        ),
        "any other failure is the session's, as before"
    );
}
