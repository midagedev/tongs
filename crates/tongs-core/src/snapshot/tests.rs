use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::BoxFuture;
use crate::ids::{EntryId, SessionId};
use crate::snapshot::{
    BlobDigest, FileEntry, MANIFEST_VERSION, RESTORE_TOOL_NAME, RestorePlan, SkipReason,
    SnapshotError, SnapshotLimits, SnapshotManifest, capture, diff, has, list, load, plan_restore,
    restore,
};
use crate::store::{
    DirStore, Holder, HolderToken, MemStore, Put, SnapshotStore, Store, StoreError,
};
use crate::tools::{
    Admission, ApprovalGate, ApprovalPolicy, Decision, Effect, Guard, Protected, Scripted,
};
use crate::units::Bytes;
use crate::workfolder::WorkFolder;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(label: &str) -> Self {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "tongs-snap-test-{label}-{}-{n}",
            std::process::id()
        ));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(fs::canonicalize(&dir).expect("canonicalize temp dir"))
    }

    fn path(&self) -> &Path {
        &self.0
    }

    fn write(&self, rel: &str, content: &[u8]) {
        let full = self.0.join(rel);
        if let Some(parent) = full.parent() {
            fs::create_dir_all(parent).expect("create parent dirs");
        }
        fs::write(full, content).expect("write test file");
    }

    fn read(&self, rel: &str) -> Vec<u8> {
        fs::read(self.0.join(rel)).expect("read test file")
    }

    fn exists(&self, rel: &str) -> bool {
        self.0.join(rel).exists()
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

fn entry(n: u8) -> EntryId {
    EntryId::from_bytes([n; 16])
}

fn session(n: u8) -> SessionId {
    SessionId::from_bytes([n; 16])
}

async fn assert_approver_accepts_plan(plan: &RestorePlan, work: &WorkFolder) {
    let tool_plan = plan.to_plan(work).expect("build approval plan");
    assert_eq!(
        tool_plan.tool().as_str(),
        RESTORE_TOOL_NAME,
        "approval plan names restore_snapshot"
    );
    assert_eq!(
        tool_plan.effects().len(),
        3,
        "approval plan lists one Effect::Write per changed/added/removed path"
    );
    assert!(
        tool_plan
            .effects()
            .iter()
            .all(|effect| matches!(effect, Effect::Write(_))),
        "every restore effect is Effect::Write"
    );
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowOnce)]));
    let gate = ApprovalGate::new(Arc::clone(&approver) as _, ApprovalPolicy::default());
    let admission = gate
        .admit(&tool_plan, &CancellationToken::new())
        .await
        .expect("approver decides");
    assert!(
        matches!(admission, Admission::Allowed(_)),
        "host approver admitted the typed restore plan"
    );
    assert_eq!(
        approver.asked().len(),
        1,
        "approver was asked once with the typed plan"
    );
}

async fn run_round_trip(store: &dyn SnapshotStore, sid: SessionId, label: &str) {
    let ws = TempDir::new(label);
    ws.write("src/main.rs", b"fn main() { println!(\"v1\"); }\n");
    ws.write("README.md", b"hello v1\n");
    ws.write("dup.txt", b"hello v1\n");

    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let limits = SnapshotLimits::default();

    let e1 = entry(1);
    let rep1 = capture(store, sid, e1, &work, &protected, limits)
        .await
        .expect("capture v1");
    assert_eq!(rep1.manifest.files.len(), 3, "three tracked files captured");
    assert_eq!(
        rep1.new_blobs, 2,
        "identical README.md and dup.txt share one content-addressed blob"
    );
    assert_eq!(rep1.reused_blobs, 1, "second identical file reuses blob");
    assert!(
        has(store, sid, e1).await.expect("has e1"),
        "stored entry reports has() = true"
    );
    assert!(
        !has(store, sid, entry(99)).await.expect("has missing"),
        "absent entry reports has() = false"
    );

    // Modify, add, and delete files for v2.
    ws.write("src/main.rs", b"fn main() { println!(\"v2\"); }\n");
    ws.write("extra.txt", b"new file in v2\n");
    fs::remove_file(ws.path().join("dup.txt")).expect("remove dup.txt");

    let e2 = entry(2);
    let rep2 = capture(store, sid, e2, &work, &protected, limits)
        .await
        .expect("capture v2");
    assert_eq!(
        rep2.new_blobs, 2,
        "only changed main.rs and new extra.txt write fresh blobs"
    );
    assert_eq!(rep2.reused_blobs, 1, "unchanged README.md reuses its blob");

    let entries = list(store, sid).await.expect("list snapshots");
    assert_eq!(
        entries,
        vec![e1, e2],
        "snapshot list returns stored EntryIds in ascending order"
    );

    let d = diff(&rep1.manifest, &rep2.manifest);
    assert_eq!(d.added, vec!["extra.txt"], "v2 added extra.txt");
    assert_eq!(d.modified, vec!["src/main.rs"], "v2 modified src/main.rs");
    assert_eq!(d.removed, vec!["dup.txt"], "v2 removed dup.txt");

    // Contract (c): dry-run plan_restore returns exact added/modified/removed WITHOUT touching disk.
    let plan = plan_restore(store, sid, e1, &work, &protected, limits)
        .await
        .expect("plan restore to v1");
    assert!(!plan.is_empty(), "plan shows dirty changes");
    assert_eq!(plan.changed_count(), 3, "three files would change");
    assert_eq!(plan.diff.added, vec!["dup.txt"], "restore re-adds dup.txt");
    assert_eq!(
        plan.diff.modified,
        vec!["src/main.rs"],
        "restore overwrites src/main.rs"
    );
    assert_eq!(
        plan.diff.removed,
        vec!["extra.txt"],
        "restore deletes extra.txt"
    );
    assert_eq!(plan.unchanged, 1, "README.md is already unchanged");
    assert_eq!(
        ws.read("src/main.rs"),
        b"fn main() { println!(\"v2\"); }\n",
        "dry-run plan_restore must not touch disk"
    );
    assert!(ws.exists("extra.txt"), "dry-run must not delete extra.txt");
    assert!(!ws.exists("dup.txt"), "dry-run must not create dup.txt");

    // Contract (a): RestorePlan converts to a typed Plan for Approver confirmation (never TTY).
    assert_approver_accepts_plan(&plan, &work).await;

    // Apply restore to v1.
    let restored = restore(store, sid, e1, &work, &protected, limits)
        .await
        .expect("restore v1");
    assert_eq!(restored.entry, e1, "restored entry id matches");
    assert_eq!(restored.written, 2, "main.rs and dup.txt written");
    assert_eq!(restored.removed, 1, "extra.txt removed");
    assert_eq!(restored.unchanged, 1, "README.md left untouched");
    assert_eq!(
        ws.read("src/main.rs"),
        b"fn main() { println!(\"v1\"); }\n",
        "main.rs restored to v1"
    );
    assert_eq!(ws.read("dup.txt"), b"hello v1\n", "dup.txt restored to v1");
    assert!(!ws.exists("extra.txt"), "extra.txt removed on restore");
}

#[tokio::test]
async fn capture_plan_and_restore_work_over_both_mem_store_and_dir_store() {
    let sid = session(7);
    let mem = MemStore::new();
    mem.create(&sid, b"{}\n").await.expect("create mem session");
    run_round_trip(&mem, sid, "mem").await;

    let store_dir = TempDir::new("dirstore");
    let dir_store = DirStore::new(
        store_dir.path(),
        Holder::new(1, HolderToken::from_bytes([3u8; 16])),
    );
    dir_store
        .create(&sid, b"{}\n")
        .await
        .expect("create dir session");
    run_round_trip(&dir_store, sid, "dir").await;
}

#[tokio::test]
async fn protected_git_config_state_and_frozen_paths_are_never_captured_or_touched() {
    let ws = TempDir::new("protected");
    let cfg_path = ws.path().join("tongs.toml");
    let state_dir = ws.path().join(".tongs-state");
    ws.write(".git/HEAD", b"ref: refs/heads/main\n");
    ws.write("tongs.toml", b"model = \"a\"\n");
    ws.write(".tongs-state/journal.jsonl", b"state\n");
    ws.write("migrations/001.sql", b"CREATE TABLE t (id INT);\n");
    ws.write("src/app.rs", b"v1\n");

    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::new(&work, Some(&cfg_path), Some(&state_dir))
        .expect("protected places")
        .with_frozen_globs(["migrations/**"])
        .expect("protected with frozen globs");

    let sid = session(2);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let e1 = entry(1);

    let rep = capture(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("capture");
    let paths: Vec<&str> = rep.manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["src/app.rs"],
        "only unprotected src/app.rs is captured"
    );
    assert!(
        rep.skipped
            .iter()
            .any(|s| s.path == ".git" && s.reason == SkipReason::Protected(Guard::Git)),
        ".git reported skipped as Guard::Git"
    );
    assert!(
        rep.skipped
            .iter()
            .any(|s| s.path == "tongs.toml" && s.reason == SkipReason::Protected(Guard::Config)),
        "config reported skipped as Guard::Config"
    );
    assert!(
        rep.skipped
            .iter()
            .any(|s| s.path == ".tongs-state" && s.reason == SkipReason::Protected(Guard::State)),
        "state dir reported skipped as Guard::State"
    );
    assert!(
        rep.skipped
            .iter()
            .any(|s| s.path == "migrations/001.sql"
                && s.reason == SkipReason::Protected(Guard::Frozen)),
        "frozen glob reported skipped as Guard::Frozen"
    );

    // Mutate protected files and src/app.rs; restore must touch ONLY src/app.rs.
    ws.write(".git/HEAD", b"ref: refs/heads/dev\n");
    ws.write("tongs.toml", b"model = \"b\"\n");
    ws.write("migrations/001.sql", b"ALTER TABLE t ADD COLUMN x INT;\n");
    ws.write("src/app.rs", b"v2\n");

    let restored = restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("restore");
    assert_eq!(restored.written, 1, "only src/app.rs rewritten");
    assert_eq!(ws.read("src/app.rs"), b"v1\n", "src/app.rs restored");
    assert_eq!(
        ws.read(".git/HEAD"),
        b"ref: refs/heads/dev\n",
        ".git/HEAD untouched"
    );
    assert_eq!(
        ws.read("tongs.toml"),
        b"model = \"b\"\n",
        "config untouched"
    );
    assert_eq!(
        ws.read("migrations/001.sql"),
        b"ALTER TABLE t ADD COLUMN x INT;\n",
        "frozen file untouched"
    );
}

#[tokio::test]
async fn gitignore_and_tongsignore_files_are_excluded_and_spared_on_restore() {
    let ws = TempDir::new("ignore");
    ws.write(".gitignore", b"build/\n*.log\n");
    ws.write(".tongsignore", b"secrets.local\n");
    ws.write("build/out.o", b"binary\n");
    ws.write("debug.log", b"log\n");
    ws.write("secrets.local", b"secret\n");
    ws.write("src/lib.rs", b"pub fn a() {}\n");

    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let sid = session(3);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let e1 = entry(1);

    let rep = capture(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("capture");
    let paths: Vec<&str> = rep.manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![".gitignore", ".tongsignore", "src/lib.rs"],
        "ignored files are excluded from capture"
    );

    ws.write("src/lib.rs", b"pub fn b() {}\n");
    ws.write("new.log", b"runtime log\n");
    restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("restore");
    assert_eq!(ws.read("src/lib.rs"), b"pub fn a() {}\n", "lib.rs restored");
    assert_eq!(
        ws.read("secrets.local"),
        b"secret\n",
        ".tongsignore file spared"
    );
    assert_eq!(
        ws.read("new.log"),
        b"runtime log\n",
        ".gitignore file spared"
    );
}

#[tokio::test]
async fn limits_and_symlinks_produce_explicit_skip_reasons() {
    let ws = TempDir::new("limits");
    ws.write("a.txt", b"small");
    ws.write("b.txt", b"small2");
    ws.write("big.bin", &[b'x'; 64]);
    #[cfg(unix)]
    std::os::unix::fs::symlink(ws.path().join("a.txt"), ws.path().join("link.txt"))
        .expect("create symlink");

    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let sid = session(4);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");

    let limits = SnapshotLimits {
        max_file_bytes: Bytes::new(16),
        max_files: 1,
    };
    let rep = capture(&store, sid, entry(1), &work, &protected, limits)
        .await
        .expect("capture with tight limits");
    assert_eq!(rep.manifest.files.len(), 1, "max_files bound honoured");
    assert!(
        rep.skipped
            .iter()
            .any(|s| matches!(s.reason, SkipReason::FileLimitReached)),
        "FileLimitReached skip reported"
    );

    let size_only = SnapshotLimits {
        max_file_bytes: Bytes::new(16),
        max_files: 100,
    };
    let rep2 = capture(&store, sid, entry(2), &work, &protected, size_only)
        .await
        .expect("capture with size limit");
    assert!(
        rep2.skipped
            .iter()
            .any(|s| s.path == "big.bin" && matches!(s.reason, SkipReason::TooLarge { .. })),
        "oversized file reported as TooLarge"
    );
    #[cfg(unix)]
    assert!(
        rep2.skipped
            .iter()
            .any(|s| s.path == "link.txt" && s.reason == SkipReason::Symlink),
        "symlink reported as SkipReason::Symlink"
    );
}

#[tokio::test]
async fn pre_verification_aborts_before_touching_disk_on_missing_corrupt_or_conflict() {
    let ws = TempDir::new("preverify");
    ws.write("a.txt", b"original a\n");
    ws.write("b.txt", b"original b\n");

    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let sid = session(5);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let e1 = entry(1);

    let rep = capture(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("capture");
    let b_digest = rep
        .manifest
        .files
        .iter()
        .find(|f| f.path == "b.txt")
        .expect("b.txt entry")
        .digest;

    ws.write("a.txt", b"dirty a\n");
    ws.write("b.txt", b"dirty b\n");

    // 1. Corrupt blob aborts BEFORE writing a.txt.
    store.plant_snapshot_blob(sid, b_digest, b"tampered!!");
    let err = restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, SnapshotError::CorruptBlob { ref path, .. } if path == "b.txt"),
        "tampered blob triggers CorruptBlob: {err}"
    );
    assert!(
        err.to_string().starts_with("corrupt_snapshot_blob: ") && err.to_string().contains(" — "),
        "CorruptBlob follows R3 format: {err}"
    );
    assert_eq!(
        ws.read("a.txt"),
        b"dirty a\n",
        "workspace untouched after CorruptBlob"
    );

    // 2. Missing blob aborts BEFORE writing a.txt.
    store.remove_snapshot_blob(sid, b_digest);
    let err = restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, SnapshotError::MissingBlob { ref path, .. } if path == "b.txt"),
        "missing blob triggers MissingBlob: {err}"
    );
    assert!(
        err.to_string().starts_with("missing_snapshot_blob: ") && err.to_string().contains(" — "),
        "MissingBlob follows R3 format: {err}"
    );
    assert_eq!(
        ws.read("a.txt"),
        b"dirty a\n",
        "workspace untouched after MissingBlob"
    );

    // Restore valid blob, then plant a directory obstacle at b.txt.
    store.plant_snapshot_blob(sid, b_digest, b"original b\n");
    fs::remove_file(ws.path().join("b.txt")).expect("remove b.txt");
    fs::create_dir(ws.path().join("b.txt")).expect("create dir at b.txt");
    let err = restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(err, SnapshotError::PathConflict { ref path, .. } if path == "b.txt"),
        "directory at file path triggers PathConflict: {err}"
    );
    assert!(
        err.to_string().starts_with("snapshot_path_conflict: ") && err.to_string().contains(" — "),
        "PathConflict follows R3 format: {err}"
    );
    assert_eq!(
        ws.read("a.txt"),
        b"dirty a\n",
        "workspace untouched after PathConflict"
    );
}

#[tokio::test]
async fn corrupt_manifest_with_traversal_path_is_refused() {
    let sid = session(8);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let bad = SnapshotManifest {
        version: MANIFEST_VERSION,
        entry: entry(9),
        files: vec![FileEntry {
            path: "../escape.txt".to_owned(),
            digest: BlobDigest::of_bytes(b"x"),
            bytes: Bytes::new(1),
            executable: false,
        }],
    };
    store.plant_snapshot_manifest(sid, entry(9), &serde_json::to_vec(&bad).expect("json"));
    let err = load(&store, sid, entry(9)).await.unwrap_err();
    assert!(
        matches!(err, SnapshotError::CorruptManifest { .. }),
        "traversal path refused by validate_manifest: {err}"
    );
    assert!(
        err.to_string().starts_with("corrupt_snapshot_manifest: ")
            && err.to_string().contains(" — "),
        "CorruptManifest follows R3 format: {err}"
    );
}

#[tokio::test]
async fn file_to_dir_transition_and_executable_bit_round_trip() {
    let ws = TempDir::new("transition");
    ws.write("nested/file.txt", b"inside dir\n");
    ws.write("run.sh", b"#!/bin/sh\necho ok\n");
    #[cfg(unix)]
    {
        let p = ws.path().join("run.sh");
        let mut perms = fs::metadata(&p).expect("meta").permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&p, perms).expect("chmod +x");
    }

    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let sid = session(6);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let e1 = entry(1);

    capture(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("capture");

    // Replace directory `nested/` with a regular file `nested`, and strip +x on run.sh.
    fs::remove_dir_all(ws.path().join("nested")).expect("remove dir");
    ws.write("nested", b"now a plain file\n");
    #[cfg(unix)]
    {
        let p = ws.path().join("run.sh");
        let mut perms = fs::metadata(&p).expect("meta").permissions();
        perms.set_mode(0o644);
        fs::set_permissions(&p, perms).expect("chmod -x");
    }

    // Dry-run plan + typed approval Plan succeed even when `nested` is currently a file blocking `nested/file.txt`.
    let plan = plan_restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("plan restore across file -> dir transition");
    assert_eq!(
        plan.diff.added,
        vec!["nested/file.txt"],
        "plan lists nested/file.txt to add"
    );
    assert_eq!(
        plan.diff.removed,
        vec!["nested"],
        "plan lists blocking file nested to remove"
    );
    let approval_plan = plan
        .to_plan(&work)
        .expect("to_plan succeeds even when ancestor is currently a file");
    assert!(
        approval_plan.effects().len() >= 2,
        "approval plan includes nested/file.txt and nested"
    );

    restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("restore file -> dir and +x");
    assert_eq!(
        ws.read("nested/file.txt"),
        b"inside dir\n",
        "file -> directory transition restored cleanly"
    );
    #[cfg(unix)]
    {
        let mode = fs::metadata(ws.path().join("run.sh"))
            .expect("meta")
            .permissions()
            .mode();
        assert!(
            mode & 0o111 != 0,
            "executable bit restored on Unix (mode={mode:o})"
        );
    }
}

#[tokio::test]
async fn dropping_capture_or_plan_restore_future_before_completion_leaves_store_and_disk_clean() {
    let ws = TempDir::new("drop-cancel");
    ws.write("a.txt", b"alpha\n");
    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let sid = session(11);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");

    // Drop a never-polled capture future: no manifest is written and a subsequent capture succeeds.
    let unpolled = capture(
        &store,
        sid,
        entry(1),
        &work,
        &protected,
        SnapshotLimits::default(),
    );
    drop(unpolled);
    assert!(
        !has(&store, sid, entry(1)).await.expect("has after drop"),
        "dropping unpolled capture writes no manifest"
    );

    capture(
        &store,
        sid,
        entry(1),
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("capture succeeds after dropped attempt");

    // Drop an unpolled plan_restore and restore future: workspace stays untouched.
    ws.write("a.txt", b"beta\n");
    let unpolled_plan = plan_restore(
        &store,
        sid,
        entry(1),
        &work,
        &protected,
        SnapshotLimits::default(),
    );
    drop(unpolled_plan);
    let unpolled_restore = restore(
        &store,
        sid,
        entry(1),
        &work,
        &protected,
        SnapshotLimits::default(),
    );
    drop(unpolled_restore);
    assert_eq!(
        ws.read("a.txt"),
        b"beta\n",
        "dropping unpolled restore leaves workspace untouched"
    );
}

#[tokio::test]
async fn negated_frozen_glob_carve_out_is_captured_planned_and_restored() {
    let ws = TempDir::new("frozen-carveout");
    ws.write("docs/note.md", b"frozen v1\n");
    ws.write("src/lib.rs", b"pub fn v1() {}\n");

    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::new(&work, None, None)
        .expect("protected")
        .with_frozen_globs(["**", "!src/**"])
        .expect("negated frozen carve-out");
    let sid = session(12);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let e1 = entry(1);

    let rep = capture(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("capture");
    let paths: Vec<&str> = rep.manifest.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec!["src/lib.rs"],
        "carved-out src/lib.rs is captured while frozen docs/note.md is skipped"
    );
    assert!(
        rep.skipped
            .iter()
            .any(|s| s.path == "docs/note.md" && s.reason == SkipReason::Protected(Guard::Frozen)),
        "frozen file reported in CaptureReport::skipped"
    );

    ws.write("docs/note.md", b"frozen v2\n");
    ws.write("src/lib.rs", b"pub fn v2() {}\n");

    let plan = plan_restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("plan_restore");
    assert_eq!(
        plan.diff.modified,
        vec!["src/lib.rs"],
        "plan modifies carved-out src/lib.rs"
    );
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.path == "docs/note.md" && s.reason == SkipReason::Protected(Guard::Frozen)),
        "RestorePlan::skipped preserves frozen workspace files"
    );

    let restored = restore(
        &store,
        sid,
        e1,
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("restore");
    assert_eq!(restored.written, 1, "carved-out src/lib.rs restored");
    assert_eq!(
        ws.read("src/lib.rs"),
        b"pub fn v1() {}\n",
        "src/lib.rs reverted"
    );
    assert_eq!(
        ws.read("docs/note.md"),
        b"frozen v2\n",
        "frozen docs/note.md left untouched"
    );
    assert!(
        restored
            .skipped
            .iter()
            .any(|s| s.path == "docs/note.md" && s.reason == SkipReason::Protected(Guard::Frozen)),
        "RestoreReport::skipped preserves frozen workspace files"
    );
}

#[tokio::test]
async fn plan_restore_reports_scan_skips_and_classifies_oversized_existing_file_as_modified() {
    let ws = TempDir::new("oversized-plan");
    ws.write("a.txt", b"small");
    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let sid = session(13);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let limits = SnapshotLimits {
        max_file_bytes: Bytes::new(16),
        max_files: 100,
    };

    capture(&store, sid, entry(1), &work, &protected, limits)
        .await
        .expect("capture small a.txt");

    // Grow a.txt above max_file_bytes so the scan skips it; plan_restore must classify it as `modified`, not `added`.
    ws.write("a.txt", &[b'z'; 64]);
    let plan = plan_restore(&store, sid, entry(1), &work, &protected, limits)
        .await
        .expect("plan_restore");
    assert!(
        plan.diff.added.is_empty(),
        "existing oversized file must not be classified as added"
    );
    assert_eq!(
        plan.diff.modified,
        vec!["a.txt"],
        "existing oversized file is classified as modified"
    );
    assert!(
        plan.skipped
            .iter()
            .any(|s| s.path == "a.txt" && matches!(s.reason, SkipReason::TooLarge { .. })),
        "scan TooLarge skip is preserved in RestorePlan::skipped"
    );
}

#[tokio::test]
async fn manifest_with_file_and_descendant_prefix_collision_is_refused() {
    let sid = session(14);
    let store = MemStore::new();
    store.create(&sid, b"{}\n").await.expect("create session");
    let digest = BlobDigest::of_bytes(b"x");
    let colliding = SnapshotManifest {
        version: MANIFEST_VERSION,
        entry: entry(1),
        files: vec![
            FileEntry {
                path: "a".to_owned(),
                digest,
                bytes: Bytes::new(1),
                executable: false,
            },
            FileEntry {
                path: "a-1".to_owned(),
                digest,
                bytes: Bytes::new(1),
                executable: false,
            },
            FileEntry {
                path: "a/b".to_owned(),
                digest,
                bytes: Bytes::new(1),
                executable: false,
            },
        ],
    };
    store.plant_snapshot_manifest(
        sid,
        entry(1),
        &serde_json::to_vec(&colliding).expect("serialize colliding manifest"),
    );
    let err = load(&store, sid, entry(1)).await.unwrap_err();
    assert!(
        matches!(err, SnapshotError::CorruptManifest { .. }),
        "manifest with file/descendant collision must fail validation: {err}"
    );
}

struct GatedSnapshotStore {
    inner: Arc<MemStore>,
    gate_put: Option<(Arc<Notify>, Arc<Notify>)>,
    gate_read: Option<(Arc<Notify>, Arc<Notify>)>,
}

impl SnapshotStore for GatedSnapshotStore {
    fn has_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<bool, StoreError>> {
        self.inner.has_snapshot_blob(session, digest)
    }

    fn put_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<Put, StoreError>> {
        let gate = self.gate_put.clone();
        Box::pin(async move {
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
            self.inner.put_snapshot_blob(session, digest, bytes).await
        })
    }

    fn read_snapshot_blob<'a>(
        &'a self,
        session: &'a SessionId,
        digest: BlobDigest,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        let gate = self.gate_read.clone();
        Box::pin(async move {
            if let Some((entered, release)) = gate {
                entered.notify_one();
                release.notified().await;
            }
            self.inner.read_snapshot_blob(session, digest).await
        })
    }

    fn put_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
        bytes: &'a [u8],
    ) -> BoxFuture<'a, Result<(), StoreError>> {
        self.inner.put_snapshot_manifest(session, entry, bytes)
    }

    fn read_snapshot_manifest<'a>(
        &'a self,
        session: &'a SessionId,
        entry: EntryId,
    ) -> BoxFuture<'a, Result<Option<Vec<u8>>, StoreError>> {
        self.inner.read_snapshot_manifest(session, entry)
    }

    fn snapshot_entries<'a>(
        &'a self,
        session: &'a SessionId,
    ) -> BoxFuture<'a, Result<Vec<EntryId>, StoreError>> {
        self.inner.snapshot_entries(session)
    }
}

#[tokio::test]
async fn dropping_capture_or_restore_mid_flight_leaves_store_and_disk_clean() {
    let ws = TempDir::new("midflight-drop");
    ws.write("a.txt", b"alpha\n");
    ws.write("b.txt", b"beta\n");
    let work = WorkFolder::new([ws.path()]).expect("work folder");
    let protected = Protected::git_only();
    let sid = session(15);
    let inner = Arc::new(MemStore::new());
    inner.create(&sid, b"{}\n").await.expect("create session");

    // 1. Drop capture mid-flight while awaiting put_snapshot_blob: no manifest written.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let gated_put = GatedSnapshotStore {
        inner: Arc::clone(&inner),
        gate_put: Some((Arc::clone(&entered), Arc::clone(&release))),
        gate_read: None,
    };
    let mut cap_fut = Box::pin(capture(
        &gated_put,
        sid,
        entry(1),
        &work,
        &protected,
        SnapshotLimits::default(),
    ));
    tokio::select! {
        _ = &mut cap_fut => panic!("capture should pause on gated put_snapshot_blob"),
        () = entered.notified() => {}
    }
    drop(cap_fut);
    assert!(
        !has(inner.as_ref(), sid, entry(1))
            .await
            .expect("has after mid-flight drop"),
        "mid-flight dropped capture must not persist a manifest"
    );

    // Complete capture cleanly on ungated store, then dirty disk and drop restore during pre-verification.
    capture(
        inner.as_ref(),
        sid,
        entry(1),
        &work,
        &protected,
        SnapshotLimits::default(),
    )
    .await
    .expect("capture succeeds cleanly");
    ws.write("a.txt", b"dirty a\n");
    ws.write("b.txt", b"dirty b\n");

    let entered_read = Arc::new(Notify::new());
    let release_read = Arc::new(Notify::new());
    let gated_read = GatedSnapshotStore {
        inner: Arc::clone(&inner),
        gate_put: None,
        gate_read: Some((Arc::clone(&entered_read), Arc::clone(&release_read))),
    };
    let mut rest_fut = Box::pin(restore(
        &gated_read,
        sid,
        entry(1),
        &work,
        &protected,
        SnapshotLimits::default(),
    ));
    tokio::select! {
        _ = &mut rest_fut => panic!("restore should pause during pre-verification read"),
        () = entered_read.notified() => {}
    }
    drop(rest_fut);
    assert_eq!(
        ws.read("a.txt"),
        b"dirty a\n",
        "dropping restore during pre-verification leaves a.txt untouched"
    );
    assert_eq!(
        ws.read("b.txt"),
        b"dirty b\n",
        "dropping restore during pre-verification leaves b.txt untouched"
    );
}
