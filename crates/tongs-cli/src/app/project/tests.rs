//! The project file: what is read and what is refused, the system text made of it, and the text of each refusal.

use std::fs;

use super::{Asker, Error, LIMIT, NAME, Presence, Project};
use crate::app::tests::dir::TempDir;
use crate::args::ProjectFile;
use crate::exit::Exit;

/// The size of the limit as a length.
fn limit() -> usize {
    usize::try_from(LIMIT).unwrap_or_else(|error| panic!("{error}"))
}

/// What the folder's project file gives as a project, when it is read.
fn read(dir: &TempDir) -> Result<Project, Error> {
    Project::read(ProjectFile::Read, dir.path())
}

/// The file found in the folder.
fn found(dir: &TempDir) -> String {
    match Presence::look(dir.path()) {
        Ok(Presence::Found(found)) => found.text,
        other => panic!("expected a file: {other:?}"),
    }
}

/// The refusal the folder's file gives.
fn refused(dir: &TempDir) -> Error {
    match Presence::look(dir.path()) {
        Err(error) => error,
        Ok(other) => panic!("expected a refusal: {other:?}"),
    }
}

#[test]
fn the_file_of_the_name_is_read_as_it_is() {
    let dir = TempDir::new("project-as-is");
    let text = "Use tabs.\r\nNo trailing spaces.\n\n  Indented line.\n";
    let path = dir.write(NAME, text);
    assert_eq!(
        found(&dir),
        text,
        "every byte, the line ends and the blank space too"
    );
    match Presence::look(dir.path()) {
        Ok(presence) => assert_eq!(presence.path(), path, "the path names the file"),
        Err(error) => panic!("{error}"),
    }
    assert_eq!(
        read(&dir)
            .unwrap_or_else(|error| panic!("{error}"))
            .system_text(),
        Some(text.to_owned()),
        "the system text is the file with nothing of ours around it"
    );
}

#[test]
fn no_file_is_not_an_error_and_names_where_it_would_be() {
    let dir = TempDir::new("project-absent");
    match Presence::look(dir.path()) {
        Ok(Presence::Absent { path }) => assert_eq!(path, dir.path().join(NAME)),
        other => panic!("expected nothing there: {other:?}"),
    }
    let project = read(&dir).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(project.system_text(), None, "no system message");
}

#[test]
fn only_that_one_name_in_that_one_folder_is_read() {
    let dir = TempDir::new("project-one-name");
    let inner = dir.path().join("inner");
    fs::create_dir(&inner).unwrap_or_else(|error| panic!("{error}"));
    // The other harnesses' names, and a file with the right name one folder up: none of them is read.
    dir.write("CLAUDE.md", "not read");
    dir.write("GEMINI.md", "not read");
    dir.write(NAME, "the parent's, not read");
    match Presence::look(&inner) {
        Ok(Presence::Absent { path }) => assert_eq!(path, inner.join(NAME)),
        other => panic!("a name or a parent folder was read: {other:?}"),
    }
}

#[test]
fn a_file_of_exactly_the_limit_is_read_and_one_byte_more_is_refused_not_cut() {
    let dir = TempDir::new("project-limit");
    dir.write(NAME, "a".repeat(limit()));
    assert_eq!(found(&dir).len(), limit(), "the limit itself is allowed");
    dir.write(NAME, "a".repeat(limit() + 1));
    assert!(
        matches!(refused(&dir), Error::TooLarge { .. }),
        "one byte over is refused"
    );
    // Far over the limit: refused as well, and never read whole (the read stops one byte past the limit).
    dir.write(NAME, "a".repeat(limit() * 8));
    assert!(matches!(refused(&dir), Error::TooLarge { .. }));
}

#[test]
fn the_limit_counts_bytes_not_characters() {
    let dir = TempDir::new("project-bytes");
    // 2-byte characters: half the limit in characters is the limit in bytes, and one more is over.
    dir.write(NAME, "é".repeat(limit() / 2));
    assert_eq!(found(&dir).len(), limit());
    dir.write(NAME, "é".repeat(limit() / 2 + 1));
    assert!(matches!(refused(&dir), Error::TooLarge { .. }));
}

#[test]
fn a_file_that_is_not_utf8_is_refused_with_the_offset_of_the_first_bad_byte() {
    let dir = TempDir::new("project-utf8");
    dir.write(NAME, [b'o', b'k', b' ', 0xff, b'x']);
    let error = refused(&dir);
    let Error::NotUtf8 { valid_up_to, .. } = &error else {
        panic!("{error:?}")
    };
    assert_eq!(*valid_up_to, 3);
    // The size check comes first: a long file of bad bytes is a long file.
    dir.write(NAME, vec![0xff; limit() + 1]);
    assert!(matches!(refused(&dir), Error::TooLarge { .. }));
}

#[test]
fn a_name_that_is_not_a_file_is_refused_by_name() {
    let dir = TempDir::new("project-folder");
    fs::create_dir(dir.path().join(NAME)).unwrap_or_else(|error| panic!("{error}"));
    // Opening a folder succeeds on Unix and fails on Windows; either way it is a refusal and not a project file.
    assert!(
        matches!(
            refused(&dir),
            Error::NotAFile { .. } | Error::Unreadable { .. }
        ),
        "a folder named AGENTS.md is not instructions"
    );
}

#[cfg(unix)]
#[test]
fn a_named_pipe_is_refused_by_name_not_waited_for() {
    let dir = TempDir::new("project-fifo");
    let fifo = dir.path().join(NAME);
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap_or_else(|error| panic!("mkfifo: {error}"));
    assert!(made.success(), "mkfifo");
    // Opening a pipe for reading waits until someone opens it for writing, so the look is made on a thread: if it
    // waited here, this test would wait with it (and be found by the CI job's limit, not by a clock of its own).
    let (sent, answered) = std::sync::mpsc::channel();
    let folder = dir.path().to_path_buf();
    std::thread::spawn(move || sent.send(Presence::look(&folder).map(|_| ())).ok());
    match answered.recv() {
        Ok(Err(Error::NotAFile { path })) => assert_eq!(path, fifo),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_folder_that_cannot_be_looked_in_is_unreadable_not_absent() {
    let dir = TempDir::new("project-unreadable");
    // The "folder" is a file, so nothing can be opened below it: not `NotFound`, which would be "absent".
    let file = dir.write("plain", "x");
    match Presence::look(&file) {
        Err(Error::Unreadable { path, .. }) => assert_eq!(path, file.join(NAME)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn without_the_file_policy_nothing_is_looked_at_so_nothing_is_refused() {
    let dir = TempDir::new("project-skip");
    dir.write(NAME, "a".repeat(limit() + 1));
    assert!(read(&dir).is_err(), "the file would be refused");
    let project = Project::read(ProjectFile::Skip, dir.path())
        .unwrap_or_else(|error| panic!("the file was looked at: {error}"));
    assert_eq!(project, Project::Skipped);
    assert_eq!(project.system_text(), None, "no system message either");
}

#[test]
fn the_system_text_is_the_file_untouched_its_line_ends_and_trailing_blank_lines_too() {
    // Behaviour change (a script run no longer reads the project file; the first-hour review, 2026-12-10): a script run no longer reads the file, so there is no script text to join
    // after it, and the blank-line separator is gone with it. What remains is the file as it is.
    let dir = TempDir::new("project-order");
    for text in ["Project rules.\n", "Project rules.\n\n\n", "Project rules."] {
        dir.write(NAME, text);
        let project = read(&dir).unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(
            project.system_text(),
            Some(text.to_owned()),
            "alone, the file is untouched, its line end too"
        );
    }
}

#[test]
fn a_blank_file_is_found_but_is_no_system_message() {
    let dir = TempDir::new("project-blank");
    dir.write(NAME, " \n\t\n");
    let project = read(&dir).unwrap_or_else(|error| panic!("{error}"));
    assert!(
        matches!(project, Project::Looked(Presence::Found(_))),
        "it is found: `tongs config` says so"
    );
    assert_eq!(project.system_text(), None, "but it is no system message");
}

#[test]
fn a_missing_file_makes_no_system_message() {
    let absent = Project::Looked(Presence::Absent {
        path: "x/AGENTS.md".into(),
    });
    assert_eq!(absent.system_text(), None);
}

/// A link named [`NAME`] in the folder, to `target`.
#[cfg(unix)]
fn link(dir: &TempDir, target: &std::path::Path) {
    std::os::unix::fs::symlink(target, dir.path().join(NAME))
        .unwrap_or_else(|error| panic!("symlink: {error}"));
}

#[cfg(unix)]
#[test]
fn a_link_whose_target_is_missing_is_refused_by_name_and_names_the_target_not_read_as_no_file() {
    let dir = TempDir::new("project-dangling");
    // The example of the review: `AGENTS.md -> CLAUDE.md`, and `CLAUDE.md` is gone.
    link(&dir, std::path::Path::new("CLAUDE.md"));
    let error = refused(&dir);
    let Error::DanglingLink { path, target } = &error else {
        panic!("a link to nothing is not absent, and no other refusal: {error:?}")
    };
    assert_eq!(*path, dir.path().join(NAME));
    assert_eq!(*target, std::path::Path::new("CLAUDE.md"));
    let text = error.to_string();
    assert!(
        text.starts_with("project_file_dangling_link: ")
            && text.contains("CLAUDE.md")
            && text.contains("--no-project-file"),
        "{text}"
    );
    assert_eq!(error.exit(), Exit::Config);
    // With a file at the target the same link is read: the refusal was about the missing target.
    dir.write("CLAUDE.md", "now there");
    assert_eq!(found(&dir), "now there");
}

#[cfg(unix)]
#[test]
fn a_link_to_a_regular_file_is_read_through_and_the_path_stays_the_links() {
    let dir = TempDir::new("project-link-file");
    let target = dir.write("CLAUDE.md", "Rules by link.\n");
    link(&dir, &target);
    assert_eq!(found(&dir), "Rules by link.\n");
    match Presence::look(dir.path()) {
        Ok(presence) => assert_eq!(
            presence.path(),
            dir.path().join(NAME),
            "the path is the name the project gave, not the target's"
        ),
        Err(error) => panic!("{error}"),
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_a_folder_is_not_a_file_and_a_link_to_a_file_over_the_limit_is_too_large() {
    let dir = TempDir::new("project-link-refused");
    let folder = dir.path().join("a-folder");
    fs::create_dir(&folder).unwrap_or_else(|error| panic!("{error}"));
    link(&dir, &folder);
    assert!(
        matches!(refused(&dir), Error::NotAFile { .. }),
        "a link to a folder is a name that is not a file"
    );
    fs::remove_file(dir.path().join(NAME)).unwrap_or_else(|error| panic!("{error}"));
    let big = dir.write("big.md", "a".repeat(limit() + 1));
    link(&dir, &big);
    assert!(
        matches!(refused(&dir), Error::TooLarge { .. }),
        "the limit counts the target's bytes, the link's size is no measure"
    );
}

#[test]
fn every_refusal_reads_name_what_dash_next_step_on_one_line_and_exits_as_a_setting_that_does_not_fit()
 {
    let dir = TempDir::new("project-texts");
    let nothing = dir.path().join("nothing");
    let errors = [
        Error::Unreadable {
            path: nothing.clone(),
            error: std::io::ErrorKind::PermissionDenied.into(),
        },
        Error::NotAFile {
            path: nothing.clone(),
        },
        Error::DanglingLink {
            path: nothing.clone(),
            target: "CLAUDE.md".into(),
        },
        Error::TooLarge {
            path: nothing.clone(),
        },
        Error::NotUtf8 {
            path: nothing.clone(),
            valid_up_to: 7,
        },
    ];
    let mut names = Vec::new();
    for error in &errors {
        let text = error.to_string();
        let (name, rest) = text.split_once(": ").unwrap_or_default();
        assert_eq!(name, error.name(), "{text}");
        assert!(rest.contains(" — "), "{text}: a next step follows the dash");
        assert!(!text.contains('\n'), "{text}: one line");
        assert!(
            text.contains(&nothing.display().to_string()),
            "{text}: it names the file"
        );
        assert!(
            text.contains("--no-project-file"),
            "{text}: it says how to go on without the file"
        );
        assert_eq!(error.exit(), Exit::Config, "{text}");
        assert_eq!(error.path(), nothing);
        names.push(name.to_owned());
    }
    names.sort();
    names.dedup();
    assert_eq!(names.len(), errors.len(), "each variant has its own name");
    let too_large = errors[3].to_string();
    assert!(
        too_large.contains(&LIMIT.to_string()) && too_large.contains("does not cut"),
        "it states the limit and that nothing was cut: {too_large}"
    );
    assert!(errors[4].to_string().contains("offset 7"), "{}", errors[4]);
}

#[test]
fn a_refusal_names_only_the_ways_out_its_asker_has() {
    let nothing = std::path::PathBuf::from("w/AGENTS.md");
    let errors = [
        Error::Unreadable {
            path: nothing.clone(),
            error: std::io::ErrorKind::PermissionDenied.into(),
        },
        Error::NotAFile {
            path: nothing.clone(),
        },
        Error::DanglingLink {
            path: nothing.clone(),
            target: "CLAUDE.md".into(),
        },
        Error::TooLarge {
            path: nothing.clone(),
        },
        Error::NotUtf8 {
            path: nothing,
            valid_up_to: 7,
        },
    ];
    for error in &errors {
        let by_command = error.says(Asker::CommandLine);
        assert!(
            by_command.ends_with(", or pass --no-project-file")
                && !by_command.contains("this session"),
            "a command line can be run again with the flag: {by_command}"
        );
        let in_chat = error.says(Asker::OpenChat);
        assert!(
            in_chat.contains(" — this session stays open; ")
                && in_chat.ends_with(", or quit and start with --no-project-file")
                && !in_chat.contains("or pass --no-project-file"),
            "inside the chat the flag cannot be passed: this session stays open, and the flag is for the next start: {in_chat}"
        );
        for text in [&by_command, &in_chat] {
            assert_eq!(
                text.matches(" — ").count(),
                1,
                "one dash splits the reason from the next step: {text}"
            );
            assert!(text.starts_with(error.name()), "{text}");
        }
        assert_eq!(
            error.to_string(),
            in_chat,
            "the chat shows an error by its text, which is the chat's form"
        );
    }
}
