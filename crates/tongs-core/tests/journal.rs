#![cfg(test)]
//! The journal on both stores (design §3.3, §3.5, §6.2): heads replayed from entries, the repair at every byte of a
//! torn last line, a damaged line refused by name, the sync points, a dropped write and what the next call sees, the
//! lock, and the store listing.

mod common;
#[path = "common/disk.rs"]
mod disk;

use std::future::Future;
use std::pin::pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use common::{PathBuilder, assistant, header, tool, user};
use disk::{TempDir, lines};
use tongs_core::BoxFuture;
use tongs_core::engine::{CallId, EngineId, ModelName};
use tongs_core::entry::{
    ApproverKind, CommandEnd, CommandEntry, EngineEntry, EngineName, Entry, EntryBody, Folder,
    FolderPath, HeadEntry, HeadName, HeaderEntry, Kind, PolicyEntry, PolicyEvent, StartedEntry,
    ToolResult, Why,
};
use tongs_core::ids::{EntryId, RandomIds, SessionId};
use tongs_core::journal::{Journal, JournalError, Repair, RepairedCall};
use tongs_core::projection::{Projection, ProjectionError};
use tongs_core::store::{
    DirStore, Durability, FIRST_LINE_MAX, Holder, HolderToken, MemStore, Store, StoreError,
    StoreLock, StoreOp,
};
use tongs_core::tree::TreeError;
use tongs_core::units::Bytes;
use tongs_core::wire::WireProfile;

fn session(n: u64) -> SessionId {
    SessionId::from_bytes(u128::from(n).to_be_bytes())
}

/// A side or off-path entry hanging off the path's tip.
fn side(p: &mut PathBuilder, body: EntryBody) -> Entry {
    p.entry(p.tip, body)
}

fn started(entry: EntryId, call: &str) -> EntryBody {
    EntryBody::Started(StartedEntry {
        entry,
        call: CallId::new(call),
    })
}

/// A store of each kind; the `TempDir` keeps a `DirStore`'s root alive.
fn stores() -> Vec<(&'static str, Arc<dyn Store>, Option<TempDir>)> {
    let dir = TempDir::new();
    let on_disk: Arc<dyn Store> =
        Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    vec![
        ("MemStore", Arc::new(MemStore::new()), None),
        ("DirStore", on_disk, Some(dir)),
    ]
}

#[tokio::test]
async fn heads_are_replayed_from_entries() {
    for (name, store, _dir) in stores() {
        let mut path = PathBuilder::new();
        let root = path.path(header("s"));
        let question = path.path(user("q"));
        let answer = path.path(assistant("a", &[]));
        let mut journal = Journal::create(Arc::clone(&store), session(1), root)
            .await
            .unwrap();
        for entry in [question.clone(), answer.clone()] {
            journal.append(entry, Durability::Written).await.unwrap();
        }
        // Switch to a new head at the question, then answer differently there.
        let switch = side(
            &mut path,
            EntryBody::Head(HeadEntry {
                name: HeadName::new("retry").unwrap(),
                to: question.id,
            }),
        );
        journal.append(switch, Durability::Written).await.unwrap();
        path.tip = Some(question.id);
        let other = path.path(assistant("b", &[]));
        journal
            .append(other.clone(), Durability::Written)
            .await
            .unwrap();
        drop(journal);

        let (journal, repair) =
            Journal::open(Arc::clone(&store), session(1), &path.clock, &path.ids)
                .await
                .unwrap();
        assert!(repair.is_clean(), "{name}: a whole journal needs no repair");
        let tree = journal.tree();
        assert_eq!(
            tree.active().as_str(),
            "retry",
            "{name}: a head entry makes its head active"
        );
        assert_eq!(
            tree.active_entry(),
            other.id,
            "{name}: a path entry off the active head advances it"
        );
        let heads: Vec<_> = tree
            .heads()
            .map(|(name, id)| (name.as_str().to_owned(), id))
            .collect();
        assert_eq!(
            heads,
            vec![
                ("main".to_owned(), answer.id),
                ("retry".to_owned(), other.id)
            ],
            "{name}: main stays where it was; nothing but a head entry or its own path moves a head"
        );
        let path_ids: Vec<_> = tree.path().iter().map(|entry| entry.id).collect();
        assert_eq!(
            path_ids,
            vec![tree.entries()[0].id, question.id, other.id],
            "{name}: the active path runs from the root through the branch"
        );
    }
}

/// A torn-line case: a whole journal whose last line is cut at every byte, and the calls the repair must answer and the
/// head active after it, when that line survives whole and when it does not.
struct Torn {
    name: &'static str,
    entries: Vec<Entry>,
    whole: Vec<(&'static str, ToolResult)>,
    cut: Vec<(&'static str, ToolResult)>,
    active: [&'static str; 2],
}

/// What one cut's open must leave: the calls answered and the head active.
struct Expected {
    calls: Vec<RepairedCall>,
    active: &'static str,
}

/// Journals whose last line is an assistant entry with calls, a `started` mark and a `tool` entry on one head, then
/// the multi-head ones (`multi_head_cases`).
fn torn_cases() -> Vec<Torn> {
    let mut p = PathBuilder::new();
    let (h, u) = (p.path(header("s")), p.path(user("q")));
    let a = p.path(assistant("", &["a", "b", "c"]));
    let tool_a = p.path(tool("a", "A"));
    let started_b = side(&mut p, started(a.id, "b"));
    let tool_b = p.path(tool("b", "B"));
    let not_run = || ToolResult::NotRun;
    vec![
        Torn {
            name: "an assistant entry with calls",
            entries: vec![h.clone(), u.clone(), a.clone()],
            whole: vec![("a", not_run()), ("b", not_run()), ("c", not_run())],
            cut: vec![],
            active: ["main", "main"],
        },
        Torn {
            name: "a started mark",
            entries: vec![
                h.clone(),
                u.clone(),
                a.clone(),
                tool_a.clone(),
                started_b.clone(),
            ],
            whole: vec![("b", ToolResult::Interrupted), ("c", not_run())],
            cut: vec![("b", not_run()), ("c", not_run())],
            active: ["main", "main"],
        },
        Torn {
            name: "a tool entry",
            entries: vec![h, u, a, tool_a, started_b, tool_b],
            whole: vec![("c", not_run())],
            cut: vec![("b", ToolResult::Interrupted), ("c", not_run())],
            active: ["main", "main"],
        },
    ]
    .into_iter()
    .chain(multi_head_cases())
    .collect()
}

/// A `head` entry naming `name` at `to`, off the builder's tip.
fn head_at(p: &mut PathBuilder, name: &str, to: EntryId) -> Entry {
    side(
        p,
        EntryBody::Head(HeadEntry {
            name: HeadName::new(name).unwrap(),
            to,
        }),
    )
}

/// Journals with two heads (design §3.3): main answered `q`, then a branch `b1` at `q`. The last line is the branch's
/// `head` entry, the first path entry on the branch, an answer with calls on it, and a switch back to main.
fn multi_head_cases() -> Vec<Torn> {
    let mut p = PathBuilder::new();
    let (h, u) = (p.path(header("s")), p.path(user("q")));
    let main = p.path(assistant("on main", &[]));
    let branch = head_at(&mut p, "b1", u.id);
    p.tip = Some(u.id);
    let other = p.path(assistant("on b1", &[]));
    let back = head_at(&mut p, "main", main.id);
    p.tip = Some(u.id);
    let calls = p.path(assistant("", &["x", "y"]));
    let before = vec![h, u, main, branch];
    let with = |more: &[Entry]| [before.clone(), more.to_vec()].concat();
    vec![
        Torn {
            name: "a branch's head entry",
            entries: before.clone(),
            whole: vec![],
            cut: vec![],
            active: ["b1", "main"],
        },
        Torn {
            name: "the first path entry on a branch",
            entries: with(std::slice::from_ref(&other)),
            whole: vec![],
            cut: vec![],
            active: ["b1", "b1"],
        },
        Torn {
            name: "an answer with calls on a branch",
            entries: with(&[calls]),
            whole: vec![("x", ToolResult::NotRun), ("y", ToolResult::NotRun)],
            cut: vec![],
            active: ["b1", "b1"],
        },
        Torn {
            name: "a switch back to main",
            entries: with(&[other, back]),
            whole: vec![],
            cut: vec![],
            active: ["main", "b1"],
        },
    ]
}

fn repaired(calls: &[(&str, ToolResult)]) -> Vec<RepairedCall> {
    calls
        .iter()
        .map(|(call, result)| RepairedCall {
            call: CallId::new(*call),
            result: result.clone(),
        })
        .collect()
}

/// The most cuts in flight at once: each holds open files, and a default descriptor limit is 1024 on Linux.
const CUTS_IN_FLIGHT: usize = 64;

/// Opens every cut of every case's last line on `store`, then opens each again. The cuts run as concurrent tasks,
/// each on its own session, so a disk's syncs overlap; at most [`CUTS_IN_FLIGHT`] run at a time.
async fn torn_last_line_on(name: &'static str, store: Arc<dyn Store>) {
    let mut cuts = tokio::task::JoinSet::new();
    let mut n = 0;
    for case in torn_cases() {
        let (prefix, last) = case.entries.split_at(case.entries.len() - 1);
        let (prefix, last) = (lines(prefix), lines(last));
        for keep in 0..=last.len() {
            n += 1;
            let whole = keep == last.len();
            let expected = Expected {
                calls: repaired(if whole { &case.whole } else { &case.cut }),
                active: case.active[usize::from(!whole)],
            };
            let what = format!("{name}, {}, {keep} of {} bytes kept", case.name, last.len());
            let (store, prefix, last) = (Arc::clone(&store), prefix.clone(), last.clone());
            if cuts.len() >= CUTS_IN_FLIGHT
                && let Some(done) = cuts.join_next().await
            {
                done.unwrap();
            }
            cuts.spawn(open_cut(
                store,
                session(n),
                prefix,
                last,
                keep,
                expected,
                what,
            ));
        }
    }
    while let Some(done) = cuts.join_next().await {
        done.unwrap();
    }
}

/// Plants `prefix` and the first `keep` bytes of `last` as a session, opens it twice and checks each repair.
async fn open_cut(
    store: Arc<dyn Store>,
    id: SessionId,
    prefix: Vec<u8>,
    last: Vec<u8>,
    keep: usize,
    expected: Expected,
    what: String,
) {
    let mut planted = prefix.clone();
    planted.extend_from_slice(&last[..keep]);
    store.create(&id, &planted).await.unwrap();

    // Fresh random ids for the repair's entries: the planted ones count from 1.
    let (clock, ids) = (PathBuilder::new().clock, RandomIds::new().unwrap());
    let (journal, repair) = Journal::open(Arc::clone(&store), id, &clock, &ids)
        .await
        .unwrap();
    let whole = keep == last.len();
    let cut = if whole { 0 } else { keep };
    assert_eq!(
        repair.cut,
        Bytes::of_len(cut),
        "{what}: exactly the bytes after the last newline are cut"
    );
    assert_eq!(
        repair.calls, expected.calls,
        "{what}: each unanswered call is answered in call order, interrupted only if started"
    );
    assert_eq!(
        journal.tree().active().as_str(),
        expected.active,
        "{what}: the head the last whole line names is active"
    );
    let on_store = store.read(&id).await.unwrap();
    assert_eq!(
        journal.len(),
        Bytes::of_len(on_store.len()),
        "{what}: the journal knows its length"
    );
    let kept = if whole {
        prefix.len() + last.len()
    } else {
        prefix.len()
    };
    assert_eq!(
        &on_store[..kept],
        &planted[..kept],
        "{what}: everything before the torn line is untouched"
    );
    drop(journal);

    let (again, second) = Journal::open(Arc::clone(&store), id, &clock, &ids)
        .await
        .unwrap();
    assert_eq!(
        second,
        Repair::default(),
        "{what}: a second open repairs nothing"
    );
    assert_eq!(
        store.read(&id).await.unwrap(),
        on_store,
        "{what}: and writes nothing"
    );
    assert!(
        again.tree().path().len() >= 2,
        "{what}: the repaired path reads"
    );
    for (head, _) in again.tree().heads() {
        let path = again.tree().head_path(head).unwrap();
        let projection = Projection::new(path).unwrap_or_else(|error| {
            panic!("{what}: head {head}'s path projects after the repair: {error}")
        });
        let waiting = projection
            .waiting()
            .map(|(_, calls)| calls)
            .unwrap_or_default();
        assert!(
            waiting.is_empty(),
            "{what}: no call on head {head}'s path waits for a result: {waiting:?}"
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_torn_last_line_is_cut_at_every_byte_in_memory() {
    torn_last_line_on("MemStore", Arc::new(MemStore::new())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_torn_last_line_is_cut_at_every_byte_on_disk() {
    let dir = TempDir::new();
    torn_last_line_on(
        "DirStore",
        Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1))),
    )
    .await;
}

#[tokio::test]
async fn a_damaged_whole_line_is_refused_by_name_and_left_alone() {
    for (name, store, _dir) in stores() {
        let mut p = PathBuilder::new();
        let mut planted = lines(&[p.path(header("s"))]);
        planted.extend_from_slice(b"{\"v\":1,\"kind\":\n");
        planted.extend_from_slice(&lines(&[p.path(user("q"))]));
        store.create(&session(1), &planted).await.unwrap();
        let error = Journal::open(Arc::clone(&store), session(1), &p.clock, &p.ids)
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                JournalError::Format(tongs_core::entry::FormatError::Malformed { line: 2, .. })
            ),
            "{name}: a whole line that is not an entry is malformed at its line, got {error:?}"
        );
        assert_eq!(
            store.read(&session(1)).await.unwrap(),
            planted,
            "{name}: a damaged line is never cut, since cutting could lose history"
        );
    }
}

/// A store that records each append's durability and kinds, over a `MemStore`.
#[derive(Default)]
struct Recording {
    inner: MemStore,
    appends: Mutex<Vec<(Vec<Kind>, Durability)>>,
}

impl Store for Recording {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.create(id, lines)
    }
    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        self.inner.read(id)
    }
    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        let kinds = lines
            .split(|&b| b == b'\n')
            .filter(|line| !line.is_empty())
            .map(|line| Entry::from_line(line, 1).unwrap().kind())
            .collect();
        self.appends.lock().unwrap().push((kinds, durability));
        self.inner.append(id, lines, durability)
    }
    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.truncate(id, len)
    }
    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        self.inner.lock(id)
    }
    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        self.inner.list()
    }
}

#[tokio::test]
async fn started_head_and_policy_are_always_synced_and_a_repair_syncs_its_answers() {
    let store = Arc::new(Recording::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    let policy = side(
        &mut p,
        EntryBody::Policy(PolicyEntry {
            event: PolicyEvent::Start {
                approver: ApproverKind::Ask,
                env: vec![],
            },
        }),
    );
    journal.append(policy, Durability::Written).await.unwrap();
    journal
        .append(p.path(user("q")), Durability::Written)
        .await
        .unwrap();
    let a = p.path(assistant("", &["a", "b"]));
    let a_id = a.id;
    journal.append(a, Durability::Synced).await.unwrap();
    journal
        .append(side(&mut p, started(a_id, "a")), Durability::Written)
        .await
        .unwrap();
    journal
        .append(p.path(tool("a", "A")), Durability::Synced)
        .await
        .unwrap();
    drop(journal);
    let (_journal, repair) = Journal::open(store.clone(), session(1), &p.clock, &p.ids)
        .await
        .unwrap();
    assert_eq!(
        repair.calls,
        repaired(&[("b", ToolResult::NotRun)]),
        "the unanswered call is repaired"
    );

    let appends = store.appends.lock().unwrap().clone();
    assert_eq!(
        appends,
        vec![
            (vec![Kind::Policy], Durability::Synced),
            (vec![Kind::User], Durability::Written),
            (vec![Kind::Assistant], Durability::Synced),
            (vec![Kind::Started], Durability::Synced),
            (vec![Kind::Tool], Durability::Synced),
            (vec![Kind::Tool], Durability::Synced),
        ],
        "policy and started are synced though Written was asked; the caller's syncs are kept; a user entry is \
         only written; the repair's answers are one synced append"
    );
}

#[tokio::test]
async fn a_command_is_always_synced_though_written_was_asked() {
    let store = Arc::new(Recording::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    let command = p.path(EntryBody::Command(CommandEntry {
        command: "ls".to_owned(),
        ended: CommandEnd::Exited { code: 0 },
        output: "a\n".to_owned(),
    }));
    journal.append(command, Durability::Written).await.unwrap();
    let appends = store.appends.lock().unwrap().clone();
    assert_eq!(
        appends,
        vec![(vec![Kind::Command], Durability::Synced)],
        "a command has happened already and no run's last sync follows it: the journal syncs it whatever was asked"
    );
}

#[tokio::test]
async fn an_engine_entry_is_always_synced_though_written_was_asked() {
    let store = Arc::new(Recording::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    let moved = p.path(EntryBody::Engine(EngineEntry {
        name: EngineName::Named("fast".to_owned()),
        engine: EngineId {
            backend: "fake".into(),
            served_model: ModelName::new("m"),
            fingerprint: "unknown".into(),
        },
    }));
    journal.append(moved, Durability::Written).await.unwrap();
    let appends = store.appends.lock().unwrap().clone();
    assert_eq!(
        appends,
        vec![(vec![Kind::Engine], Durability::Synced)],
        "a move to another engine is what a reopening reads and no run's last sync follows it: the journal syncs it"
    );
}

#[tokio::test]
async fn a_sync_writes_only_when_a_written_line_waits_for_one() {
    let store = Arc::new(Recording::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    journal.sync().await.unwrap();
    journal
        .append(p.path(user("q")), Durability::Written)
        .await
        .unwrap();
    journal.sync().await.unwrap();
    journal.sync().await.unwrap();
    journal
        .append(p.path(assistant("a", &[])), Durability::Synced)
        .await
        .unwrap();
    journal.sync().await.unwrap();
    let appends = store.appends.lock().unwrap().clone();
    assert_eq!(
        appends,
        vec![
            (vec![Kind::User], Durability::Written),
            (vec![], Durability::Synced),
            (vec![Kind::Assistant], Durability::Synced),
        ],
        "a sync is one empty synced append, made only while a written line waits: not after the create, not twice, \
         not after a synced append, which made every line before it durable"
    );
}

#[tokio::test]
async fn a_journal_opened_clean_owes_one_sync_and_one_opened_after_a_repair_that_wrote_owes_none() {
    let store = Arc::new(Recording::default());
    // Another handle wrote a line and was dropped before it synced: this one cannot see that.
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    journal
        .append(p.path(user("q")), Durability::Written)
        .await
        .unwrap();
    drop(journal);
    let (mut journal, repair) = Journal::open(store.clone(), session(1), &p.clock, &p.ids)
        .await
        .unwrap();
    assert!(repair.is_clean(), "nothing to repair: {repair:?}");
    journal.sync().await.unwrap();
    journal.sync().await.unwrap();
    assert_eq!(
        store.appends.lock().unwrap().clone(),
        vec![
            (vec![Kind::User], Durability::Written),
            (vec![], Durability::Synced),
        ],
        "the open could not know the line was synced, so the first sync pays it, once"
    );
    drop(journal);

    // An open whose repair wrote (the unanswered call's `tool` entry is one synced append) owes nothing after it.
    store.appends.lock().unwrap().clear();
    let mut q = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(2), q.path(header("s")))
        .await
        .unwrap();
    journal
        .append(q.path(user("q")), Durability::Written)
        .await
        .unwrap();
    journal
        .append(q.path(assistant("", &["a"])), Durability::Written)
        .await
        .unwrap();
    drop(journal);
    let (mut journal, repair) = Journal::open(store.clone(), session(2), &q.clock, &q.ids)
        .await
        .unwrap();
    assert_eq!(
        repair.calls,
        repaired(&[("a", ToolResult::NotRun)]),
        "the unanswered call is repaired"
    );
    journal.sync().await.unwrap();
    let appends = store.appends.lock().unwrap().clone();
    assert_eq!(
        appends.last(),
        Some(&(vec![Kind::Tool], Durability::Synced)),
        "the repair's one synced append made every line durable, so the sync after the open writes nothing: {appends:?}"
    );
}

/// A store whose next armed append writes only its first `keep` bytes and then never returns, like a write cut off
/// by a dropped future mid-way. It records the byte count and durability of every append that returns.
#[derive(Default)]
struct Tearing {
    inner: MemStore,
    keep: Mutex<Option<usize>>,
    appends: Mutex<Vec<(usize, Durability)>>,
}

impl Store for Tearing {
    fn create<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.create(id, lines)
    }
    fn read<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        self.inner.read(id)
    }
    fn append<'a>(
        &'a self,
        id: &'a SessionId,
        lines: &'a [u8],
        durability: Durability,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        match self.keep.lock().unwrap().take() {
            None => {
                self.appends.lock().unwrap().push((lines.len(), durability));
                self.inner.append(id, lines, durability)
            }
            Some(keep) => Box::pin(async move {
                self.inner.append(id, &lines[..keep], durability).await?;
                std::future::pending().await
            }),
        }
    }
    fn truncate<'a>(
        &'a self,
        id: &'a SessionId,
        len: Bytes,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.truncate(id, len)
    }
    fn lock<'a>(&'a self, id: &'a SessionId) -> BoxFuture<'a, Result<StoreLock, StoreError>> {
        self.inner.lock(id)
    }
    fn list(&self) -> BoxFuture<'_, Result<Vec<SessionId>, StoreError>> {
        self.inner.list()
    }
}

/// Polls `future` once.
fn poll_once<F: Future>(future: F) -> Poll<F::Output> {
    let mut future = pin!(future);
    future
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
}

#[tokio::test]
async fn a_dropped_append_unsettles_the_journal_until_settle_cuts_its_torn_line() {
    let store = Arc::new(Tearing::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    let before = journal.len();

    // Dropped before its first poll: nothing ran, nothing to settle.
    drop(journal.append(p.path(user("never")), Durability::Written));
    assert!(
        !journal.is_unsettled(),
        "a future never polled wrote nothing and unsettles nothing"
    );
    p.tip = Some(journal.tree().active_entry());

    *store.keep.lock().unwrap() = Some(10);
    let torn = p.path(user("torn"));
    assert!(
        poll_once(journal.append(torn, Durability::Written)).is_pending(),
        "the torn write never returns"
    );
    assert!(
        journal.is_unsettled(),
        "a write dropped mid-way leaves the journal unsettled"
    );
    p.tip = Some(journal.tree().active_entry());
    let refused = journal
        .append(p.path(user("next")), Durability::Written)
        .await;
    assert!(
        matches!(refused, Err(JournalError::Unsettled { .. })),
        "an append after a dropped one is refused until settled, got {refused:?}"
    );

    let repair = journal.settle(&p.clock, &p.ids).await.unwrap();
    assert_eq!(repair.cut, Bytes::new(10), "settle cuts the 10 torn bytes");
    assert_eq!(
        journal.len(),
        before,
        "and the journal is back to its whole lines"
    );
    p.tip = Some(journal.tree().active_entry());
    journal
        .append(p.path(user("after")), Durability::Written)
        .await
        .unwrap();
    assert_eq!(
        journal.tree().path().len(),
        2,
        "appends work again after the settle"
    );
}

#[tokio::test]
async fn a_journal_left_unsettled_syncs_the_store_and_says_so_and_a_settle_says_whether_one_is_owed()
 {
    let store = Arc::new(Tearing::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();

    // A write that landed whole and never returned: the settle cuts nothing and writes nothing.
    let whole = p.path(user("whole"));
    *store.keep.lock().unwrap() = Some(lines(std::slice::from_ref(&whole)).len());
    assert!(poll_once(journal.append(whole, Durability::Synced)).is_pending());
    // PIN(2026-12-10): an unsettled journal's sync is made, and answers `unsettled`; it was refused with nothing
    // written. A sync writes no line, so it cannot tear one, and a run that a failed write ended makes the lines
    // written before it durable (design §3.3: a run's last entry is synced however the run ends). FAIL-first: on the
    // parent the store saw no append here.
    let unsettled = journal.sync().await;
    assert!(
        matches!(unsettled, Err(JournalError::Unsettled { .. })),
        "a sync of an unsettled journal says so by name, got {unsettled:?}"
    );
    assert_eq!(
        store.appends.lock().unwrap().clone(),
        vec![(0, Durability::Synced)],
        "the sync was made all the same: it writes no line"
    );
    let repair = journal.settle(&p.clock, &p.ids).await.unwrap();
    assert!(repair.is_clean(), "the line landed whole: {repair:?}");
    assert_eq!(
        store.appends.lock().unwrap().len(),
        1,
        "the settle writes nothing"
    );
    journal.sync().await.unwrap();
    assert_eq!(
        store.appends.lock().unwrap().clone(),
        vec![(0, Durability::Synced), (0, Durability::Synced)],
        "the line may have landed without its sync, so the settled journal owes one"
    );

    // A write torn mid-way: the settle's cut syncs the store, so nothing is owed after it.
    p.tip = Some(journal.tree().active_entry());
    *store.keep.lock().unwrap() = Some(10);
    assert!(poll_once(journal.append(p.path(user("torn")), Durability::Written)).is_pending());
    let repair = journal.settle(&p.clock, &p.ids).await.unwrap();
    assert_eq!(repair.cut, Bytes::new(10), "the torn bytes are cut");
    journal.sync().await.unwrap();
    assert_eq!(
        store.appends.lock().unwrap().len(),
        2,
        "a cut syncs every line, so the sync after it writes nothing"
    );
}

#[tokio::test]
async fn a_sync_that_ends_before_the_next_write_leaves_that_write_a_sync_of_its_own() {
    let store = Arc::new(Tearing::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    journal
        .append(p.path(user("q")), Durability::Written)
        .await
        .unwrap();
    journal.sync().await.unwrap();
    journal
        .append(p.path(user("r")), Durability::Written)
        .await
        .unwrap();
    journal.sync().await.unwrap();
    let synced: Vec<(bool, Durability)> = store
        .appends
        .lock()
        .unwrap()
        .iter()
        .map(|&(len, durability)| (len == 0, durability))
        .collect();
    assert_eq!(
        synced,
        [
            (false, Durability::Written),
            (true, Durability::Synced),
            (false, Durability::Written),
            (true, Durability::Synced),
        ],
        "the first sync covered the line before it, not the one after"
    );
}

#[tokio::test]
async fn a_sync_dropped_before_its_end_leaves_the_journal_writable_and_the_sync_owed() {
    let store = Arc::new(Tearing::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    journal
        .append(p.path(user("q")), Durability::Written)
        .await
        .unwrap();
    *store.keep.lock().unwrap() = Some(0);
    assert!(
        poll_once(journal.sync()).is_pending(),
        "the sync never returns"
    );
    assert!(
        !journal.is_unsettled(),
        "a sync writes no line, so a dropped one tears none"
    );
    journal
        .append(p.path(user("r")), Durability::Written)
        .await
        .unwrap();
    journal.sync().await.unwrap();
    assert_eq!(
        store.appends.lock().unwrap().last(),
        Some(&(0, Durability::Synced)),
        "the dropped sync may not have reached the disk, so the next one is still owed and made"
    );
}

#[tokio::test]
async fn a_settle_dropped_at_its_repair_leaves_the_journal_unsettled_until_a_settle_ends() {
    let store = Arc::new(Tearing::default());
    let mut p = PathBuilder::new();
    let mut journal = Journal::create(store.clone(), session(1), p.path(header("s")))
        .await
        .unwrap();
    journal
        .append(p.path(user("q")), Durability::Written)
        .await
        .unwrap();
    journal
        .append(p.path(assistant("", &["a"])), Durability::Synced)
        .await
        .unwrap();
    *store.keep.lock().unwrap() = Some(0);
    assert!(
        poll_once(journal.settle(&p.clock, &p.ids)).is_pending(),
        "the repair's write never returns"
    );
    assert!(
        journal.is_unsettled(),
        "a settle dropped mid-way settles nothing"
    );
    let write = journal.append(p.path(user("r")), Durability::Written).await;
    assert!(
        matches!(write, Err(JournalError::Unsettled { .. })),
        "a write after the dropped settle is refused by name, got {write:?}"
    );
    let repair = journal.settle(&p.clock, &p.ids).await.unwrap();
    assert_eq!(
        repair.calls,
        repaired(&[("a", ToolResult::NotRun)]),
        "the settle that ends makes the repair the dropped one did not"
    );
    let before = store.appends.lock().unwrap().len();
    journal.sync().await.unwrap();
    assert_eq!(
        store.appends.lock().unwrap().len(),
        before,
        "the repair's write was synced, so nothing is owed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn on_disk_a_dropped_append_already_on_the_pool_lands_whole_before_the_next_operation() {
    let dir = TempDir::new();
    let store: Arc<dyn Store> =
        Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)));
    for round in 0..20 {
        let mut p = PathBuilder::new();
        let root = p.path(header("s"));
        let root_line = lines(std::slice::from_ref(&root));
        let mut journal = Journal::create(Arc::clone(&store), session(round + 1), root)
            .await
            .unwrap();
        let dropped = p.path(user("dropped"));
        let dropped_id = dropped.id;
        let dropped_line = lines(std::slice::from_ref(&dropped));
        // The first poll hands the write to the blocking pool and then asks for its result. The
        // pool's thread can finish before that question is put (seen on a loaded runner, 2026-12-13),
        // and then there is no future left to drop: the append simply ended, and must have ended well.
        // Either way the lines below hold: the write is whole and the next operation sees it.
        if let Poll::Ready(ended) = poll_once(journal.append(dropped, Durability::Synced)) {
            ended.unwrap_or_else(|e| panic!("round {round}: the append that ended failed: {e}"));
        }
        // The session's gate is held by the write itself, so settle's read waits for it to finish.
        let repair = journal.settle(&p.clock, &p.ids).await.unwrap();
        assert_eq!(
            repair,
            Repair::default(),
            "round {round}: a write on the pool finishes whole"
        );
        assert!(
            journal.tree().get(dropped_id).is_some(),
            "round {round}: the next operation sees the dropped write, which it waited for"
        );
        p.tip = Some(journal.tree().active_entry());
        let later = p.path(user("later"));
        let later_line = lines(std::slice::from_ref(&later));
        journal.append(later, Durability::Written).await.unwrap();
        assert_eq!(
            store.read(&session(round + 1)).await.unwrap(),
            [root_line, dropped_line, later_line].concat(),
            "round {round}: the lines are in the order their writes started"
        );
    }
}

/// A second handle on `store` that is another client's: for a `DirStore`, a store over the same directory whose holder
/// is
/// another process's (the same pid, as two containers over one state directory have, and another token); a `MemStore`
/// has one process's handles only and cannot tell holders apart, so its other client is the same store.
fn another_client(store: &Arc<dyn Store>, dir: Option<&TempDir>, holder: Holder) -> Arc<dyn Store> {
    dir.map_or_else(
        || Arc::clone(store),
        |dir| Arc::new(DirStore::new(dir.path().join("sessions"), holder)),
    )
}

#[tokio::test]
async fn a_session_open_elsewhere_is_locked_and_still_viewable() {
    for (name, store, dir) in stores() {
        let mut p = PathBuilder::new();
        let journal = Journal::create(Arc::clone(&store), session(1), p.path(header("s")))
            .await
            .unwrap();
        // Another holder, with the pid of the first: its token is what tells them apart.
        let elsewhere = another_client(
            &store,
            dir.as_ref(),
            Holder::new(1, HolderToken::from_bytes([2; 16])),
        );
        let second = Journal::open(Arc::clone(&elsewhere), session(1), &p.clock, &p.ids).await;
        // Re-pinned 2026-12-11 (tongs80; design §3.5): the test was named for another client and ran this process's
        // own, which the lock file named by its pid. A `DirStore` over the same directory with another holder is
        // another
        // client, and its refusal is `locked`, with the holder's pid, whatever its own pid is; a `MemStore` cannot tell
        // holders apart and says `locked` with no pid.
        assert!(
            matches!(&second, Err(JournalError::Store(StoreError::Locked { .. }))),
            "{name}: another client's open is refused as locked, got {second:?}"
        );
        // The holder's pid is read from the lock file through the second handle, which only a platform whose lock is
        // advisory allows. Windows locks the file against every other handle's reads, so the holder line cannot be read
        // there and the store answers `locked` with no pid, as it does for any line it cannot read (2026-12-11: from
        // the code; CI runs no Windows, so this has not been run there).
        #[cfg(unix)]
        {
            let want_pid = dir.as_ref().map(|_| 1);
            assert!(
                matches!(
                    &second,
                    Err(JournalError::Store(StoreError::Locked { holder, .. })) if *holder == want_pid
                ),
                "{name}: the refusal names the holder's pid when the store knows it, got {second:?}"
            );
        }
        let view = Journal::view(store.as_ref(), session(1)).await.unwrap();
        assert_eq!(
            view.entries().len(),
            1,
            "{name}: a view reads without the lock"
        );
        drop(journal);
        assert!(
            Journal::open(Arc::clone(&elsewhere), session(1), &p.clock, &p.ids)
                .await
                .is_ok(),
            "{name}: the lock goes with the journal that held it"
        );
    }
}

#[tokio::test]
async fn a_session_open_through_another_handle_of_the_same_process_is_held_here() {
    for (name, store, dir) in stores() {
        let mut p = PathBuilder::new();
        let journal = Journal::create(Arc::clone(&store), session(1), p.path(header("s")))
            .await
            .unwrap();
        // The process's one holder, given to a second store over the same directory: this process's second handle.
        let sibling = another_client(&store, dir.as_ref(), Holder::fixed(1));
        let second = Journal::open(sibling, session(1), &p.clock, &p.ids).await;
        let held_here = matches!(
            second,
            Err(JournalError::Store(StoreError::HeldHere { .. }))
        );
        let locked = matches!(second, Err(JournalError::Store(StoreError::Locked { .. })));
        assert!(
            held_here || locked,
            "{name}: the second handle's open is refused by one of the two lock refusals, got {second:?}"
        );
        // That the holder is this process's is read from the lock file through the second handle, which only a
        // platform whose lock is advisory allows. Windows locks the file against every other handle's reads, so the
        // holder line cannot be read there and a `DirStore` answers `locked` with no pid, as for any line it cannot read
        // (2026-12-11: from the code; CI runs no Windows, so this has not been run there).
        #[cfg(unix)]
        assert!(
            // A `MemStore` cannot tell holders apart, so every handle of it is another client's.
            if dir.is_some() { held_here } else { locked },
            "{name}: the holder is this process's, so a `DirStore` says held_here and a `MemStore` locked, got {second:?}"
        );
        drop(journal);
    }
}

#[tokio::test]
async fn an_entry_that_breaks_the_tree_is_refused_before_it_is_written() {
    for (name, store, _dir) in stores() {
        let mut p = PathBuilder::new();
        let mut journal = Journal::create(Arc::clone(&store), session(1), p.path(header("s")))
            .await
            .unwrap();
        let q = p.path(user("q"));
        let q_id = q.id;
        journal.append(q, Durability::Written).await.unwrap();
        let length = store.read(&session(1)).await.unwrap().len();

        p.tip = Some(q_id);
        let mut stray = p.path(user("stray"));
        stray.parent = Some(EntryId::from_bytes([9; 16]));
        let refused = journal.append(stray, Durability::Written).await;
        assert!(
            matches!(
                refused,
                Err(JournalError::Tree(TreeError::UnknownParent { line: 3, .. }))
            ),
            "{name}: an unknown parent is refused at the line it would have been, got {refused:?}"
        );
        p.tip = Some(journal.tree().entries()[0].id);
        let off_head = side(&mut p, started(q_id, "x"));
        let refused = journal.append(off_head, Durability::Written).await;
        assert!(
            matches!(
                refused,
                Err(JournalError::Tree(TreeError::SideOffHead { .. }))
            ),
            "{name}: a side entry must hang off the active head's entry, got {refused:?}"
        );
        assert_eq!(
            store.read(&session(1)).await.unwrap().len(),
            length,
            "{name}: a refused entry writes nothing"
        );
        assert!(
            !journal.is_unsettled(),
            "{name}: and leaves the journal settled"
        );
    }
}

#[tokio::test]
async fn an_entry_that_breaks_guarantee_one_is_refused_before_it_is_written() {
    for (name, store, _dir) in stores() {
        let mut p = PathBuilder::new();
        let mut journal = Journal::create(Arc::clone(&store), session(1), p.path(header("s")))
            .await
            .unwrap();
        journal
            .append(p.path(user("q")), Durability::Written)
            .await
            .unwrap();
        let calls = p.path(assistant("", &["a", "b"]));
        let calls_id = calls.id;
        journal.append(calls, Durability::Synced).await.unwrap();

        let length = store.read(&session(1)).await.unwrap().len();
        let refused = journal
            .append(p.path(user("too soon")), Durability::Written)
            .await;
        assert!(
            matches!(
                refused,
                Err(JournalError::Path(ProjectionError::UnansweredCalls { .. }))
            ),
            "{name}: a user entry while calls wait is refused, got {refused:?}"
        );
        p.tip = Some(calls_id);
        let refused = journal
            .append(p.path(tool("b", "B")), Durability::Written)
            .await;
        assert!(
            matches!(
                refused,
                Err(JournalError::Path(ProjectionError::UnexpectedTool { .. }))
            ),
            "{name}: a result out of call order is refused, got {refused:?}"
        );
        assert_eq!(
            store.read(&session(1)).await.unwrap().len(),
            length,
            "{name}: a refused entry writes nothing"
        );

        p.tip = Some(calls_id);
        for call in ["a", "b"] {
            journal
                .append(p.path(tool(call, "out")), Durability::Synced)
                .await
                .unwrap();
        }
        journal
            .append(p.path(user("now")), Durability::Written)
            .await
            .unwrap();
        let main = journal.tree().active_entry();

        // A branch off the assistant entry is checked along its own path, where both calls still wait.
        let length = store.read(&session(1)).await.unwrap().len();
        p.tip = Some(calls_id);
        let refused = journal
            .append(p.path(user("a branch")), Durability::Written)
            .await;
        assert!(
            matches!(
                refused,
                Err(JournalError::Path(ProjectionError::UnansweredCalls { .. }))
            ),
            "{name}: a branch that skips the calls is refused, got {refused:?}"
        );
        assert_eq!(
            store.read(&session(1)).await.unwrap().len(),
            length,
            "{name}: and writes nothing"
        );
        p.tip = Some(calls_id);
        journal
            .append(p.path(tool("a", "other")), Durability::Synced)
            .await
            .unwrap();
        assert_eq!(
            journal.tree().active_entry(),
            main,
            "{name}: a branch leaves the active head where it was"
        );

        drop(journal);
        let (reopened, repair) = Journal::open(Arc::clone(&store), session(1), &p.clock, &p.ids)
            .await
            .unwrap();
        assert!(
            repair.is_clean(),
            "{name}: what append accepted opens without repair"
        );
        assert_eq!(
            reopened.tree().path().len(),
            6,
            "{name}: header, user, assistant, two tools, user"
        );
    }
}

#[tokio::test]
async fn a_head_entry_is_refused_while_the_active_paths_calls_wait() {
    for (name, store, _dir) in stores() {
        let mut p = PathBuilder::new();
        let mut journal = Journal::create(Arc::clone(&store), session(1), p.path(header("s")))
            .await
            .unwrap();
        let question = p.path(user("q"));
        let question_id = question.id;
        journal.append(question, Durability::Written).await.unwrap();
        journal
            .append(p.path(assistant("", &["a"])), Durability::Synced)
            .await
            .unwrap();

        let length = store.read(&session(1)).await.unwrap().len();
        let refused = journal
            .append(head_at(&mut p, "b1", question_id), Durability::Synced)
            .await;
        assert!(
            matches!(
                refused,
                Err(JournalError::Path(ProjectionError::CallsPending { .. }))
            ),
            "{name}: a head move away from waiting calls is refused (a repair answers only the active path), got \
             {refused:?}"
        );
        assert_eq!(
            store.read(&session(1)).await.unwrap().len(),
            length,
            "{name}: and writes nothing"
        );
        journal
            .append(p.path(tool("a", "A")), Durability::Synced)
            .await
            .unwrap();
        journal
            .append(head_at(&mut p, "b1", question_id), Durability::Synced)
            .await
            .unwrap();
        assert_eq!(
            journal.tree().active().as_str(),
            "b1",
            "{name}: once the calls are answered the head moves"
        );
    }
}

#[tokio::test]
async fn the_store_lists_its_sessions_in_id_order() {
    for (name, store, dir) in stores() {
        let mut p = PathBuilder::new();
        let root = lines(&[p.path(header("s"))]);
        for n in [3, 1, 2] {
            store.create(&session(n), &root).await.unwrap();
        }
        if let Some(dir) = &dir {
            std::fs::create_dir_all(dir.path().join("sessions").join(".tmp-junk")).unwrap();
            std::fs::write(dir.path().join("sessions").join("notes.txt"), b"x").unwrap();
        }
        assert_eq!(
            store.list().await.unwrap(),
            vec![session(1), session(2), session(3)],
            "{name}: sessions in id order; other names under the root are not sessions"
        );
        let again = store.create(&session(2), &root).await;
        assert!(
            matches!(again, Err(StoreError::Exists { .. })),
            "{name}: a taken id is refused, got {again:?}"
        );
    }
    let missing = DirStore::new(TempDir::new().path().join("never-made"), Holder::fixed(1));
    assert_eq!(
        missing.list().await.unwrap(),
        vec![],
        "a missing root holds no sessions"
    );
}

/// Whether `text` has the shape `<name>: <what> — <next step>`, `name` in snake case.
fn named(text: &str) -> bool {
    let Some((name, rest)) = text.split_once(": ") else {
        return false;
    };
    let snake = !name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'_');
    rest.rsplit_once(" — ")
        .is_some_and(|(what, next)| snake && !what.is_empty() && !next.trim().is_empty())
}

#[test]
fn every_store_tree_and_journal_error_names_itself_and_a_next_step() {
    let id = EntryId::from_bytes([1; 16]);
    let texts = [
        StoreError::NotFound {
            session: session(1),
        }
        .to_string(),
        StoreError::Exists {
            session: session(1),
        }
        .to_string(),
        StoreError::Locked {
            session: session(1),
            holder: None,
        }
        .to_string(),
        StoreError::Locked {
            session: session(1),
            holder: Some(4242),
        }
        .to_string(),
        StoreError::HeldHere {
            session: session(1),
        }
        .to_string(),
        StoreError::FirstLineTooLong {
            session: session(1),
            bound: Bytes::new(16),
        }
        .to_string(),
        StoreError::BadLength {
            session: session(1),
            to: Bytes::new(9),
            len: Bytes::new(3),
        }
        .to_string(),
        StoreError::Io {
            op: StoreOp::Append,
            path: "/x".into(),
            source: std::io::Error::other("disk full"),
        }
        .to_string(),
        StoreError::NoRuntime.to_string(),
        StoreError::ShutDown { op: StoreOp::Read }.to_string(),
        TreeError::BadRoot {
            line: 1,
            kind: Kind::User,
            parent: None,
        }
        .to_string(),
        TreeError::SecondRoot { line: 2, id }.to_string(),
        TreeError::DuplicateId { line: 2, id }.to_string(),
        TreeError::UnknownParent {
            line: 2,
            id,
            parent: id,
        }
        .to_string(),
        TreeError::ParentOffPath {
            line: 2,
            id,
            parent: id,
            parent_kind: Kind::Head,
        }
        .to_string(),
        TreeError::SideOffHead {
            line: 2,
            kind: Kind::Started,
            parent: id,
            head: id,
        }
        .to_string(),
        TreeError::BadHeadTarget {
            line: 2,
            name: HeadName::main(),
            to: id,
        }
        .to_string(),
        JournalError::Empty {
            session: session(1),
        }
        .to_string(),
        JournalError::Unsettled {
            session: session(1),
        }
        .to_string(),
    ];
    for text in texts {
        assert!(
            named(&text),
            "`{text}` has the shape <name>: <what> — <next step>"
        );
    }
}

/// A header whose folder is `folder`, hanging off nothing.
fn header_in(p: &mut PathBuilder, folder: Folder) -> Entry {
    p.path(EntryBody::Header(HeaderEntry {
        system: "s".into(),
        tools: None,
        settings: None,
        wire: WireProfile::default(),
        why: Why::Start,
        folder,
    }))
}

#[tokio::test]
async fn the_folder_of_a_session_is_read_from_its_first_line_alone_on_every_store() {
    let recorded = Folder::At(FolderPath::new("/work/here").unwrap());
    let recording = Arc::new(Recording::default());
    let mut stores = stores();
    // A store that does not override the first-line read gets the trait's default, which reads the journal and cuts it.
    stores.push(("default", Arc::clone(&recording) as Arc<dyn Store>, None));
    for (name, store, _dir) in stores {
        let mut p = PathBuilder::new();
        let root = header_in(&mut p, recorded.clone());
        let mut bytes = lines(&[root]);
        // What follows the header is no entry at all: only the first line is read, so it is not met.
        bytes.extend_from_slice(b"not an entry\nnor is this one\n");
        store.create(&session(1), &bytes).await.unwrap();
        assert_eq!(
            Journal::folder(store.as_ref(), session(1)).await.unwrap(),
            recorded,
            "{name}: the folder the first header records, whatever follows it"
        );

        let mut q = PathBuilder::new();
        let root = header_in(&mut q, Folder::Unrecorded);
        store.create(&session(2), &lines(&[root])).await.unwrap();
        assert_eq!(
            Journal::folder(store.as_ref(), session(2)).await.unwrap(),
            Folder::Unrecorded,
            "{name}: a header that records none reads as none"
        );

        // The first line torn, no newline yet: nothing whole is in the journal.
        store.create(&session(3), b"{\"v\":1,\"id\"").await.unwrap();
        assert!(
            matches!(
                Journal::folder(store.as_ref(), session(3)).await,
                Err(JournalError::Empty { .. })
            ),
            "{name}: a torn first line is an empty journal, as the open says"
        );

        // A first line that is a whole entry and not a header.
        let mut r = PathBuilder::new();
        let first = r.path(user("not a header"));
        store.create(&session(4), &lines(&[first])).await.unwrap();
        assert!(
            matches!(
                Journal::folder(store.as_ref(), session(4)).await,
                Err(JournalError::Tree(TreeError::BadRoot { line: 1, .. }))
            ),
            "{name}: a journal starts with a header that has no parent, as the open says"
        );

        // A first line that is no entry.
        store.create(&session(5), b"{}\n").await.unwrap();
        assert!(
            matches!(
                Journal::folder(store.as_ref(), session(5)).await,
                Err(JournalError::Format(_))
            ),
            "{name}: a first line that is not an entry fails by name"
        );
        assert!(
            matches!(
                Journal::folder(store.as_ref(), session(6)).await,
                Err(JournalError::Store(StoreError::NotFound { .. }))
            ),
            "{name}: no journal at all"
        );
    }
}

#[tokio::test]
async fn a_first_line_past_the_bound_is_refused_by_name_on_every_store() {
    let bound = usize::try_from(FIRST_LINE_MAX.get()).unwrap();
    let recording = Arc::new(Recording::default());
    let mut stores = stores();
    stores.push(("default", Arc::clone(&recording) as Arc<dyn Store>, None));
    for (name, store, _dir) in stores {
        // One byte over the bound, newline or not: nothing tongs wrote.
        let mut over = vec![b'x'; bound];
        over.push(b'\n');
        store.create(&session(1), &over).await.unwrap();
        let refused = Journal::folder(store.as_ref(), session(1)).await;
        assert!(
            matches!(
                &refused,
                Err(JournalError::Store(StoreError::FirstLineTooLong { bound: named, .. }))
                    if *named == FIRST_LINE_MAX
            ),
            "{name}: a first line of the bound and a newline is over it, refused with the bound: {refused:?}"
        );
        // Exactly the bound, its newline included: read, and then refused as the entry it is not.
        let mut within = vec![b'x'; bound - 1];
        within.push(b'\n');
        store.create(&session(2), &within).await.unwrap();
        let read = Journal::folder(store.as_ref(), session(2)).await;
        assert!(
            matches!(&read, Err(JournalError::Format(_))),
            "{name}: a first line of exactly the bound is read, and fails as an entry, not as too long: {read:?}"
        );
    }
}

/// A header whose line, its newline included, is exactly `len` bytes: the system text is padded with a letter, which
/// JSON writes as itself, so one letter is one byte. Every `PathBuilder` starts at the same ids and times, so the line
/// without padding has one length, found with a first, empty header.
fn header_line_of(len: usize) -> Entry {
    let bare = lines(&[PathBuilder::new().path(header(""))]).len();
    let padding = len
        .checked_sub(bare)
        .expect("a line at least as long as a bare header");
    let root = PathBuilder::new().path(header(&"x".repeat(padding)));
    assert_eq!(
        lines(std::slice::from_ref(&root)).len(),
        len,
        "the padded header is the length asked for"
    );
    root
}

#[tokio::test]
async fn a_header_over_the_first_line_bound_is_refused_before_it_is_written_and_one_at_the_bound_is_read_back()
 {
    let bound = usize::try_from(FIRST_LINE_MAX.get()).unwrap();
    for (name, store, _dir) in stores() {
        // One byte over: refused by name, with what the line holds, and no session is left behind.
        let over = header_line_of(bound + 1);
        let refused = Journal::create(Arc::clone(&store), session(1), over).await;
        match refused {
            Err(JournalError::HeaderTooLarge {
                session: named,
                size,
                bound: said,
                system,
                tools,
            }) => {
                assert_eq!(named, session(1), "{name}: the session that was refused");
                assert_eq!(
                    (size, said),
                    (Bytes::of_len(bound + 1), FIRST_LINE_MAX),
                    "{name}: the line's length and the bound it is over"
                );
                assert!(
                    system > Bytes::of_len(bound - 1024) && tools == Bytes::new(0),
                    "{name}: the system text is what made it long, and no tools were asked: {system} / {tools}"
                );
            }
            other => panic!(
                "{name}: one byte over the bound is refused as too large: {:?}",
                other.map(|_| ())
            ),
        }
        assert!(
            store.list().await.unwrap().is_empty(),
            "{name}: a refused header leaves no session in the store"
        );
        let text = JournalError::HeaderTooLarge {
            session: session(1),
            size: Bytes::of_len(bound + 1),
            bound: FIRST_LINE_MAX,
            system: Bytes::new(7),
            tools: Bytes::new(9),
        }
        .to_string();
        assert!(
            named(&text)
                && text.starts_with("header_too_large: ")
                && text.contains("system text is 7 B")
                && text.contains("tool specs 9 B")
                && text.contains("fewer tools"),
            "{name}: the refusal names the parts and the way out: {text}"
        );

        // Exactly the bound, its newline included: made, and read back as the header it is by the first-line read, the
        // open and the viewer.
        let at = header_line_of(bound);
        let root_id = at.id;
        let journal = Journal::create(Arc::clone(&store), session(2), at)
            .await
            .unwrap_or_else(|error| {
                panic!("{name}: a header of exactly the bound is made: {error}")
            });
        drop(journal);
        let first = store.read_first_line(&session(2)).await.unwrap();
        assert_eq!(
            first.len(),
            bound,
            "{name}: the first-line read gives the whole line, as a store reads exactly the bound"
        );
        assert_eq!(
            Journal::folder(store.as_ref(), session(2)).await.unwrap(),
            Folder::Unrecorded,
            "{name}: and the folder read is not refused as too long"
        );
        let tree = Journal::view(store.as_ref(), session(2)).await.unwrap();
        assert_eq!(
            tree.active_entry(),
            root_id,
            "{name}: the viewer reads the one entry"
        );
    }
}
