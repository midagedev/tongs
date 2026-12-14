use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::sync::Arc;

use ring::digest::{Context, SHA256};

use super::Protected;
use crate::events::Refusal;
use crate::tools::support::Stop;
use crate::workfolder::beneath::{Dir, FileStamp, Kind, Meta, link_in_the_way};
use crate::workfolder::{Opened, WorkFolder, WorkPath};

pub const FROZEN_MAX_FILES: usize = 10_000;
pub const FROZEN_MAX_BYTES: u64 = 64 * 1024 * 1024;
pub const FROZEN_ERROR_NAME: &str = "frozen";
pub const FROZEN_RESTORE_FAILED_NAME: &str = "frozen_restore_failed";

const HASH_CHUNK: usize = 16 * 1024;
const TEMP_ATTEMPTS: u32 = 64;
const MAX_SHOWN_PATHS: usize = 3;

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FrozenVerdict {
    Clean,
    Violated {
        paths: Vec<String>,
        created_only: bool,
        restored: bool,
    },
}

impl FrozenVerdict {
    pub(crate) fn model_message(&self) -> Option<String> {
        let Self::Violated {
            paths,
            created_only,
            restored,
        } = self
        else {
            return None;
        };
        let listed = format_paths(paths);
        let plural = paths.len() != 1;
        let text = match (*created_only, *restored, plural) {
            (true, true, false) => format!("the command created {listed}; it was removed"),
            (true, true, true) => format!("the command created {listed}; they were removed"),
            (true, false, _) => {
                format!("the command created {listed} (detect-only: not removed)")
            }
            (false, true, false) => format!("the command changed {listed}; it was put back"),
            (false, true, true) => format!("the command changed {listed}; they were put back"),
            (false, false, _) => {
                format!("the command changed {listed} (detect-only: not restored)")
            }
        };
        Some(text)
    }

    pub(crate) fn refusal(&self) -> Option<Refusal> {
        let what = self.model_message()?;
        Some(Refusal::of(&format!(
            "{FROZEN_ERROR_NAME}: {what} — do not modify frozen paths"
        )))
    }
}

fn format_paths(paths: &[String]) -> String {
    if paths.len() <= MAX_SHOWN_PATHS {
        return paths.join(", ");
    }
    let head = paths.get(..MAX_SHOWN_PATHS).unwrap_or(paths).join(", ");
    let extra = paths.len().saturating_sub(MAX_SHOWN_PATHS);
    format!("{head} (and {extra} more)")
}

#[derive(Clone, Debug)]
enum SavedKind {
    File {
        meta: Meta,
        sha256: [u8; 32],
        bytes: Option<Vec<u8>>,
    },
    Link {
        stamp: FileStamp,
        target: OsString,
    },
}

#[derive(Clone, Debug)]
struct SavedEntry {
    kind: SavedKind,
    seen_pass: u64,
}

#[derive(Clone, Debug)]
struct RootState {
    root_path: String,
    multi_root: bool,
    entries: BTreeMap<String, SavedEntry>,
    dirs: BTreeSet<String>,
}

fn shown_path(root_path: &str, multi_root: bool, rel: &str) -> String {
    if multi_root {
        format!("{}/{rel}", root_path.trim_end_matches('/'))
    } else {
        rel.to_owned()
    }
}

impl RootState {
    fn shown(&self, rel: &str) -> String {
        shown_path(&self.root_path, self.multi_root, rel)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct FrozenWatch {
    protected: Arc<Protected>,
    mode: FrozenMode,
    bounds: FrozenBounds,
    roots: Vec<RootState>,
    pass: u64,
}

struct CaptureBudget {
    mode: FrozenMode,
    bounds: FrozenBounds,
    files: usize,
    bytes: u64,
}

impl CaptureBudget {
    fn count_file(&mut self, len: u64) -> Result<(), FrozenWatchError> {
        self.files = self.files.saturating_add(1);
        if self.mode == FrozenMode::Restore {
            let next_bytes = self.bytes.saturating_add(len);
            if self.files > self.bounds.max_files || next_bytes > self.bounds.max_bytes {
                return Err(FrozenWatchError::TooLarge {
                    files: self.files,
                    bytes: next_bytes,
                    max_files: self.bounds.max_files,
                    max_bytes: self.bounds.max_bytes,
                });
            }
            self.bytes = next_bytes;
        }
        Ok(())
    }

    fn remaining_bytes(&self) -> u64 {
        self.bounds.max_bytes.saturating_sub(self.bytes)
    }

    fn adjust_actual_bytes(&mut self, estimated: u64, actual: u64) -> Result<(), FrozenWatchError> {
        if self.mode != FrozenMode::Restore {
            return Ok(());
        }
        let next = self.bytes.saturating_sub(estimated).saturating_add(actual);
        if next > self.bounds.max_bytes {
            return Err(FrozenWatchError::TooLarge {
                files: self.files,
                bytes: next,
                max_files: self.bounds.max_files,
                max_bytes: self.bounds.max_bytes,
            });
        }
        self.bytes = next;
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
        if !protected.has_frozen() {
            return Ok(None);
        }
        let writable = work.writable_roots();
        if writable.is_empty() {
            return Ok(None);
        }
        let multi_root = work.roots().len() > 1;
        let mut budget = CaptureBudget {
            mode,
            bounds,
            files: 0,
            bytes: 0,
        };
        let mut roots = Vec::with_capacity(writable.len());
        let mut rel_buf = String::with_capacity(128);
        for root_path in writable {
            if stop.is_some_and(|s| s.check().is_err()) {
                return Err(FrozenWatchError::Cancelled);
            }
            let dir = Dir::root(&root_path).map_err(|error| FrozenWatchError::Read {
                path: root_path.clone(),
                detail: error.to_string(),
            })?;
            let mut state = RootState {
                root_path,
                multi_root,
                entries: BTreeMap::new(),
                dirs: BTreeSet::new(),
            };
            if protected.subtree_may_contain_frozen("") {
                state.dirs.insert(String::new());
                capture_dir(
                    &dir,
                    &mut rel_buf,
                    &protected,
                    &mut budget,
                    &mut state,
                    stop,
                )?;
            }
            roots.push(state);
        }
        Ok(Some(Self {
            protected,
            mode,
            bounds,
            roots,
            pass: 0,
        }))
    }

    pub(crate) fn refresh_approved(
        &mut self,
        paths: &[WorkPath],
    ) -> Result<(), FrozenRestoreError> {
        if paths.is_empty() {
            return Ok(());
        }
        let mut total_files: usize = self.roots.iter().map(|r| r.entries.len()).sum();
        let mut total_bytes: u64 = self
            .roots
            .iter()
            .flat_map(|r| r.entries.values())
            .map(|entry| match &entry.kind {
                SavedKind::File {
                    bytes: Some(buf), ..
                } => u64::try_from(buf.len()).unwrap_or(u64::MAX),
                SavedKind::File { bytes: None, .. } | SavedKind::Link { .. } => 0,
            })
            .sum();
        for target in paths {
            let Some(root) = self
                .roots
                .iter_mut()
                .find(|r| r.root_path == target.root_path())
            else {
                continue;
            };
            let rel = target.below().join("/");
            let mut budget = CaptureBudget {
                mode: self.mode,
                bounds: self.bounds,
                files: total_files,
                bytes: total_bytes,
            };
            refresh_target(root, &rel, &self.protected, &mut budget)?;
            total_files = budget.files;
            total_bytes = budget.bytes;
        }
        Ok(())
    }

    pub(crate) fn check_and_restore(&mut self) -> Result<FrozenVerdict, FrozenRestoreError> {
        self.pass = self.pass.wrapping_add(1);
        if self.pass == 0 {
            self.pass = 1;
            for root in &mut self.roots {
                for entry in root.entries.values_mut() {
                    entry.seen_pass = 0;
                }
            }
        }
        let pass = self.pass;
        let mut modified_shown = Vec::new();
        let mut created_shown = Vec::new();
        let mut rel_buf = String::with_capacity(128);

        for root in &mut self.roots {
            let root_dir = Dir::root(&root.root_path).map_err(|error| FrozenRestoreError {
                path: root.root_path.clone(),
                detail: error.to_string(),
            })?;
            let mut scan = ScanOut::default();
            if self.protected.subtree_may_contain_frozen("") {
                scan_dir(
                    &root_dir,
                    &mut rel_buf,
                    &self.protected,
                    root,
                    pass,
                    &mut scan,
                )?;
            }
            let mut deleted = Vec::new();
            if scan.seen_count < root.entries.len() {
                for (rel, entry) in &root.entries {
                    if entry.seen_pass != pass {
                        deleted.push(rel.clone());
                    }
                }
                crate::sort::ord(&mut deleted);
            }
            if scan.changed.is_empty() && deleted.is_empty() && scan.created.is_empty() {
                continue;
            }
            crate::sort::ord(&mut scan.changed);
            crate::sort::ord(&mut scan.created);

            for rel in &scan.changed {
                modified_shown.push(root.shown(rel));
            }
            for rel in &deleted {
                modified_shown.push(root.shown(rel));
            }
            for rel in &scan.created {
                created_shown.push(root.shown(rel));
            }

            match self.mode {
                FrozenMode::Restore => {
                    for rel in &scan.created {
                        remove_created(&root_dir, root, rel)?;
                    }
                    cleanup_created_dirs(&root_dir, &mut scan.created_dirs);
                    for rel in scan.changed.iter().chain(deleted.iter()) {
                        restore_entry(&root_dir, root, rel)?;
                    }
                }
                FrozenMode::DetectOnly => {
                    update_detect_only(&root_dir, root, &scan.changed, &deleted, &scan.created);
                }
            }
        }

        if modified_shown.is_empty() && created_shown.is_empty() {
            return Ok(FrozenVerdict::Clean);
        }
        let created_only = modified_shown.is_empty();
        let mut paths = modified_shown;
        paths.extend(created_shown);
        crate::sort::ord(&mut paths);
        paths.dedup();
        Ok(FrozenVerdict::Violated {
            paths,
            created_only,
            restored: self.mode == FrozenMode::Restore,
        })
    }
}

#[derive(Default)]
struct ScanOut {
    seen_count: usize,
    changed: Vec<String>,
    created: Vec<String>,
    created_dirs: Vec<String>,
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

fn refresh_target(
    root: &mut RootState,
    rel: &str,
    protected: &Protected,
    budget: &mut CaptureBudget,
) -> Result<(), FrozenRestoreError> {
    let prefix = if rel.is_empty() {
        String::new()
    } else {
        format!("{rel}/")
    };
    let mut removed_bytes: u64 = 0;
    let before = root.entries.len();
    root.entries.retain(|key, entry| {
        let drop_it = rel.is_empty() || key == rel || key.starts_with(prefix.as_str());
        if drop_it
            && let SavedKind::File {
                bytes: Some(buf), ..
            } = &entry.kind
        {
            removed_bytes = removed_bytes.saturating_add(u64::try_from(buf.len()).unwrap_or(0));
        }
        !drop_it
    });
    budget.files = budget
        .files
        .saturating_sub(before.saturating_sub(root.entries.len()));
    budget.bytes = budget.bytes.saturating_sub(removed_bytes);
    root.dirs
        .retain(|dir| !(rel.is_empty() || dir == rel || dir.starts_with(prefix.as_str())));

    let root_dir = Dir::root(&root.root_path).map_err(|error| FrozenRestoreError {
        path: root.shown(rel),
        detail: error.to_string(),
    })?;
    if rel.is_empty() {
        if protected.subtree_may_contain_frozen("") {
            root.dirs.insert(String::new());
            let mut rel_buf = String::with_capacity(128);
            capture_dir(&root_dir, &mut rel_buf, protected, budget, root, None).map_err(
                |error| FrozenRestoreError {
                    path: root.root_path.clone(),
                    detail: error.to_string(),
                },
            )?;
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
            return Err(FrozenRestoreError {
                path: root.shown(rel),
                detail: error.to_string(),
            });
        }
    };
    let meta = match parent.stat(name) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(FrozenRestoreError {
                path: root.shown(rel),
                detail: error.to_string(),
            });
        }
    };
    refresh_present(&parent, &above, name, rel, meta, protected, budget, root)
}

#[expect(
    clippy::too_many_arguments,
    reason = "refreshing one approved path needs parent descriptor, path slices, metadata, policy, and budget"
)]
fn refresh_present(
    parent: &Dir,
    above: &[&str],
    name: &str,
    rel: &str,
    meta: Meta,
    protected: &Protected,
    budget: &mut CaptureBudget,
    root: &mut RootState,
) -> Result<(), FrozenRestoreError> {
    match meta.kind {
        Kind::File if protected.matches_frozen_rel_path(rel, false) => {
            let saved = capture_file(parent, name, rel, meta, budget, root).map_err(|error| {
                FrozenRestoreError {
                    path: root.shown(rel),
                    detail: error.to_string(),
                }
            })?;
            root.entries.insert(rel.to_owned(), saved);
            record_ancestors(&mut root.dirs, above);
        }
        Kind::Link if protected.matches_frozen_rel_path(rel, false) => {
            let saved =
                capture_link(parent, name, rel, meta.stamp, budget, root).map_err(|error| {
                    FrozenRestoreError {
                        path: root.shown(rel),
                        detail: error.to_string(),
                    }
                })?;
            root.entries.insert(rel.to_owned(), saved);
            record_ancestors(&mut root.dirs, above);
        }
        Kind::Dir if protected.subtree_may_contain_frozen(rel) => {
            record_ancestors(&mut root.dirs, above);
            root.dirs.insert(rel.to_owned());
            if let Ok(sub) = parent.dir(&[name]) {
                let mut rel_buf = rel.to_owned();
                capture_dir(&sub, &mut rel_buf, protected, budget, root, None).map_err(
                    |error| FrozenRestoreError {
                        path: root.shown(rel),
                        detail: error.to_string(),
                    },
                )?;
            }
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

fn capture_dir(
    dir: &Dir,
    rel_buf: &mut String,
    protected: &Protected,
    budget: &mut CaptureBudget,
    root: &mut RootState,
    stop: Option<&Stop>,
) -> Result<(), FrozenWatchError> {
    let entries = dir.entries().map_err(|error| FrozenWatchError::Read {
        path: if rel_buf.is_empty() {
            root.root_path.clone()
        } else {
            root.shown(rel_buf)
        },
        detail: error.to_string(),
    })?;
    for entry in entries {
        if stop.is_some_and(|s| s.check().is_err()) {
            return Err(FrozenWatchError::Cancelled);
        }
        let entry = entry.map_err(|error| FrozenWatchError::Read {
            path: if rel_buf.is_empty() {
                root.root_path.clone()
            } else {
                root.shown(rel_buf)
            },
            detail: error.to_string(),
        })?;
        let Some(name) = entry.name.to_str() else {
            continue;
        };
        if entry.kind == Kind::Dir && is_git_dir(name) {
            continue;
        }
        let saved_len = push_rel(rel_buf, name);
        let outcome = match entry.kind {
            Kind::Dir => {
                if protected.subtree_may_contain_frozen(rel_buf) {
                    root.dirs.insert(rel_buf.clone());
                    let sub = dir.dir(&[name]).map_err(|error| FrozenWatchError::Read {
                        path: root.shown(rel_buf),
                        detail: error.to_string(),
                    })?;
                    capture_dir(&sub, rel_buf, protected, budget, root, stop)
                } else {
                    Ok(())
                }
            }
            Kind::File => {
                if protected.matches_frozen_rel_path(rel_buf, false) {
                    let meta = dir.stat(name).map_err(|error| FrozenWatchError::Read {
                        path: root.shown(rel_buf),
                        detail: error.to_string(),
                    })?;
                    let saved = capture_file(dir, name, rel_buf, meta, budget, root)?;
                    root.entries.insert(rel_buf.clone(), saved);
                }
                Ok(())
            }
            Kind::Link => {
                if protected.matches_frozen_rel_path(rel_buf, false) {
                    let meta = dir.stat(name).map_err(|error| FrozenWatchError::Read {
                        path: root.shown(rel_buf),
                        detail: error.to_string(),
                    })?;
                    let saved = capture_link(dir, name, rel_buf, meta.stamp, budget, root)?;
                    root.entries.insert(rel_buf.clone(), saved);
                }
                Ok(())
            }
            Kind::Special(_) => Ok(()),
        };
        rel_buf.truncate(saved_len);
        outcome?;
    }
    Ok(())
}

fn capture_file(
    dir: &Dir,
    name: &str,
    rel: &str,
    meta: Meta,
    budget: &mut CaptureBudget,
    root: &RootState,
) -> Result<SavedEntry, FrozenWatchError> {
    budget.count_file(meta.len)?;
    let opened = dir.open(&[name]).map_err(|error| FrozenWatchError::Read {
        path: root.shown(rel),
        detail: error.to_string(),
    })?;
    let Opened::File { mut file, len } = opened else {
        return Err(FrozenWatchError::Read {
            path: root.shown(rel),
            detail: "path changed type while capturing frozen baseline".to_owned(),
        });
    };
    let (sha256, bytes) = match budget.mode {
        FrozenMode::Restore => {
            let cap = budget
                .remaining_bytes()
                .saturating_add(meta.len)
                .saturating_add(1);
            let mut buf = Vec::with_capacity(usize::try_from(len).unwrap_or(0).min(64 * 1024));
            file.take(cap)
                .read_to_end(&mut buf)
                .map_err(|error| FrozenWatchError::Read {
                    path: root.shown(rel),
                    detail: error.to_string(),
                })?;
            let actual = u64::try_from(buf.len()).unwrap_or(u64::MAX);
            budget.adjust_actual_bytes(meta.len, actual)?;
            let digest = sha256_slice(&buf);
            (digest, Some(buf))
        }
        FrozenMode::DetectOnly => {
            let digest = sha256_reader(&mut file).map_err(|error| FrozenWatchError::Read {
                path: root.shown(rel),
                detail: error.to_string(),
            })?;
            (digest, None)
        }
    };
    Ok(SavedEntry {
        kind: SavedKind::File {
            meta,
            sha256,
            bytes,
        },
        seen_pass: 0,
    })
}

fn capture_link(
    dir: &Dir,
    name: &str,
    rel: &str,
    stamp: FileStamp,
    budget: &mut CaptureBudget,
    root: &RootState,
) -> Result<SavedEntry, FrozenWatchError> {
    budget.count_file(0)?;
    let target = dir
        .read_link(name)
        .map_err(|error| FrozenWatchError::Read {
            path: root.shown(rel),
            detail: error.to_string(),
        })?;
    Ok(SavedEntry {
        kind: SavedKind::Link { stamp, target },
        seen_pass: 0,
    })
}

fn scan_dir(
    dir: &Dir,
    rel_buf: &mut String,
    protected: &Protected,
    root: &mut RootState,
    pass: u64,
    out: &mut ScanOut,
) -> Result<(), FrozenRestoreError> {
    let entries = dir.entries().map_err(|error| FrozenRestoreError {
        path: if rel_buf.is_empty() {
            root.root_path.clone()
        } else {
            root.shown(rel_buf)
        },
        detail: error.to_string(),
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| FrozenRestoreError {
            path: if rel_buf.is_empty() {
                root.root_path.clone()
            } else {
                root.shown(rel_buf)
            },
            detail: error.to_string(),
        })?;
        let Some(name) = entry.name.to_str() else {
            continue;
        };
        if entry.kind == Kind::Dir && is_git_dir(name) {
            continue;
        }
        let saved_len = push_rel(rel_buf, name);
        let step = match entry.kind {
            Kind::Dir => {
                if let Some(saved) = root.entries.get_mut(rel_buf.as_str()) {
                    saved.seen_pass = pass;
                    out.seen_count = out.seen_count.saturating_add(1);
                    out.changed.push(rel_buf.clone());
                    Ok(())
                } else if protected.subtree_may_contain_frozen(rel_buf) {
                    if !root.dirs.contains(rel_buf.as_str()) {
                        out.created_dirs.push(rel_buf.clone());
                    }
                    match dir.dir(&[name]) {
                        Ok(sub) => scan_dir(&sub, rel_buf, protected, root, pass, out),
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
            Kind::File => scan_file(dir, name, rel_buf, protected, root, pass, out),
            Kind::Link => scan_link(dir, name, rel_buf, protected, root, pass, out),
            Kind::Special(_) => {
                if let Some(saved) = root.entries.get_mut(rel_buf.as_str()) {
                    saved.seen_pass = pass;
                    out.seen_count = out.seen_count.saturating_add(1);
                    out.changed.push(rel_buf.clone());
                } else if protected.matches_frozen_rel_path(rel_buf, false) {
                    out.created.push(rel_buf.clone());
                }
                Ok(())
            }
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

fn scan_file(
    dir: &Dir,
    name: &str,
    rel: &str,
    protected: &Protected,
    root: &mut RootState,
    pass: u64,
    out: &mut ScanOut,
) -> Result<(), FrozenRestoreError> {
    if let Some(saved) = root.entries.get_mut(rel) {
        let root_path = root.root_path.as_str();
        let multi_root = root.multi_root;
        saved.seen_pass = pass;
        out.seen_count = out.seen_count.saturating_add(1);
        let meta = dir.stat(name).map_err(|error| FrozenRestoreError {
            path: shown_path(root_path, multi_root, rel),
            detail: error.to_string(),
        })?;
        match &mut saved.kind {
            SavedKind::File {
                meta: saved_meta,
                sha256,
                ..
            } => {
                if meta.stamp != saved_meta.stamp {
                    let mode_ok = same_mode(meta.stamp, saved_meta.stamp);
                    let hash = hash_open_file(dir, name).map_err(|error| FrozenRestoreError {
                        path: shown_path(root_path, multi_root, rel),
                        detail: error.to_string(),
                    })?;
                    if mode_ok && hash == Some(*sha256) {
                        *saved_meta = meta;
                    } else {
                        out.changed.push(rel.to_owned());
                    }
                }
            }
            SavedKind::Link { .. } => {
                out.changed.push(rel.to_owned());
            }
        }
    } else if protected.matches_frozen_rel_path(rel, false) {
        out.created.push(rel.to_owned());
    }
    Ok(())
}

fn scan_link(
    dir: &Dir,
    name: &str,
    rel: &str,
    protected: &Protected,
    root: &mut RootState,
    pass: u64,
    out: &mut ScanOut,
) -> Result<(), FrozenRestoreError> {
    if let Some(saved) = root.entries.get_mut(rel) {
        let root_path = root.root_path.as_str();
        let multi_root = root.multi_root;
        saved.seen_pass = pass;
        out.seen_count = out.seen_count.saturating_add(1);
        let meta = dir.stat(name).map_err(|error| FrozenRestoreError {
            path: shown_path(root_path, multi_root, rel),
            detail: error.to_string(),
        })?;
        match &mut saved.kind {
            SavedKind::Link { stamp, target } => {
                if meta.stamp != *stamp {
                    let current = dir.read_link(name).map_err(|error| FrozenRestoreError {
                        path: shown_path(root_path, multi_root, rel),
                        detail: error.to_string(),
                    })?;
                    if current == *target {
                        *stamp = meta.stamp;
                    } else {
                        out.changed.push(rel.to_owned());
                    }
                }
            }
            SavedKind::File { .. } => {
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
                cur.sync().ok();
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
                cur.sync().ok();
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

fn remove_created(root_dir: &Dir, root: &RootState, rel: &str) -> Result<(), FrozenRestoreError> {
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
                    parent.sync().ok();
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

fn cleanup_created_dirs(root_dir: &Dir, created_dirs: &mut [String]) {
    crate::sort::by(created_dirs, |a, b| {
        b.matches('/')
            .count()
            .cmp(&a.matches('/').count())
            .then_with(|| b.cmp(a))
    });
    for rel in created_dirs.iter() {
        let Some((above, name)) = split_rel(rel) else {
            continue;
        };
        if let Ok(parent) = root_dir.dir(&above) {
            parent.remove_dir(name).ok();
        }
    }
}

fn restore_entry(
    root_dir: &Dir,
    root: &mut RootState,
    rel: &str,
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
                if matches!(saved.kind, SavedKind::Link { .. }) {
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
        SavedKind::File { meta, bytes, .. } => {
            let Some(data) = bytes.as_deref() else {
                return Err(FrozenRestoreError {
                    path: shown,
                    detail: "no restoration copy was captured".to_owned(),
                });
            };
            let (temp, mut file) = create_restore_temp(&parent, name, &shown)?;
            let written = file
                .write_all(data)
                .and_then(|()| file.sync_all())
                .and_then(|()| meta.keep_permissions(&file))
                .and_then(|()| {
                    drop(file);
                    parent.rename(&temp, &parent, name)
                });
            if let Err(error) = written {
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
        }
        SavedKind::Link { stamp, target } => {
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
    root: &mut RootState,
    changed: &[String],
    deleted: &[String],
    created: &[String],
) {
    for rel in deleted {
        root.entries.remove(rel);
    }
    for rel in changed.iter().chain(created.iter()) {
        let Some((above, name)) = split_rel(rel) else {
            continue;
        };
        let Ok(parent) = root_dir.dir(&above) else {
            root.entries.remove(rel);
            continue;
        };
        let Ok(meta) = parent.stat(name) else {
            root.entries.remove(rel);
            continue;
        };
        match meta.kind {
            Kind::File => {
                if let Ok(Some(sha256)) = hash_open_file(&parent, name) {
                    root.entries.insert(
                        rel.clone(),
                        SavedEntry {
                            kind: SavedKind::File {
                                meta,
                                sha256,
                                bytes: None,
                            },
                            seen_pass: 0,
                        },
                    );
                } else {
                    root.entries.remove(rel);
                }
            }
            Kind::Link => {
                if let Ok(target) = parent.read_link(name) {
                    root.entries.insert(
                        rel.clone(),
                        SavedEntry {
                            kind: SavedKind::Link {
                                stamp: meta.stamp,
                                target,
                            },
                            seen_pass: 0,
                        },
                    );
                } else {
                    root.entries.remove(rel);
                }
            }
            Kind::Dir | Kind::Special(_) => {
                root.entries.remove(rel);
            }
        }
    }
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
    fn restores_modified_deleted_and_created_frozen_files() {
        let dir = TempDir::new("basic");
        fs::create_dir_all(dir.0.join("tests/scratch")).expect("dirs");
        fs::write(dir.0.join("tests/spec.txt"), "original\n").expect("spec");
        fs::write(dir.0.join("tests/keep.txt"), "keep\n").expect("keep");
        fs::write(dir.0.join("tests/scratch/ok.txt"), "ok\n").expect("scratch");

        let work = work_for(&dir);
        let protected = Arc::new(
            Protected::git_only()
                .with_frozen_globs(["tests/**", "!tests/scratch/**"])
                .expect("globs"),
        );
        let mut watch = FrozenWatch::capture(
            &work,
            protected,
            FrozenMode::Restore,
            FrozenBounds::default(),
            None,
        )
        .expect("capture")
        .expect("active");

        assert_eq!(
            watch.check_and_restore().expect("clean"),
            FrozenVerdict::Clean,
            "untouched tree is clean"
        );

        fs::write(dir.0.join("tests/scratch/ok.txt"), "edited\n").expect("carveout edit");
        assert_eq!(
            watch.check_and_restore().expect("carveout clean"),
            FrozenVerdict::Clean,
            "carve-out edits stay untouched"
        );

        fs::write(dir.0.join("tests/spec.txt"), "hacked\n").expect("mutate");
        let verdict = watch.check_and_restore().expect("restore");
        assert_eq!(
            verdict.model_message().as_deref(),
            Some("the command changed tests/spec.txt; it was put back"),
            "single modified file names the path and says it was put back"
        );
        assert_eq!(
            fs::read_to_string(dir.0.join("tests/spec.txt")).expect("read"),
            "original\n",
            "modified bytes are restored"
        );
        assert_eq!(
            watch.check_and_restore().expect("clean after restore"),
            FrozenVerdict::Clean,
            "re-checking after restore sees updated stamp as clean"
        );

        fs::remove_file(dir.0.join("tests/keep.txt")).expect("delete");
        let verdict = watch.check_and_restore().expect("restore deleted");
        assert_eq!(
            verdict.model_message().as_deref(),
            Some("the command changed tests/keep.txt; it was put back")
        );
        assert_eq!(
            fs::read_to_string(dir.0.join("tests/keep.txt")).expect("read"),
            "keep\n",
            "deleted file is recreated with original bytes"
        );

        fs::create_dir_all(dir.0.join("tests/newdir")).expect("mkdir");
        fs::write(dir.0.join("tests/newdir/extra.txt"), "new\n").expect("create");
        let verdict = watch.check_and_restore().expect("remove created");
        assert_eq!(
            verdict.model_message().as_deref(),
            Some("the command created tests/newdir/extra.txt; it was removed")
        );
        assert!(
            !dir.0.join("tests/newdir/extra.txt").exists(),
            "created frozen file is removed"
        );
        assert!(
            !dir.0.join("tests/newdir").exists(),
            "newly created empty parent directory is removed"
        );
    }

    #[test]
    fn over_bound_refuses_in_restore_mode_and_succeeds_in_detect_only() {
        let dir = TempDir::new("bounds");
        fs::create_dir_all(dir.0.join("tests")).expect("dirs");
        fs::write(dir.0.join("tests/a.txt"), "1234567890").expect("a");
        fs::write(dir.0.join("tests/b.txt"), "1234567890").expect("b");

        let work = work_for(&dir);
        let protected = Arc::new(
            Protected::git_only()
                .with_frozen_globs(["tests/**"])
                .expect("globs"),
        );

        let tiny_files = FrozenBounds {
            max_files: 1,
            max_bytes: FROZEN_MAX_BYTES,
        };
        let err = FrozenWatch::capture(
            &work,
            Arc::clone(&protected),
            FrozenMode::Restore,
            tiny_files,
            None,
        )
        .expect_err("over file count refuses");
        assert!(
            matches!(err, FrozenWatchError::TooLarge { .. }),
            "expected TooLarge, got {err:?}"
        );
        assert!(
            err.to_string().contains("--freeze-detect-only"),
            "error names --freeze-detect-only: {err}"
        );

        let tiny_bytes = FrozenBounds {
            max_files: FROZEN_MAX_FILES,
            max_bytes: 15,
        };
        let err = FrozenWatch::capture(
            &work,
            Arc::clone(&protected),
            FrozenMode::Restore,
            tiny_bytes,
            None,
        )
        .expect_err("over byte cap refuses");
        assert!(matches!(err, FrozenWatchError::TooLarge { .. }));

        let mut watch =
            FrozenWatch::capture(&work, protected, FrozenMode::DetectOnly, tiny_files, None)
                .expect("detect-only succeeds past bounds")
                .expect("active");

        fs::write(dir.0.join("tests/a.txt"), "mutated").expect("mutate");
        let verdict = watch.check_and_restore().expect("detect");
        assert_eq!(
            verdict.model_message().as_deref(),
            Some("the command changed tests/a.txt (detect-only: not restored)")
        );
        assert_eq!(
            fs::read_to_string(dir.0.join("tests/a.txt")).expect("read"),
            "mutated",
            "detect-only does not rewrite bytes"
        );
        assert_eq!(
            watch.check_and_restore().expect("updated baseline"),
            FrozenVerdict::Clean,
            "already-reported change is not re-reported on next unrelated call"
        );
    }

    #[test]
    fn restore_replaces_symlink_or_directory_planted_over_frozen_file() {
        let dir = TempDir::new("replaced_kind");
        fs::create_dir_all(dir.0.join("tests")).expect("dirs");
        fs::write(dir.0.join("tests/spec.txt"), "orig\n").expect("spec");
        fs::write(dir.0.join("outside.txt"), "outside\n").expect("outside");

        let work = work_for(&dir);
        let protected = Arc::new(
            Protected::git_only()
                .with_frozen_globs(["tests/**"])
                .expect("globs"),
        );
        let mut watch = FrozenWatch::capture(
            &work,
            protected,
            FrozenMode::Restore,
            FrozenBounds::default(),
            None,
        )
        .expect("capture")
        .expect("active");

        fs::remove_file(dir.0.join("tests/spec.txt")).expect("rm");
        fs::create_dir_all(dir.0.join("tests/spec.txt/nested")).expect("dir over file");
        fs::write(dir.0.join("tests/spec.txt/nested/x"), "x").expect("nested");
        let verdict = watch.check_and_restore().expect("restore over dir");
        assert!(matches!(
            verdict,
            FrozenVerdict::Violated { restored: true, .. }
        ));
        assert_eq!(
            fs::read_to_string(dir.0.join("tests/spec.txt")).expect("read"),
            "orig\n"
        );

        #[cfg(unix)]
        {
            fs::remove_file(dir.0.join("tests/spec.txt")).expect("rm");
            std::os::unix::fs::symlink(dir.0.join("outside.txt"), dir.0.join("tests/spec.txt"))
                .expect("symlink");
            let verdict = watch.check_and_restore().expect("restore over symlink");
            assert!(matches!(
                verdict,
                FrozenVerdict::Violated { restored: true, .. }
            ));
            assert_eq!(
                fs::read_to_string(dir.0.join("tests/spec.txt")).expect("read"),
                "orig\n"
            );
            assert_eq!(
                fs::read_to_string(dir.0.join("outside.txt")).expect("outside intact"),
                "outside\n",
                "restoring over a symlink never touches the symlink's target"
            );
        }
    }

    #[test]
    fn restore_failure_is_returned_by_name_never_swallowed() {
        let parent = TempDir::new("restore_fail");
        let work_path = parent.0.join("work");
        fs::create_dir_all(work_path.join("tests")).expect("work");
        fs::write(work_path.join("tests/spec.txt"), "orig\n").expect("spec");

        let work = WorkFolder::new(std::slice::from_ref(&work_path)).expect("work folder");
        let protected = Arc::new(
            Protected::git_only()
                .with_frozen_globs(["tests/**"])
                .expect("globs"),
        );
        let mut watch = FrozenWatch::capture(
            &work,
            protected,
            FrozenMode::Restore,
            FrozenBounds::default(),
            None,
        )
        .expect("capture")
        .expect("active");

        fs::remove_dir_all(&work_path).expect("remove work");
        fs::write(&work_path, "not a directory").expect("file over work");
        let err = watch
            .check_and_restore()
            .expect_err("unrestorable root must error");
        assert!(
            err.to_string().starts_with("frozen_restore_failed: "),
            "named error: {err}"
        );
    }

    #[test]
    fn refresh_approved_keeps_person_approved_write() {
        let dir = TempDir::new("refresh");
        fs::create_dir_all(dir.0.join("tests")).expect("dirs");
        fs::write(dir.0.join("tests/spec.txt"), "v1\n").expect("spec");

        let work = work_for(&dir);
        let protected = Arc::new(
            Protected::git_only()
                .with_frozen_globs(["tests/**"])
                .expect("globs"),
        );
        let mut watch = FrozenWatch::capture(
            &work,
            protected,
            FrozenMode::Restore,
            FrozenBounds::default(),
            None,
        )
        .expect("capture")
        .expect("active");

        let approved = work.resolve_for_write("tests/spec.txt").expect("resolve");
        fs::write(dir.0.join("tests/spec.txt"), "v2-approved\n").expect("approved write");
        watch.refresh_approved(&[approved]).expect("refresh");
        assert_eq!(
            watch.check_and_restore().expect("clean"),
            FrozenVerdict::Clean,
            "approved write is now the baseline"
        );

        fs::write(dir.0.join("tests/spec.txt"), "v3-unapproved\n").expect("unapproved");
        let verdict = watch.check_and_restore().expect("restore to v2");
        assert!(matches!(
            verdict,
            FrozenVerdict::Violated { restored: true, .. }
        ));
        assert_eq!(
            fs::read_to_string(dir.0.join("tests/spec.txt")).expect("read"),
            "v2-approved\n",
            "later unapproved change restores back to the person-approved version"
        );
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
        let t0 = Instant::now();
        let mut watch = FrozenWatch::capture(
            &work,
            protected,
            FrozenMode::Restore,
            FrozenBounds::default(),
            None,
        )
        .expect("capture")
        .expect("active");
        let capture_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let mut samples = Vec::with_capacity(5);
        for _ in 0..5 {
            let start = Instant::now();
            let verdict = watch.check_and_restore().expect("check");
            assert_eq!(verdict, FrozenVerdict::Clean);
            samples.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        samples.sort_by(f64::total_cmp);
        let median_ms = samples.get(samples.len() / 2).copied().unwrap_or(0.0);
        println!(
            "frozen_watch 10,000 files: capture={capture_ms:.2} ms, per-call check median={median_ms:.2} ms (samples={samples:?})"
        );
    }
}
