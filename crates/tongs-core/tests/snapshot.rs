#![cfg(test)]
//! A snapshot of a session (design §6.1): one state of its journal copied out, holding no handle on the session. This
//! binary starts no process, so a session dropped and opened again here meets no lock that another test's child keeps
//! from its fork to its exec.

mod common;
#[path = "common/disk.rs"]
mod disk;
#[path = "common/silent.rs"]
mod silent;

use std::sync::Arc;

use common::{PathBuilder, assistant, header, tool, user};
use disk::{TempDir, lines};
use silent::Silent;
use tongs_core::engine::Engine;
use tongs_core::entry::{HeadName, Kind};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::run::{Harness, HarnessConfig, Session};
use tongs_core::store::{DirStore, Holder, Store};

/// A harness over a `DirStore` in `dir`, and a session in it of one turn with a call and its answer that no `Session`
/// has locked before this open: the journal is stored whole, never made through a session that was then dropped.
async fn opened(dir: &TempDir) -> (Harness, SessionId, Session) {
    let store = Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    let mut p = PathBuilder::new();
    let entries = [
        p.path(header("s")),
        p.path(user("q")),
        p.path(assistant("let me look", &["c1"])),
        p.path(tool("c1", "found")),
        p.path(assistant("a", &[])),
    ];
    let id = SessionId::from_bytes([5; 16]);
    store.create(&id, &lines(&entries)).await.unwrap();
    let harness = Harness::new(
        HarnessConfig::new(Arc::clone(&store) as _, Arc::new(RandomIds::new().unwrap()))
            .engine(Arc::new(Silent {
                id: common::engine(),
            }) as Arc<dyn Engine>)
            .facts(
                common::engine(),
                EngineFacts::from_flags(Some("live-append:1"), None).unwrap(),
            ),
    )
    .unwrap();
    let session = harness.open_session(&id).await.unwrap();
    (harness, id, session)
}

#[tokio::test]
async fn a_snapshot_holds_no_lock_so_its_session_opens_again_while_the_snapshot_is_alive() {
    let dir = TempDir::new();
    let (harness, id, session) = opened(&dir).await;
    let snapshot = session.snapshot().unwrap();
    drop(session);
    let again = harness.open_session(&id).await;
    assert!(
        again.is_ok(),
        "the session opens again with a snapshot of it alive: it is a copy and holds no handle: {:?}",
        again.map(|_| ())
    );
    assert_eq!(
        snapshot.tree().await.unwrap().tree().len(),
        5,
        "and the snapshot is read after, as it was copied"
    );
}

#[tokio::test]
async fn a_snapshot_is_one_state_that_the_session_moving_on_does_not_change() {
    let dir = TempDir::new();
    let (_harness, _id, session) = opened(&dir).await;
    let before = session.snapshot().unwrap();
    let before_view = before.tree().await.unwrap();
    let answer = before_view
        .tree()
        .resident_entries()
        .rev()
        .find(|entry| entry.kind() == Kind::Assistant)
        .map(|entry| entry.id)
        .expect("the answer is in the tree");
    session
        .branch(answer, HeadName::new("again").unwrap())
        .await
        .unwrap();
    let after = session.snapshot().unwrap();
    assert_eq!(
        (
            before.tree().await.unwrap().tree().len(),
            after.tree().await.unwrap().tree().len()
        ),
        (5, 6),
        "a head written after the copy is in the later snapshot and not in the earlier one"
    );
    assert!(
        before
            .prices()
            .await
            .unwrap()
            .iter()
            .all(|(entry, _)| before_view.tree().path_to(*entry).is_some()),
        "the prices of a snapshot are of the entries of its own tree"
    );
    assert_eq!(before.session(), session.id(), "and it names its session");
}
