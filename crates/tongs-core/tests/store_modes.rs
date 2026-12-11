#![cfg(all(test, unix))]
//! Who may read what a session leaves on disk. A journal holds every message, the files a tool read and the output of
//! every command, so `DirStore` makes what it creates the owner's alone: a new session directory 0700, its
//! `journal.jsonl` and `lock` 0600, and the state directory and `sessions/` directory 0700 when it makes them. What is
//! already there keeps its mode. The tests read the mode bits, not access: the machine that runs them may be root.
//!
//! The process's umask can only take bits away from these modes, so the values below hold under any umask that leaves
//! the owner's bits (the usual 022 and 077 both do).

#[path = "common/disk.rs"]
mod disk;

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use disk::{TempDir, lines};
use tongs_core::engine::{EngineId, ModelName};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::SessionId;
use tongs_core::store::{DirStore, Durability, FactStore, Holder, Store};

/// What the tests return: the first error ends the test with its text.
type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// The permission bits of `path`.
fn mode(path: &Path) -> io::Result<u32> {
    Ok(fs::metadata(path)?.permissions().mode() & 0o777)
}

/// Sets `path`'s mode, as a person or an older build that used the umask's default left it.
fn set_mode(path: &Path, bits: u32) -> io::Result<()> {
    fs::set_permissions(path, fs::Permissions::from_mode(bits))
}

/// Asserts the modes of session `id` under `sessions`: the directory 0700, the journal and the lock 0600.
fn assert_private_session(sessions: &Path, id: &SessionId) -> io::Result<()> {
    let session = sessions.join(id.to_string());
    assert_eq!(mode(&session)?, 0o700, "the session directory");
    assert_eq!(mode(&session.join("journal.jsonl"))?, 0o600, "the journal");
    assert_eq!(mode(&session.join("lock"))?, 0o600, "the lock file");
    Ok(())
}

#[tokio::test]
async fn a_new_session_and_the_directories_made_for_it_are_the_owners_alone() -> Res<()> {
    let dir = TempDir::new();
    set_mode(dir.path(), 0o755)?;
    let state = dir.path().join("state");
    let sessions = state.join("sessions");
    let store = DirStore::new(&sessions, Holder::fixed(1));
    let id = SessionId::from_bytes([1; 16]);
    store.create(&id, &lines(&[])).await?;

    assert_eq!(mode(&state)?, 0o700, "the state directory tongs made");
    assert_eq!(mode(&sessions)?, 0o700, "the sessions directory tongs made");
    assert_private_session(&sessions, &id)?;
    assert_eq!(
        mode(dir.path())?,
        0o755,
        "the directory above, which was there, keeps its mode"
    );

    // A second session in the same root is as private, and the lock a take rewrites is still the owner's alone.
    let second = SessionId::from_bytes([2; 16]);
    store.create(&second, &lines(&[])).await?;
    drop(store.lock(&second).await?);
    assert_private_session(&sessions, &second)?;
    Ok(())
}

#[tokio::test]
async fn the_fact_file_that_comes_first_makes_the_same_private_root() -> Res<()> {
    let dir = TempDir::new();
    set_mode(dir.path(), 0o755)?;
    let state = dir.path().join("state");
    let sessions = state.join("sessions");
    let store = DirStore::new(&sessions, Holder::fixed(1));
    let engine = EngineId {
        backend: "bloomery".into(),
        served_model: ModelName::new("m"),
        fingerprint: "abc".into(),
    };
    store.write_facts(&engine, &EngineFacts::default()).await?;
    assert_eq!(
        mode(&state)?,
        0o700,
        "the state directory a fact write made"
    );
    assert_eq!(
        mode(&sessions)?,
        0o700,
        "the sessions directory a fact write made"
    );
    assert_eq!(mode(&sessions.join("facts"))?, 0o700, "the fact directory");

    // The session that follows finds the root there and adds its own private files.
    let id = SessionId::from_bytes([3; 16]);
    store.create(&id, &lines(&[])).await?;
    assert_eq!(mode(&sessions)?, 0o700, "the root is not touched again");
    assert_private_session(&sessions, &id)?;
    Ok(())
}

#[tokio::test]
async fn what_is_already_there_keeps_its_mode() -> Res<()> {
    let dir = TempDir::new();
    let sessions = dir.path().join("sessions");
    // A state the way an older build, or a person who wanted it shared, left it: world-readable.
    let old = SessionId::from_bytes([4; 16]);
    let old_dir = sessions.join(old.to_string());
    fs::create_dir_all(&old_dir)?;
    fs::write(old_dir.join("journal.jsonl"), b"")?;
    fs::write(old_dir.join("lock"), b"")?;
    set_mode(&sessions, 0o755)?;
    set_mode(&old_dir, 0o755)?;
    set_mode(&old_dir.join("journal.jsonl"), 0o644)?;
    set_mode(&old_dir.join("lock"), 0o644)?;

    let store = DirStore::new(&sessions, Holder::fixed(1));
    let new = SessionId::from_bytes([5; 16]);
    store.create(&new, &lines(&[])).await?;
    drop(store.lock(&old).await?);
    store.append(&old, b"{}\n", Durability::Synced).await?;

    assert_eq!(
        mode(&sessions)?,
        0o755,
        "the sessions directory that existed"
    );
    assert_eq!(mode(&old_dir)?, 0o755, "the old session directory");
    assert_eq!(mode(&old_dir.join("journal.jsonl"))?, 0o644, "its journal");
    assert_eq!(mode(&old_dir.join("lock"))?, 0o644, "its lock file");
    assert_private_session(&sessions, &new)?;
    Ok(())
}
