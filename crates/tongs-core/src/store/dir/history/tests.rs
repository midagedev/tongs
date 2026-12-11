//! The reading of a history file's bytes, the key, and the lock's exclusivity and sharing. The writes are in
//! `tests/history.rs`.

use std::fs::{self, OpenOptions, TryLockError};
use std::path::PathBuf;

use crate::store::StoreError;

use super::{
    FILE_MAX, Files, HistoryKey, READ_MAX, lines_of, lock_appending, lock_reading, read_files,
};

fn read(bytes: &[u8], front_cut: bool) -> (Vec<String>, usize) {
    let (mut entries, mut unreadable) = (Vec::new(), 0);
    lines_of(bytes, front_cut, &mut entries, &mut unreadable);
    (entries, unreadable)
}

#[test]
fn each_complete_line_is_a_prompt_in_file_order() {
    let (entries, unreadable) = read(b"\"one\"\n\"two\"\n", false);
    assert_eq!(entries, ["one", "two"]);
    assert_eq!(unreadable, 0);
}

#[test]
fn a_prompt_with_a_newline_in_it_is_one_line_because_the_json_escapes_it() {
    let line = serde_json::to_string("a\nb\r\nc").expect("a string serializes");
    assert!(
        !line.contains('\n'),
        "the escaped prompt is one line: {line}"
    );
    let (entries, _) = read(format!("{line}\n").as_bytes(), false);
    assert_eq!(entries, ["a\nb\r\nc"]);
}

#[test]
fn a_last_line_with_no_newline_is_a_write_in_flight_and_is_not_read() {
    let (entries, unreadable) = read(b"\"one\"\n\"tw", false);
    assert_eq!(entries, ["one"], "the cut line is not a prompt");
    assert_eq!(
        unreadable, 0,
        "and it is not counted unreadable: it may still be completed"
    );
    let (whole, _) = read(b"\"one\"\n\"two\"", false);
    assert_eq!(
        whole,
        ["one"],
        "a complete JSON string with no newline is not yet a line either"
    );
}

#[test]
fn a_complete_line_that_is_not_a_string_is_skipped_and_counted_not_guessed_at() {
    let (entries, unreadable) = read(b"\"one\"\nnot json\n42\n{\"a\":1}\n\n\"two\"\n", false);
    assert_eq!(entries, ["one", "two"], "the lines on either side are read");
    assert_eq!(unreadable, 4, "text, a number, an object and an empty line");
}

#[test]
fn a_file_read_from_its_tail_drops_the_line_the_cut_landed_in() {
    let (entries, unreadable) = read(b"ne\"\n\"two\"\n\"three\"\n", true);
    assert_eq!(
        entries,
        ["two", "three"],
        "the first piece is a line's end: not a prompt, not counted"
    );
    assert_eq!(unreadable, 0);
    let (none, unreadable) = read(b"no line end at all", true);
    assert!(none.is_empty());
    assert_eq!(unreadable, 0);
}

#[test]
fn the_key_is_the_sha256_of_the_folder_in_hex_and_differs_by_folder() {
    let key = HistoryKey::of_folder("/work/a");
    assert_eq!(key.as_str().len(), 64);
    assert!(
        key.as_str()
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(
        key,
        HistoryKey::of_folder("/work/a"),
        "the same folder, the same key"
    );
    assert_ne!(
        key,
        HistoryKey::of_folder("/work/b"),
        "another folder, another key"
    );
    assert_eq!(
        HistoryKey::of_folder("").as_str(),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
        "the SHA-256 of nothing, as the standard gives it"
    );
}

#[test]
fn a_tail_read_covers_at_most_two_files_worth() {
    // The bound that keeps a file grown by hand from being read whole: two bounds, so a full file is read entire.
    assert_eq!(READ_MAX, 2 * FILE_MAX);
}

/// A folder of the test's own, removed when it drops.
struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tongs-history-{what}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("a folder");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

#[test]
fn the_append_lock_is_exclusive_while_held_and_free_once_dropped() {
    // The rotation (look at the size, move the file aside) is only safe for one writer at a time: two that both saw a
    // full file would both move it, and the second move would replace the first's older file with a nearly empty one.
    // A race to show that is not deterministic, so what is pinned is the lock itself: a second holder is refused
    // while the first holds it, and is let in when it lets go.
    let scratch = Scratch::new("lock");
    let files = Files::of(&scratch.0, &HistoryKey::of_folder("/work/a"));
    fs::create_dir_all(&files.dir).expect("the history folder");
    let held = lock_appending(&files).expect("the first holder is let in at once");
    let other = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&files.lock)
        .expect("the lock file was made");
    assert!(
        matches!(other.try_lock(), Err(TryLockError::WouldBlock)),
        "a second holder has to wait while the first holds the lock"
    );
    drop(held);
    assert!(
        other.try_lock().is_ok(),
        "the lock is free once the first holder drops it"
    );
}

#[test]
fn a_read_holds_the_lock_shared_so_a_write_waits_for_it_and_other_reads_do_not() {
    let scratch = Scratch::new("shared");
    let files = Files::of(&scratch.0, &HistoryKey::of_folder("/work/a"));
    fs::create_dir_all(&files.dir).expect("the history folder");
    drop(lock_appending(&files).expect("the lock file is made by the first write"));
    let reading = lock_reading(&files)
        .expect("a read is let in")
        .expect("the lock file is there");
    let other = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&files.lock)
        .expect("the lock file was made");
    assert!(
        matches!(other.try_lock(), Err(TryLockError::WouldBlock)),
        "a write has to wait while a read holds the lock"
    );
    assert!(
        other.try_lock_shared().is_ok(),
        "another read does not wait for the first"
    );
    other.unlock().expect("let go of the second read's lock");
    drop(reading);
    assert!(
        other.try_lock().is_ok(),
        "a write is let in once the read has let go"
    );
}

#[test]
fn a_read_of_a_project_never_written_makes_no_lock_file_and_finds_nothing() {
    let scratch = Scratch::new("never");
    let files = Files::of(&scratch.0, &HistoryKey::of_folder("/work/never"));
    assert!(
        lock_reading(&files).expect("no error").is_none(),
        "no lock file, no lock"
    );
    let read = read_files(&files, 10).expect("an empty history");
    assert!(read.entries.is_empty());
    assert!(
        !files.dir.exists() && !files.lock.exists(),
        "a read makes nothing"
    );
}

#[cfg(unix)]
#[test]
fn a_read_whose_lock_cannot_be_taken_is_an_error_naming_the_file_not_a_read_without_it() {
    // The lock file is a link to itself: opening it fails for every user, a superuser included.
    let scratch = Scratch::new("loop");
    let files = Files::of(&scratch.0, &HistoryKey::of_folder("/work/loop"));
    fs::create_dir_all(&files.dir).expect("the history folder");
    fs::write(&files.current, "\"one\"\n").expect("a history file");
    let name = files.lock.file_name().expect("a name");
    std::os::unix::fs::symlink(name, &files.lock).expect("a link to itself");
    let read = read_files(&files, 10);
    assert!(
        matches!(read, Err(StoreError::Io { .. })),
        "the history is not read around a lock that cannot be taken: {read:?}"
    );
}
