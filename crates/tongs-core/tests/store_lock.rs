#![cfg(all(test, unix))]
//! A session's lock and the processes a host starts (design §6.1): the lock goes with the handle that held it, and a
//! process started while it is held does not keep it, so a background process a tool leaves behind cannot hold a
//! session once the host has let it go or exited. This binary holds the one test: a process another test starts keeps
//! a copy of every descriptor open at its fork until its exec, so a lock reopened at once in a binary that spawns
//! elsewhere can meet that child.

#[path = "common/disk.rs"]
mod disk;

use std::os::unix::process::CommandExt as _;
use std::process::{Command, Stdio};

use disk::{TempDir, lines};
use tongs_core::ids::SessionId;
use tongs_core::store::{DirStore, Holder, Store, StoreError};

#[tokio::test]
async fn a_process_left_running_does_not_keep_a_session_locked() {
    let dir = TempDir::new();
    let store = DirStore::new(dir.path().join("sessions"), Holder::fixed(1));
    let id = SessionId::from_bytes([7; 16]);
    // The journal's bytes do not matter to the lock: no entries.
    store.create(&id, &lines(&[])).await.unwrap();

    let lock = store.lock(&id).await.unwrap();
    // Re-pinned 2026-12-11 (tongs76, tongs80; design §3.5). Derivation: the lock file holds the record of the holder
    // that
    // took the lock, and this second take is the same store's, so the file names its own token and the refusal is
    // `HeldHere` ("a handle of this process is still open"); it was `Locked` while the file was empty. FAIL-first: a
    // store that decides by the pid alone is caught by `store_holder`, which gives another holder the same pid.
    let held = store.lock(&id).await;
    assert!(
        matches!(held, Err(StoreError::HeldHere { session }) if session == id),
        "the lock holds while its handle is held, or this test proves nothing; the holder is this process: {held:?}"
    );

    // A process started as a tool's is: its own group, nothing of the host's but what it inherits.
    let mut child = Command::new("sleep")
        .arg("60")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .unwrap();
    drop(lock);
    let running = child.try_wait().unwrap().is_none();
    let again = store.lock(&id).await;
    // The child is ended before the verdict, so a failure does not leave it behind.
    child.kill().unwrap();
    child.wait().unwrap();

    assert!(
        running,
        "the process is still running when the lock is taken again"
    );
    assert!(
        again.is_ok(),
        "a session is open again while a process started under its lock still runs: {again:?}"
    );
}
