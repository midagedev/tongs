use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use super::*;

/// A folder of the test's own, removed when it goes out of scope; its path is as the system resolves it.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let made = std::env::temp_dir().join(format!(
            "tongs-cli-mail-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&made).unwrap_or_else(|error| panic!("{}: {error}", made.display()));
        // The temporary folder may sit behind a link (`/var` is `/private/var` on macOS): the path the code returns is the
        // resolved one, so this is too.
        let resolved = fs::canonicalize(&made).unwrap_or(made);
        Self(resolved)
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// `place` for `path` seen from `folder`, the refusal's words when it fails.
fn placed(folder: &Path, path: &str) -> Result<PathBuf, String> {
    let here = || Ok(folder.to_path_buf());
    place(Path::new(path), Flag::Inbox, &here, Asker::Chat)
        .map(|(path, _)| path)
        .map_err(|failure| failure.to_string())
}

#[test]
fn a_relative_file_is_made_absolute_from_the_current_folder_and_its_folder_resolved() {
    let folder = Folder::new();
    fs::create_dir(folder.0.join("launcher")).unwrap();
    let want = folder.0.join("launcher").join("in.jsonl");
    assert_eq!(
        placed(&folder.0, "launcher/in.jsonl"),
        Ok(want.clone()),
        "relative to where the command was started; the file need not exist"
    );
    assert_eq!(
        placed(&folder.0, "launcher/../launcher/./in.jsonl"),
        Ok(want),
        "two spellings of one file are one name, which is what the journal records"
    );
}

#[test]
fn a_file_that_cannot_be_used_is_refused_by_the_flag_s_own_name_with_what_is_wrong() {
    let folder = Folder::new();
    let missing = placed(&folder.0, "no-such-folder/in.jsonl").unwrap_err();
    assert!(
        missing.starts_with("inbox_path_unusable: --inbox ")
            && missing.contains("its folder cannot be read")
            && missing.contains(" — name a file in a folder that exists"),
        "{missing}"
    );
    fs::create_dir(folder.0.join("a-folder")).unwrap();
    let is_folder = placed(&folder.0, "a-folder").unwrap_err();
    assert!(is_folder.contains("it is a folder"), "{is_folder}");
    let here = || Ok(folder.0.clone());
    let outbox = place(Path::new("/"), Flag::Outbox, &here, Asker::Chat)
        .map(|(path, _)| path)
        .unwrap_err()
        .to_string();
    assert!(
        outbox.starts_with("outbox_path_unusable: --outbox ") && outbox.contains("names no file"),
        "the root names no file, and the refusal is the outbox's: {outbox}"
    );
}

#[test]
fn a_row_is_one_line_cut_at_the_width_with_an_ellipsis() {
    assert_eq!(
        row("told: ", "tests are red"),
        "told: tests are red",
        "short text is as it is"
    );
    let long = "x".repeat(300);
    let cut = row("told: ", &long);
    assert_eq!(
        cut.chars().count(),
        ROW_WIDTH,
        "the prefix and the text fill the width"
    );
    assert!(cut.starts_with("told: x") && cut.ends_with('…'), "{cut}");
    let broken = row("message from lead: ", "first\nsecond\u{1b}[31m");
    assert!(
        !broken.contains('\n') && !broken.contains('\u{1b}'),
        "a line break or an escape in a message never reaches the terminal raw: {broken:?}"
    );
}

#[test]
fn every_refusal_reads_name_what_dash_next_step_and_names_its_exit() {
    let session: SessionId = "0123456789abcdef0123456789abcdef".parse().unwrap();
    let all = [
        (
            Failed::Place {
                flag: Flag::Outbox,
                path: "/x".to_owned(),
                what: "it is a folder".to_owned(),
            },
            "outbox_path_unusable",
            Exit::Usage,
        ),
        (
            Failed::Same {
                path: "/x".to_owned(),
            },
            "inbox_is_outbox",
            Exit::Usage,
        ),
        (
            Failed::NoTell { session },
            "outbox_not_in_session",
            Exit::Usage,
        ),
        (
            Failed::NoSuchSession { session },
            "session_not_found",
            Exit::Usage,
        ),
        (
            Failed::Unreadable {
                session,
                detail: "disk".to_owned(),
            },
            "session_unreadable",
            Exit::CantCreate,
        ),
        (
            Failed::NoInbox { session },
            "session_has_no_inbox",
            Exit::Usage,
        ),
    ];
    for (failed, name, exit) in all {
        let said = failed.to_string();
        assert!(
            said.starts_with(&format!("{name}: ")) && said.contains(" — "),
            "{name}: {said}"
        );
        assert_eq!(failed.exit(), exit, "{name}");
    }
}
