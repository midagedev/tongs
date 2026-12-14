use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::io::{self, Read, Write};
use std::sync::Arc;

use ring::digest::{Context, SHA256};

use super::Protected;
use crate::events::Refusal;
use crate::tools::support::Stop;
use crate::workfolder::beneath::{Dir, FileStamp, Kind, Meta, link_in_the_way};
use crate::workfolder::{Opened, WorkFolder, WorkPath};

// PIN(2026-12-14): design bound [d]; 10,000 files measured [m: cargo test --release -p tongs-core --lib tools::guard::watch::tests::measure_ten_thousand_frozen_files_check_cost_ms -- --ignored --nocapture] at 35.90 ms capture / 6.88 ms median per-call check on x86_64 Linux.
pub const FROZEN_MAX_FILES: usize = 10_000;
// PIN(2026-12-14): design bound [d]; 64 MiB caps per-run restoration copies in RAM before refusing or requiring --freeze-detect-only.
pub const FROZEN_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const FROZEN_ERROR_NAME: &str = "frozen";
pub const FROZEN_RESTORE_FAILED_NAME: &str = "frozen_restore_failed";

// PIN(2026-12-14): design bound [d]; 16 KiB stays within clippy's stack-array ceiling while amortizing read syscalls during SHA-256 hashing.
const HASH_CHUNK: usize = 16 * 1024;
// PIN(2026-12-14): design bound [d]; matches tools::files::atomic TEMP_ATTEMPTS for unique restore temp names.
const TEMP_ATTEMPTS: u32 = 64;
// PIN(2026-12-14): design bound [d]; list up to three changed paths inline before summarizing `(and N more)` to keep one-line chat rows readable.
const MAX_SHOWN_PATHS: usize = 3;
// PIN(2026-12-14): design bound [d]; 50 ms exceeds Linux coarse timer tick (~4 ms at CONFIG_HZ=250) by >10x so same-tick in-place writes are always hashed.
const RACY_SUBSEC_WINDOW_NS: i128 = 50_000_000;
// PIN(2026-12-14): design bound [d]; 1 s covers coarse 1-second filesystems (mtime_nsec == 0 && ctime_nsec == 0).
const RACY_COARSE_WINDOW_NS: i128 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum FrozenMode {
    #[default]
    Restore,
    DetectOnly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrozenBounds {
    pub max_files: usize,
    pub max_bytes: u64,
}

impl Default for FrozenBounds {
    fn default() -> Self {
        Self {
            max_files: FROZEN_MAX_FILES,
            max_bytes: FROZEN_MAX_BYTES,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FrozenWatchError {
    #[error(
        "frozen_too_large: frozen paths hold more than {max_files} files or {max_bytes} bytes (reached {files} files, {bytes} bytes) — narrow --freeze / permissions.frozen, or pass --freeze-detect-only to detect changes without keeping restoration copies"
    )]
    TooLarge {
        files: usize,
        bytes: u64,
        max_files: usize,
        max_bytes: u64,
    },
    #[error(
        "frozen_baseline_failed: could not read frozen path {path} ({detail}) — check permissions on frozen paths, or narrow --freeze"
    )]
    Read { path: String, detail: String },
    #[error("cancelled: frozen baseline capture was cancelled — retry the run")]
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "frozen_restore_failed: could not restore frozen path {path} ({detail}) — inspect and restore the file manually"
)]
pub struct FrozenRestoreError {
    pub path: String,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FrozenAction {
    Restored,
    DetectedOnly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FrozenViolation {
    pub(crate) action: FrozenAction,
    pub(crate) paths: Vec<String>,
    pub(crate) created_only: bool,
}

impl FrozenViolation {
    pub(crate) fn model_message(&self) -> String {
        let listed = format_paths(&self.paths);
        let plural = self.paths.len() != 1;
        match (self.created_only, self.action, plural) {
            (true, FrozenAction::Restored, false) => {
                format!("the command created {listed}; it was removed")
            }
            (true, FrozenAction::Restored, true) => {
                format!("the command created {listed}; they were removed")
            }
            (true, FrozenAction::DetectedOnly, _) => {
                format!("the command created {listed} (detect-only: not removed)")
            }
            (false, FrozenAction::Restored, false) => {
                format!("the command changed {listed}; it was put back")
            }
            (false, FrozenAction::Restored, true) => {
                format!("the command changed {listed}; they were put back")
            }
            (false, FrozenAction::DetectedOnly, _) => {
                format!("the command changed {listed} (detect-only: not restored)")
            }
        }
    }

    pub(crate) fn refusal(&self) -> Refusal {
        Refusal::of(&format!(
            "{FROZEN_ERROR_NAME}: {} — do not modify frozen paths",
            self.model_message()
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FrozenVerdict {
    Clean,
    Violated(FrozenViolation),
}

fn format_paths(paths: &[String]) -> String {
    if paths.len() <= MAX_SHOWN_PATHS {
        return paths.join(", ");
    }
    let head = paths.get(..MAX_SHOWN_PATHS).unwrap_or(paths).join(", ");
    let extra = paths.len().saturating_sub(MAX_SHOWN_PATHS);
    format!("{head} (and {extra} more)")
}

#[derive(Clone, Copy, Debug)]
enum StampTrust {
    Settled,
    VerifyContent { settle_after_ns: i128 },
}

#[expect(
    clippy::disallowed_methods,
    reason = "R42: comparing file kernel timestamps against coarse tick boundaries needs the host OS wall clock, not the journal Clock"
)]
fn os_wall_time_ns() -> Option<i128> {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    i128::try_from(dur.as_nanos()).ok()
}

fn stamp_trust(stamp: FileStamp, rec_ns: Option<i128>) -> StampTrust {
    let (Some(now), Some((file_ns, subsec))) = (rec_ns, stamp.max_time_ns()) else {
        return StampTrust::VerifyContent {
            settle_after_ns: i128::MAX,
        };
    };
    let window = if subsec {
        RACY_SUBSEC_WINDOW_NS
    } else {
        RACY_COARSE_WINDOW_NS
    };
    if file_ns <= now.saturating_sub(window) {
        StampTrust::Settled
    } else {
        StampTrust::VerifyContent {
            settle_after_ns: now.max(file_ns).saturating_add(window),
        }
    }
}

fn settle_if_past(trust: &mut StampTrust, stamp: FileStamp, now_ns: Option<i128>) {
    if let StampTrust::VerifyContent { settle_after_ns } = *trust
        && now_ns.is_some_and(|now| now >= settle_after_ns)
    {
        *trust = stamp_trust(stamp, now_ns);
    }
}

#[derive(Clone, Debug)]
enum RestoreKind {
    File {
        meta: Meta,
        sha256: [u8; 32],
        trust: StampTrust,
        bytes: Vec<u8>,
    },
    Link {
        stamp: FileStamp,
        target: OsString,
        trust: StampTrust,
    },
}

#[derive(Clone, Debug)]
enum DetectKind {
    File {
        meta: Meta,
        sha256: [u8; 32],
        trust: StampTrust,
    },
    Link {
        stamp: FileStamp,
        target: OsString,
        trust: StampTrust,
    },
    Special {
        stamp: FileStamp,
    },
}

#[derive(Clone, Debug)]
struct SavedEntry<K> {
    kind: K,
    seen_pass: u64,
}

#[derive(Clone, Debug)]
struct RootState<K> {
    root_path: String,
    multi_root: bool,
    entries: BTreeMap<String, SavedEntry<K>>,
    dirs: BTreeSet<String>,
}

fn shown_path(root_path: &str, multi_root: bool, rel: &str) -> String {
    if multi_root {
        format!("{}/{rel}", root_path.trim_end_matches('/'))
    } else {
        rel.to_owned()
    }
}

impl<K> RootState<K> {
    fn new(root_path: String, multi_root: bool) -> Self {
        Self {
            root_path,
            multi_root,
            entries: BTreeMap::new(),
            dirs: BTreeSet::new(),
        }
    }

    fn shown(&self, rel: &str) -> String {
        shown_path(&self.root_path, self.multi_root, rel)
    }

    fn collect_unseen(&self, pass: u64, out: &mut Vec<String>) {
        for (rel, entry) in &self.entries {
            if entry.seen_pass != pass {
                out.push(rel.clone());
            }
        }
        crate::sort::ord(out);
    }

    fn reset_seen(&mut self) {
        for entry in self.entries.values_mut() {
            entry.seen_pass = 0;
        }
    }
}

impl RootState<RestoreKind> {
    fn scan_entry_mut(&mut self, rel: &str) -> Option<(&str, bool, ScanEntryMut<'_>)> {
        let entry = self.entries.get_mut(rel)?;
        let kind = match &mut entry.kind {
            RestoreKind::File {
                meta,
                sha256,
                trust,
                ..
            } => ScanKindMut::File {
                meta,
                sha256: *sha256,
                trust,
            },
            RestoreKind::Link {
                stamp,
                target,
                trust,
            } => ScanKindMut::Link {
                stamp,
                target,
                trust,
            },
        };
        Some((
            self.root_path.as_str(),
            self.multi_root,
            ScanEntryMut {
                seen_pass: &mut entry.seen_pass,
                kind,
            },
        ))
    }
}

impl RootState<DetectKind> {
    fn scan_entry_mut(&mut self, rel: &str) -> Option<(&str, bool, ScanEntryMut<'_>)> {
        let entry = self.entries.get_mut(rel)?;
        let kind = match &mut entry.kind {
            DetectKind::File {
                meta,
                sha256,
                trust,
            } => ScanKindMut::File {
                meta,
                sha256: *sha256,
                trust,
            },
            DetectKind::Link {
                stamp,
                target,
                trust,
            } => ScanKindMut::Link {
                stamp,
                target,
                trust,
            },
            DetectKind::Special { stamp } => ScanKindMut::Special { stamp: *stamp },
        };
        Some((
            self.root_path.as_str(),
            self.multi_root,
            ScanEntryMut {
                seen_pass: &mut entry.seen_pass,
                kind,
            },
        ))
    }
}

enum ScanKindMut<'a> {
    File {
        meta: &'a mut Meta,
        sha256: [u8; 32],
        trust: &'a mut StampTrust,
    },
    Link {
        stamp: &'a mut FileStamp,
        target: &'a OsString,
        trust: &'a mut StampTrust,
    },
    Special {
        stamp: FileStamp,
    },
}

struct ScanEntryMut<'a> {
    seen_pass: &'a mut u64,
    kind: ScanKindMut<'a>,
}

enum ScanRoot<'a> {
    Restore(&'a mut RootState<RestoreKind>),
    DetectOnly(&'a mut RootState<DetectKind>),
}

impl ScanRoot<'_> {
    fn root_path(&self) -> &str {
        match self {
            Self::Restore(root) => &root.root_path,
            Self::DetectOnly(root) => &root.root_path,
        }
    }

    fn shown(&self, rel: &str) -> String {
        match self {
            Self::Restore(root) => root.shown(rel),
            Self::DetectOnly(root) => root.shown(rel),
        }
    }

    fn entries_len(&self) -> usize {
        match self {
            Self::Restore(root) => root.entries.len(),
            Self::DetectOnly(root) => root.entries.len(),
        }
    }

    fn scan_entry_mut(&mut self, rel: &str) -> Option<(&str, bool, ScanEntryMut<'_>)> {
        match self {
            Self::Restore(root) => root.scan_entry_mut(rel),
            Self::DetectOnly(root) => root.scan_entry_mut(rel),
        }
    }

    fn collect_unseen(&self, pass: u64, out: &mut Vec<String>) {
        match self {
            Self::Restore(root) => root.collect_unseen(pass, out),
            Self::DetectOnly(root) => root.collect_unseen(pass, out),
        }
    }
}

#[derive(Clone, Debug)]
enum WatchRoots {
    Restore {
        bounds: FrozenBounds,
        roots: Vec<RootState<RestoreKind>>,
    },
    DetectOnly {
        roots: Vec<RootState<DetectKind>>,
    },
}

#[derive(Clone, Debug)]
pub(crate) struct FrozenWatch {
    protected: Arc<Protected>,
    roots: WatchRoots,
    pass: u64,
}

enum CaptureSink<'a> {
    Restore {
        bounds: FrozenBounds,
        files: &'a mut usize,
        bytes: &'a mut u64,
        rec_ns: Option<i128>,
        root: &'a mut RootState<RestoreKind>,
    },
    DetectOnly {
        files: &'a mut usize,
        rec_ns: Option<i128>,
        root: &'a mut RootState<DetectKind>,
    },
}

impl CaptureSink<'_> {
    fn root_path(&self) -> &str {
        match self {
            Self::Restore { root, .. } => &root.root_path,
            Self::DetectOnly { root, .. } => &root.root_path,
        }
    }

    fn shown(&self, rel: &str) -> String {
        match self {
            Self::Restore { root, .. } => root.shown(rel),
            Self::DetectOnly { root, .. } => root.shown(rel),
        }
    }

    fn insert_dir(&mut self, rel: String) {
        match self {
            Self::Restore { root, .. } => {
                root.dirs.insert(rel);
            }
            Self::DetectOnly { root, .. } => {
                root.dirs.insert(rel);
            }
        }
    }

    fn record_ancestors(&mut self, above: &[&str]) {
        match self {
            Self::Restore { root, .. } => record_ancestors(&mut root.dirs, above),
            Self::DetectOnly { root, .. } => record_ancestors(&mut root.dirs, above),
        }
    }

    fn capture_file(
        &mut self,
        dir: &Dir,
        name: &str,
        rel: &str,
        meta: Meta,
    ) -> Result<(), FrozenWatchError> {
        let shown = self.shown(rel);
        match self {
            Self::Restore {
                bounds,
                files,
                bytes,
                rec_ns,
                root,
            } => {
                let next_files = files.saturating_add(1);
                let next_bytes = bytes.saturating_add(meta.len);
                if next_files > bounds.max_files || next_bytes > bounds.max_bytes {
                    return Err(FrozenWatchError::TooLarge {
                        files: next_files,
                        bytes: next_bytes,
                        max_files: bounds.max_files,
                        max_bytes: bounds.max_bytes,
                    });
                }
                let opened = dir.open(&[name]).map_err(|error| FrozenWatchError::Read {
                    path: shown.clone(),
                    detail: error.to_string(),
                })?;
                let Opened::File { file, len } = opened else {
                    return Err(FrozenWatchError::Read {
                        path: shown,
                        detail: "path changed type while capturing frozen baseline".to_owned(),
                    });
                };
                let cap = bounds.max_bytes.saturating_sub(**bytes).saturating_add(1);
                let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0).min(64 * 1024));
                file.take(cap)
                    .read_to_end(&mut buf)
                    .map_err(|error| FrozenWatchError::Read {
                        path: shown,
                        detail: error.to_string(),
                    })?;
                let actual = u64::try_from(buf.len()).unwrap_or(u64::MAX);
                let final_bytes = bytes.saturating_add(actual);
                if final_bytes > bounds.max_bytes {
                    return Err(FrozenWatchError::TooLarge {
                        files: next_files,
                        bytes: final_bytes,
                        max_files: bounds.max_files,
                        max_bytes: bounds.max_bytes,
                    });
                }
                **files = next_files;
                **bytes = final_bytes;
                let sha256 = sha256_slice(&buf);
                let trust = stamp_trust(meta.stamp, *rec_ns);
                root.entries.insert(
                    rel.to_owned(),
                    SavedEntry {
                        kind: RestoreKind::File {
                            meta,
                            sha256,
                            trust,
                            bytes: buf,
                        },
                        seen_pass: 0,
                    },
                );
            }
            Self::DetectOnly {
                files,
                rec_ns,
                root,
            } => {
                let opened = dir.open(&[name]).map_err(|error| FrozenWatchError::Read {
                    path: shown.clone(),
                    detail: error.to_string(),
                })?;
                let Opened::File { mut file, .. } = opened else {
                    return Err(FrozenWatchError::Read {
                        path: shown,
                        detail: "path changed type while capturing frozen baseline".to_owned(),
                    });
                };
                let sha256 = sha256_reader(&mut file).map_err(|error| FrozenWatchError::Read {
                    path: shown,
                    detail: error.to_string(),
                })?;
                **files = files.saturating_add(1);
                let trust = stamp_trust(meta.stamp, *rec_ns);
                root.entries.insert(
                    rel.to_owned(),
                    SavedEntry {
                        kind: DetectKind::File {
                            meta,
                            sha256,
                            trust,
                        },
                        seen_pass: 0,
                    },
                );
            }
        }
        Ok(())
    }

    fn capture_link(
        &mut self,
        dir: &Dir,
        name: &str,
        rel: &str,
        stamp: FileStamp,
    ) -> Result<(), FrozenWatchError> {
        let shown = self.shown(rel);
        let target = dir
            .read_link(name)
            .map_err(|error| FrozenWatchError::Read {
                path: shown,
                detail: error.to_string(),
            })?;
        match self {
            Self::Restore {
                bounds,
                files,
                bytes,
                rec_ns,
                root,
            } => {
                let next_files = files.saturating_add(1);
                if next_files > bounds.max_files {
                    return Err(FrozenWatchError::TooLarge {
                        files: next_files,
                        bytes: **bytes,
                        max_files: bounds.max_files,
                        max_bytes: bounds.max_bytes,
                    });
                }
                **files = next_files;
                let trust = stamp_trust(stamp, *rec_ns);
                root.entries.insert(
                    rel.to_owned(),
                    SavedEntry {
                        kind: RestoreKind::Link {
                            stamp,
                            target,
                            trust,
                        },
                        seen_pass: 0,
                    },
                );
            }
            Self::DetectOnly {
                files,
                rec_ns,
                root,
            } => {
                **files = files.saturating_add(1);
                let trust = stamp_trust(stamp, *rec_ns);
                root.entries.insert(
                    rel.to_owned(),
                    SavedEntry {
                        kind: DetectKind::Link {
                            stamp,
                            target,
                            trust,
                        },
                        seen_pass: 0,
                    },
                );
            }
        }
        Ok(())
    }

    fn capture_special(
        &mut self,
        dir: &Dir,
        name: &str,
        rel: &str,
    ) -> Result<(), FrozenWatchError> {
        let shown = self.shown(rel);
        if let Self::DetectOnly { files, root, .. } = self {
            let meta = dir.stat(name).map_err(|error| FrozenWatchError::Read {
                path: shown,
                detail: error.to_string(),
            })?;
            **files = files.saturating_add(1);
            root.entries.insert(
                rel.to_owned(),
                SavedEntry {
                    kind: DetectKind::Special { stamp: meta.stamp },
                    seen_pass: 0,
                },
            );
        }
        Ok(())
    }
}

impl FrozenWatch {
    pub(crate) fn capture(
        work: &WorkFolder,
        protected: Arc<Protected>,
        mode: FrozenMode,
        bounds: FrozenBounds,
        stop: Option<&Stop>,
    ) -> Result<Option<Self>, FrozenWatchError> {
        Self::capture_at(work, protected, mode, bounds, stop, os_wall_time_ns())
    }

    fn capture_at(
        work: &WorkFolder,
        protected: Arc<Protected>,
        mode: FrozenMode,
        bounds: FrozenBounds,
        stop: Option<&Stop>,
        rec_ns: Option<i128>,
    ) -> Result<Option<Self>, FrozenWatchError> {
        if !protected.has_frozen() {
            return Ok(None);
        }
        let writable = work.writable_roots();
        if writable.is_empty() {
            return Ok(None);
        }
        let multi_root = work.roots().len() > 1;
        let mut rel_buf = String::with_capacity(128);
        let mut files: usize = 0;
        let roots = match mode {
            FrozenMode::Restore => {
                let mut bytes: u64 = 0;
                let mut states = Vec::with_capacity(writable.len());
                for root_path in writable {
                    if stop.is_some_and(|s| s.check().is_err()) {
                        return Err(FrozenWatchError::Cancelled);
                    }
                    let dir = Dir::root(&root_path).map_err(|error| FrozenWatchError::Read {
                        path: root_path.clone(),
                        detail: error.to_string(),
                    })?;
                    let mut state = RootState::new(root_path, multi_root);
                    if protected.subtree_may_contain_frozen("") {
                        state.dirs.insert(String::new());
                        let mut sink = CaptureSink::Restore {
                            bounds,
                            files: &mut files,
                            bytes: &mut bytes,
                            rec_ns,
                            root: &mut state,
                        };
                        capture_dir(&dir, &mut rel_buf, &protected, &mut sink, stop)?;
                    }
                    states.push(state);
                }
                WatchRoots::Restore {
                    bounds,
                    roots: states,
                }
            }
            FrozenMode::DetectOnly => {
                let mut states = Vec::with_capacity(writable.len());
                for root_path in writable {
                    if stop.is_some_and(|s| s.check().is_err()) {
                        return Err(FrozenWatchError::Cancelled);
                    }
                    let dir = Dir::root(&root_path).map_err(|error| FrozenWatchError::Read {
                        path: root_path.clone(),
                        detail: error.to_string(),
                    })?;
                    let mut state = RootState::new(root_path, multi_root);
                    if protected.subtree_may_contain_frozen("") {
                        state.dirs.insert(String::new());
                        let mut sink = CaptureSink::DetectOnly {
                            files: &mut files,
                            rec_ns,
                            root: &mut state,
                        };
                        capture_dir(&dir, &mut rel_buf, &protected, &mut sink, stop)?;
                    }
                    states.push(state);
                }
                WatchRoots::DetectOnly { roots: states }
            }
        };
        Ok(Some(Self {
            protected,
            roots,
            pass: 0,
        }))
    }

    pub(crate) fn refresh_approved(&mut self, paths: &[WorkPath]) -> Result<(), FrozenWatchError> {
        if paths.is_empty() {
            return Ok(());
        }
        let rec_ns = os_wall_time_ns();
        match &mut self.roots {
            WatchRoots::Restore { bounds, roots } => {
                let mut total_files: usize = roots.iter().map(|r| r.entries.len()).sum();
                let mut total_bytes: u64 = roots
                    .iter()
                    .flat_map(|r| r.entries.values())
                    .map(|entry| match &entry.kind {
                        RestoreKind::File { bytes, .. } => {
                            u64::try_from(bytes.len()).unwrap_or(u64::MAX)
                        }
                        RestoreKind::Link { .. } => 0,
                    })
                    .sum();
                for target in paths {
                    let Some(root) = roots.iter_mut().find(|r| r.root_path == target.root_path())
                    else {
                        continue;
                    };
                    let rel = target.below().join("/");
                    refresh_restore_root(
                        root,
                        &rel,
                        &self.protected,
                        *bounds,
                        &mut total_files,
                        &mut total_bytes,
                        rec_ns,
                    )?;
                }
            }
            WatchRoots::DetectOnly { roots } => {
                let mut total_files: usize = roots.iter().map(|r| r.entries.len()).sum();
                for target in paths {
                    let Some(root) = roots.iter_mut().find(|r| r.root_path == target.root_path())
                    else {
                        continue;
                    };
                    let rel = target.below().join("/");
                    refresh_detect_root(root, &rel, &self.protected, &mut total_files, rec_ns)?;
                }
            }
        }
        Ok(())
    }

    pub(crate) fn check_and_restore(&mut self) -> Result<FrozenVerdict, FrozenRestoreError> {
        self.check_and_restore_at(os_wall_time_ns())
    }

    fn check_and_restore_at(
        &mut self,
        now_ns: Option<i128>,
    ) -> Result<FrozenVerdict, FrozenRestoreError> {
        self.pass = self.pass.wrapping_add(1);
        if self.pass == 0 {
            self.pass = 1;
            match &mut self.roots {
                WatchRoots::Restore { roots, .. } => {
                    for root in roots {
                        root.reset_seen();
                    }
                }
                WatchRoots::DetectOnly { roots } => {
                    for root in roots {
                        root.reset_seen();
                    }
                }
            }
        }
        let pass = self.pass;
        let mut modified_shown = Vec::new();
        let mut created_shown = Vec::new();
        let mut rel_buf = String::with_capacity(128);

        let action = match &mut self.roots {
            WatchRoots::Restore { roots, .. } => {
                for root in roots {
                    let root_dir =
                        Dir::root(&root.root_path).map_err(|error| FrozenRestoreError {
                            path: root.root_path.clone(),
                            detail: error.to_string(),
                        })?;
                    let diff = scan_one_root(
                        &root_dir,
                        &mut ScanRoot::Restore(root),
                        &self.protected,
                        pass,
                        now_ns,
                        &mut rel_buf,
                    )?;
                    if diff.is_empty() {
                        continue;
                    }
                    collect_shown(root, &diff, &mut modified_shown, &mut created_shown);
                    for rel in &diff.created {
                        remove_created(&root_dir, root, rel)?;
                    }
                    cleanup_created_dirs(&root_dir, &root.dirs, &diff.created);
                    for rel in diff.changed.iter().chain(diff.deleted.iter()) {
                        restore_entry(&root_dir, root, rel, now_ns)?;
                    }
                }
                FrozenAction::Restored
            }
            WatchRoots::DetectOnly { roots } => {
                for root in roots {
                    let root_dir =
                        Dir::root(&root.root_path).map_err(|error| FrozenRestoreError {
                            path: root.root_path.clone(),
                            detail: error.to_string(),
                        })?;
                    let diff = scan_one_root(
                        &root_dir,
                        &mut ScanRoot::DetectOnly(root),
                        &self.protected,
                        pass,
                        now_ns,
                        &mut rel_buf,
                    )?;
                    if diff.is_empty() {
                        continue;
                    }
                    collect_shown(root, &diff, &mut modified_shown, &mut created_shown);
                    update_detect_only(
                        &root_dir,
                        root,
                        &self.protected,
                        &diff.changed,
                        &diff.deleted,
                        &diff.created,
                        now_ns,
                    )?;
                }
                FrozenAction::DetectedOnly
            }
        };

        if modified_shown.is_empty() && created_shown.is_empty() {
            return Ok(FrozenVerdict::Clean);
        }
        let created_only = modified_shown.is_empty();
        let mut paths = modified_shown;
        paths.extend(created_shown);
        crate::sort::ord(&mut paths);
        paths.dedup();
        Ok(FrozenVerdict::Violated(FrozenViolation {
            action,
            paths,
            created_only,
        }))
    }
}

#[derive(Default)]
struct ScanOut {
    seen_count: usize,
    changed: Vec<String>,
    created: Vec<String>,
}

struct RootDiff {
    changed: Vec<String>,
    deleted: Vec<String>,
    created: Vec<String>,
}

impl RootDiff {
    fn is_empty(&self) -> bool {
        self.changed.is_empty() && self.deleted.is_empty() && self.created.is_empty()
    }
}

fn scan_one_root(
    root_dir: &Dir,
    root: &mut ScanRoot<'_>,
    protected: &Protected,
    pass: u64,
    now_ns: Option<i128>,
    rel_buf: &mut String,
) -> Result<RootDiff, FrozenRestoreError> {
    let mut scan = ScanOut::default();
    if protected.subtree_may_contain_frozen("") {
        scan_dir(root_dir, rel_buf, protected, root, pass, now_ns, &mut scan)?;
    }
    let mut deleted = Vec::new();
    if scan.seen_count < root.entries_len() {
        root.collect_unseen(pass, &mut deleted);
    }
    if !scan.changed.is_empty() {
        crate::sort::ord(&mut scan.changed);
    }
    if !scan.created.is_empty() {
        crate::sort::ord(&mut scan.created);
    }
    Ok(RootDiff {
        changed: scan.changed,
        deleted,
        created: scan.created,
    })
}

fn collect_shown<K>(
    root: &RootState<K>,
    diff: &RootDiff,
    modified_shown: &mut Vec<String>,
    created_shown: &mut Vec<String>,
) {
    for rel in &diff.changed {
        modified_shown.push(root.shown(rel));
    }
    for rel in &diff.deleted {
        modified_shown.push(root.shown(rel));
    }
    for rel in &diff.created {
        created_shown.push(root.shown(rel));
    }
}

fn record_ancestors(dirs: &mut BTreeSet<String>, above: &[&str]) {
    let mut cur = String::new();
    dirs.insert(String::new());
    for part in above {
        if !cur.is_empty() {
            cur.push('/');
        }
        cur.push_str(part);
        dirs.insert(cur.clone());
    }
}

fn subtree_matches(key: &str, rel: &str, prefix: &str) -> bool {
    rel.is_empty() || key == rel || key.starts_with(prefix)
}

fn refresh_restore_root(
    root: &mut RootState<RestoreKind>,
    rel: &str,
    protected: &Protected,
    bounds: FrozenBounds,
    total_files: &mut usize,
    total_bytes: &mut u64,
    rec_ns: Option<i128>,
) -> Result<(), FrozenWatchError> {
    let prefix = if rel.is_empty() {
        String::new()
    } else {
        format!("{rel}/")
    };
    let mut removed_files: usize = 0;
    let mut removed_bytes: u64 = 0;
    for (key, entry) in &root.entries {
        if subtree_matches(key, rel, &prefix) {
            removed_files = removed_files.saturating_add(1);
            if let RestoreKind::File { bytes, .. } = &entry.kind {
                removed_bytes =
                    removed_bytes.saturating_add(u64::try_from(bytes.len()).unwrap_or(0));
            }
        }
    }
    let mut next_files = total_files.saturating_sub(removed_files);
    let mut next_bytes = total_bytes.saturating_sub(removed_bytes);
    let mut scratch = RootState::new(root.root_path.clone(), root.multi_root);
    {
        let mut sink = CaptureSink::Restore {
            bounds,
            files: &mut next_files,
            bytes: &mut next_bytes,
            rec_ns,
            root: &mut scratch,
        };
        capture_target(&mut sink, rel, protected)?;
    }
    root.entries
        .retain(|key, _| !subtree_matches(key, rel, &prefix));
    root.dirs.retain(|dir| !subtree_matches(dir, rel, &prefix));
    root.entries.extend(scratch.entries);
    root.dirs.extend(scratch.dirs);
    *total_files = next_files;
    *total_bytes = next_bytes;
    Ok(())
}

fn refresh_detect_root(
    root: &mut RootState<DetectKind>,
    rel: &str,
    protected: &Protected,
    total_files: &mut usize,
    rec_ns: Option<i128>,
) -> Result<(), FrozenWatchError> {
    let prefix = if rel.is_empty() {
        String::new()
    } else {
        format!("{rel}/")
    };
    let removed_files = root
        .entries
        .keys()
        .filter(|key| subtree_matches(key, rel, &prefix))
        .count();
    let mut next_files = total_files.saturating_sub(removed_files);
    let mut scratch = RootState::new(root.root_path.clone(), root.multi_root);
    {
        let mut sink = CaptureSink::DetectOnly {
            files: &mut next_files,
            rec_ns,
            root: &mut scratch,
        };
        capture_target(&mut sink, rel, protected)?;
    }
    root.entries
        .retain(|key, _| !subtree_matches(key, rel, &prefix));
    root.dirs.retain(|dir| !subtree_matches(dir, rel, &prefix));
    root.entries.extend(scratch.entries);
    root.dirs.extend(scratch.dirs);
    *total_files = next_files;
    Ok(())
}

fn capture_target(
    sink: &mut CaptureSink<'_>,
    rel: &str,
    protected: &Protected,
) -> Result<(), FrozenWatchError> {
    let root_dir = Dir::root(sink.root_path()).map_err(|error| FrozenWatchError::Read {
        path: sink.shown(rel),
        detail: error.to_string(),
    })?;
    if rel.is_empty() {
        if protected.subtree_may_contain_frozen("") {
            sink.insert_dir(String::new());
            let mut rel_buf = String::with_capacity(128);
            capture_dir(&root_dir, &mut rel_buf, protected, sink, None)?;
        }
        return Ok(());
    }
    let Some((above, name)) = split_rel(rel) else {
        return Ok(());
    };
    let parent = match root_dir.dir(&above) {
        Ok(parent) => parent,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(FrozenWatchError::Read {
                path: sink.shown(rel),
                detail: error.to_string(),
            });
        }
    };
    let meta = match parent.stat(name) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(FrozenWatchError::Read {
                path: sink.shown(rel),
                detail: error.to_string(),
            });
        }
    };
    capture_present(&parent, &above, name, rel, meta, protected, sink)
}

fn capture_present(
    parent: &Dir,
    above: &[&str],
    name: &str,
    rel: &str,
    meta: Meta,
    protected: &Protected,
    sink: &mut CaptureSink<'_>,
) -> Result<(), FrozenWatchError> {
    match meta.kind {
        Kind::File if protected.matches_frozen_rel_path(rel, false) => {
            sink.capture_file(parent, name, rel, meta)?;
            sink.record_ancestors(above);
        }
        Kind::Link if protected.matches_frozen_rel_path(rel, false) => {
            sink.capture_link(parent, name, rel, meta.stamp)?;
            sink.record_ancestors(above);
        }
        Kind::Dir if protected.subtree_may_contain_frozen(rel) => {
            sink.record_ancestors(above);
            sink.insert_dir(rel.to_owned());
            match parent.dir(&[name]) {
                Ok(sub) => {
                    let mut rel_buf = rel.to_owned();
                    capture_dir(&sub, &mut rel_buf, protected, sink, None)?;
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(FrozenWatchError::Read {
                        path: sink.shown(rel),
                        detail: error.to_string(),
                    });
                }
            }
        }
        Kind::Special(_) if protected.matches_frozen_rel_path(rel, false) => {
            sink.capture_special(parent, name, rel)?;
            sink.record_ancestors(above);
        }
        Kind::File | Kind::Link | Kind::Dir | Kind::Special(_) => {}
    }
    Ok(())
}

fn push_rel(buf: &mut String, name: &str) -> usize {
    let saved = buf.len();
    if !buf.is_empty() {
        buf.push('/');
    }
    buf.push_str(name);
    saved
}

fn is_git_dir(name: &str) -> bool {
    name.eq_ignore_ascii_case(".git")
}

fn non_utf8_frozen_rel(
    rel_buf: &mut String,
    name: &OsStr,
    is_dir: bool,
    protected: &Protected,
) -> Option<String> {
    let lossy = name.to_string_lossy();
    let saved = push_rel(rel_buf, &lossy);
    let hit = protected.matches_frozen_rel_path(rel_buf, is_dir)
        || (is_dir && protected.subtree_may_contain_frozen(rel_buf));
    let out = hit.then(|| rel_buf.clone());
    rel_buf.truncate(saved);
    out
}

fn capture_dir(
    dir: &Dir,
    rel_buf: &mut String,
    protected: &Protected,
    sink: &mut CaptureSink<'_>,
    stop: Option<&Stop>,
) -> Result<(), FrozenWatchError> {
    let entries = dir.entries().map_err(|error| FrozenWatchError::Read {
        path: if rel_buf.is_empty() {
            sink.root_path().to_owned()
        } else {
            sink.shown(rel_buf)
        },
        detail: error.to_string(),
    })?;
    for entry in entries {
        if stop.is_some_and(|s| s.check().is_err()) {
            return Err(FrozenWatchError::Cancelled);
        }
        let entry = entry.map_err(|error| FrozenWatchError::Read {
            path: if rel_buf.is_empty() {
                sink.root_path().to_owned()
            } else {
                sink.shown(rel_buf)
            },
            detail: error.to_string(),
        })?;
        let Some(name) = entry.name.to_str() else {
            if let Some(lossy_rel) =
                non_utf8_frozen_rel(rel_buf, &entry.name, entry.kind == Kind::Dir, protected)
            {
                return Err(FrozenWatchError::Read {
                    path: sink.shown(&lossy_rel),
                    detail: "non-UTF-8 filename inside frozen path".to_owned(),
                });
            }
            continue;
        };
        if entry.kind == Kind::Dir && is_git_dir(name) {
            continue;
        }
        let saved_len = push_rel(rel_buf, name);
        let outcome = match entry.kind {
            Kind::Dir => {
                if protected.subtree_may_contain_frozen(rel_buf) {
                    sink.insert_dir(rel_buf.clone());
                    let sub = dir.dir(&[name]).map_err(|error| FrozenWatchError::Read {
                        path: sink.shown(rel_buf),
                        detail: error.to_string(),
                    })?;
                    capture_dir(&sub, rel_buf, protected, sink, stop)
                } else {
                    Ok(())
                }
            }
            Kind::File => {
                if protected.matches_frozen_rel_path(rel_buf, false) {
                    let meta = dir.stat(name).map_err(|error| FrozenWatchError::Read {
                        path: sink.shown(rel_buf),
                        detail: error.to_string(),
                    })?;
                    sink.capture_file(dir, name, rel_buf, meta)?;
                }
                Ok(())
            }
            Kind::Link => {
                if protected.matches_frozen_rel_path(rel_buf, false) {
                    let meta = dir.stat(name).map_err(|error| FrozenWatchError::Read {
                        path: sink.shown(rel_buf),
                        detail: error.to_string(),
                    })?;
                    sink.capture_link(dir, name, rel_buf, meta.stamp)?;
                }
                Ok(())
            }
            Kind::Special(_) => {
                if protected.matches_frozen_rel_path(rel_buf, false) {
                    sink.capture_special(dir, name, rel_buf)?;
                }
                Ok(())
            }
        };
        rel_buf.truncate(saved_len);
        outcome?;
    }
    Ok(())
}

fn scan_dir(
    dir: &Dir,
    rel_buf: &mut String,
    protected: &Protected,
    root: &mut ScanRoot<'_>,
    pass: u64,
    now_ns: Option<i128>,
    out: &mut ScanOut,
) -> Result<(), FrozenRestoreError> {
    let entries = dir.entries().map_err(|error| FrozenRestoreError {
        path: if rel_buf.is_empty() {
            root.root_path().to_owned()
        } else {
            root.shown(rel_buf)
        },
        detail: error.to_string(),
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| FrozenRestoreError {
            path: if rel_buf.is_empty() {
                root.root_path().to_owned()
            } else {
                root.shown(rel_buf)
            },
            detail: error.to_string(),
        })?;
        let Some(name) = entry.name.to_str() else {
            if let Some(lossy_rel) =
                non_utf8_frozen_rel(rel_buf, &entry.name, entry.kind == Kind::Dir, protected)
            {
                return Err(FrozenRestoreError {
                    path: root.shown(&lossy_rel),
                    detail: "non-UTF-8 filename inside frozen path".to_owned(),
                });
            }
            continue;
        };
        if entry.kind == Kind::Dir && is_git_dir(name) {
            continue;
        }
        let saved_len = push_rel(rel_buf, name);
        let step = match entry.kind {
            Kind::Dir => {
                if let Some((_, _, saved)) = root.scan_entry_mut(rel_buf.as_str()) {
                    *saved.seen_pass = pass;
                    out.seen_count = out.seen_count.saturating_add(1);
                    out.changed.push(rel_buf.clone());
                    Ok(())
                } else if protected.subtree_may_contain_frozen(rel_buf) {
                    match dir.dir(&[name]) {
                        Ok(sub) => scan_dir(&sub, rel_buf, protected, root, pass, now_ns, out),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                        Err(error) => Err(FrozenRestoreError {
                            path: root.shown(rel_buf),
                            detail: error.to_string(),
                        }),
                    }
                } else {
                    Ok(())
                }
            }
            Kind::File => scan_file(dir, name, rel_buf, protected, root, pass, now_ns, out),
            Kind::Link => scan_link(dir, name, rel_buf, protected, root, pass, now_ns, out),
            Kind::Special(_) => scan_special(dir, name, rel_buf, protected, root, pass, out),
        };
        rel_buf.truncate(saved_len);
        step?;
    }
    Ok(())
}

#[cfg(unix)]
fn same_mode(a: FileStamp, b: FileStamp) -> bool {
    a.mode == b.mode
}

#[expect(
    clippy::too_many_arguments,
    reason = "scanning one file needs descriptor, names, policy, root state, pass counter, wall clock, and output accumulator"
)]
fn scan_file(
    dir: &Dir,
    name: &str,
    rel: &str,
    protected: &Protected,
    root: &mut ScanRoot<'_>,
    pass: u64,
    now_ns: Option<i128>,
    out: &mut ScanOut,
) -> Result<(), FrozenRestoreError> {
    if let Some((root_path, multi_root, saved)) = root.scan_entry_mut(rel) {
        *saved.seen_pass = pass;
        out.seen_count = out.seen_count.saturating_add(1);
        let meta = dir.stat(name).map_err(|error| FrozenRestoreError {
            path: shown_path(root_path, multi_root, rel),
            detail: error.to_string(),
        })?;
        match saved.kind {
            ScanKindMut::File {
                meta: saved_meta,
                sha256,
                trust,
            } => {
                let stamp_changed = meta.stamp != saved_meta.stamp;
                let racy = matches!(*trust, StampTrust::VerifyContent { .. });
                if stamp_changed || racy {
                    let mode_ok = same_mode(meta.stamp, saved_meta.stamp);
                    let hash = hash_open_file(dir, name).map_err(|error| FrozenRestoreError {
                        path: shown_path(root_path, multi_root, rel),
                        detail: error.to_string(),
                    })?;
                    if mode_ok && hash == Some(sha256) {
                        *saved_meta = meta;
                        if stamp_changed {
                            *trust = stamp_trust(meta.stamp, now_ns);
                        } else {
                            settle_if_past(trust, meta.stamp, now_ns);
                        }
                    } else {
                        out.changed.push(rel.to_owned());
                    }
                }
            }
            ScanKindMut::Link { .. } | ScanKindMut::Special { .. } => {
                out.changed.push(rel.to_owned());
            }
        }
    } else if protected.matches_frozen_rel_path(rel, false) {
        out.created.push(rel.to_owned());
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "scanning one symlink needs descriptor, names, policy, root state, pass counter, wall clock, and output accumulator"
)]
fn scan_link(
    dir: &Dir,
    name: &str,
    rel: &str,
    protected: &Protected,
    root: &mut ScanRoot<'_>,
    pass: u64,
    now_ns: Option<i128>,
    out: &mut ScanOut,
) -> Result<(), FrozenRestoreError> {
    if let Some((root_path, multi_root, saved)) = root.scan_entry_mut(rel) {
        *saved.seen_pass = pass;
        out.seen_count = out.seen_count.saturating_add(1);
        let meta = dir.stat(name).map_err(|error| FrozenRestoreError {
            path: shown_path(root_path, multi_root, rel),
            detail: error.to_string(),
        })?;
        match saved.kind {
            ScanKindMut::Link {
                stamp,
                target,
                trust,
            } => {
                let stamp_changed = meta.stamp != *stamp;
                let racy = matches!(*trust, StampTrust::VerifyContent { .. });
                if stamp_changed || racy {
                    let current = dir.read_link(name).map_err(|error| FrozenRestoreError {
                        path: shown_path(root_path, multi_root, rel),
                        detail: error.to_string(),
                    })?;
                    if current == *target {
                        *stamp = meta.stamp;
                        if stamp_changed {
                            *trust = stamp_trust(meta.stamp, now_ns);
                        } else {
                            settle_if_past(trust, meta.stamp, now_ns);
                        }
                    } else {
                        out.changed.push(rel.to_owned());
                    }
                }
            }
            ScanKindMut::File { .. } | ScanKindMut::Special { .. } => {
                out.changed.push(rel.to_owned());
            }
        }
    } else if protected.matches_frozen_rel_path(rel, false) {
        out.created.push(rel.to_owned());
    }
    Ok(())
}

fn scan_special(
    dir: &Dir,
    name: &str,
    rel: &str,
    protected: &Protected,
    root: &mut ScanRoot<'_>,
    pass: u64,
    out: &mut ScanOut,
) -> Result<(), FrozenRestoreError> {
    if let Some((root_path, multi_root, saved)) = root.scan_entry_mut(rel) {
        *saved.seen_pass = pass;
        out.seen_count = out.seen_count.saturating_add(1);
        match saved.kind {
            ScanKindMut::Special { stamp } => {
                let meta = dir.stat(name).map_err(|error| FrozenRestoreError {
                    path: shown_path(root_path, multi_root, rel),
                    detail: error.to_string(),
                })?;
                if meta.stamp != stamp {
                    out.changed.push(rel.to_owned());
                }
            }
            ScanKindMut::File { .. } | ScanKindMut::Link { .. } => {
                out.changed.push(rel.to_owned());
            }
        }
    } else if protected.matches_frozen_rel_path(rel, false) {
        out.created.push(rel.to_owned());
    }
    Ok(())
}

#[cfg(not(unix))]
const fn same_mode(_a: FileStamp, _b: FileStamp) -> bool {
    true
}

fn hash_open_file(dir: &Dir, name: &str) -> io::Result<Option<[u8; 32]>> {
    match dir.open(&[name])? {
        Opened::File { mut file, .. } => sha256_reader(&mut file).map(Some),
        Opened::Dir | Opened::Special(_) => Ok(None),
    }
}

fn sha256_slice(bytes: &[u8]) -> [u8; 32] {
    let digest = ring::digest::digest(&SHA256, bytes);
    let mut out = [0_u8; 32];
    if let Some(src) = digest.as_ref().get(..32) {
        out.copy_from_slice(src);
    }
    out
}

fn sha256_reader(reader: &mut impl Read) -> io::Result<[u8; 32]> {
    let mut ctx = Context::new(&SHA256);
    let mut buf = [0_u8; HASH_CHUNK];
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        if let Some(chunk) = buf.get(..n) {
            ctx.update(chunk);
        }
    }
    let digest = ctx.finish();
    let mut out = [0_u8; 32];
    if let Some(src) = digest.as_ref().get(..32) {
        out.copy_from_slice(src);
    }
    Ok(out)
}

fn split_rel(rel: &str) -> Option<(Vec<&str>, &str)> {
    let parts: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
    let (last, above) = parts.split_last()?;
    Some((above.to_vec(), *last))
}

fn ensure_parent_dirs(
    root_dir: &Dir,
    above: &[&str],
    shown: &str,
) -> Result<Dir, FrozenRestoreError> {
    let mut cur = root_dir.dup().map_err(|error| FrozenRestoreError {
        path: shown.to_owned(),
        detail: error.to_string(),
    })?;
    for &part in above {
        let next = match cur.dir(&[part]) {
            Ok(dir) => dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let made = cur.make_dirs(&[part]).map_err(|err| FrozenRestoreError {
                    path: shown.to_owned(),
                    detail: err.to_string(),
                })?;
                cur.sync().map_err(|err| FrozenRestoreError {
                    path: shown.to_owned(),
                    detail: err.to_string(),
                })?;
                made.dir
            }
            Err(error)
                if link_in_the_way(&error) || error.kind() == io::ErrorKind::NotADirectory =>
            {
                cur.remove_file(part).map_err(|err| FrozenRestoreError {
                    path: shown.to_owned(),
                    detail: err.to_string(),
                })?;
                let made = cur.make_dirs(&[part]).map_err(|err| FrozenRestoreError {
                    path: shown.to_owned(),
                    detail: err.to_string(),
                })?;
                cur.sync().map_err(|err| FrozenRestoreError {
                    path: shown.to_owned(),
                    detail: err.to_string(),
                })?;
                made.dir
            }
            Err(error) => {
                return Err(FrozenRestoreError {
                    path: shown.to_owned(),
                    detail: error.to_string(),
                });
            }
        };
        cur = next;
    }
    Ok(cur)
}

fn remove_dir_tree(parent: &Dir, name: &str) -> io::Result<()> {
    let sub = parent.dir(&[name])?;
    for entry in sub.entries()? {
        let entry = entry?;
        let Some(child) = entry.name.to_str() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "non-UTF-8 entry inside directory blocking frozen path",
            ));
        };
        if entry.kind == Kind::Dir {
            remove_dir_tree(&sub, child)?;
        } else {
            sub.remove_file(child)?;
        }
    }
    parent.remove_dir(name)
}

fn remove_created(
    root_dir: &Dir,
    root: &RootState<RestoreKind>,
    rel: &str,
) -> Result<(), FrozenRestoreError> {
    let Some((above, name)) = split_rel(rel) else {
        return Ok(());
    };
    let shown = root.shown(rel);
    let parent = match root_dir.dir(&above) {
        Ok(dir) => dir,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(FrozenRestoreError {
                path: shown,
                detail: error.to_string(),
            });
        }
    };
    match parent.stat(name) {
        Ok(meta) => {
            let res = if meta.kind == Kind::Dir {
                remove_dir_tree(&parent, name)
            } else {
                parent.remove_file(name)
            };
            match res {
                Ok(()) => {
                    parent.sync().map_err(|error| FrozenRestoreError {
                        path: shown,
                        detail: error.to_string(),
                    })?;
                    Ok(())
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                Err(error) => Err(FrozenRestoreError {
                    path: shown,
                    detail: error.to_string(),
                }),
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(FrozenRestoreError {
            path: shown,
            detail: error.to_string(),
        }),
    }
}

fn cleanup_created_dirs(root_dir: &Dir, baseline_dirs: &BTreeSet<String>, created: &[String]) {
    let mut dirs = Vec::new();
    for rel in created {
        let mut cur = rel.as_str();
        while let Some((parent, _)) = cur.rsplit_once('/') {
            if baseline_dirs.contains(parent) {
                break;
            }
            dirs.push(parent.to_owned());
            cur = parent;
        }
    }
    crate::sort::by(&mut dirs, |a, b| {
        b.matches('/')
            .count()
            .cmp(&a.matches('/').count())
            .then_with(|| b.cmp(a))
    });
    dirs.dedup();
    for rel in &dirs {
        let Some((above, name)) = split_rel(rel) else {
            continue;
        };
        if let Ok(parent) = root_dir.dir(&above) {
            // WHY: a newly created ancestor may still hold unrelated non-frozen sibling files.
            parent.remove_dir(name).ok();
        }
    }
}

fn restore_entry(
    root_dir: &Dir,
    root: &mut RootState<RestoreKind>,
    rel: &str,
    now_ns: Option<i128>,
) -> Result<(), FrozenRestoreError> {
    let shown = root.shown(rel);
    let Some((above, name)) = split_rel(rel) else {
        return Err(FrozenRestoreError {
            path: shown,
            detail: "invalid frozen path".to_owned(),
        });
    };
    let Some(saved) = root.entries.get_mut(rel) else {
        return Ok(());
    };
    let parent = ensure_parent_dirs(root_dir, &above, &shown)?;
    match parent.stat(name) {
        Ok(meta) => match meta.kind {
            Kind::Dir => {
                remove_dir_tree(&parent, name).map_err(|error| FrozenRestoreError {
                    path: shown.clone(),
                    detail: error.to_string(),
                })?;
            }
            Kind::Link | Kind::Special(_) => {
                parent
                    .remove_file(name)
                    .map_err(|error| FrozenRestoreError {
                        path: shown.clone(),
                        detail: error.to_string(),
                    })?;
            }
            Kind::File => {
                if matches!(saved.kind, RestoreKind::Link { .. }) {
                    parent
                        .remove_file(name)
                        .map_err(|error| FrozenRestoreError {
                            path: shown.clone(),
                            detail: error.to_string(),
                        })?;
                }
            }
        },
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(FrozenRestoreError {
                path: shown,
                detail: error.to_string(),
            });
        }
    }

    match &mut saved.kind {
        RestoreKind::File {
            meta, trust, bytes, ..
        } => {
            let (temp, mut file) = create_restore_temp(&parent, name, &shown)?;
            let written = file
                .write_all(bytes)
                .and_then(|()| file.sync_all())
                .and_then(|()| meta.keep_permissions(&file))
                .and_then(|()| {
                    drop(file);
                    parent.rename(&temp, &parent, name)
                });
            if let Err(error) = written {
                // WHY: preserve the primary write/rename error while best-effort removing the temp file.
                parent.remove_file(&temp).ok();
                return Err(FrozenRestoreError {
                    path: shown,
                    detail: error.to_string(),
                });
            }
            parent.sync().map_err(|error| FrozenRestoreError {
                path: shown.clone(),
                detail: error.to_string(),
            })?;
            let fresh = parent.stat(name).map_err(|error| FrozenRestoreError {
                path: shown,
                detail: error.to_string(),
            })?;
            *meta = fresh;
            *trust = stamp_trust(meta.stamp, now_ns);
        }
        RestoreKind::Link {
            stamp,
            target,
            trust,
        } => {
            parent
                .symlink(target.as_os_str(), name)
                .map_err(|error| FrozenRestoreError {
                    path: shown.clone(),
                    detail: error.to_string(),
                })?;
            parent.sync().map_err(|error| FrozenRestoreError {
                path: shown.clone(),
                detail: error.to_string(),
            })?;
            let fresh = parent.stat(name).map_err(|error| FrozenRestoreError {
                path: shown,
                detail: error.to_string(),
            })?;
            *stamp = fresh.stamp;
            *trust = stamp_trust(*stamp, now_ns);
        }
    }
    Ok(())
}

fn create_restore_temp(
    parent: &Dir,
    name: &str,
    shown: &str,
) -> Result<(String, std::fs::File), FrozenRestoreError> {
    for attempt in 0..TEMP_ATTEMPTS {
        let temp = format!(".{name}.tongs-restore-{attempt}");
        match parent.create_new(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            Err(error) => {
                return Err(FrozenRestoreError {
                    path: shown.to_owned(),
                    detail: error.to_string(),
                });
            }
        }
    }
    Err(FrozenRestoreError {
        path: shown.to_owned(),
        detail: "could not allocate temporary restore file".to_owned(),
    })
}

fn update_detect_only(
    root_dir: &Dir,
    root: &mut RootState<DetectKind>,
    protected: &Protected,
    changed: &[String],
    deleted: &[String],
    created: &[String],
    now_ns: Option<i128>,
) -> Result<(), FrozenRestoreError> {
    for rel in deleted {
        root.entries.remove(rel);
    }
    let mut files = root.entries.len();
    for rel in changed.iter().chain(created.iter()) {
        let shown = root.shown(rel);
        let Some((above, name)) = split_rel(rel) else {
            continue;
        };
        let parent = match root_dir.dir(&above) {
            Ok(parent) => parent,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                root.entries.remove(rel);
                continue;
            }
            Err(error) => {
                return Err(FrozenRestoreError {
                    path: shown,
                    detail: error.to_string(),
                });
            }
        };
        let meta = match parent.stat(name) {
            Ok(meta) => meta,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                root.entries.remove(rel);
                continue;
            }
            Err(error) => {
                return Err(FrozenRestoreError {
                    path: shown,
                    detail: error.to_string(),
                });
            }
        };
        match meta.kind {
            Kind::File => {
                let hash = hash_open_file(&parent, name).map_err(|error| FrozenRestoreError {
                    path: shown.clone(),
                    detail: error.to_string(),
                })?;
                if let Some(sha256) = hash {
                    let trust = stamp_trust(meta.stamp, now_ns);
                    root.entries.insert(
                        rel.clone(),
                        SavedEntry {
                            kind: DetectKind::File {
                                meta,
                                sha256,
                                trust,
                            },
                            seen_pass: 0,
                        },
                    );
                } else {
                    root.entries.remove(rel);
                }
            }
            Kind::Link => {
                let target = parent.read_link(name).map_err(|error| FrozenRestoreError {
                    path: shown,
                    detail: error.to_string(),
                })?;
                let trust = stamp_trust(meta.stamp, now_ns);
                root.entries.insert(
                    rel.clone(),
                    SavedEntry {
                        kind: DetectKind::Link {
                            stamp: meta.stamp,
                            target,
                            trust,
                        },
                        seen_pass: 0,
                    },
                );
            }
            Kind::Special(_) => {
                root.entries.insert(
                    rel.clone(),
                    SavedEntry {
                        kind: DetectKind::Special { stamp: meta.stamp },
                        seen_pass: 0,
                    },
                );
            }
            Kind::Dir => {
                root.entries.remove(rel);
                if protected.subtree_may_contain_frozen(rel) {
                    record_ancestors(&mut root.dirs, &above);
                    root.dirs.insert(rel.clone());
                    let sub = parent.dir(&[name]).map_err(|error| FrozenRestoreError {
                        path: shown.clone(),
                        detail: error.to_string(),
                    })?;
                    let mut rel_buf = rel.clone();
                    let mut sink = CaptureSink::DetectOnly {
                        files: &mut files,
                        rec_ns: now_ns,
                        root,
                    };
                    capture_dir(&sub, &mut rel_buf, protected, &mut sink, None).map_err(
                        |error| FrozenRestoreError {
                            path: shown,
                            detail: error.to_string(),
                        },
                    )?;
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "tongs-frozen-watch-{tag}-{}-{n}",
                std::process::id()
            ));
            fs::remove_dir_all(&path).ok();
            fs::create_dir_all(&path).expect("temp dir");
            Self(path)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(entries) = fs::read_dir(&self.0) {
                    for entry in entries.flatten() {
                        fs::set_permissions(entry.path(), fs::Permissions::from_mode(0o755)).ok();
                    }
                }
            }
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn work_for(dir: &TempDir) -> WorkFolder {
        WorkFolder::new(std::slice::from_ref(&dir.0)).expect("work folder")
    }

    #[test]
    #[ignore = "10,000-file per-call cost measurement; run explicitly with --ignored --nocapture"]
    fn measure_ten_thousand_frozen_files_check_cost_ms() {
        let dir = TempDir::new("bench10k");
        let base = dir.0.join("tests");
        for shard in 0..100 {
            let sub = base.join(format!("s{shard:02}"));
            fs::create_dir_all(&sub).expect("shard");
            for i in 0..100 {
                fs::write(sub.join(format!("f{i:02}.txt")), "spec\n").expect("file");
            }
        }
        let work = work_for(&dir);
        let protected = Arc::new(
            Protected::git_only()
                .with_frozen_globs(["tests/**"])
                .expect("globs"),
        );
        let settled_now = os_wall_time_ns().map(|t| t.saturating_add(10_000_000_000));
        let t0 = Instant::now();
        let mut watch = FrozenWatch::capture_at(
            &work,
            protected,
            FrozenMode::Restore,
            FrozenBounds::default(),
            None,
            settled_now,
        )
        .expect("capture")
        .expect("active");
        let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let start = Instant::now();
            let verdict = watch.check_and_restore_at(settled_now).expect("check");
            assert_eq!(
                verdict,
                FrozenVerdict::Clean,
                "unchanged 10,000-file frozen tree must report clean"
            );
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(f64::total_cmp);
        let median_ms = samples.get(samples.len() / 2).copied().unwrap_or(0.0);
        println!(
            "frozen_watch 10,000 files: capture={capture_ms:.2} ms, per-call check median={median_ms:.2} ms (samples={samples:?})"
        );
    }
}
