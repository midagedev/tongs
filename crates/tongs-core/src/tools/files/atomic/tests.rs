//! The directory syncs of an atomic write: which directories are synced, in what order against the rename, and what a
//! failed one leaves. The sync a write takes is handed in (`atomic_write_synced`) and returns `Durable`, which only the
//! real `sync_dir` makes, so the recording sync below hands on the real one.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use super::{SYNC_OP, Written, atomic_write_synced};
use crate::store::dir::durable::sync_dir;
use crate::tools::error::ToolError;
use crate::tools::support::blocking;
use crate::workfolder::WorkFolder;

struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tongs-atomic-{what}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("a scratch folder");
        Self(fs::canonicalize(&dir).expect("the folder resolves"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// What the file system held at the moment a directory was synced.
#[derive(Debug, PartialEq, Eq)]
struct Seen {
    synced: PathBuf,
    /// The target's bytes then, when it was there.
    target: Option<Vec<u8>>,
    /// Whether a temporary file of the write was still there.
    temp_left: bool,
}

/// Writes `bytes` to `rel` under `scratch` with a recording sync that hands on the real one, and returns the result with
/// what each sync saw. `fail_at` makes the sync of that directory (a path under `scratch`) fail instead.
async fn write_recording(
    scratch: &Scratch,
    rel: &str,
    bytes: &'static [u8],
    cancel: &CancellationToken,
    fail_at: Option<PathBuf>,
) -> (Result<Written, ToolError>, Vec<Seen>) {
    let work = WorkFolder::new([&scratch.0]).expect("grant the folder");
    let target = scratch.0.join(rel);
    let rel = rel.to_owned();
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let record = Arc::clone(&seen);
    let written = blocking(cancel, move |stop| {
        let path = work.resolve(&rel)?;
        atomic_write_synced(&path, bytes, stop, |dir: &Path| {
            let temp_left = fs::read_dir(target.parent().expect("a parent"))
                .expect("the target's folder is readable")
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().contains(".tongs-"));
            record.lock().expect("the record").push(Seen {
                synced: dir.to_path_buf(),
                target: fs::read(&target).ok(),
                temp_left,
            });
            if fail_at.as_deref() == Some(dir) {
                return Err(io::Error::other("the disk refused the sync"));
            }
            sync_dir(dir)
        })
    })
    .await;
    let seen = std::mem::take(&mut *seen.lock().expect("the record"));
    (written, seen)
}

#[tokio::test]
async fn the_folder_is_synced_after_the_rename_with_the_new_bytes_in_place_and_no_temporary_file() {
    let scratch = Scratch::new("order");
    let (created, seen) =
        write_recording(&scratch, "a.txt", b"first", &CancellationToken::new(), None).await;
    assert_eq!(
        created.expect("a created file"),
        Written::Created,
        "a name that was not there is created"
    );
    assert_eq!(
        seen,
        [Seen {
            synced: scratch.0.clone(),
            target: Some(b"first".to_vec()),
            temp_left: false,
        }],
        "the folder is synced once, after the rename: the new bytes are at the name and the temporary file is gone"
    );

    let (replaced, seen) = write_recording(
        &scratch,
        "a.txt",
        b"second",
        &CancellationToken::new(),
        None,
    )
    .await;
    assert_eq!(
        replaced.expect("a replaced file"),
        Written::Replaced,
        "a name that was there is replaced"
    );
    assert_eq!(
        seen,
        [Seen {
            synced: scratch.0.clone(),
            target: Some(b"second".to_vec()),
            temp_left: false,
        }],
        "replacing a file syncs its folder after the rename, as creating one does"
    );
}

#[tokio::test]
async fn a_folder_the_write_made_has_its_own_name_synced_in_the_folder_above_it() {
    let scratch = Scratch::new("made");
    fs::create_dir(scratch.0.join("kept")).expect("a folder that is there already");
    let (written, seen) = write_recording(
        &scratch,
        "kept/new/deeper/a.txt",
        b"x",
        &CancellationToken::new(),
        None,
    )
    .await;
    assert_eq!(
        written.expect("a created file"),
        Written::Created,
        "the file is new, in folders that were not there"
    );
    let synced: Vec<&Path> = seen.iter().map(|seen| seen.synced.as_path()).collect();
    assert_eq!(
        synced,
        [
            scratch.0.join("kept/new/deeper").as_path(),
            scratch.0.join("kept/new").as_path(),
            scratch.0.join("kept").as_path(),
        ],
        "the file's name is synced in its folder, then each folder made is synced in the one that holds it, up to the first folder that was there before"
    );
    assert!(
        seen.iter()
            .all(|seen| seen.target.as_deref() == Some(b"x".as_slice()) && !seen.temp_left),
        "every sync comes after the rename: {seen:?}"
    );
}

#[tokio::test]
async fn a_failed_folder_sync_is_named_and_the_file_it_followed_stays_replaced() {
    let scratch = Scratch::new("failed");
    fs::write(scratch.0.join("a.txt"), b"old").expect("an old file");
    let (written, seen) = write_recording(
        &scratch,
        "a.txt",
        b"new",
        &CancellationToken::new(),
        Some(scratch.0.clone()),
    )
    .await;
    match written {
        Err(ToolError::Io { op, path, kind }) => {
            assert_eq!(op, SYNC_OP, "the step that failed is named, not `write`");
            assert!(path.ends_with("a.txt"), "the file is named: {path}");
            assert_eq!(kind, io::ErrorKind::Other, "the sync's own kind is kept");
        }
        other => panic!("a failed folder sync is ToolError::Io with the sync's op: {other:?}"),
    }
    assert_eq!(seen.len(), 1, "the first failure ends the syncs");
    assert_eq!(
        fs::read(scratch.0.join("a.txt")).expect("the target"),
        b"new",
        "the rename had happened: the error says the name may not survive a crash, not that nothing was written"
    );
}

#[tokio::test]
async fn a_write_that_is_cancelled_before_it_starts_syncs_nothing() {
    let scratch = Scratch::new("cancelled");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let (written, seen) = write_recording(&scratch, "a.txt", b"x", &cancel, None).await;
    assert!(
        matches!(written, Err(ToolError::Cancelled { .. })),
        "a cancelled call ends as cancelled: {written:?}"
    );
    assert!(seen.is_empty(), "nothing was renamed, so nothing is synced");
    assert!(
        !scratch.0.join("a.txt").exists(),
        "the target is untouched at a cancel before the rename"
    );
}
