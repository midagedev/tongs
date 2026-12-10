//! The first-line read of a file that has no end: how much of it is read.

use std::io::{self, Read};

use std::fs::{self, File, OpenOptions, TryLockError};

use super::{
    FACTS_LOCK, FIRST_LINE_MAX, TEMPORARY, Writing, create_temporary, first_line_of, replace_file,
};
use crate::ids::SessionId;
use crate::store::{Holder, StoreError, StoreOp, first_line_within_bound};

/// A source of `x` that never ends and that says so when it is asked for more than the bound and one byte allow.
struct Endless {
    served: u64,
}

impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        assert!(
            self.served <= FIRST_LINE_MAX.get() + 1,
            "the read went on past {} bytes of a file with no line end",
            self.served
        );
        buffer.fill(b'x');
        self.served += buffer.len() as u64;
        Ok(buffer.len())
    }
}

#[test]
fn a_first_line_read_stops_one_byte_past_the_bound_whatever_the_file_holds() {
    let mut endless = Endless { served: 0 };
    let line = first_line_of(&mut endless).unwrap();
    assert_eq!(
        endless.served,
        FIRST_LINE_MAX.get() + 1,
        "one byte more than the bound was asked of a source that has no end"
    );
    assert_eq!(
        line.len() as u64,
        FIRST_LINE_MAX.get() + 1,
        "and that is what was kept, which is over the bound"
    );
    let refused = first_line_within_bound(SessionId::from_bytes([1; 16]), line);
    assert!(
        matches!(&refused, Err(StoreError::FirstLineTooLong { bound, .. }) if *bound == FIRST_LINE_MAX),
        "the line is refused by name, with the bound: {refused:?}"
    );
}

#[test]
fn a_line_that_ends_within_the_bound_is_read_to_its_newline_and_no_further() {
    let mut text = vec![b'x'; 10];
    text.extend_from_slice(b"\nmore\n");
    assert_eq!(
        first_line_of(text.as_slice()).unwrap(),
        b"xxxxxxxxxx\n",
        "the first line, its newline included"
    );
    assert_eq!(
        first_line_of(&b"torn"[..]).unwrap(),
        b"torn",
        "a line with no newline yet is what there is of it"
    );
}

/// A scratch directory under the system's, removed with the test.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("tongs-dirstore-{what}-{}", std::process::id()));
        fs::remove_dir_all(&path).ok();
        fs::create_dir_all(&path).expect("a scratch directory");
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// The files of `dir`, by name.
fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("the directory lists")
        .map(|entry| {
            entry
                .expect("an entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[test]
fn two_temporary_files_of_one_holder_and_one_name_are_two_files() {
    // The overlap of two writes of one engine in one process: same pid, same token, same target name.
    let scratch = Scratch::new("unique");
    let writing = Writing::begin(&scratch.0).expect("the shared lock");
    let prefix = format!("{TEMPORARY}7-{}", Holder::fixed(7).token());
    let (first, _kept) =
        create_temporary(&writing, &scratch.0, &prefix, "e.json").expect("a first file");
    let (second, _also_kept) =
        create_temporary(&writing, &scratch.0, &prefix, "e.json").expect("a second file");
    assert_ne!(first, second, "two writes never share a temporary file");
    assert!(
        first.exists() && second.exists(),
        "both are there: the second did not open the first"
    );
}

#[test]
fn a_write_in_flight_holds_the_lock_the_sweep_needs_whole() {
    let scratch = Scratch::new("inflight");
    let writing = Writing::begin(&scratch.0).expect("the shared lock");
    let sweeper = OpenOptions::new()
        .write(true)
        .open(scratch.0.join(FACTS_LOCK))
        .expect("the lock file is there");
    assert!(
        matches!(sweeper.try_lock(), Err(TryLockError::WouldBlock)),
        "while a write holds its shared lock the exclusive one is refused, so no sweep runs"
    );
    let second = Writing::begin(&scratch.0).expect("a second write shares the lock");
    drop(writing);
    assert!(
        matches!(sweeper.try_lock(), Err(TryLockError::WouldBlock)),
        "and while any write of the two is in flight"
    );
    drop(second);
    assert!(
        sweeper.try_lock().is_ok(),
        "when the writes have all ended the sweep may take it"
    );
}

#[test]
fn a_write_sweeps_the_temporary_files_of_dead_writes_and_only_when_none_is_in_flight() {
    let scratch = Scratch::new("sweep");
    let facts = scratch.0.join("facts");
    fs::create_dir_all(&facts).expect("the facts directory");
    // What a process that died mid-write left: its own pid and token, a name no later process makes.
    let dead = facts.join(format!(
        "{TEMPORARY}4242-{}-0-e.json",
        Holder::fixed(9).token()
    ));
    fs::write(&dead, b"half").expect("a leftover");
    let target = facts.join("e.json");
    let holder = Holder::fixed(1);
    // A write is in flight (its shared lock is held): this write ends beside it and must leave the leftover.
    let in_flight = Writing::begin(&scratch.0).expect("the shared lock");
    replace_file(&scratch.0, &target, b"one", holder).expect("a write");
    assert!(
        dead.exists(),
        "a sweep never deletes while another write may own a temporary file"
    );
    drop(in_flight);
    replace_file(&scratch.0, &target, b"two", holder).expect("a write");
    assert!(
        !dead.exists(),
        "the write that ends with none in flight sweeps what dead writes left"
    );
    assert_eq!(
        fs::read(&target).expect("the facts file"),
        b"two",
        "the file is the last write's, whole"
    );
    assert_eq!(
        names(&facts),
        ["e.json"],
        "no temporary file is left by a write that succeeded"
    );
    let _lock: File =
        File::open(scratch.0.join(FACTS_LOCK)).expect("the lock file is kept, never read");
}

#[test]
fn a_write_that_fails_removes_its_own_temporary_file() {
    let scratch = Scratch::new("failed");
    let facts = scratch.0.join("facts");
    fs::create_dir_all(&facts).expect("the facts directory");
    // The rename over a directory fails: the target name is taken by one.
    let target = facts.join("e.json");
    fs::create_dir(&target).expect("a directory where the file would go");
    let error = replace_file(&scratch.0, &target, b"x", Holder::fixed(1))
        .expect_err("the rename is refused");
    assert!(
        matches!(
            error,
            StoreError::Io {
                op: StoreOp::WriteFacts,
                ..
            }
        ),
        "the refusal is the store's own, by the name of what it was doing: {error}"
    );
    assert_eq!(
        names(&facts),
        ["e.json"],
        "the failed write took its temporary file with it"
    );
}
