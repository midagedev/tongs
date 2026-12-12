//! The directory syncs of an atomic write: which directories are synced, in what order against the rename, and what a
//! failed one leaves. The sync a write takes is handed in (`atomic_write_synced`) and returns `Durable`, which only the
//! real `sync_dir` makes, so the recording sync below hands on the real one.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tokio_util::sync::CancellationToken;

use super::{SYNC_OP, Written, atomic_write_synced};
use crate::tools::error::ToolError;
use crate::tools::support::blocking;
use crate::workfolder::beneath::Dir;
use crate::workfolder::{WorkFolder, WorkFolderError};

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
        atomic_write_synced(&path, bytes, stop, |dir: &Dir| {
            let temp_left = fs::read_dir(target.parent().expect("a parent"))
                .expect("the target's folder is readable")
                .filter_map(Result::ok)
                .any(|entry| entry.file_name().to_string_lossy().contains(".tongs-"));
            record.lock().expect("the record").push(Seen {
                synced: dir.path().to_path_buf(),
                target: fs::read(&target).ok(),
                temp_left,
            });
            if fail_at.as_deref() == Some(dir.path()) {
                return Err(io::Error::other("the disk refused the sync"));
            }
            dir.sync()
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

/// A work folder `root` with a real folder `d` in it, and a sibling `outside` folder, under one temporary folder.
#[cfg(unix)]
struct Swapping {
    top: PathBuf,
    root: PathBuf,
    outside: PathBuf,
}

#[cfg(unix)]
impl Swapping {
    fn new(what: &str) -> Self {
        let top = std::env::temp_dir().join(format!("tongs-swap-{what}-{}", std::process::id()));
        fs::remove_dir_all(&top).ok();
        fs::create_dir_all(top.join("root/d")).expect("the work folder and a folder in it");
        fs::create_dir_all(top.join("outside")).expect("the folder outside");
        let top = fs::canonicalize(&top).expect("the folder resolves");
        Self {
            root: top.join("root"),
            outside: top.join("outside"),
            top,
        }
    }

    /// What the folder outside holds.
    fn outside(&self) -> Vec<String> {
        fs::read_dir(&self.outside)
            .expect("the folder outside")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect()
    }
}

#[cfg(unix)]
impl Drop for Swapping {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.top).ok();
    }
}

/// The write the work-folder limit exists for: the path is resolved, the folder that holds it is swapped for a link to
/// a folder outside, and the write is made with the path it already had. The swap is made between two statements, so
/// the test names no timing. The write is refused as a path that changed, and nothing is created outside.
#[cfg(unix)]
#[tokio::test]
async fn a_write_below_a_folder_swapped_for_a_link_after_the_resolve_is_refused_and_creates_nothing_outside()
 {
    let swapping = Swapping::new("write");
    let work = WorkFolder::new([&swapping.root]).expect("grant the folder");
    let planned = work.resolve("d/a.txt").expect("inside the folder");
    let deeper = work
        .resolve("d/new/deeper.txt")
        .expect("inside, folders not made yet");
    fs::rename(swapping.root.join("d"), swapping.root.join("d.moved"))
        .expect("move the folder aside");
    std::os::unix::fs::symlink(&swapping.outside, swapping.root.join("d"))
        .expect("a link in its place");
    for path in [planned, deeper] {
        let written = blocking(&CancellationToken::new(), move |stop| {
            super::atomic_write(&path, b"escaped", stop)
        })
        .await;
        assert!(
            matches!(
                written,
                Err(ToolError::WorkFolder(WorkFolderError::Changed { .. }))
            ),
            "the write is refused as a path that changed, not carried out through the link: {written:?}"
        );
    }
    assert_eq!(
        swapping.outside(),
        Vec::<String>::new(),
        "nothing was created in the folder outside, neither the file, a temporary file nor a folder"
    );
}

/// How long the stress below swaps and writes, in seconds.
// PIN(2026-12-12): design value, not measured: long enough for tens of thousands of swaps, short enough to run by hand.
#[cfg(target_os = "linux")]
const STRESS_SECONDS: u64 = 10;

/// The race itself, as it was found: a thread exchanges a folder and a link to a folder outside (`renameat2` with
/// `RENAME_EXCHANGE`, one atomic step) over and over while writers resolve a path below the folder and write it, as a
/// `write` call does. Every file that appears outside is an escape. Run by hand on Linux: `cargo test -p tongs-core
/// --lib stress -- --ignored --nocapture`; it takes `STRESS_SECONDS`. macOS has no `renameat2`, so there it is not run.
#[cfg(target_os = "linux")]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "runs for several seconds: the swap race, by hand (docs/design.md section 7.4)"]
async fn stress_a_swapper_and_writers_for_some_seconds_leave_nothing_outside_the_folder() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use rustix::fs::{CWD, RenameFlags, renameat_with};

    let swapping = Swapping::new("stress");
    std::os::unix::fs::symlink(&swapping.outside, swapping.root.join("lnk")).expect("the link");
    let work = WorkFolder::new([&swapping.root]).expect("grant the folder");
    let stop = Arc::new(AtomicBool::new(false));
    let (attempts, refused, swaps) = (
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
        Arc::new(AtomicUsize::new(0)),
    );
    let swapper = {
        let (stop, swaps) = (Arc::clone(&stop), Arc::clone(&swaps));
        let (d, lnk) = (swapping.root.join("d"), swapping.root.join("lnk"));
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                // `d` and `lnk` trade places in one step: a folder where a link was, and the link where the folder was.
                renameat_with(CWD, &d, CWD, &lnk, RenameFlags::EXCHANGE)
                    .expect("exchange the two names");
                swaps.fetch_add(1, Ordering::Relaxed);
            }
        })
    };
    let mut writers = Vec::new();
    for writer in 0..4 {
        let (work, stop) = (work.clone(), Arc::clone(&stop));
        let (attempts, refused) = (Arc::clone(&attempts), Arc::clone(&refused));
        writers.push(tokio::spawn(async move {
            let name = format!("d/w{writer}.txt");
            while !stop.load(Ordering::Relaxed) {
                let (work, name) = (work.clone(), name.clone());
                // The resolve and the use are two steps, as a tool's plan and its run are: the swap lands between.
                let written = blocking(&CancellationToken::new(), move |stop| {
                    let path = work.resolve(&name)?;
                    super::atomic_write(&path, b"x", stop)
                })
                .await;
                attempts.fetch_add(1, Ordering::Relaxed);
                if written.is_err() {
                    refused.fetch_add(1, Ordering::Relaxed);
                }
            }
        }));
    }
    tokio::time::sleep(Duration::from_secs(STRESS_SECONDS)).await;
    stop.store(true, Ordering::Relaxed);
    for writer in writers {
        writer.await.expect("a writer ends");
    }
    swapper.join().expect("the swapper ends");
    let outside = swapping.outside();
    eprintln!(
        "stress: {} swaps, {} writes tried, {} refused, {} files outside",
        swaps.load(Ordering::Relaxed),
        attempts.load(Ordering::Relaxed),
        refused.load(Ordering::Relaxed),
        outside.len(),
    );
    assert!(
        swaps.load(Ordering::Relaxed) > 1000 && attempts.load(Ordering::Relaxed) > 1000,
        "the race ran: the swapper and the writers both made thousands of steps"
    );
    assert_eq!(
        outside,
        Vec::<String>::new(),
        "no write landed outside the folder"
    );
}
