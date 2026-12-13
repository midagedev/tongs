#![cfg(test)]
//! The images of a session on disk (the vision design §b): the blob store's contract on both stores, and the journal's
//! side of it.
//!
//! - a blob is `blobs/<SHA-256 of its bytes>` in the session's directory, written whole or not at all, never rewritten
//!   while intact, replaced when damaged, read back only if its bytes hash to its name, and private to the user (mode 0700
//!   and 0600 on Unix);
//! - the blob is written before the line that names it ([`JournalError::ImageNotPut`] otherwise), so a crash leaves a blob
//!   no line names, which the next open or settle removes and counts in `Repair::blobs_removed`;
//! - a blob that is missing or damaged does not fail the open: the image is recorded unavailable, and a store that does
//!   not verify cannot hand over wrong bytes.

#[path = "common/disk.rs"]
#[expect(
    dead_code,
    reason = "the shared helpers' journal-lines writer is not used here"
)]
mod disk;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use disk::TempDir;

use tongs_core::BoxFuture;
use tongs_core::clock::{Clock, FixedClock};
use tongs_core::engine::CallId;
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::entry::{
    Compaction, Entry, EntryBody, Folder, FormatError, HeadEntry, HeadName, HeaderEntry, Origin,
    ToolEntry, ToolResult, UserEntry, Why,
};
use tongs_core::ids::{Ids, RandomIds, SeqIds, SessionId};
use tongs_core::image::{
    BlobHash, CheckedImage, HELD_BYTES, ImageLimits, ImagesFull, ToolImage, Unavailability,
};
use tongs_core::journal::{Journal, JournalError, Repair};
use tongs_core::outcome::{Reused, Usage};
use tongs_core::projection::{Projection, ProjectionError};
use tongs_core::run::{Harness, HarnessConfig, Session};
use tongs_core::store::{
    BlobStore, DirStore, Durability, Holder, MemStore, Put, Store, StoreError,
};
use tongs_core::units::{Bytes, UnixMillis};
use tongs_core::wire::WireProfile;
use tongs_fake::{FakeServer, Reply};

fn fixture(name: &str) -> CheckedImage {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/images")
        .join(name);
    CheckedImage::check(std::fs::read(path).unwrap(), &ImageLimits::default()).unwrap()
}

fn red() -> CheckedImage {
    fixture("px_red_8x6.png")
}

fn green() -> CheckedImage {
    fixture("px_green_6x8.png")
}

/// A store of one kind with one session in it, and where that kind keeps a blob.
trait Kept: Store + BlobStore + 'static {}
impl<T: Store + BlobStore + 'static> Kept for T {}

fn header_entry(ids: &SeqIds, clock: &FixedClock) -> Entry {
    Entry {
        id: ids.entry(),
        parent: None,
        at: clock.now(),
        body: EntryBody::Header(HeaderEntry {
            system: "S".into(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::Unrecorded,
        }),
    }
}

/// A session of `store` made through a journal, which is dropped (its lock released): the session's id, and the header's.
async fn session_in<S: Kept>(store: &Arc<S>) -> SessionId {
    let (ids, clock) = (
        SeqIds::new(),
        FixedClock::new(UnixMillis::new(1_765_000_000_000)),
    );
    let id = ids.session();
    let root = header_entry(&ids, &clock);
    let store: Arc<dyn Store> = Arc::clone(store) as Arc<dyn Store>;
    Journal::create(store, id, root).await.unwrap();
    id
}

/// What the two stores do the same: the contract of [`BlobStore`].
async fn contract(store: Arc<impl Kept>) {
    let session = session_in(&store).await;
    let (red, green) = (red(), green());
    assert_eq!(
        store.blobs(&session).await.unwrap(),
        Vec::<BlobHash>::new(),
        "a session with no image has no blob"
    );

    assert_eq!(
        store.put_blob(&session, &red).await.unwrap(),
        Put::Written,
        "a blob that is not there is written"
    );
    assert_eq!(
        store.put_blob(&session, &red).await.unwrap(),
        Put::Existed,
        "an intact blob of that hash is not written again"
    );
    assert_eq!(
        store.read_blob(&session, red.sha256()).await.unwrap(),
        red.bytes(),
        "it reads back whole"
    );
    store.put_blob(&session, &green).await.unwrap();
    let mut both = vec![red.sha256(), green.sha256()];
    both.sort_unstable();
    assert_eq!(
        store.blobs(&session).await.unwrap(),
        both,
        "the session's blobs are listed in hash order"
    );

    store.remove_blob(&session, red.sha256()).await.unwrap();
    assert!(
        matches!(
            store.read_blob(&session, red.sha256()).await,
            Err(StoreError::ImageUnavailable {
                why: Unavailability::Missing,
                ..
            })
        ),
        "a removed blob is missing"
    );
    store.remove_blob(&session, red.sha256()).await.unwrap();
    assert_eq!(
        store.blobs(&session).await.unwrap(),
        vec![green.sha256()],
        "a blob that is not there is already removed, and the other stays"
    );

    // `SeqIds` counts from the same start each time, so the session made above is not the second one it gives.
    let ids = SeqIds::new();
    assert_eq!(
        ids.session(),
        session,
        "the first id of a fresh sequence is the session made above"
    );
    let unknown = ids.session();
    assert!(
        matches!(
            store.put_blob(&unknown, &red).await,
            Err(StoreError::NotFound { .. })
        ),
        "a session the store does not hold has no blobs to write"
    );
}

#[tokio::test]
async fn a_dir_store_keeps_blobs_as_the_contract_says() {
    let dir = TempDir::new();
    contract(Arc::new(DirStore::new(
        dir.path().join("sessions"),
        Holder::fixed(1),
    )))
    .await;
}

#[tokio::test]
async fn a_mem_store_keeps_blobs_as_the_contract_says() {
    contract(Arc::new(MemStore::new())).await;
}

fn blob_path(dir: &TempDir, session: &SessionId, hash: BlobHash) -> PathBuf {
    dir.path()
        .join("sessions")
        .join(session.to_string())
        .join("blobs")
        .join(hash.to_string())
}

fn dir_store(dir: &TempDir) -> Arc<DirStore> {
    Arc::new(DirStore::new(dir.path().join("sessions"), Holder::fixed(1)))
}

#[tokio::test]
async fn a_blob_is_a_file_named_by_the_sha256_of_its_bytes() {
    let dir = TempDir::new();
    let store = dir_store(&dir);
    let session = session_in(&store).await;
    let red = red();
    store.put_blob(&session, &red).await.unwrap();
    assert_eq!(
        std::fs::read(blob_path(&dir, &session, red.sha256())).unwrap(),
        red.bytes(),
        "blobs/<hex of the SHA-256> holds the file's bytes: {}",
        red.sha256()
    );
    assert_eq!(
        red.sha256().to_string(),
        "43d63867d042774ecd99695af8b9cd3de38098727e5ebf8fed47e30a58b768fa",
        "and the name is what `sha256sum` prints for the fixture"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn the_blob_directory_and_its_files_are_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let dir = TempDir::new();
    let store = dir_store(&dir);
    let session = session_in(&store).await;
    let red = red();
    store.put_blob(&session, &red).await.unwrap();
    let file = blob_path(&dir, &session, red.sha256());
    let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode(&file),
        0o600,
        "a blob file is read and written by its owner only"
    );
    assert_eq!(
        mode(file.parent().unwrap()),
        0o700,
        "and its directory is entered by its owner only"
    );
}

#[tokio::test]
async fn a_damaged_blob_reads_as_damaged_and_the_same_image_put_again_replaces_it() {
    let dir = TempDir::new();
    let store = dir_store(&dir);
    let session = session_in(&store).await;
    let red = red();
    store.put_blob(&session, &red).await.unwrap();
    let file = blob_path(&dir, &session, red.sha256());
    let mut flipped = red.bytes().to_vec();
    flipped[30] ^= 1;
    std::fs::write(&file, &flipped).unwrap();
    assert!(
        matches!(
            store.read_blob(&session, red.sha256()).await,
            Err(StoreError::ImageUnavailable {
                why: Unavailability::Damaged,
                ..
            })
        ),
        "one flipped bit is a blob that is not its name's"
    );
    assert_eq!(
        store.put_blob(&session, &red).await.unwrap(),
        Put::Written,
        "a damaged blob is not an intact one: the image is written over it"
    );
    assert_eq!(
        store.read_blob(&session, red.sha256()).await.unwrap(),
        red.bytes(),
        "and reads whole again"
    );

    let mem = MemStore::new();
    let id = session_in(&Arc::new(mem.clone())).await;
    mem.plant_blob(id, red.sha256(), &flipped);
    assert!(
        matches!(
            mem.read_blob(&id, red.sha256()).await,
            Err(StoreError::ImageUnavailable {
                why: Unavailability::Damaged,
                ..
            })
        ),
        "the memory store reads a planted wrong blob as damaged too"
    );
}

#[tokio::test]
async fn only_a_hash_is_a_blob_name_and_a_dead_write_leaves_nothing_behind() {
    let dir = TempDir::new();
    let store = dir_store(&dir);
    let session = session_in(&store).await;
    let (red, green) = (red(), green());
    store.put_blob(&session, &red).await.unwrap();
    let blobs = blob_path(&dir, &session, red.sha256())
        .parent()
        .unwrap()
        .to_path_buf();
    std::fs::write(blobs.join("notes.txt"), b"not a blob").unwrap();
    let temporary = blobs.join(format!(".tmp-{}", green.sha256()));
    std::fs::write(&temporary, b"half a write").unwrap();
    assert_eq!(
        store.blobs(&session).await.unwrap(),
        vec![red.sha256()],
        "a file whose name is not a hash is not a blob, a temporary name included"
    );
    store.put_blob(&session, &green).await.unwrap();
    assert!(
        !temporary.exists(),
        "the next write sweeps what a dead one left under a temporary name"
    );
    assert_eq!(
        store.read_blob(&session, green.sha256()).await.unwrap(),
        green.bytes(),
        "and the image written is whole"
    );
}

// ---- the journal's side ----------------------------------------------------------------------------------------

/// The entries after the header: a user entry, an assistant entry with call `c1`, and a tool entry for it holding
/// `images`.
fn turn_entries(
    ids: &SeqIds,
    clock: &FixedClock,
    parent: &Entry,
    images: Vec<ToolImage>,
) -> Vec<Entry> {
    let user = Entry {
        id: ids.entry(),
        parent: Some(parent.id),
        at: clock.now(),
        body: EntryBody::User(UserEntry {
            text: "Look.".into(),
            origin: Origin::Typed,
            image: None,
        }),
    };
    let assistant = Entry {
        id: ids.entry(),
        parent: Some(user.id),
        at: clock.now(),
        body: assistant_with_call(),
    };
    let tool = Entry {
        id: ids.entry(),
        parent: Some(assistant.id),
        at: clock.now(),
        body: EntryBody::Tool(ToolEntry {
            call: CallId::new("c1"),
            result: ToolResult::Output {
                check: None,
                text: "ok".into(),
                exit: None,
                images,
            },
        }),
    };
    vec![user, assistant, tool]
}

fn assistant_with_call() -> EntryBody {
    use tongs_core::digest::PrefixDigest;
    use tongs_core::engine::{Answer, Call, EngineId, ModelName, ToolName};
    use tongs_core::entry::{AssistantEntry, Sent};
    use tongs_core::outcome::{Reused, Usage, Verdict};
    use tongs_core::units::Tokens;
    use tongs_core::wire::RequestFields;
    EntryBody::Assistant(AssistantEntry {
        answer: Answer {
            text: String::new(),
            reasoning: String::new(),
            calls: vec![Call {
                id: CallId::new("c1"),
                name: ToolName::new("read"),
                arguments: r#"{"path":"a"}"#.into(),
            }],
            finish: Some("tool_calls".into()),
        },
        request: Sent {
            digest: PrefixDigest::from_bytes([7; 32]),
            messages: 2,
            engine: EngineId {
                backend: "fake".into(),
                served_model: ModelName::new("m"),
                fingerprint: "unknown".into(),
            },
            fields: RequestFields::model(ModelName::new("m")),
        },
        usage: Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(10),
                cached: Tokens::new(8),
            },
            completion: Some(Tokens::new(3)),
        },
        speed: None,
        verdict: Verdict::NoFloor,
        model: None,
    })
}

/// A journal over `store` that keeps its images in `blobs`, with the header and the user and assistant entries of a
/// turn; the tool entry is made by the caller.
async fn journal_with(
    store: &Arc<MemStore>,
    blobs: Option<Arc<dyn BlobStore>>,
) -> (Journal, SeqIds, FixedClock, Vec<Entry>) {
    let (ids, clock) = (
        SeqIds::new(),
        FixedClock::new(UnixMillis::new(1_765_000_000_000)),
    );
    let session = ids.session();
    let root = header_entry(&ids, &clock);
    let mut journal = Journal::create(Arc::clone(store) as Arc<dyn Store>, session, root.clone())
        .await
        .unwrap()
        .with_blobs(blobs);
    let entries = turn_entries(&ids, &clock, &root, Vec::new());
    for entry in entries.iter().take(2) {
        journal
            .append(entry.clone(), Durability::Written)
            .await
            .unwrap();
    }
    (journal, ids, clock, entries)
}

fn tool_naming(parent: &Entry, ids: &SeqIds, clock: &FixedClock, image: &CheckedImage) -> Entry {
    let label = "Image returned by read red.png: png 8×6";
    let entries = turn_entries(
        ids,
        clock,
        parent,
        vec![ToolImage::new(label, image.image_ref())],
    );
    Entry {
        parent: Some(parent.id),
        ..entries[2].clone()
    }
}

#[tokio::test]
async fn a_line_that_names_an_image_is_refused_until_its_blob_was_put() {
    let store = Arc::new(MemStore::new());
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (mut journal, ids, clock, entries) = journal_with(&store, Some(blobs)).await;
    let red = red();
    let line = tool_naming(&entries[1], &ids, &clock, &red);
    let refused = journal
        .append(line.clone(), Durability::Written)
        .await
        .unwrap_err();
    assert!(
        matches!(
            &refused,
            JournalError::ImageNotPut { entry, sha256 } if *entry == line.id && *sha256 == red.sha256()
        ),
        "the blob is written first: {refused}"
    );
    assert_eq!(
        refused.to_string(),
        format!(
            "image_not_put: entry {} names image {}, whose blob was not written first — write it with put_image before the line that names it",
            line.id,
            red.sha256()
        ),
        "named, with what to do"
    );
    assert!(
        !journal.is_unsettled(),
        "a refusal writes nothing, so the journal is as it was"
    );

    journal.put_image(&red).await.unwrap();
    journal.append(line, Durability::Written).await.unwrap();
    assert!(
        journal.tree().images().holds(red.sha256()),
        "the tree holds the bytes the entry names"
    );
    assert_eq!(
        store.blobs(&journal.session()).await.unwrap(),
        vec![red.sha256()],
        "and the blob is in the store"
    );
}

#[tokio::test]
async fn an_image_with_nowhere_to_keep_it_is_a_named_error_and_not_a_line() {
    let store = Arc::new(MemStore::new());
    let (mut journal, ..) = journal_with(&store, None).await;
    let refused = journal.put_image(&red()).await.unwrap_err();
    assert!(
        matches!(refused, JournalError::NoBlobStore { .. }),
        "no blob store: {refused}"
    );
    assert!(
        refused.to_string().starts_with("no_blob_store: session "),
        "{refused}"
    );
}

/// Opens session `session` of `store` with blobs in `blobs`.
async fn reopen(
    store: &Arc<MemStore>,
    blobs: Option<Arc<dyn BlobStore>>,
    session: SessionId,
) -> (Journal, tongs_core::journal::Repair) {
    let (ids, clock) = (
        SeqIds::new(),
        FixedClock::new(UnixMillis::new(1_765_000_000_001)),
    );
    Journal::open_with_blobs(
        Arc::clone(store) as Arc<dyn Store>,
        blobs,
        session,
        &clock,
        &ids,
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_blob_no_line_names_is_removed_at_open_and_counted() {
    let store = Arc::new(MemStore::new());
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (mut journal, ids, clock, entries) = journal_with(&store, Some(Arc::clone(&blobs))).await;
    let (red, green) = (red(), green());
    journal.put_image(&red).await.unwrap();
    journal
        .append(
            tool_naming(&entries[1], &ids, &clock, &red),
            Durability::Synced,
        )
        .await
        .unwrap();
    // The crash between a blob and the line that names it: the blob of `green` is written, its line never is.
    journal.put_image(&green).await.unwrap();
    let session = journal.session();
    drop(journal);

    let (journal, repair) = reopen(&store, Some(Arc::clone(&blobs)), session).await;
    assert_eq!(
        repair.blobs_removed, 1,
        "the blob no line names is removed and counted"
    );
    // PIN(2026-12-11): R1a pinned `is_clean()` here because a blob is not a line of the journal. R1b decides the other way
    // (vision R1b item 3): `JournalRepaired` is how a host learns that a repair happened, and a host that sends it only
    // when `!is_clean()` would swallow the sweep, so `is_clean()` is "nothing was repaired at all". What the journal's
    // durability reads is the lines alone (`Repair::wrote`, crate-private), which this repair did not touch: no cut, no
    // call answered. FAIL-first: with `is_clean` back to the lines alone, `a_repair_that_removed_only_blobs_is_not_clean`
    // below, and the run-level event test in `vision.rs`, go red.
    assert_eq!(
        (repair.cut, repair.calls.len()),
        (Bytes::new(0), 0),
        "it is not a line of the journal: no line was cut and no call answered"
    );
    assert!(
        !repair.is_clean(),
        "but it is a repair, and a host is told of it: {repair:?}"
    );
    assert_eq!(
        store.blobs(&session).await.unwrap(),
        vec![red.sha256()],
        "the blob a line names stays"
    );
    assert!(
        journal.tree().images().holds(red.sha256()),
        "and its bytes are read into the tree"
    );
    drop(journal);
    let (_journal, again) = reopen(&store, Some(blobs), session).await;
    assert_eq!(
        again.blobs_removed, 0,
        "a second open finds nothing to remove"
    );
}

#[test]
fn a_repair_that_removed_only_blobs_is_not_clean() {
    assert!(Repair::default().is_clean(), "nothing repaired is clean");
    let only_blobs = Repair {
        blobs_removed: 1,
        ..Repair::default()
    };
    assert!(
        !only_blobs.is_clean(),
        "a swept blob is a repair: the host's journal_repaired event says it, and a clean repair sends none"
    );
    let cut = Repair {
        cut: Bytes::new(3),
        ..Repair::default()
    };
    assert!(!cut.is_clean(), "a cut line is a repair, as before");
}

#[tokio::test]
async fn a_settle_removes_the_blob_a_dropped_write_left() {
    let store = Arc::new(MemStore::new());
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (mut journal, ids, clock, entries) = journal_with(&store, Some(blobs)).await;
    let red = red();
    journal.put_image(&red).await.unwrap();
    journal
        .append(
            tool_naming(&entries[1], &ids, &clock, &red),
            Durability::Synced,
        )
        .await
        .unwrap();
    let green = green();
    journal.put_image(&green).await.unwrap();
    let repair = journal.settle(&clock, &ids).await.unwrap();
    assert_eq!(
        repair.blobs_removed, 1,
        "the blob whose line was never written is swept at the settle"
    );
    assert!(
        journal.tree().images().holds(red.sha256()),
        "the image a line names is still held after the settle"
    );
    assert_eq!(
        store.blobs(&journal.session()).await.unwrap(),
        vec![red.sha256()],
        "and only that blob is in the store"
    );
}

#[tokio::test]
async fn a_blob_that_is_missing_or_damaged_does_not_fail_the_open() {
    let store = Arc::new(MemStore::new());
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (mut journal, ids, clock, entries) = journal_with(&store, Some(Arc::clone(&blobs))).await;
    let red = red();
    journal.put_image(&red).await.unwrap();
    let line = tool_naming(&entries[1], &ids, &clock, &red);
    let image = line.body_images();
    journal.append(line, Durability::Synced).await.unwrap();
    let session = journal.session();
    drop(journal);

    let unavailable = |why| tongs_core::image::ImageUnavailable {
        sha256: red.sha256(),
        why,
    };
    let (journal, _) = reopen(&store, Some(Arc::clone(&blobs)), session).await;
    assert!(
        journal.tree().images().verified(&image).is_ok(),
        "with the blob there, the image is had"
    );
    drop(journal);

    let mut flipped = red.bytes().to_vec();
    flipped[30] ^= 1;
    store.plant_blob(session, red.sha256(), &flipped);
    let (journal, repair) = reopen(&store, Some(Arc::clone(&blobs)), session).await;
    assert_eq!(
        journal.tree().images().verified(&image).map(|_| ()),
        Err(unavailable(Unavailability::Damaged)),
        "a flipped bit: the session opens, and the image is damaged"
    );
    assert_eq!(
        repair.blobs_removed, 0,
        "a blob a line names is never removed, damaged or not"
    );
    drop(journal);

    store.remove_blob(&session, red.sha256()).await.unwrap();
    let (journal, _) = reopen(&store, Some(Arc::clone(&blobs)), session).await;
    assert_eq!(
        journal.tree().images().verified(&image).map(|_| ()),
        Err(unavailable(Unavailability::Missing)),
        "no blob: the session opens, and the image is missing"
    );
    drop(journal);

    let (journal, _) = reopen(&store, None, session).await;
    assert_eq!(
        journal.tree().images().verified(&image).map(|_| ()),
        Err(unavailable(Unavailability::Missing)),
        "a harness with no blob store has none of the images its journals name"
    );
}

/// A blob store that hands every read the same bytes without checking them against the hash: a host's store that does
/// not verify.
struct Careless(Vec<u8>);

impl BlobStore for Careless {
    fn put_blob<'a>(
        &'a self,
        _session: &'a SessionId,
        _image: &'a CheckedImage,
    ) -> BoxFuture<'a, Result<Put, StoreError>> {
        Box::pin(async { Ok(Put::Written) })
    }

    fn read_blob<'a>(
        &'a self,
        _session: &'a SessionId,
        _hash: BlobHash,
    ) -> BoxFuture<'a, Result<Vec<u8>, StoreError>> {
        Box::pin(async { Ok(self.0.clone()) })
    }

    fn blobs<'a>(
        &'a self,
        _session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<BlobHash>, StoreError>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn remove_blob<'a>(
        &'a self,
        _session: &'a SessionId,
        _hash: BlobHash,
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        Box::pin(async { Ok(()) })
    }
}

#[tokio::test]
async fn a_store_that_does_not_verify_cannot_hand_over_wrong_bytes() {
    let store = Arc::new(MemStore::new());
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (mut journal, ids, clock, entries) = journal_with(&store, Some(blobs)).await;
    let red = red();
    journal.put_image(&red).await.unwrap();
    let line = tool_naming(&entries[1], &ids, &clock, &red);
    let image = line.body_images();
    journal.append(line, Durability::Synced).await.unwrap();
    let session = journal.session();
    drop(journal);

    let careless: Arc<dyn BlobStore> = Arc::new(Careless(green().bytes().to_vec()));
    let (journal, _) = reopen(&store, Some(careless), session).await;
    assert_eq!(
        journal.tree().images().verified(&image).map(|_| ()),
        Err(tongs_core::image::ImageUnavailable {
            sha256: red.sha256(),
            why: Unavailability::Damaged
        }),
        "the journal hashes what a store hands over: other bytes under the name are damaged"
    );
}

/// What the tests read of a tool entry's images.
trait BodyImages {
    fn body_images(&self) -> tongs_core::image::ImageRef;
}

impl BodyImages for Entry {
    fn body_images(&self) -> tongs_core::image::ImageRef {
        let EntryBody::Tool(tool) = &self.body else {
            panic!("a tool entry, not a {}", self.kind());
        };
        tool.result.images()[0].image()
    }
}

// ---- the memory bound and the images a request renders (the review's F5) --------------------------------------------

/// A whole png of `len` bytes, 8×6 as the red fixture is, whose one `IDAT` chunk holds `len - 57` bytes of `salt`: its
/// SHA-256 is its own, and the check walks the chunks without decoding them.
fn png_of_len(len: usize, salt: u8) -> CheckedImage {
    let red = std::fs::read(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/images/px_red_8x6.png"),
    )
    .unwrap();
    let mut png = red[..33].to_vec();
    let data = len - 33 - 12 - 12;
    png.extend_from_slice(&u32::try_from(data).unwrap().to_be_bytes());
    png.extend_from_slice(b"IDAT");
    png.resize(png.len() + data, salt);
    png.extend_from_slice(&[0; 4]);
    png.extend_from_slice(&red[red.len() - 12..]);
    assert_eq!(png.len(), len);
    CheckedImage::check(png, &ImageLimits::default()).unwrap()
}

/// A journal over `store` with blobs in it and a header, and the header.
async fn bare_journal(store: &Arc<MemStore>) -> (Journal, SeqIds, FixedClock, Entry) {
    let (ids, clock) = (
        SeqIds::new(),
        FixedClock::new(UnixMillis::new(1_765_000_000_000)),
    );
    let root = header_entry(&ids, &clock);
    let blobs: Arc<dyn BlobStore> = Arc::clone(store) as _;
    let journal = Journal::create(
        Arc::clone(store) as Arc<dyn Store>,
        ids.session(),
        root.clone(),
    )
    .await
    .unwrap()
    .with_blobs(Some(blobs));
    (journal, ids, clock, root)
}

/// The held image bytes of a journal, as a number.
fn held(journal: &Journal) -> u64 {
    journal.tree().images().held_bytes().get()
}

/// The review's E6: 22 images of 3.7 MB, one to a turn, put and appended on one path. Before the fix every one was held:
/// 81 400 000 B against the 78 643 200 B a session may hold, live and after a reopen.
#[tokio::test]
async fn a_session_never_holds_more_image_bytes_than_the_bound_by_any_way_an_image_is_added() {
    let store = Arc::new(MemStore::new());
    let (mut journal, ids, clock, root) = bare_journal(&store).await;
    let mut parent = root;
    let mut refused = Vec::new();
    for n in 0..22_u8 {
        let image = png_of_len(3_700_000, n);
        match journal.put_image(&image).await {
            Ok(()) => {
                let label = format!("Image returned by read {n}.png: png 8×6");
                for entry in turn_entries(
                    &ids,
                    &clock,
                    &parent,
                    vec![ToolImage::new(label, image.image_ref())],
                ) {
                    journal
                        .append(entry.clone(), Durability::Written)
                        .await
                        .unwrap();
                    parent = entry;
                }
            }
            Err(error) => refused.push((n, error)),
        }
    }
    assert!(
        held(&journal) <= HELD_BYTES.get(),
        "22 images put: {} B held live, over the {} B a session holds",
        held(&journal),
        HELD_BYTES.get()
    );
    assert_eq!(
        refused.iter().map(|(n, _)| *n).collect::<Vec<_>>(),
        vec![20, 21],
        "the 21st and the 22nd image of the request are refused, the first twenty kept"
    );
    assert!(
        refused.iter().all(|(_, error)| matches!(
            error,
            JournalError::ImagesFull(ImagesFull::Count {
                carried: 20,
                limit: 20
            })
        )),
        "by name, with the count: {refused:?}"
    );
    println!(
        "E6 live: {} B held after 22 puts, 2 refused",
        held(&journal)
    );
    // What the closed messages of the same path keep besides the blobs: the base64 of every image whose message is closed
    // (the last turn's images are in the open run, which is made when a request is).
    let projection =
        Projection::with_images(journal.tree().path(), journal.tree().images()).unwrap();
    let closed: usize = projection
        .messages()
        .iter()
        .map(|message| message.as_bytes().len())
        .sum();
    println!(
        "E6 live: the closed messages of that path hold {closed} B of wire bytes beside the {} B of blobs",
        held(&journal)
    );
    assert_eq!(
        store.blobs(&journal.session()).await.unwrap().len(),
        20,
        "a refused image's blob is not written"
    );
}

/// A session of two long paths, each of `per` turns that hold one picture of 3.7 MB of their own, written without a
/// session: `main`, and `side`, which forks at `main`'s first user entry and is the head the journal ends on. Returns the
/// session's id and the blob of `main`'s last picture.
async fn left_with_two_long_paths(store: &Arc<MemStore>, per: u8) -> (SessionId, BlobHash) {
    let (mut journal, ids, clock, root) = bare_journal(store).await;
    let mut parent = root;
    let mut first_user = None;
    let mut last = None;
    for n in 0..per {
        let image = png_of_len(3_700_000, n);
        journal.put_image(&image).await.unwrap();
        last = Some(image.sha256());
        let label = format!("Image returned by read {n}.png: png 8×6");
        for entry in turn_entries(
            &ids,
            &clock,
            &parent,
            vec![ToolImage::new(label, image.image_ref())],
        ) {
            first_user.get_or_insert_with(|| entry.clone());
            journal
                .append(entry.clone(), Durability::Written)
                .await
                .unwrap();
            parent = entry;
        }
    }
    let first_user: Entry = first_user.unwrap();
    let head = Entry {
        id: ids.entry(),
        parent: Some(journal.tree().active_entry()),
        at: clock.now(),
        body: EntryBody::Head(HeadEntry {
            name: HeadName::new("side").unwrap(),
            to: first_user.id,
        }),
    };
    journal.append(head, Durability::Written).await.unwrap();
    let mut parent: Option<Entry> = None;
    for n in per..2 * per {
        let image = png_of_len(3_700_000, n);
        journal.put_image(&image).await.unwrap();
        let label = format!("Image returned by read {n}.png: png 8×6");
        let mut turn = turn_entries(
            &ids,
            &clock,
            parent.as_ref().unwrap_or(&first_user),
            vec![ToolImage::new(label, image.image_ref())],
        );
        if parent.is_none() {
            // The first turn of `side` answers `main`'s first user entry: its own user entry is not written.
            turn.remove(0);
            turn[0].parent = Some(first_user.id);
        }
        for entry in turn {
            journal
                .append(entry.clone(), Durability::Written)
                .await
                .unwrap();
            parent = Some(entry);
        }
    }
    (journal.session(), last.unwrap())
}

/// A harness over `store` that keeps its images there, on an engine that is never asked anything.
async fn harness_over(store: &Arc<MemStore>) -> (Harness, FakeServer) {
    let server = FakeServer::start(Vec::<Reply>::new()).await.unwrap();
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url()).unwrap()))
        .await
        .unwrap();
    let config = HarnessConfig::new(
        Arc::clone(store) as Arc<dyn Store>,
        Arc::new(RandomIds::new().unwrap()),
    )
    .engine(Arc::new(engine))
    .blob_store(Arc::clone(store) as Arc<dyn BlobStore>);
    (Harness::new(config).unwrap(), server)
}

/// The review's refused move: the move to another head reads that head's pictures beside the ones of the head in use (at
/// most 2 x the bound while it is made), and when the path cannot be sent the move is refused with nothing written, and
/// the pictures it read were left held on top of the head in use's own (3 x the bound with a call's pictures pending).
/// Now a refusal lets them go, down to the bound.
#[tokio::test]
async fn a_refused_move_of_the_head_lets_go_of_the_pictures_it_read_and_a_session_holds_at_most_twice_the_bound()
 {
    let store = Arc::new(MemStore::new());
    // 12 pictures a path: 44 400 000 B each, 88 800 000 B of both, over the 78 643 200 B of one request.
    let (id, lost) = left_with_two_long_paths(&store, 12).await;
    // `main`'s last picture is lost: the move reads its other eleven, and then the path is refused by name.
    store.remove_blob(&id, lost).await.unwrap();
    let (harness, server) = harness_over(&store).await;
    let session = harness.open_session(&id).await.unwrap();
    let held_by = |session: &Session| {
        session
            .snapshot()
            .unwrap()
            .live_tree()
            .images()
            .held_bytes()
            .get()
    };
    assert_eq!(
        held_by(&session),
        12 * 3_700_000,
        "the open holds the pictures of `side`, the head it ends on, and no other"
    );
    let before = store.read(&id).await.unwrap();
    let refused = session
        .switch(&HeadName::main())
        .await
        .expect_err("the path of `main` holds a picture that cannot be had");
    assert!(
        refused.to_string().starts_with("image_unavailable: entry ")
            && refused
                .to_string()
                .contains(&format!("image {lost} is missing")),
        "refused by name: {refused}"
    );
    assert_eq!(
        store.read(&id).await.unwrap(),
        before,
        "nothing was written for the try"
    );
    assert!(
        held_by(&session) <= HELD_BYTES.get(),
        "a refused move left {} B held, over the {} B of one request",
        held_by(&session),
        HELD_BYTES.get()
    );
    server.shutdown().await.unwrap();
}

/// A session written under another bound (or by another build): 22 images of 3.7 MB named by one `tool` entry, whose
/// lines and blobs are written without a journal. Opening it holds none of them, and the path is refused by name when
/// it is sent, where before the fix the open read them all (81 400 000 B).
#[tokio::test]
async fn a_path_whose_images_alone_are_over_the_bound_is_not_held_and_is_refused_by_name_when_sent()
{
    let store = Arc::new(MemStore::new());
    let (journal, ids, clock, root) = bare_journal(&store).await;
    let session = journal.session();
    drop(journal);
    let images: Vec<CheckedImage> = (0..22_u8).map(|n| png_of_len(3_700_000, n)).collect();
    let mut tool_images = Vec::new();
    for (n, image) in images.iter().enumerate() {
        store.put_blob(&session, image).await.unwrap();
        tool_images.push(ToolImage::new(format!("Image {n}"), image.image_ref()));
    }
    let entries = turn_entries(&ids, &clock, &root, tool_images);
    // A second turn after the pictures, so that a compaction has a turn to keep and the first one to summarize.
    let second = turn_entries(&ids, &clock, entries.last().unwrap(), Vec::new());
    let mut lines = Vec::new();
    for entry in entries.iter().chain(&second) {
        entry.write_line(&mut lines).unwrap();
    }
    store
        .append(&session, &lines, Durability::Synced)
        .await
        .unwrap();

    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (journal, repair) = reopen(&store, Some(blobs), session).await;
    assert_eq!(repair.blobs_removed, 0, "every blob is named by a line");
    assert!(
        held(&journal) <= HELD_BYTES.get(),
        "opened: {} B held, over the {} B one request carries",
        held(&journal),
        HELD_BYTES.get()
    );
    println!("E6 reopen: {} B held after the open", held(&journal));
    let path = journal.tree().path();
    let refused = Projection::with_images(path, journal.tree().images())
        .map(|_| ())
        .unwrap_err();
    assert!(
        matches!(
            &refused,
            ProjectionError::ImageUnavailable {
                why: Unavailability::OverBound,
                ..
            }
        ),
        "{refused}"
    );
    // Re-pinned 2026-12-11 (the second review of image input, item 5): the advice names what can succeed in this state.
    // It used to say "compact", and a compaction cannot run here: it renders the turns it summarizes, the pictures are
    // before the turn it keeps, and none of them is held (measured below).
    assert!(
        refused.to_string().contains("is over_bound")
            && refused.to_string().ends_with(
                "branch from before the entry that names it, or start a new session (a compaction cannot run on images that are not held)"
            ),
        "named, with the way on: {refused}"
    );
    let path = journal.tree().path();
    let cut = tongs_core::compaction::cut(&path).expect(
        "two turns: the second is kept and the first, which holds the pictures, is summarized",
    );
    let compacted = cut
        .request_with_images(
            &path,
            journal.tree().images(),
            tongs_core::wire::RequestFields::model(tongs_core::engine::ModelName::new("m")),
        )
        .unwrap_err();
    assert!(
        matches!(
            &compacted,
            ProjectionError::ImageUnavailable {
                why: Unavailability::OverBound,
                ..
            }
        ),
        "the summary request of the compaction renders the pictures it summarizes and is refused by name, so compaction is no way out: {compacted}"
    );
}

/// The images before a compaction's cut are in no request: opening reads none of them, and their blobs stay in their
/// files (a line names them).
#[tokio::test]
async fn the_images_before_a_compactions_cut_are_not_read_when_the_session_opens() {
    let store = Arc::new(MemStore::new());
    let (mut journal, ids, clock, root) = bare_journal(&store).await;
    let red = red();
    journal.put_image(&red).await.unwrap();
    let turn = turn_entries(
        &ids,
        &clock,
        &root,
        vec![ToolImage::new(
            "Image returned by read red.png: png 8×6",
            red.image_ref(),
        )],
    );
    for entry in &turn {
        journal
            .append(entry.clone(), Durability::Written)
            .await
            .unwrap();
    }
    let next = Entry {
        id: ids.entry(),
        parent: Some(turn[2].id),
        at: clock.now(),
        body: EntryBody::User(UserEntry {
            text: "Go on.".into(),
            origin: Origin::Typed,
            image: None,
        }),
    };
    journal
        .append(next.clone(), Durability::Written)
        .await
        .unwrap();
    let cut = Entry {
        id: ids.entry(),
        parent: Some(next.id),
        at: clock.now(),
        body: EntryBody::Header(HeaderEntry {
            system: "S".into(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Compaction(Compaction {
                summary: "A picture of red was read.".into(),
                tail_start: next.id,
                instruction: "Summarise.".into(),
                usage: Usage {
                    reused: Reused::NotReported,
                    completion: None,
                },
            }),
            folder: Folder::Unrecorded,
        }),
    };
    journal.append(cut, Durability::Written).await.unwrap();
    let session = journal.session();
    drop(journal);

    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (journal, repair) = reopen(&store, Some(blobs), session).await;
    assert!(
        !journal.tree().images().holds(red.sha256()),
        "the picture was read at {} B, and no request after the cut renders it",
        held(&journal)
    );
    assert_eq!(held(&journal), 0, "nothing is held");
    assert_eq!(repair.blobs_removed, 0, "the line still names the blob");
    assert_eq!(
        store.blobs(&session).await.unwrap(),
        vec![red.sha256()],
        "and the blob is where it was, for the branch that goes back before the cut"
    );
    let path = journal.tree().path();
    Projection::with_images(path, journal.tree().images())
        .expect("a path whose only picture is before the cut projects without it");
}

/// The count of images in a request is bounded whether or not a `context` is configured: the journal says so before a
/// blob is written.
#[tokio::test]
async fn a_request_that_carries_twenty_images_has_no_room_for_one_more() {
    let store = Arc::new(MemStore::new());
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (mut journal, ids, clock, entries) = journal_with(&store, Some(blobs)).await;
    let (red, green) = (red(), green());
    journal.put_image(&red).await.unwrap();
    let mut tool = tool_naming(&entries[1], &ids, &clock, &red);
    if let EntryBody::Tool(ToolEntry {
        result: ToolResult::Output { images, .. },
        ..
    }) = &mut tool.body
    {
        *images = vec![images[0].clone(); 19];
    }
    journal
        .append(tool.clone(), Durability::Written)
        .await
        .unwrap();
    assert_eq!(
        journal.check_room(&[&green]),
        Ok(()),
        "19 are carried: a 20th has room"
    );

    // The same path with 20 carried.
    let store = Arc::new(MemStore::new());
    let blobs: Arc<dyn BlobStore> = Arc::clone(&store) as _;
    let (mut journal, ids, clock, entries) = journal_with(&store, Some(blobs)).await;
    journal.put_image(&red).await.unwrap();
    let mut tool = tool_naming(&entries[1], &ids, &clock, &red);
    if let EntryBody::Tool(ToolEntry {
        result: ToolResult::Output { images, .. },
        ..
    }) = &mut tool.body
    {
        *images = vec![images[0].clone(); 20];
    }
    journal.append(tool, Durability::Written).await.unwrap();
    let full = ImagesFull::Count {
        carried: 20,
        limit: 20,
    };
    assert_eq!(journal.check_room(&[&green]), Err(full));
    let refused = journal.put_image(&green).await.unwrap_err();
    assert!(
        matches!(&refused, JournalError::ImagesFull(room) if *room == full),
        "{refused}"
    );
    // Re-pinned 2026-12-11 (the second review of image input, item 5): the advice names what can succeed. A compaction
    // keeps the last turn whole, so right after the reads it frees nothing; `tests/vision.rs` measures the order it says
    // (`after_twenty_reads_in_one_turn_a_compaction_frees_nothing_and_after_one_more_message_it_makes_room`).
    assert_eq!(
        refused.to_string(),
        "too_many_images: the request already carries 20 images and one request carries at most 20, so the images this call returned were not kept — ask the user to send one more message and then run /compact (it keeps the last turn whole, so it frees only the images of earlier turns), or to branch back before an earlier image; then read the image again"
    );
    assert_eq!(
        store.blobs(&journal.session()).await.unwrap(),
        vec![red.sha256()],
        "the refused image's blob was not written"
    );
}

// ---- the writer and the reader agree (the review's F4) --------------------------------------------------------------

/// A user entry of `origin` that carries `image`, or none.
fn user_with(
    ids: &SeqIds,
    clock: &FixedClock,
    parent: &Entry,
    origin: Origin,
    image: bool,
) -> Entry {
    Entry {
        id: ids.entry(),
        parent: Some(parent.id),
        at: clock.now(),
        body: EntryBody::User(UserEntry {
            text: "Look.".into(),
            origin,
            image: image.then(|| red().image_ref()),
        }),
    }
}

/// Before the fix the writer wrote a typed entry with an image, and the same build refused the line when it read it back:
/// the session did not open.
#[tokio::test]
async fn an_entry_the_reader_would_refuse_is_refused_by_the_writer_and_nothing_is_written() {
    let store = Arc::new(MemStore::new());
    let (mut journal, ids, clock, root) = bare_journal(&store).await;
    journal.put_image(&red()).await.unwrap();
    let session = journal.session();
    let typed = user_with(&ids, &clock, &root, Origin::Typed, true);
    let refused = journal
        .append(typed.clone(), Durability::Synced)
        .await
        .unwrap_err();
    assert!(
        matches!(&refused, JournalError::Format(FormatError::Unwritable { id, .. }) if *id == typed.id),
        "{refused}"
    );
    assert_eq!(
        refused.to_string(),
        format!(
            "unwritable: entry {} breaks a rule of the format: in its user fields: an image belongs to an attachment entry, and this one is not one — build the entry as the format says; nothing was written",
            typed.id
        ),
        "named, with what to do"
    );
    assert!(
        !journal.is_unsettled(),
        "a refusal writes nothing, so the journal is as it was"
    );

    // The attachment entry the format means is written, and the session opens with it and without the refused one.
    let attachment = user_with(&ids, &clock, &root, Origin::Attachment, true);
    journal
        .append(attachment.clone(), Durability::Synced)
        .await
        .unwrap();
    drop(journal);
    let (journal, _) = reopen(&store, None, session).await;
    assert_eq!(
        journal
            .tree()
            .path()
            .iter()
            .map(|entry| entry.id)
            .collect::<Vec<_>>(),
        vec![root.id, attachment.id],
        "the file holds the header and the attachment, and the session opens"
    );
}

/// For every origin with and without an image: what `write_line` writes `from_line` reads back, and what `write_line`
/// refuses is a line `from_line` refuses too.
#[test]
fn the_writer_writes_exactly_what_the_reader_reads() {
    let (ids, clock) = (
        SeqIds::new(),
        FixedClock::new(UnixMillis::new(1_765_000_000_000)),
    );
    let root = header_entry(&ids, &clock);
    for origin in [Origin::Typed, Origin::Attachment, Origin::Note] {
        for image in [false, true] {
            let entry = user_with(&ids, &clock, &root, origin, image);
            let mut line = Vec::new();
            match entry.write_line(&mut line) {
                Ok(()) => {
                    let read = Entry::from_line(&line, 2).unwrap_or_else(|error| {
                        panic!("{origin:?} image {image}: written, then refused: {error}")
                    });
                    assert_eq!(
                        read, entry,
                        "{origin:?} image {image}: read back as written"
                    );
                }
                Err(error) => {
                    assert!(
                        matches!(error, FormatError::Unwritable { .. }),
                        "{origin:?} image {image}: {error}"
                    );
                    // The line the entry would have been: an attachment's, with the origin the writer refused.
                    let valid = user_with(&ids, &clock, &root, Origin::Attachment, image);
                    let mut text = Vec::new();
                    valid.write_line(&mut text).unwrap();
                    let wanted = match origin {
                        Origin::Typed => "typed",
                        Origin::Attachment => "attachment",
                        Origin::Note => "note",
                    };
                    let forged = String::from_utf8(text).unwrap().replace(
                        r#""origin":"attachment""#,
                        &format!(r#""origin":"{wanted}""#),
                    );
                    assert!(
                        Entry::from_line(forged.as_bytes(), 2).is_err(),
                        "{origin:?} image {image}: the writer refuses it, so the reader must too: {forged}"
                    );
                }
            }
        }
    }
}
