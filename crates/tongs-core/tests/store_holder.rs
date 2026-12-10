#![cfg(test)]
#![cfg(unix)]
//! Who holds a session's lock (design §3.5): the lock file names the process that took it, and a refused lock says
//! `held_here` when that is this process (a child it is starting keeps a copy of the descriptor from its `fork` to its
//! `exec`, and `flock` has no way to refuse the copy) and `locked` otherwise, never `held_here` on a guess. The fork
//! itself is not made here: a held lock whose file names this process is the same state, with no timing in it. This
//! binary starts no process.

#[path = "common/disk.rs"]
mod disk;

use std::fs;
use std::path::PathBuf;

use disk::{TempDir, lines};
use tongs_core::ids::SessionId;
use tongs_core::store::{DirStore, Store, StoreError, StoreLock};

/// A store in `dir` with session 7 in it, locked: the guard, and the lock file's path.
async fn held(dir: &TempDir) -> (DirStore, SessionId, StoreLock, PathBuf) {
    let store = DirStore::new(dir.path().join("sessions"));
    let id = SessionId::from_bytes([7; 16]);
    store.create(&id, &lines(&[])).await.unwrap();
    let lock = store.lock(&id).await.unwrap();
    let file = dir
        .path()
        .join("sessions")
        .join(id.to_string())
        .join("lock");
    (store, id, lock, file)
}

#[tokio::test]
async fn the_lock_file_names_the_process_that_took_the_lock() {
    let dir = TempDir::new();
    let (_store, _id, _lock, file) = held(&dir).await;
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        std::process::id().to_string(),
        "the holder's id, as text, and nothing else"
    );
}

#[tokio::test]
async fn a_lock_this_process_holds_is_held_here() {
    let dir = TempDir::new();
    let (store, id, _lock, _file) = held(&dir).await;
    let again = store.lock(&id).await;
    assert!(
        matches!(&again, Err(StoreError::HeldHere { session }) if *session == id),
        "the file names this process: {again:?}"
    );
    let text = again.map(|_| ()).unwrap_err().to_string();
    assert!(
        text.starts_with("held_here: ")
            && text.contains("this process")
            && !text.contains("another client"),
        "the person is told it is this process that holds it, and what to do: {text}"
    );
}

#[tokio::test]
async fn a_lock_the_file_names_to_another_process_is_locked_by_another_client() {
    let dir = TempDir::new();
    let (store, id, _lock, file) = held(&dir).await;
    // The id no process of this machine has been given as ours: the holder is someone else's.
    fs::write(&file, (std::process::id() ^ 1).to_string()).unwrap();
    let again = store.lock(&id).await;
    assert!(
        matches!(&again, Err(StoreError::Locked { session }) if *session == id),
        "another process holds it: {again:?}"
    );
    let text = again.map(|_| ()).unwrap_err().to_string();
    assert!(
        text.contains("another client"),
        "and the words say another client: {text}"
    );
}

#[tokio::test]
async fn a_lock_whose_file_names_nobody_is_locked_and_never_held_here() {
    let dir = TempDir::new();
    let (store, id, _lock, file) = held(&dir).await;
    for (what, bytes) in [
        (
            "an empty file (a holder between taking the lock and writing its id)",
            "",
        ),
        ("text that is not an id", "the holder"),
        ("an id that is not whole", "12 34"),
    ] {
        fs::write(&file, bytes).unwrap();
        let again = store.lock(&id).await;
        assert!(
            matches!(&again, Err(StoreError::Locked { .. })),
            "{what}: the holder is unknown, which is `locked`, never a guess that it is this process: {again:?}"
        );
    }
}

#[tokio::test]
async fn a_lock_let_go_is_taken_again_and_names_its_new_holder() {
    let dir = TempDir::new();
    let (store, id, lock, file) = held(&dir).await;
    fs::write(&file, "1").unwrap();
    drop(lock);
    let again = store.lock(&id).await;
    assert!(again.is_ok(), "no handle holds it: {:?}", again.map(|_| ()));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        std::process::id().to_string(),
        "and the file names the process that took it now, not the one that was there"
    );
}
