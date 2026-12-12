#![cfg(test)]
#![cfg(unix)]
//! Who holds a session's lock (design §3.5): the lock file holds the record of the holder that took it, `<pid>
//! <token>`,
//! and a refused lock says `held_here` when that token is the asking store's own (another handle of this process holds
//! it) and `locked`
//! otherwise, with the holder's pid when the file names one. Never `held_here` on a guess: a pid decides nothing, since
//! two processes of two containers can share one.
//!
//! Two `DirStore`s with different holders over one directory are two processes here. The fork itself is not made: a
//! held
//! lock whose file names the asker's holder is the same state, with no timing in it. This binary starts no process and
//! forges the lock file only where the case is a file no holder wrote (`malformed`).

#[path = "common/disk.rs"]
mod disk;

use std::fs;
use std::path::PathBuf;

use disk::{TempDir, lines};
use tongs_core::ids::SessionId;
use tongs_core::store::{DirStore, Holder, HolderToken, Holding, Store, StoreError, StoreLock};

/// The record a lock file holds for `holder`, as the design writes it: the pid, a space, the token, a newline.
fn record(holder: Holder) -> String {
    format!("{} {}\n", holder.pid(), holder.token())
}

/// The pid every holder here has unless a test says otherwise: the tokens are what tell them apart.
const SHARED_PID: u32 = 1;

/// A holder with pid `pid` and a token of `token`s.
fn holder(pid: u32, token: u8) -> Holder {
    Holder::new(pid, HolderToken::from_bytes([token; 16]))
}

/// The session every test locks.
fn id() -> SessionId {
    SessionId::from_bytes([7; 16])
}

/// The directory the stores of a test share, with session 7 in it.
struct Rig {
    dir: TempDir,
}

impl Rig {
    async fn new() -> Self {
        let rig = Self {
            dir: TempDir::new(),
        };
        rig.store(holder(SHARED_PID, 1))
            .create(&id(), &lines(&[]))
            .await
            .unwrap();
        rig
    }

    /// A store over the shared directory that calls itself `holder`: one process.
    fn store(&self, holder: Holder) -> DirStore {
        DirStore::new(self.dir.path().join("sessions"), holder)
    }

    /// Session 7's lock file.
    fn lock_file(&self) -> PathBuf {
        self.dir
            .path()
            .join("sessions")
            .join(id().to_string())
            .join("lock")
    }

    /// The lock taken by a store of `holder`.
    async fn taken_by(&self, holder: Holder) -> (DirStore, StoreLock) {
        let store = self.store(holder);
        let lock = store.lock(&id()).await.unwrap();
        (store, lock)
    }
}

/// The refusal of `store` taking session 7's lock, which must be one.
async fn refused(store: &DirStore) -> StoreError {
    store
        .lock(&id())
        .await
        .map(|_| ())
        .expect_err("another description holds the lock")
}

#[tokio::test]
async fn the_lock_file_holds_one_line_naming_the_holder_that_took_the_lock() {
    let rig = Rig::new().await;
    let first = holder(4242, 0xab);
    let (_store, _lock) = rig.taken_by(first).await;
    assert_eq!(
        fs::read_to_string(rig.lock_file()).unwrap(),
        format!("4242 {}\n", "ab".repeat(16)),
        "the pid in decimal, the token in 32 lowercase hex digits, and a newline: nothing else"
    );
}

#[tokio::test]
async fn a_lock_this_holder_holds_is_held_here_through_the_same_store_and_through_another() {
    let rig = Rig::new().await;
    let ours = holder(SHARED_PID, 1);
    let (store, _lock) = rig.taken_by(ours).await;
    // Another handle of the same process: a second store made with the process's one holder.
    let sibling = rig.store(ours);
    for (what, asker) in [("the same store", &store), ("a sibling store", &sibling)] {
        let again = refused(asker).await;
        assert!(
            matches!(&again, StoreError::HeldHere { session } if *session == id()),
            "{what}: the file names this holder's token: {again:?}"
        );
        let text = again.to_string();
        assert!(
            text.starts_with("held_here: ")
                && text.contains("this process")
                && !text.contains("another client"),
            "{what}: the person is told it is this process that holds it, and what to do: {text}"
        );
    }
}

#[tokio::test]
async fn a_lock_another_holder_holds_is_locked_even_when_its_pid_is_the_same() {
    let rig = Rig::new().await;
    let (_store, _lock) = rig.taken_by(holder(SHARED_PID, 1)).await;
    // Another process whose pid is the same (two containers over one state directory are both process 1): the token
    // is what differs, and the pid decides nothing.
    let other = rig.store(holder(SHARED_PID, 2));
    let again = refused(&other).await;
    assert!(
        matches!(&again, StoreError::Locked { session, holder: Some(SHARED_PID) } if *session == id()),
        "another holder has it, and the file names its pid: {again:?}"
    );
    let text = again.to_string();
    assert!(
        text.starts_with("locked: ")
            && text.contains("another client (process 1)")
            && !text.contains("this process"),
        "the words say another client and which process: {text}"
    );
}

#[tokio::test]
async fn a_refusal_names_the_pid_of_the_holder_the_file_names() {
    let rig = Rig::new().await;
    let (_store, _lock) = rig.taken_by(holder(4242, 1)).await;
    let again = refused(&rig.store(holder(77, 2))).await;
    assert!(
        matches!(
            &again,
            StoreError::Locked {
                holder: Some(4242),
                ..
            }
        ),
        "the holder's pid, not the asker's: {again:?}"
    );
    assert!(
        again.to_string().contains("another client (process 4242)"),
        "and the words carry it: {again}"
    );
}

#[tokio::test]
async fn a_lock_let_go_is_taken_again_and_names_its_new_holder() {
    let rig = Rig::new().await;
    let (_first, lock) = rig.taken_by(holder(4242, 1)).await;
    drop(lock);
    let (_second, _lock) = rig.taken_by(holder(77, 2)).await;
    assert_eq!(
        fs::read_to_string(rig.lock_file()).unwrap(),
        format!("77 {}\n", "02".repeat(16)),
        "the file names the holder that took it now, not the one that was there"
    );
    // The first holder, asking now, is another's refusal: its old record was written over.
    let again = refused(&rig.store(holder(4242, 1))).await;
    assert!(
        matches!(
            &again,
            StoreError::Locked {
                holder: Some(77),
                ..
            }
        ),
        "the earlier holder is told another has it, and which: {again:?}"
    );
}

#[tokio::test]
async fn a_lock_whose_file_is_not_a_record_is_locked_without_a_pid_and_never_held_here() {
    let rig = Rig::new().await;
    // A token with letters in it, so that its upper-case spelling is another text.
    let ours = holder(std::process::id(), 0xab);
    let (store, _lock) = rig.taken_by(ours).await;
    let own_record = record(ours);
    let cases: [(&str, Vec<u8>); 10] = [
        ("an empty file", Vec::new()),
        (
            "the pid-only file of an earlier build, naming this very process",
            std::process::id().to_string().into_bytes(),
        ),
        ("text that is not a record", b"the holder".to_vec()),
        ("two numbers", b"12 34".to_vec()),
        (
            "this holder's own record cut before its newline",
            own_record.trim_end().as_bytes().to_vec(),
        ),
        (
            "this holder's own record with another line after it",
            [own_record.as_bytes(), b"x\n"].concat(),
        ),
        (
            "this holder's own record with an upper-case token",
            own_record.to_uppercase().into_bytes(),
        ),
        ("bytes that are not UTF-8", vec![0xff, 0xfe, 0x00, 0x20]),
        ("a megabyte of text", vec![b'x'; 1 << 20]),
        (
            "a megabyte of this holder's own record",
            own_record.repeat((1 << 20) / own_record.len()).into_bytes(),
        ),
    ];
    let other = rig.store(holder(5, 5));
    for (what, bytes) in cases {
        fs::write(rig.lock_file(), &bytes).unwrap();
        for (who, asker) in [("this holder", &store), ("another", &other)] {
            let again = refused(asker).await;
            assert!(
                matches!(&again, StoreError::Locked { holder: None, .. }),
                "{what}, asked by {who}: the file names nobody, so the holder is unknown and never this process: {again:?}"
            );
            assert!(
                !again.to_string().contains("(process"),
                "{what}: no pid is shown that the file did not name: {again}"
            );
        }
    }
}

#[tokio::test]
async fn a_refused_take_writes_nothing_to_the_lock_file() {
    let rig = Rig::new().await;
    let (_store, _lock) = rig.taken_by(holder(SHARED_PID, 1)).await;
    let before = fs::read(rig.lock_file()).unwrap();
    for token in 2..6 {
        refused(&rig.store(holder(SHARED_PID, token))).await;
    }
    assert_eq!(
        fs::read(rig.lock_file()).unwrap(),
        before,
        "a refused take writes nothing: the file still names the holder that has the lock"
    );
}

#[tokio::test]
async fn a_viewer_asks_whether_a_session_is_held_and_takes_nothing_and_writes_nothing() {
    let rig = Rig::new().await;
    let viewer = rig.store(holder(2, 2));
    assert_eq!(
        viewer.holding(&id()).await.unwrap(),
        Holding::Free,
        "nobody holds it"
    );
    let owner = holder(3, 3);
    let (_store, lock) = rig.taken_by(owner).await;
    assert_eq!(
        viewer.holding(&id()).await.unwrap(),
        Holding::Held,
        "another client holds it"
    );
    assert_eq!(
        fs::read_to_string(rig.lock_file()).unwrap(),
        record(owner),
        "the question wrote nothing: the file still names the holder that took the lock"
    );
    drop(lock);
    assert_eq!(
        viewer.holding(&id()).await.unwrap(),
        Holding::Free,
        "the lock goes with its handle"
    );
    assert_eq!(
        fs::read_to_string(rig.lock_file()).unwrap(),
        record(owner),
        "and the file keeps naming the last holder, as it does without a question"
    );
    let after = rig.store(holder(4, 4)).lock(&id()).await;
    assert!(
        after.is_ok(),
        "the question let go: the session is lockable at once: {after:?}"
    );
    assert_eq!(
        viewer
            .holding(&SessionId::from_bytes([9; 16]))
            .await
            .unwrap(),
        Holding::Unreadable,
        "a session with no lock file to ask names neither"
    );
}
