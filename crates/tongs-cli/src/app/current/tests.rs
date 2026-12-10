use std::cell::Cell;
use std::io;
use std::path::PathBuf;

use tongs_core::workfolder::WorkFolderError;

use super::{Current, Unavailable};
use crate::app::tests::dir::TempDir;
use crate::exit::Exit;
use crate::failure::{Asker, Failure};

/// A current directory that is not valid UTF-8: it reads, and it cannot be a work folder. The disk is never asked.
#[cfg(unix)]
fn not_utf8() -> PathBuf {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    PathBuf::from(OsString::from_vec(b"/work/not-utf8-\xff".to_vec()))
}

#[test]
fn a_current_directory_that_reads_and_grants_is_the_work_folder_and_the_command_asks_for_it_once() {
    let folder = TempDir::new("current-granted");
    let asked = Cell::new(0_u32);
    let here = || {
        asked.set(asked.get() + 1);
        Ok(folder.path().to_path_buf())
    };
    let current = Current::read(&here);
    assert_eq!(asked.get(), 1, "the process's directory is asked for once");
    assert!(
        current.work().is_some(),
        "a directory that reads and grants is a work folder: {current:?}"
    );
    let (path, work) = current.required(Asker::Prompt).expect("it is there");
    assert_eq!(path, folder.path(), "the directory as the process gave it");
    assert_eq!(
        work.roots().len(),
        1,
        "and one root is granted: the folder a new session records"
    );
}

#[test]
fn a_current_directory_that_cannot_be_read_is_none_and_says_what_each_command_can_do_instead() {
    let here = || -> io::Result<PathBuf> { Err(io::Error::other("the directory is gone")) };
    let current = Current::read(&here);
    assert!(
        matches!(current, Current::None(Unavailable::Unread(_))),
        "it is none, because it could not be read: {current:?}"
    );
    assert!(
        current.work().is_none(),
        "a command that only records it or marks by it goes on without"
    );
    for (asker, offers, never) in [
        (Asker::Chat, "--work DIR", "--no-project-file"),
        (Asker::Prompt, "--no-project-file", "--work"),
        (Asker::Config, "cd into a folder", "--work"),
    ] {
        let Err(refusal) = current.required(asker) else {
            panic!("{asker:?} cannot go on without the folder");
        };
        let text = refusal.to_string();
        assert!(
            text.starts_with("no_work_folder: ")
                && text.contains("the directory is gone")
                && text.contains(offers)
                && !text.contains(never),
            "{asker:?}: names what that command has, and no flag it lacks: {text}"
        );
        assert_eq!(refusal.exit(), Exit::Config, "{asker:?}: exit 78");
    }
}

#[cfg(unix)]
#[test]
fn a_current_directory_that_cannot_be_granted_is_none_and_the_command_that_needs_it_is_refused_by_name()
 {
    let here = || Ok(not_utf8());
    let current = Current::read(&here);
    assert!(
        matches!(
            &current,
            Current::None(Unavailable::Ungranted(WorkFolderError::BadRoot { .. }))
        ),
        "it reads and cannot be granted, so it is none and says why: {current:?}"
    );
    assert!(
        current.work().is_none(),
        "a command that only records it goes on and records none"
    );
    let Err(refusal) = current.required(Asker::Prompt) else {
        panic!("a prompt reads the project file from the folder, so it needs one");
    };
    assert!(
        matches!(refusal, Failure::Work { .. }) && refusal.to_string().starts_with("bad_root: "),
        "the refusal is the grant's own, by name: {refusal}"
    );
    assert_eq!(refusal.exit(), Exit::Usage, "as it was before: 64");
}
