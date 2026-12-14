//! Content-addressed working-tree snapshots keyed by [`EntryId`] ("files follow the branch", `docs/ideas.md` §1).
//!
//! A session journal records every turn as a tree of entries; branching or rewinding to an earlier [`EntryId`] restores
//! the conversation prefix, while the working folder on disk still reflects later edits. This module captures the
//! tracked files under a [`WorkFolder`]'s primary root into a host-provided [`SnapshotStore`] (implemented by
//! [`crate::store::DirStore`] and [`crate::store::MemStore`], with no global state — R18) and restores them with
//! dry-run planning ([`RestorePlan`]) and typed [`Plan`] generation for [`crate::tools::Approver`] confirmation.
//!
//! # Security and durability invariants
//!
//! - **No workspace path is ever opened by name.** Every read, `stat`, directory creation, atomic file write, rename
//!   and removal in the working folder goes through `workfolder::beneath::Dir`, opened from the primary root with no
//!   symbolic link followed (design §7.4).
//! - **Protected places are never captured, overwritten, or deleted.** Paths guarded by [`Protected`] (`.git`, `tongs`
//!   config, state directory, and frozen globs) are always skipped and reported in [`CaptureReport::skipped`],
//!   [`RestorePlan::skipped`], and [`RestoreReport::skipped`] (R4).
//! - **Ignore rules match the file tools.** `.gitignore` and `.tongsignore` are loaded through the shared loader
//!   (`tools::load_ignore`, R26); ignored files (such as `target/` or `.env`) are never captured and never removed
//!   during a restore.
//! - **Pre-verified restores.** Before touching any file in the working folder, [`restore`] loads and validates the
//!   manifest, reads and verifies every target blob's length and SHA-256 digest from [`SnapshotStore`], and checks for
//!   symbolic-link, directory or special-file conflicts. A corrupt or missing blob leaves the working folder untouched.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, Read as _, Write as _};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use ring::digest::{Context, SHA256};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::hex::hex_type;
use crate::ids::{EntryId, SessionId};
use crate::sort;
use crate::store::{Put, SnapshotStore, StoreError};
use crate::tools::glob::{Gitignore, Match};
use crate::tools::{Effect, Guard, Plan, Protected, ToolName, load_ignore, spawn_blocking_erased};
use crate::units::Bytes;
use crate::workfolder::beneath::{self, Dir, Kind, Made, Meta, link_in_the_way};
use crate::workfolder::{Opened, Special, WorkFolder, WorkFolderError};

hex_type!(
    /// The SHA-256 digest of a snapshotted file's raw bytes, written as 64 lowercase hex digits.
    BlobDigest,
    32,
    "blob digest"
);

impl BlobDigest {
    /// Computes the SHA-256 digest of `bytes`.
    #[must_use]
    pub fn of_bytes(bytes: &[u8]) -> Self {
        let mut ctx = Context::new(&SHA256);
        ctx.update(bytes);
        let digest = ctx.finish();
        let mut raw = [0u8; 32];
        raw.copy_from_slice(digest.as_ref());
        Self::from_bytes(raw)
    }
}

/// The current on-disk manifest schema version.
pub const MANIFEST_VERSION: u32 = 1;

/// Tool name carried by the [`Plan`] built by [`RestorePlan::to_plan`] for [`crate::tools::Approver`] confirmation.
pub const RESTORE_TOOL_NAME: &str = "restore_snapshot";

/// Default maximum size of a single snapshotted file (8 MiB).
// PIN(2026-12-14): design bound; 8 MiB covers source files and normal assets while keeping branch snapshots fast and
// bounded in memory and disk. [d]
pub const DEFAULT_MAX_FILE_BYTES: Bytes = Bytes::new(8 * 1024 * 1024);

/// Default maximum number of tracked files captured in a single snapshot.
// PIN(2026-12-14): design bound; 10,000 tracked files covers medium-to-large repositories while bounding snapshot time. [d]
pub const DEFAULT_MAX_FILES: usize = 10_000;

/// Maximum directory nesting depth traversed while scanning a working tree.
// PIN(2026-12-14): design bound; 128 nested directories prevents unbounded stack growth on pathological directory trees. [d]
const MAX_WALK_DEPTH: usize = 128;

/// Chunk size used when streaming files to compute SHA-256 digests.
// PIN(2026-12-14): design value; 16 KiB balances syscall overhead and stack/heap footprint. [d]
const READ_CHUNK_BYTES: usize = 16 * 1024;

/// Number of temporary-file names tried before giving up on a collision.
// PIN(2026-12-14): design value; matches `tools::files::atomic::TEMP_ATTEMPTS` for concurrent writers in one directory. [d]
const TEMP_ATTEMPTS: u32 = 64;

/// Bounds applied to a working-tree snapshot scan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapshotLimits {
    /// Regular files strictly larger than this limit are skipped and reported as [`SkipReason::TooLarge`].
    pub max_file_bytes: Bytes,
    /// Maximum number of tracked files captured in one snapshot.
    pub max_files: usize,
}

impl Default for SnapshotLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: DEFAULT_MAX_FILE_BYTES,
            max_files: DEFAULT_MAX_FILES,
        }
    }
}

/// Why an entry in the working folder was not captured or not overwritten during restore (R4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SkipReason {
    /// The path is guarded by [`Protected`] (`.git`, tongs config, state dir, or a frozen glob).
    Protected(Guard),
    /// The file exceeded [`SnapshotLimits::max_file_bytes`].
    TooLarge {
        /// Observed size of the file (or the first read bound that exceeded the limit).
        bytes: Bytes,
        /// The active limit.
        limit: Bytes,
    },
    /// The entry is a symbolic link (never followed and never replaced).
    Symlink,
    /// The entry is a named pipe, socket, device or other non-regular file.
    Special(Special),
    /// The entry's filename is not valid UTF-8.
    NonUtf8,
    /// Directory nesting exceeded the traversal depth bound.
    TooDeep,
    /// The snapshot reached [`SnapshotLimits::max_files`] and stopped adding entries.
    FileLimitReached,
}

/// One entry skipped during [`capture`], [`plan_restore`], or [`restore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SkippedEntry {
    /// Root-relative `/`-separated path (or lossy display path for non-UTF-8 names).
    pub path: String,
    /// Why the entry was skipped.
    pub reason: SkipReason,
}

/// One tracked regular file recorded in a [`SnapshotManifest`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    /// Root-relative `/`-separated path (never empty, never absolute, never containing `.`, `..`, or `.git`).
    pub path: String,
    /// SHA-256 digest of the file's raw bytes.
    pub digest: BlobDigest,
    /// Exact length of the file in bytes.
    pub bytes: Bytes,
    /// Whether any execute bit was set on Unix when captured (`false` on non-Unix).
    #[serde(default)]
    pub executable: bool,
}

/// The immutable working-tree manifest persisted for one journal [`EntryId`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SnapshotManifest {
    /// Manifest format version ([`MANIFEST_VERSION`]).
    pub version: u32,
    /// The journal entry this snapshot corresponds to.
    pub entry: EntryId,
    /// Tracked regular files, sorted strictly ascending by [`FileEntry::path`].
    pub files: Vec<FileEntry>,
}

/// Result of capturing a working-tree snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CaptureReport {
    /// The persisted manifest.
    pub manifest: SnapshotManifest,
    /// Number of blobs written to the store for the first time.
    pub new_blobs: usize,
    /// Number of file entries whose content was already present in the snapshot store.
    pub reused_blobs: usize,
    /// Entries skipped during capture (protected paths, symlinks, oversized files, etc.).
    pub skipped: Vec<SkippedEntry>,
}

/// Difference between two working-tree states (each list sorted strictly ascending by relative path).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SnapshotDiff {
    /// Paths present in the target state and absent in the base state.
    pub added: Vec<String>,
    /// Paths present in both states whose content digest, byte length, or executable bit differs.
    pub modified: Vec<String>,
    /// Paths present in the base state and absent in the target state.
    pub removed: Vec<String>,
}

impl SnapshotDiff {
    /// Whether the two states have identical tracked files.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.added.is_empty() && self.modified.is_empty() && self.removed.is_empty()
    }

    /// Total number of paths that differ across `added`, `modified`, and `removed`.
    #[must_use]
    pub const fn changed_count(&self) -> usize {
        self.added.len() + self.modified.len() + self.removed.len()
    }
}

/// Dry-run preview of restoring snapshot `entry` onto the current working folder (never touches disk).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestorePlan {
    /// The journal entry whose snapshot would be restored.
    pub entry: EntryId,
    /// Files that would be created (`added`), overwritten (`modified`), or deleted (`removed`), excluding protected
    /// entries.
    pub diff: SnapshotDiff,
    /// Files already matching the target snapshot that would be left untouched.
    pub unchanged: usize,
    /// Entries that would be skipped without modification (for example paths guarded by [`Protected`]).
    pub skipped: Vec<SkippedEntry>,
}

impl RestorePlan {
    /// Whether applying this restore would change zero files on disk.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.diff.is_empty()
    }

    /// Total number of files that would be created, overwritten, or deleted.
    #[must_use]
    pub const fn changed_count(&self) -> usize {
        self.diff.changed_count()
    }

    /// Builds a typed [`Plan`] listing every file this restore would add, modify, or remove as an [`Effect::Write`],
    /// so dirty-file confirmation goes through [`crate::tools::Approver`] (never a TTY prompt).
    ///
    /// # Errors
    ///
    /// [`SnapshotError::WorkFolder`] if a planned relative path cannot be resolved inside `work`.
    pub fn to_plan(&self, work: &WorkFolder) -> Result<Plan, SnapshotError> {
        let mut effects = Vec::with_capacity(self.changed_count());
        for rel in self
            .diff
            .added
            .iter()
            .chain(self.diff.modified.iter())
            .chain(self.diff.removed.iter())
        {
            let resolved = work.place_below_primary_lexical(rel)?;
            effects.push(Effect::Write(resolved));
        }
        let arguments = json!({
            "entry": self.entry.to_string(),
            "added": self.diff.added,
            "modified": self.diff.modified,
            "removed": self.diff.removed,
        })
        .to_string();
        let tool =
            ToolName::new(RESTORE_TOOL_NAME).map_err(|error| SnapshotError::CorruptManifest {
                entry: self.entry,
                detail: error.to_string(),
            })?;
        Ok(Plan::new(tool, &arguments, effects))
    }
}

/// Summary of applying a snapshot to the working folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoreReport {
    /// The entry whose snapshot was restored.
    pub entry: EntryId,
    /// Files created or overwritten to match the snapshot.
    pub written: usize,
    /// Tracked files absent from the snapshot that were removed.
    pub removed: usize,
    /// Files already matching the snapshot's digest and executable bit, left untouched.
    pub unchanged: usize,
    /// Entries skipped without modification (for example paths guarded by [`Protected`]).
    pub skipped: Vec<SkippedEntry>,
}

/// Named failures of snapshot operations (R3: `<name>: <what> — <next step>`).
#[derive(Debug, thiserror::Error)]
pub enum SnapshotError {
    /// Resolving or checking the working folder failed (for example a read-only primary root).
    #[error(transparent)]
    WorkFolder(#[from] WorkFolderError),

    /// The backing [`SnapshotStore`] failed.
    #[error(transparent)]
    Store(#[from] StoreError),

    /// No snapshot manifest has been captured for `entry`.
    #[error(
        "snapshot_not_found: no snapshot exists for entry {entry} — pick an entry that has a recorded checkpoint"
    )]
    NotFound {
        /// The requested journal entry id.
        entry: EntryId,
    },

    /// A snapshot manifest is malformed, uses an unsupported version, or contains an unsafe path.
    #[error(
        "corrupt_snapshot_manifest: snapshot for entry {entry} is invalid ({detail}) — discard or recapture the snapshot"
    )]
    CorruptManifest {
        /// The entry id of the manifest.
        entry: EntryId,
        /// Why validation failed.
        detail: String,
    },

    /// A blob referenced by a manifest is missing from the store; no workspace files were modified.
    #[error(
        "missing_snapshot_blob: blob {digest} for `{path}` is missing from the snapshot store — restore cannot proceed without that file's content"
    )]
    MissingBlob {
        /// The manifest path that referenced the blob.
        path: String,
        /// The missing blob digest.
        digest: BlobDigest,
    },

    /// A blob's bytes did not match the digest recorded in the manifest; no workspace files were modified.
    #[error(
        "corrupt_snapshot_blob: blob for `{path}` failed integrity check (expected {expected}, got {actual}) — restore was aborted with no files changed"
    )]
    CorruptBlob {
        /// The manifest path that referenced the blob.
        path: String,
        /// Digest recorded in the manifest.
        expected: BlobDigest,
        /// Actual digest computed from the blob bytes.
        actual: BlobDigest,
    },

    /// A symbolic link, directory, or special file sits at or above a restore target; no workspace files were modified.
    #[error(
        "snapshot_path_conflict: cannot restore `{path}` ({detail}) — move or remove the conflicting path and retry"
    )]
    PathConflict {
        /// The target path in the working folder.
        path: String,
        /// Static description of the obstacle.
        detail: &'static str,
    },

    /// An operating-system I/O failure during workspace scanning or restoration.
    #[error(
        "snapshot_io: failed to {op} `{path}` ({kind}) — check file permissions and disk space, then retry"
    )]
    Io {
        /// The operation that failed.
        op: &'static str,
        /// Human-readable relative path.
        path: String,
        /// Underlying OS error kind.
        kind: io::ErrorKind,
    },

    /// The blocking worker running filesystem I/O ended before replying.
    #[error(
        "snapshot_worker_lost: the snapshot worker stopped before finishing — retry the operation"
    )]
    WorkerLost,
}

/// Runs blocking workspace filesystem I/O on the shared type-erased blocking pool (R19, `docs/optimization.md`).
async fn run_blocking<T, F>(work: F) -> Result<T, SnapshotError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, SnapshotError> + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    spawn_blocking_erased(Box::new(move || {
        // R4 reason: the caller dropped its future; no receiver waits for the result.
        tx.send(work()).ok();
    }));
    rx.await.unwrap_or(Err(SnapshotError::WorkerLost))
}

/// Captures the tracked working tree of `work`'s primary root and stores it under `(session, entry)` in `store`.
///
/// Pass 1 scans and hashes tracked files in a streaming pass (bounded RAM); pass 2 stores only missing blobs one file
/// at a time and persists the canonical JSON manifest last so a crash mid-capture never leaves a manifest pointing at
/// a missing blob.
///
/// # Errors
///
/// Returns [`SnapshotError::WorkFolder`] if the primary root cannot be resolved, [`SnapshotError::Store`] if the
/// snapshot store refuses a read or write, or [`SnapshotError::Io`] on a workspace read failure.
///
/// # Cancel safety
///
/// Dropped before completion, blobs already written remain deduplicated in `store` (harmless) and the manifest is
/// written atomically only after every referenced blob is stored; the working folder is never modified.
pub async fn capture(
    store: &dyn SnapshotStore,
    session: SessionId,
    entry: EntryId,
    work: &WorkFolder,
    protected: &Protected,
    limits: SnapshotLimits,
) -> Result<CaptureReport, SnapshotError> {
    let work_scan = work.clone();
    let protected_scan = protected.clone();
    let (mut files, mut skipped) =
        run_blocking(move || scan_working_tree(&work_scan, &protected_scan, limits)).await?;

    let mut new_blobs = 0usize;
    let mut reused_blobs = 0usize;
    let mut seen_digests: BTreeSet<BlobDigest> = BTreeSet::new();
    let mut final_files: Vec<FileEntry> = Vec::with_capacity(files.len());

    for mut file in files.drain(..) {
        let already_known = seen_digests.contains(&file.digest)
            || store.has_snapshot_blob(&session, file.digest).await?;
        if already_known {
            seen_digests.insert(file.digest);
            reused_blobs = reused_blobs.saturating_add(1);
            final_files.push(file);
            continue;
        }

        // Read this single file via `beneath::Dir` on the blocking pool so peak memory stays <= max_file_bytes.
        let work_read = work.clone();
        let rel = file.path.clone();
        let max_bytes = limits.max_file_bytes;
        let read = run_blocking(move || read_workspace_file(&work_read, &rel, max_bytes)).await?;
        match read {
            ReadFileOutcome::Loaded {
                digest,
                bytes,
                executable,
                content,
            } => {
                file.digest = digest;
                file.bytes = bytes;
                file.executable = executable;
                match store.put_snapshot_blob(&session, digest, &content).await? {
                    Put::Written => new_blobs = new_blobs.saturating_add(1),
                    Put::Existed => reused_blobs = reused_blobs.saturating_add(1),
                }
                seen_digests.insert(digest);
                final_files.push(file);
            }
            ReadFileOutcome::TooLarge => {
                skipped.push(SkippedEntry {
                    path: file.path,
                    reason: SkipReason::TooLarge {
                        bytes: Bytes::new(limits.max_file_bytes.get().saturating_add(1)),
                        limit: limits.max_file_bytes,
                    },
                });
            }
            ReadFileOutcome::Skipped(reason) => {
                skipped.push(SkippedEntry {
                    path: file.path,
                    reason,
                });
            }
            ReadFileOutcome::Vanished => {}
        }
    }

    sort::by(&mut final_files, |a, b| {
        a.path.as_bytes().cmp(b.path.as_bytes())
    });

    let manifest = SnapshotManifest {
        version: MANIFEST_VERSION,
        entry,
        files: final_files,
    };
    let json = serde_json::to_vec(&manifest).map_err(|error| SnapshotError::CorruptManifest {
        entry,
        detail: error.to_string(),
    })?;
    store.put_snapshot_manifest(&session, entry, &json).await?;

    Ok(CaptureReport {
        manifest,
        new_blobs,
        reused_blobs,
        skipped,
    })
}

/// Whether `store` holds a snapshot manifest for `(session, entry)`.
///
/// # Errors
///
/// [`SnapshotError::Store`] if querying `store` fails.
///
/// # Cancel safety
///
/// Read-only; dropping changes nothing.
pub async fn has(
    store: &dyn SnapshotStore,
    session: SessionId,
    entry: EntryId,
) -> Result<bool, SnapshotError> {
    Ok(store
        .read_snapshot_manifest(&session, entry)
        .await?
        .is_some())
}

/// Lists every [`EntryId`] that has a stored snapshot in `session`, sorted ascending.
///
/// # Errors
///
/// [`SnapshotError::Store`] if listing fails.
///
/// # Cancel safety
///
/// Read-only; dropping changes nothing.
pub async fn list(
    store: &dyn SnapshotStore,
    session: SessionId,
) -> Result<Vec<EntryId>, SnapshotError> {
    Ok(store.snapshot_entries(&session).await?)
}

/// Loads and validates the stored [`SnapshotManifest`] for `(session, entry)`.
///
/// # Errors
///
/// Returns [`SnapshotError::NotFound`] if no manifest exists for `entry`, [`SnapshotError::CorruptManifest`] if the
/// JSON, version, path syntax, or sort invariants fail, or [`SnapshotError::Store`] on a store failure.
///
/// # Cancel safety
///
/// Read-only; dropping changes nothing.
pub async fn load(
    store: &dyn SnapshotStore,
    session: SessionId,
    entry: EntryId,
) -> Result<SnapshotManifest, SnapshotError> {
    let Some(bytes) = store.read_snapshot_manifest(&session, entry).await? else {
        return Err(SnapshotError::NotFound { entry });
    };
    let manifest: SnapshotManifest =
        serde_json::from_slice(&bytes).map_err(|error| SnapshotError::CorruptManifest {
            entry,
            detail: error.to_string(),
        })?;
    validate_manifest(&manifest, entry)?;
    Ok(manifest)
}

/// Computes the deterministic difference from `base` to `target`.
#[must_use]
pub fn diff(base: &SnapshotManifest, target: &SnapshotManifest) -> SnapshotDiff {
    diff_entries(&base.files, &target.files)
}

/// Computes a dry-run [`RestorePlan`] showing every file that restoring `(session, entry)` would add, overwrite, or
/// delete on `work`'s primary root, without writing any blobs or modifying any file on disk.
///
/// # Errors
///
/// Returns [`SnapshotError::NotFound`] / [`SnapshotError::CorruptManifest`] if the snapshot cannot be loaded,
/// [`SnapshotError::Store`] on a store error, or [`SnapshotError::WorkFolder`] / [`SnapshotError::Io`] if scanning the
/// working tree fails.
///
/// # Cancel safety
///
/// Read-only; dropping changes nothing on disk or in `store`.
pub async fn plan_restore(
    store: &dyn SnapshotStore,
    session: SessionId,
    entry: EntryId,
    work: &WorkFolder,
    protected: &Protected,
    limits: SnapshotLimits,
) -> Result<RestorePlan, SnapshotError> {
    let manifest = load(store, session, entry).await?;
    let work_scan = work.clone();
    let protected_scan = protected.clone();
    let prepared = run_blocking(move || {
        prepare_restore_blocking(
            &manifest,
            &work_scan,
            &protected_scan,
            limits,
            PrepareMode::DryRun,
        )
    })
    .await?;

    Ok(RestorePlan {
        entry,
        diff: prepared.diff,
        unchanged: prepared.unchanged,
        skipped: prepared.skipped,
    })
}

/// Restores `work`'s primary root to the snapshot stored for `(session, entry)`.
///
/// Before touching any file on disk, every workspace path obstacle is checked via `beneath::Dir` and every unique
/// target blob needed for changed/missing files is fetched and verified against its SHA-256 digest and byte length one
/// blob at a time (bounded RAM: peak memory is `O(max_file_bytes)`). Files are then restored one blob at a time with
/// re-verified integrity. Protected paths (`.git`, config, state, frozen globs), symbolic links, and
/// `.gitignore`/`.tongsignore`-hidden files are never modified or deleted.
///
/// # Errors
///
/// Returns [`SnapshotError::WorkFolder`] if the primary root is read-only or invalid, [`SnapshotError::NotFound`] /
/// [`SnapshotError::CorruptManifest`] if the manifest is missing or corrupt, [`SnapshotError::MissingBlob`] /
/// [`SnapshotError::CorruptBlob`] if any blob is missing or tampered with, [`SnapshotError::PathConflict`] if a
/// symbolic link, directory or special file blocks a target, [`SnapshotError::Store`] on a store failure, or
/// [`SnapshotError::Io`] on a filesystem failure.
///
/// # Cancel safety
///
/// Dropped during manifest load, workspace obstacle pre-checking, or streaming blob pre-verification, nothing on disk
/// is modified. Once file replacement begins, each file write is atomic (temp, sync, rename); dropping mid-apply may
/// leave a prefix of restored files that a subsequent `restore` call completes idempotently.
pub async fn restore(
    store: &dyn SnapshotStore,
    session: SessionId,
    entry: EntryId,
    work: &WorkFolder,
    protected: &Protected,
    limits: SnapshotLimits,
) -> Result<RestoreReport, SnapshotError> {
    let manifest = load(store, session, entry).await?;

    // Phase 1 (blocking, read-only): verify writability, scan workspace, compute minimal delta, and check every
    // obstacle BEFORE reading blobs or modifying disk.
    let work_prep = work.clone();
    let protected_prep = protected.clone();
    let prepared = run_blocking(move || {
        prepare_restore_blocking(
            &manifest,
            &work_prep,
            &protected_prep,
            limits,
            PrepareMode::Apply,
        )
    })
    .await?;

    // Phase 2 (async, streaming O(max_file_bytes) RAM): verify every unique blob required by `to_write` BEFORE
    // touching any file in the working folder.
    let mut required_blobs: BTreeMap<BlobDigest, (Bytes, String)> = BTreeMap::new();
    for file in &prepared.to_write {
        if let Some((prev_bytes, _)) = required_blobs.get(&file.digest) {
            if *prev_bytes != file.bytes {
                return Err(SnapshotError::CorruptManifest {
                    entry,
                    detail: format!(
                        "conflicting byte lengths for digest {} at `{}`",
                        file.digest, file.path
                    ),
                });
            }
        } else {
            required_blobs.insert(file.digest, (file.bytes, file.path.clone()));
        }
    }
    for (digest, (expected_bytes, sample_path)) in &required_blobs {
        let bytes =
            read_and_verify_blob(store, session, *digest, *expected_bytes, sample_path).await?;
        drop(bytes);
    }

    // Phase 3 (blocking): remove obsolete tracked files blocking a file -> directory transition first.
    let mut blocking_ancestors = BTreeSet::new();
    for file in &prepared.to_write {
        for prefix in ancestor_prefixes(&file.path) {
            if prepared.removable.contains(&prefix) {
                blocking_ancestors.insert(prefix);
            }
        }
    }
    if !blocking_ancestors.is_empty() {
        let work_rm = work.clone();
        let to_remove: Vec<String> = blocking_ancestors.iter().cloned().collect();
        run_blocking(move || remove_workspace_files_blocking(&work_rm, &to_remove)).await?;
    }

    // Phase 4 (async + blocking, 1 blob in RAM at a time): re-read, re-verify, and atomically write each changed file.
    let mut written = 0usize;
    for file in &prepared.to_write {
        let bytes =
            read_and_verify_blob(store, session, file.digest, file.bytes, &file.path).await?;
        let work_write = work.clone();
        let rel = file.path.clone();
        let executable = file.executable;
        run_blocking(move || write_single_workspace_file(&work_write, &rel, &bytes, executable))
            .await?;
        written = written.saturating_add(1);
    }

    // Phase 5 (blocking): remove remaining obsolete tracked files.
    let remaining_removals: Vec<String> = prepared
        .removable
        .iter()
        .filter(|path| !blocking_ancestors.contains(*path))
        .cloned()
        .collect();
    if !remaining_removals.is_empty() {
        let work_rm = work.clone();
        run_blocking(move || remove_workspace_files_blocking(&work_rm, &remaining_removals))
            .await?;
    }

    Ok(RestoreReport {
        entry,
        written,
        removed: prepared.removable.len(),
        unchanged: prepared.unchanged,
        skipped: prepared.skipped,
    })
}

async fn read_and_verify_blob(
    store: &dyn SnapshotStore,
    session: SessionId,
    digest: BlobDigest,
    expected_bytes: Bytes,
    path: &str,
) -> Result<Vec<u8>, SnapshotError> {
    let Some(bytes) = store.read_snapshot_blob(&session, digest).await? else {
        return Err(SnapshotError::MissingBlob {
            path: path.to_owned(),
            digest,
        });
    };
    let actual = BlobDigest::of_bytes(&bytes);
    if actual != digest || Bytes::of_len(bytes.len()) != expected_bytes {
        return Err(SnapshotError::CorruptBlob {
            path: path.to_owned(),
            expected: digest,
            actual,
        });
    }
    Ok(bytes)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PrepareMode {
    DryRun,
    Apply,
}

struct PreparedRestore {
    diff: SnapshotDiff,
    to_write: Vec<FileEntry>,
    removable: BTreeSet<String>,
    unchanged: usize,
    skipped: Vec<SkippedEntry>,
}

fn prepare_restore_blocking(
    manifest: &SnapshotManifest,
    work: &WorkFolder,
    protected: &Protected,
    limits: SnapshotLimits,
    mode: PrepareMode,
) -> Result<PreparedRestore, SnapshotError> {
    let root_path = work.resolve(".")?;
    if mode == PrepareMode::Apply {
        root_path.ensure_writable()?;
    }
    let root_dir = root_path.open_dir().map_err(|error| SnapshotError::Io {
        op: "open working folder root",
        path: root_path.shown().to_owned(),
        kind: error.kind(),
    })?;

    let (current_files, mut skipped) = scan_working_tree(work, protected, limits)?;
    let mut skipped_paths: BTreeSet<String> = skipped.iter().map(|s| s.path.clone()).collect();
    let current_map: BTreeMap<String, FileEntry> = current_files
        .into_iter()
        .map(|file| (file.path.clone(), file))
        .collect();
    let target_paths: BTreeSet<&str> = manifest
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect();

    let mut removable = BTreeSet::new();
    let mut plan_diff = SnapshotDiff::default();
    for path in current_map.keys() {
        if target_paths.contains(path.as_str()) {
            continue;
        }
        if let Some(guard) = protected_write_guard(work, protected, path)? {
            if skipped_paths.insert(path.clone()) {
                skipped.push(SkippedEntry {
                    path: path.clone(),
                    reason: SkipReason::Protected(guard),
                });
            }
            continue;
        }
        removable.insert(path.clone());
        plan_diff.removed.push(path.clone());
    }

    let mut to_write = Vec::new();
    let mut unchanged = 0usize;

    for file in &manifest.files {
        if let Some(guard) = protected_write_guard(work, protected, &file.path)? {
            if skipped_paths.insert(file.path.clone()) {
                skipped.push(SkippedEntry {
                    path: file.path.clone(),
                    reason: SkipReason::Protected(guard),
                });
            }
            continue;
        }
        if mode == PrepareMode::Apply {
            check_restore_obstacles(&root_dir, &file.path, &removable)?;
        }
        match current_map.get(&file.path) {
            Some(existing)
                if existing.digest == file.digest
                    && existing.bytes == file.bytes
                    && existing.executable == file.executable =>
            {
                unchanged = unchanged.saturating_add(1);
            }
            Some(_) => {
                plan_diff.modified.push(file.path.clone());
                to_write.push(file.clone());
            }
            None => {
                if entry_exists_on_disk(&root_dir, &file.path)? {
                    plan_diff.modified.push(file.path.clone());
                } else {
                    plan_diff.added.push(file.path.clone());
                }
                to_write.push(file.clone());
            }
        }
    }

    Ok(PreparedRestore {
        diff: plan_diff,
        to_write,
        removable,
        unchanged,
        skipped,
    })
}

/// Checks via `beneath::Dir` whether any entry currently exists at `rel`, so `plan_restore` classifies a scanned-over
/// file (for example one that grew above `max_file_bytes` or past `max_files`) as `modified` rather than `added`.
fn entry_exists_on_disk(root_dir: &Dir, rel: &str) -> Result<bool, SnapshotError> {
    let parts: Vec<&str> = rel.split('/').collect();
    let Some((leaf, above)) = parts.split_last() else {
        return Ok(false);
    };
    let parent = match root_dir.dir(above) {
        Ok(parent) => parent,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(false);
        }
        Err(error) if link_in_the_way(&error) => return Ok(true),
        Err(error) => {
            return Err(SnapshotError::Io {
                op: "inspect target parent directory",
                path: rel.to_owned(),
                kind: error.kind(),
            });
        }
    };
    match parent.stat(leaf) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(SnapshotError::Io {
            op: "inspect target path",
            path: rel.to_owned(),
            kind: error.kind(),
        }),
    }
}

fn write_single_workspace_file(
    work: &WorkFolder,
    rel: &str,
    bytes: &[u8],
    executable: bool,
) -> Result<(), SnapshotError> {
    let root_path = work.resolve(".")?;
    root_path.ensure_writable()?;
    let root_dir = root_path.open_dir().map_err(|error| SnapshotError::Io {
        op: "open working folder root",
        path: root_path.shown().to_owned(),
        kind: error.kind(),
    })?;
    write_workspace_file(&root_dir, rel, bytes, executable)
}

fn remove_workspace_files_blocking(
    work: &WorkFolder,
    paths: &[String],
) -> Result<(), SnapshotError> {
    let root_path = work.resolve(".")?;
    root_path.ensure_writable()?;
    let root_dir = root_path.open_dir().map_err(|error| SnapshotError::Io {
        op: "open working folder root",
        path: root_path.shown().to_owned(),
        kind: error.kind(),
    })?;
    for path in paths {
        remove_workspace_file(&root_dir, path)?;
    }
    Ok(())
}

enum ReadFileOutcome {
    Loaded {
        digest: BlobDigest,
        bytes: Bytes,
        executable: bool,
        content: Vec<u8>,
    },
    TooLarge,
    Skipped(SkipReason),
    Vanished,
}

fn read_workspace_file(
    work: &WorkFolder,
    rel: &str,
    limit: Bytes,
) -> Result<ReadFileOutcome, SnapshotError> {
    let root_path = work.resolve(".")?;
    let root_dir = root_path.open_dir().map_err(|error| SnapshotError::Io {
        op: "open working folder root",
        path: root_path.shown().to_owned(),
        kind: error.kind(),
    })?;
    let parts: Vec<&str> = rel.split('/').collect();
    let opened = match root_dir.open(&parts) {
        Ok(opened) => opened,
        Err(error) if link_in_the_way(&error) => {
            return Ok(ReadFileOutcome::Skipped(SkipReason::Symlink));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(ReadFileOutcome::Vanished);
        }
        Err(error) => {
            return Err(SnapshotError::Io {
                op: "open file",
                path: rel.to_owned(),
                kind: error.kind(),
            });
        }
    };
    let (mut file, len) = match opened {
        Opened::File { file, len } => (file, len),
        Opened::Dir => return Ok(ReadFileOutcome::Vanished),
        Opened::Special(what) => {
            return Ok(ReadFileOutcome::Skipped(SkipReason::Special(what)));
        }
    };
    if len > limit.get() {
        return Ok(ReadFileOutcome::TooLarge);
    }
    let executable = file_is_executable(&file);
    match read_bounded_and_hash(&mut file, limit, ReadMode::KeepBytes, rel)? {
        Some((digest, bytes, content)) => Ok(ReadFileOutcome::Loaded {
            digest,
            bytes,
            executable,
            content,
        }),
        None => Ok(ReadFileOutcome::TooLarge),
    }
}

fn scan_working_tree(
    work: &WorkFolder,
    protected: &Protected,
    limits: SnapshotLimits,
) -> Result<(Vec<FileEntry>, Vec<SkippedEntry>), SnapshotError> {
    let root_path = work.resolve(".")?;
    let root_dir = root_path.open_dir().map_err(|error| SnapshotError::Io {
        op: "open working folder root",
        path: root_path.shown().to_owned(),
        kind: error.kind(),
    })?;
    let mut collector = ScanCollector::new(work, protected, limits);
    collector.scan_root(&root_dir)?;
    Ok(collector.finish())
}

struct ScanCollector<'a> {
    work: &'a WorkFolder,
    protected: &'a Protected,
    limits: SnapshotLimits,
    ignores: Vec<Gitignore>,
    files: Vec<FileEntry>,
    skipped: Vec<SkippedEntry>,
    limit_reached: bool,
}

impl<'a> ScanCollector<'a> {
    const fn new(work: &'a WorkFolder, protected: &'a Protected, limits: SnapshotLimits) -> Self {
        Self {
            work,
            protected,
            limits,
            ignores: Vec::new(),
            files: Vec::new(),
            skipped: Vec::new(),
            limit_reached: false,
        }
    }

    fn scan_root(&mut self, root_dir: &Dir) -> Result<(), SnapshotError> {
        self.scan_dir(root_dir, "", 0)
    }

    fn scan_dir(&mut self, dir: &Dir, rel_prefix: &str, depth: usize) -> Result<(), SnapshotError> {
        if self.limit_reached {
            return Ok(());
        }
        if depth > MAX_WALK_DEPTH {
            self.skipped.push(SkippedEntry {
                path: rel_prefix.to_owned(),
                reason: SkipReason::TooDeep,
            });
            return Ok(());
        }

        let pushed_ignore = if let Some(rules) = load_ignore(dir) {
            self.ignores.push(rules);
            true
        } else {
            false
        };

        let result = self.scan_dir_entries(dir, rel_prefix, depth);

        if pushed_ignore {
            self.ignores.pop();
        }
        result
    }

    fn scan_dir_entries(
        &mut self,
        dir: &Dir,
        rel_prefix: &str,
        depth: usize,
    ) -> Result<(), SnapshotError> {
        let mut entries: Vec<(String, Kind)> = Vec::new();
        let listing = dir.entries().map_err(|error| SnapshotError::Io {
            op: "list directory",
            path: if rel_prefix.is_empty() {
                ".".to_owned()
            } else {
                rel_prefix.to_owned()
            },
            kind: error.kind(),
        })?;

        for item in listing {
            let entry = item.map_err(|error| SnapshotError::Io {
                op: "read directory entry",
                path: if rel_prefix.is_empty() {
                    ".".to_owned()
                } else {
                    rel_prefix.to_owned()
                },
                kind: error.kind(),
            })?;
            let Ok(name) = entry.name.into_string() else {
                self.skipped.push(SkippedEntry {
                    path: if rel_prefix.is_empty() {
                        "<non-utf8>".to_owned()
                    } else {
                        format!("{rel_prefix}/<non-utf8>")
                    },
                    reason: SkipReason::NonUtf8,
                });
                continue;
            };
            entries.push((name, entry.kind));
        }

        sort::by(&mut entries, |a, b| a.0.as_bytes().cmp(b.0.as_bytes()));

        for (name, kind) in entries {
            if self.limit_reached {
                break;
            }
            let rel = if rel_prefix.is_empty() {
                name.clone()
            } else {
                format!("{rel_prefix}/{name}")
            };

            if name.eq_ignore_ascii_case(".git") {
                self.skipped.push(SkippedEntry {
                    path: rel,
                    reason: SkipReason::Protected(Guard::Git),
                });
                continue;
            }

            let is_dir = matches!(kind, Kind::Dir);
            let full_for_ignore = dir.path().join(&name);
            if self.is_ignored(&full_for_ignore, is_dir) {
                continue;
            }

            match kind {
                Kind::Link => {
                    self.skipped.push(SkippedEntry {
                        path: rel,
                        reason: SkipReason::Symlink,
                    });
                }
                Kind::Special(what) => {
                    self.skipped.push(SkippedEntry {
                        path: rel,
                        reason: SkipReason::Special(what),
                    });
                }
                Kind::Dir => {
                    // Only prune whole directories for fixed protected trees (`.git`, config, state). Never prune on
                    // `Guard::Frozen`: negated frozen globs such as `["**", "!src/**"]` can carve out writable files
                    // inside a frozen directory, so frozen globs are evaluated per file.
                    if let Some(guard @ (Guard::Git | Guard::Config | Guard::State)) =
                        protected_write_guard(self.work, self.protected, &rel)?
                    {
                        self.skipped.push(SkippedEntry {
                            path: rel,
                            reason: SkipReason::Protected(guard),
                        });
                        continue;
                    }
                    match dir.dir(&[name.as_str()]) {
                        Ok(child) => self.scan_dir(&child, &rel, depth.saturating_add(1))?,
                        Err(error) if link_in_the_way(&error) => {
                            self.skipped.push(SkippedEntry {
                                path: rel,
                                reason: SkipReason::Symlink,
                            });
                        }
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => {
                            return Err(SnapshotError::Io {
                                op: "open directory",
                                path: rel,
                                kind: error.kind(),
                            });
                        }
                    }
                }
                Kind::File => {
                    if let Some(guard) = protected_write_guard(self.work, self.protected, &rel)? {
                        self.skipped.push(SkippedEntry {
                            path: rel,
                            reason: SkipReason::Protected(guard),
                        });
                        continue;
                    }
                    if self.files.len() >= self.limits.max_files {
                        self.skipped.push(SkippedEntry {
                            path: rel,
                            reason: SkipReason::FileLimitReached,
                        });
                        self.limit_reached = true;
                        break;
                    }
                    self.hash_file(dir, &name, &rel)?;
                }
            }
        }
        Ok(())
    }

    fn hash_file(&mut self, dir: &Dir, name: &str, rel: &str) -> Result<(), SnapshotError> {
        let opened = match dir.open(&[name]) {
            Ok(opened) => opened,
            Err(error) if link_in_the_way(&error) => {
                self.skipped.push(SkippedEntry {
                    path: rel.to_owned(),
                    reason: SkipReason::Symlink,
                });
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(SnapshotError::Io {
                    op: "open file",
                    path: rel.to_owned(),
                    kind: error.kind(),
                });
            }
        };

        let (mut file, len) = match opened {
            Opened::File { file, len } => (file, len),
            Opened::Dir => return Ok(()),
            Opened::Special(what) => {
                self.skipped.push(SkippedEntry {
                    path: rel.to_owned(),
                    reason: SkipReason::Special(what),
                });
                return Ok(());
            }
        };

        let limit = self.limits.max_file_bytes;
        if len > limit.get() {
            self.skipped.push(SkippedEntry {
                path: rel.to_owned(),
                reason: SkipReason::TooLarge {
                    bytes: Bytes::new(len),
                    limit,
                },
            });
            return Ok(());
        }

        let executable = file_is_executable(&file);
        let Some((digest, bytes_len, _)) =
            read_bounded_and_hash(&mut file, limit, ReadMode::HashOnly, rel)?
        else {
            self.skipped.push(SkippedEntry {
                path: rel.to_owned(),
                reason: SkipReason::TooLarge {
                    bytes: Bytes::new(limit.get().saturating_add(1)),
                    limit,
                },
            });
            return Ok(());
        };

        self.files.push(FileEntry {
            path: rel.to_owned(),
            digest,
            bytes: bytes_len,
            executable,
        });
        Ok(())
    }

    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        for rules in self.ignores.iter().rev() {
            match rules.matched(path, is_dir) {
                Match::Ignore => return true,
                Match::Whitelist => return false,
                Match::None => {}
            }
        }
        false
    }

    fn finish(mut self) -> (Vec<FileEntry>, Vec<SkippedEntry>) {
        sort::by(&mut self.files, |a, b| {
            a.path.as_bytes().cmp(b.path.as_bytes())
        });
        (self.files, self.skipped)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReadMode {
    HashOnly,
    KeepBytes,
}

/// Streams `file` up to `limit` bytes, returning `None` if the file grows beyond `limit`.
fn read_bounded_and_hash(
    file: &mut File,
    limit: Bytes,
    mode: ReadMode,
    rel: &str,
) -> Result<Option<(BlobDigest, Bytes, Vec<u8>)>, SnapshotError> {
    let mut ctx = Context::new(&SHA256);
    let mut buf = [0u8; READ_CHUNK_BYTES];
    let mut kept = Vec::new();
    let mut total: u64 = 0;

    loop {
        let read = file.read(&mut buf).map_err(|error| SnapshotError::Io {
            op: "read file",
            path: rel.to_owned(),
            kind: error.kind(),
        })?;
        if read == 0 {
            break;
        }
        let Some(chunk) = buf.get(..read) else {
            break;
        };
        total = total.saturating_add(Bytes::of_len(read).get());
        if total > limit.get() {
            return Ok(None);
        }
        ctx.update(chunk);
        if mode == ReadMode::KeepBytes {
            kept.extend_from_slice(chunk);
        }
    }

    let digest = ctx.finish();
    let mut raw = [0u8; 32];
    raw.copy_from_slice(digest.as_ref());
    Ok(Some((BlobDigest::from_bytes(raw), Bytes::new(total), kept)))
}

/// Checks whether writing to `rel` under `work`'s primary root is guarded by `protected` (fail-closed on
/// invalid/unresolvable paths).
fn protected_write_guard(
    work: &WorkFolder,
    protected: &Protected,
    rel: &str,
) -> Result<Option<Guard>, SnapshotError> {
    let resolved = work.place_below_primary_lexical(rel)?;
    Ok(protected.guard(&Effect::Write(resolved)))
}

/// Validates a loaded manifest's schema version, entry id, relative path safety, uniqueness, and sort order.
fn validate_manifest(manifest: &SnapshotManifest, expected: EntryId) -> Result<(), SnapshotError> {
    if manifest.version != MANIFEST_VERSION {
        return Err(SnapshotError::CorruptManifest {
            entry: expected,
            detail: format!(
                "unsupported manifest version {} (expected {MANIFEST_VERSION})",
                manifest.version
            ),
        });
    }
    if manifest.entry != expected {
        return Err(SnapshotError::CorruptManifest {
            entry: expected,
            detail: format!(
                "manifest entry id {} does not match requested entry",
                manifest.entry
            ),
        });
    }
    let mut prev: Option<&str> = None;
    let mut seen_paths: BTreeSet<&str> = BTreeSet::new();
    for file in &manifest.files {
        validate_rel_path(&file.path).map_err(|detail| SnapshotError::CorruptManifest {
            entry: expected,
            detail: format!("invalid path `{}`: {detail}", file.path),
        })?;
        if let Some(last) = prev
            && file.path.as_bytes() <= last.as_bytes()
        {
            return Err(SnapshotError::CorruptManifest {
                entry: expected,
                detail: format!("manifest paths are not strictly sorted at `{}`", file.path),
            });
        }
        for prefix in ancestor_prefixes(&file.path) {
            if seen_paths.contains(prefix.as_str()) {
                return Err(SnapshotError::CorruptManifest {
                    entry: expected,
                    detail: format!(
                        "path `{}` conflicts with file `{prefix}` in the same manifest",
                        file.path
                    ),
                });
            }
        }
        seen_paths.insert(file.path.as_str());
        prev = Some(file.path.as_str());
    }
    Ok(())
}

/// Validates that `rel` is a safe root-relative `/`-separated path with no `.`, `..`, empty, or `.git` components.
fn validate_rel_path(rel: &str) -> Result<(), &'static str> {
    if rel.is_empty() || rel.starts_with('/') || rel.ends_with('/') {
        return Err("path must be non-empty and relative without leading or trailing slash");
    }
    for part in rel.split('/') {
        if beneath::check(part).is_err() {
            return Err("path contains a forbidden component");
        }
        if part.eq_ignore_ascii_case(".git") {
            return Err("path touches `.git`");
        }
    }
    Ok(())
}

/// Linear merge diff over two byte-sorted [`FileEntry`] slices.
fn diff_entries(base: &[FileEntry], target: &[FileEntry]) -> SnapshotDiff {
    let mut out = SnapshotDiff::default();
    let mut i = 0usize;
    let mut j = 0usize;

    while let (Some(a), Some(b)) = (base.get(i), target.get(j)) {
        match a.path.as_bytes().cmp(b.path.as_bytes()) {
            std::cmp::Ordering::Less => {
                out.removed.push(a.path.clone());
                i = i.saturating_add(1);
            }
            std::cmp::Ordering::Greater => {
                out.added.push(b.path.clone());
                j = j.saturating_add(1);
            }
            std::cmp::Ordering::Equal => {
                if a.digest != b.digest || a.bytes != b.bytes || a.executable != b.executable {
                    out.modified.push(b.path.clone());
                }
                i = i.saturating_add(1);
                j = j.saturating_add(1);
            }
        }
    }
    while let Some(a) = base.get(i) {
        out.removed.push(a.path.clone());
        i = i.saturating_add(1);
    }
    while let Some(b) = target.get(j) {
        out.added.push(b.path.clone());
        j = j.saturating_add(1);
    }
    out
}

/// Checks for symbolic links, special files, directories at leaf, or non-removable files along parent prefixes before
/// modifying the working folder.
fn check_restore_obstacles(
    root_dir: &Dir,
    rel: &str,
    removable: &BTreeSet<String>,
) -> Result<(), SnapshotError> {
    let parts: Vec<&str> = rel.split('/').collect();
    let Some((leaf, parents)) = parts.split_last() else {
        return Err(SnapshotError::PathConflict {
            path: rel.to_owned(),
            detail: "empty target path",
        });
    };

    let mut cur = root_dir.dup().map_err(|error| SnapshotError::Io {
        op: "duplicate root directory handle",
        path: ".".to_owned(),
        kind: error.kind(),
    })?;
    let mut prefix = String::new();

    for &part in parents {
        if !prefix.is_empty() {
            prefix.push('/');
        }
        prefix.push_str(part);

        match cur.stat(part) {
            Ok(meta) => match meta.kind {
                Kind::Dir => {
                    cur = cur.dir(&[part]).map_err(|error| {
                        if link_in_the_way(&error) {
                            SnapshotError::PathConflict {
                                path: rel.to_owned(),
                                detail: "a symbolic link is in the way of a parent directory",
                            }
                        } else {
                            SnapshotError::Io {
                                op: "open parent directory",
                                path: prefix.clone(),
                                kind: error.kind(),
                            }
                        }
                    })?;
                }
                Kind::Link => {
                    return Err(SnapshotError::PathConflict {
                        path: rel.to_owned(),
                        detail: "a symbolic link is in the way of a parent directory",
                    });
                }
                Kind::Special(_) => {
                    return Err(SnapshotError::PathConflict {
                        path: rel.to_owned(),
                        detail: "a special file is in the way of a parent directory",
                    });
                }
                Kind::File => {
                    if removable.contains(&prefix) {
                        // This tracked file will be removed before creating the directory.
                        return Ok(());
                    }
                    return Err(SnapshotError::PathConflict {
                        path: rel.to_owned(),
                        detail: "an untracked or protected file is in the way of a parent directory",
                    });
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(SnapshotError::Io {
                    op: "inspect parent directory",
                    path: prefix,
                    kind: error.kind(),
                });
            }
        }
    }

    match cur.stat(leaf) {
        Ok(meta) => match meta.kind {
            Kind::File => Ok(()),
            Kind::Dir => Err(SnapshotError::PathConflict {
                path: rel.to_owned(),
                detail: "a directory already exists at this file path",
            }),
            Kind::Link => Err(SnapshotError::PathConflict {
                path: rel.to_owned(),
                detail: "a symbolic link exists at this path",
            }),
            Kind::Special(_) => Err(SnapshotError::PathConflict {
                path: rel.to_owned(),
                detail: "a special file exists at this path",
            }),
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(SnapshotError::Io {
            op: "inspect target path",
            path: rel.to_owned(),
            kind: error.kind(),
        }),
    }
}

/// Parent prefixes of `rel` from shallowest to deepest (`a/b/c.rs` -> `["a", "a/b"]`).
fn ancestor_prefixes(rel: &str) -> Vec<String> {
    let mut prefixes = Vec::new();
    let mut acc = String::new();
    let parts: Vec<&str> = rel.split('/').collect();
    if let Some((_, parents)) = parts.split_last() {
        for &part in parents {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(part);
            prefixes.push(acc.clone());
        }
    }
    prefixes
}

/// Atomically writes `bytes` to `rel` beneath `root_dir` via `beneath::Dir` (no symlink followed).
fn write_workspace_file(
    root_dir: &Dir,
    rel: &str,
    bytes: &[u8],
    executable: bool,
) -> Result<(), SnapshotError> {
    let parts: Vec<&str> = rel.split('/').collect();
    let Some((leaf, above)) = parts.split_last() else {
        return Err(SnapshotError::PathConflict {
            path: rel.to_owned(),
            detail: "empty target path",
        });
    };

    let existing = match root_dir.dir(above) {
        Ok(parent) => match parent.stat(leaf) {
            Ok(meta) => Some(meta),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(SnapshotError::Io {
                    op: "inspect target file",
                    path: rel.to_owned(),
                    kind: error.kind(),
                });
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) if link_in_the_way(&error) => {
            return Err(SnapshotError::PathConflict {
                path: rel.to_owned(),
                detail: "a symbolic link is in the way of this path",
            });
        }
        Err(error) => {
            return Err(SnapshotError::Io {
                op: "open target parent directory",
                path: rel.to_owned(),
                kind: error.kind(),
            });
        }
    };

    if let Some(meta) = existing.as_ref() {
        match meta.kind {
            Kind::File => {}
            Kind::Dir => {
                return Err(SnapshotError::PathConflict {
                    path: rel.to_owned(),
                    detail: "a directory exists at this file path",
                });
            }
            Kind::Link => {
                return Err(SnapshotError::PathConflict {
                    path: rel.to_owned(),
                    detail: "a symbolic link exists at this path",
                });
            }
            Kind::Special(_) => {
                return Err(SnapshotError::PathConflict {
                    path: rel.to_owned(),
                    detail: "a special file exists at this path",
                });
            }
        }
    }

    let made = root_dir.make_dirs(above).map_err(|error| {
        if link_in_the_way(&error) {
            SnapshotError::PathConflict {
                path: rel.to_owned(),
                detail: "a symbolic link is in the way of creating parent directories",
            }
        } else {
            SnapshotError::Io {
                op: "create parent directories",
                path: rel.to_owned(),
                kind: error.kind(),
            }
        }
    })?;

    let (temp, mut file) = create_workspace_temp(&made.dir, rel)?;
    let write_res = write_and_finish(&mut file, bytes, existing.as_ref(), executable, rel);
    // Close the temporary handle before renaming so Windows does not reject the rename with a sharing violation.
    drop(file);
    let rename_res = write_res.and_then(|()| {
        made.dir
            .rename(&temp, &made.dir, leaf)
            .map_err(|error| SnapshotError::Io {
                op: "replace file",
                path: rel.to_owned(),
                kind: error.kind(),
            })
    });
    if let Err(error) = rename_res {
        made.dir.remove_file(&temp).ok();
        return Err(error);
    }

    sync_made(&made, rel)?;
    Ok(())
}

fn write_and_finish(
    file: &mut File,
    bytes: &[u8],
    existing: Option<&Meta>,
    executable: bool,
    rel: &str,
) -> Result<(), SnapshotError> {
    file.write_all(bytes).map_err(|error| SnapshotError::Io {
        op: "write restored file",
        path: rel.to_owned(),
        kind: error.kind(),
    })?;
    if let Some(meta) = existing {
        meta.keep_permissions(file)
            .map_err(|error| SnapshotError::Io {
                op: "copy permissions",
                path: rel.to_owned(),
                kind: error.kind(),
            })?;
    }
    apply_executable_bit(file, executable, rel)?;
    file.sync_all().map_err(|error| SnapshotError::Io {
        op: "sync restored file",
        path: rel.to_owned(),
        kind: error.kind(),
    })?;
    Ok(())
}

fn create_workspace_temp(parent: &Dir, rel: &str) -> Result<(String, File), SnapshotError> {
    for attempt in 0..TEMP_ATTEMPTS {
        let temp = format!(".tongs-snap-{attempt}.tmp");
        match parent.create_new(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(SnapshotError::Io {
                    op: "create temporary file",
                    path: rel.to_owned(),
                    kind: error.kind(),
                });
            }
        }
    }
    Err(SnapshotError::Io {
        op: "create temporary file",
        path: rel.to_owned(),
        kind: io::ErrorKind::AlreadyExists,
    })
}

fn sync_made(made: &Made, rel: &str) -> Result<(), SnapshotError> {
    made.dir.sync().map_err(|error| SnapshotError::Io {
        op: "sync parent directory",
        path: rel.to_owned(),
        kind: error.kind(),
    })?;
    for above in &made.above {
        above.sync().map_err(|error| SnapshotError::Io {
            op: "sync created directory",
            path: rel.to_owned(),
            kind: error.kind(),
        })?;
    }
    Ok(())
}

/// Removes one tracked regular file beneath `root_dir` via `beneath::Dir` and syncs its parent directory.
fn remove_workspace_file(root_dir: &Dir, rel: &str) -> Result<(), SnapshotError> {
    let parts: Vec<&str> = rel.split('/').collect();
    let Some((leaf, above)) = parts.split_last() else {
        return Ok(());
    };
    let parent = match root_dir.dir(above) {
        Ok(parent) => parent,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) if link_in_the_way(&error) => {
            return Err(SnapshotError::PathConflict {
                path: rel.to_owned(),
                detail: "a symbolic link is in the way of removing this file",
            });
        }
        Err(error) => {
            return Err(SnapshotError::Io {
                op: "open parent directory for removal",
                path: rel.to_owned(),
                kind: error.kind(),
            });
        }
    };
    match parent.stat(leaf) {
        Ok(meta) if meta.kind == Kind::File => {}
        Ok(_) => {
            return Err(SnapshotError::PathConflict {
                path: rel.to_owned(),
                detail: "entry changed from regular file before removal",
            });
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(SnapshotError::Io {
                op: "inspect file before removal",
                path: rel.to_owned(),
                kind: error.kind(),
            });
        }
    }
    match parent.remove_file(leaf) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(SnapshotError::Io {
                op: "remove file",
                path: rel.to_owned(),
                kind: error.kind(),
            });
        }
    }
    parent.sync().map_err(|error| SnapshotError::Io {
        op: "sync directory after removal",
        path: rel.to_owned(),
        kind: error.kind(),
    })?;
    Ok(())
}

#[cfg(unix)]
fn file_is_executable(file: &File) -> bool {
    file.metadata()
        .is_ok_and(|meta| meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn file_is_executable(_file: &File) -> bool {
    false
}

#[cfg(unix)]
fn apply_executable_bit(file: &File, executable: bool, rel: &str) -> Result<(), SnapshotError> {
    let mut perms = file
        .metadata()
        .map_err(|error| SnapshotError::Io {
            op: "read file permissions",
            path: rel.to_owned(),
            kind: error.kind(),
        })?
        .permissions();
    let mode = perms.mode();
    let updated = if executable {
        // Mirror read bits into execute bits so umask restrictions on group/other are respected.
        let exec_bits = (mode & 0o444) >> 2;
        if exec_bits == 0 {
            mode | 0o100
        } else {
            mode | exec_bits
        }
    } else {
        mode & !0o111
    };
    if updated != mode {
        perms.set_mode(updated);
        file.set_permissions(perms)
            .map_err(|error| SnapshotError::Io {
                op: "set executable bit",
                path: rel.to_owned(),
                kind: error.kind(),
            })?;
    }
    Ok(())
}

#[cfg(not(unix))]
#[expect(
    clippy::unnecessary_wraps,
    reason = "the Unix implementation can fail updating file permissions; one signature for both"
)]
fn apply_executable_bit(_file: &File, _executable: bool, _rel: &str) -> Result<(), SnapshotError> {
    Ok(())
}

#[cfg(test)]
mod tests;
