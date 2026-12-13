//! The walk's reading of a folder that cannot be read: the start folder fails it, a folder below it fails it or is
//! counted, by what the caller chose. The folder is made unreadable by removing it between the walk's visit of its name
//! and its descent into it, so the test holds for every user (a permission mode does not stop a superuser).
//!
//! And the bounds of a bounded walk: how many names one directory is read for, how many set-aside names it is read
//! through, that the stop flag is read at each name, and that a walk asked for no sizes reads none.

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::{Budget, Cut, Flow, Found, Kind, Size, Walker};
use crate::tools::error::ToolError;
use crate::tools::support::blocking;
use crate::workfolder::WorkFolder;
use crate::workfolder::beneath::Dir;

struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("tongs-tree-walk-{what}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        for file in ["a/x.txt", "gone/y.txt", "z.txt"] {
            let path = dir.join(file);
            fs::create_dir_all(path.parent().expect("a parent")).expect("a folder");
            fs::write(path, "1").expect("a file");
        }
        Self(fs::canonicalize(&dir).expect("the folder resolves"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// Walks `scratch` and removes `gone` when its name is visited. Returns the names visited, what the walk left out and
/// how it ended.
async fn walk_with_a_vanishing_folder(
    scratch: &Scratch,
    skip: bool,
) -> (Vec<String>, usize, Result<Flow, ToolError>) {
    let work = WorkFolder::new([&scratch.0]).expect("grant the folder");
    let root = scratch.0.clone();
    blocking(&CancellationToken::new(), move |stop| {
        let start = work.resolve(".")?;
        let walker = Walker::new(&start, stop);
        let mut walker = if skip {
            walker.skipping_unreadable()
        } else {
            walker
        };
        let mut seen = Vec::new();
        let held = start.open_dir().expect("the start folder opens");
        let ended = walker.walk(&Arc::new(held), 5, &mut |found: Found| {
            if found.rel == "gone" {
                fs::remove_dir_all(root.join("gone")).expect("remove the folder");
            }
            seen.push(found.rel);
            Flow::Continue
        });
        Ok((seen, walker.left.unreadable, ended))
    })
    .await
    .expect("the blocking section")
}

#[tokio::test]
async fn a_folder_below_the_start_that_cannot_be_read_fails_the_walk_unless_the_walk_skips_it() {
    let scratch = Scratch::new("fail");
    let (seen, unreadable, ended) = walk_with_a_vanishing_folder(&scratch, false).await;
    assert!(
        ended.is_err(),
        "the default walk ends with the error: {ended:?}"
    );
    assert_eq!(seen, ["a", "a/x.txt", "gone"], "it stopped at the folder");
    assert_eq!(unreadable, 0, "and counted nothing");
}

#[tokio::test]
async fn a_walk_that_skips_counts_the_folder_and_visits_what_follows_it() {
    let scratch = Scratch::new("skip");
    let (seen, unreadable, ended) = walk_with_a_vanishing_folder(&scratch, true).await;
    assert!(matches!(ended, Ok(Flow::Continue)), "{ended:?}");
    assert_eq!(
        seen,
        ["a", "a/x.txt", "gone", "z.txt"],
        "the walk went on to the next name"
    );
    assert_eq!(unreadable, 1, "the folder is counted");
}

#[tokio::test]
async fn the_start_folder_that_cannot_be_read_fails_even_a_walk_that_skips() {
    let scratch = Scratch::new("start");
    let work = WorkFolder::new([&scratch.0]).expect("grant the folder");
    let root = scratch.0.clone();
    let result = blocking(&CancellationToken::new(), move |stop| {
        let start = work.resolve(".")?;
        fs::remove_dir_all(&root).expect("remove the start folder");
        let mut walker = Walker::new(&start, stop).skipping_unreadable();
        // The start folder is opened by the caller, which hands the walk a held directory: its failure is the failure.
        let held = start.open_dir().map_err(|error| ToolError::Io {
            op: "list",
            path: ".".to_owned(),
            kind: error.kind(),
        })?;
        walker.walk(&Arc::new(held), 5, &mut |_: Found| Flow::Continue)
    })
    .await;
    assert!(
        matches!(result, Err(ToolError::Io { .. })),
        "a list of nothing is not an empty list: {result:?}"
    );
}

/// A folder of `files` files named `f0000`, `f0001`, … and, when `ignored` is more than none, as many `.tmp` files that a
/// `.gitignore` hides.
struct Crowded(PathBuf);

impl Crowded {
    fn new(what: &str, files: usize, ignored: usize) -> Self {
        let dir =
            std::env::temp_dir().join(format!("tongs-tree-crowd-{what}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("a folder");
        for at in 0..files {
            fs::write(dir.join(format!("f{at:04}")), "1").expect("a file");
        }
        for at in 0..ignored {
            fs::write(dir.join(format!("i{at:04}.tmp")), "1").expect("a file");
        }
        if ignored > 0 {
            fs::write(dir.join(".gitignore"), "*.tmp\n").expect("the rules");
        }
        Self(fs::canonicalize(&dir).expect("the folder resolves"))
    }
}

impl Drop for Crowded {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// Runs `work` on a blocking section whose stop flag has `fired` or not, on a walk of `crowd`'s folder.
async fn on_walker<T: Send + 'static>(
    crowd: &Crowded,
    fired: bool,
    work: impl FnOnce(Walker<'_>, &Dir) -> T + Send + 'static,
) -> T {
    let granted = WorkFolder::new([&crowd.0]).expect("grant the folder");
    let token = CancellationToken::new();
    if fired {
        token.cancel();
    }
    blocking(&token, move |stop| {
        let start = granted.resolve(".")?;
        let dir = start.open_dir().expect("the folder opens");
        Ok(work(Walker::new(&start, stop), &dir))
    })
    .await
    .expect("the blocking section")
}

#[tokio::test]
async fn a_directory_is_read_only_as_far_as_the_walk_can_still_visit_it() {
    let crowd = Crowded::new("room", 200, 0);
    let kept = on_walker(&crowd, false, |walker, dir| {
        let mut bounded = walker.bounded(Budget {
            entries: 4,
            set_aside: 100,
        });
        bounded.read_sorted(dir).expect("the folder reads").len()
    })
    .await;
    assert_eq!(
        kept, 5,
        "four to visit and one more to show that the list is cut: 5 of 200 names are kept"
    );
    let whole = on_walker(&crowd, false, |mut walker, dir| {
        walker.read_sorted(dir).expect("the folder reads").len()
    })
    .await;
    assert_eq!(whole, 200, "a walk with no bound reads the directory whole");
}

#[tokio::test]
async fn a_walk_cut_in_a_crowded_directory_hands_on_the_entries_it_may_and_says_it_is_cut() {
    let crowd = Crowded::new("cut", 200, 0);
    let (seen, cut) = on_walker(&crowd, false, |walker, dir| {
        let mut bounded = walker.bounded(Budget {
            entries: 4,
            set_aside: 100,
        });
        let mut seen = Vec::new();
        let ended = bounded.walk(
            &Arc::new(dir.dup().expect("dup dir")),
            3,
            &mut |found: Found| {
                seen.push(found.rel);
                Flow::Continue
            },
        );
        assert!(matches!(ended, Ok(Flow::Stop)), "{ended:?}");
        (seen, bounded.cut)
    })
    .await;
    assert_eq!(
        seen.len(),
        4,
        "the bound is the number of entries handed on"
    );
    assert!(
        seen.windows(2).all(|pair| pair[0] < pair[1]),
        "the ones kept are in byte order whichever 4 of the 200 the system returned first: {seen:?}"
    );
    assert_eq!(cut, Cut::AtEntries);
}

#[tokio::test]
async fn names_set_aside_are_counted_against_a_bound_of_their_own_and_reading_stops_at_it() {
    let crowd = Crowded::new("aside", 3, 300);
    let (left, cut, kept) = on_walker(&crowd, false, |walker, dir| {
        let mut bounded = walker.bounded(Budget {
            entries: 1000,
            set_aside: 10,
        });
        let kept = bounded.read_sorted(dir).expect("the folder reads").len();
        (bounded.left.ignored, bounded.cut, kept)
    })
    .await;
    assert_eq!(
        left, 11,
        "reading stopped at the name that went over the bound of 10, not after all 300"
    );
    assert_eq!(cut, Cut::AtSetAside);
    assert!(kept <= 3, "what was read before it is kept: {kept}");
    let (left, cut) = on_walker(&crowd, false, |walker, dir| {
        let mut unbounded = walker;
        unbounded.read_sorted(dir).expect("the folder reads");
        (unbounded.left.ignored, unbounded.cut)
    })
    .await;
    assert_eq!(
        (left, cut),
        (300, Cut::Whole),
        "with no bound every ignored name is counted and the walk is whole"
    );
}

#[tokio::test]
async fn the_stop_flag_is_read_at_every_name_of_a_directory_not_only_between_directories() {
    let crowd = Crowded::new("stop", 50, 0);
    let ended = on_walker(&crowd, true, |mut walker, dir| walker.read_sorted(dir)).await;
    assert!(
        matches!(ended, Err(ToolError::Cancelled { .. })),
        "a flag that fired ends the read of the directory itself: {ended:?}"
    );
}

#[tokio::test]
async fn a_walk_asked_for_no_sizes_reads_none_and_a_default_walk_reads_each() {
    let crowd = Crowded::new("sizes", 3, 0);
    let skipped = on_walker(&crowd, false, |walker, dir| {
        let mut skipping = walker.without_sizes();
        skipping
            .read_sorted(dir)
            .expect("the folder reads")
            .into_iter()
            .map(|(_, kind)| kind)
            .collect::<Vec<Kind>>()
    })
    .await;
    assert_eq!(
        skipped,
        [Kind::File(Size::Unread); 3],
        "the entry's own file type answers and no size is read"
    );
    let sized = on_walker(&crowd, false, |mut walker, dir| {
        walker
            .read_sorted(dir)
            .expect("the folder reads")
            .into_iter()
            .map(|(_, kind)| kind)
            .collect::<Vec<Kind>>()
    })
    .await;
    assert_eq!(
        sized,
        [Kind::File(Size::Bytes(1)); 3],
        "the default walk reads each file's size"
    );
}

#[tokio::test]
async fn tongsignore_hides_extra_files_and_can_negate_gitignore_at_the_same_depth() {
    let crowd = Crowded::new("tongsignore", 0, 0);
    let root = &crowd.0;
    fs::write(root.join("keep.rs"), "fn main() {}\n").expect("write keep.rs");
    fs::write(root.join("secret.env"), "TOKEN=1\n").expect("write secret.env");
    fs::write(root.join("ignored.log"), "noise\n").expect("write ignored.log");
    fs::write(root.join("wanted.log"), "keep me\n").expect("write wanted.log");
    fs::write(root.join(".gitignore"), "*.log\n").expect("write .gitignore");
    fs::write(root.join(".tongsignore"), "*.env\n!wanted.log\n").expect("write .tongsignore");

    let names = on_walker(&crowd, false, |mut walker, dir| {
        walker
            .read_sorted(dir)
            .expect("read sorted dir")
            .into_iter()
            .map(|(name, _)| name)
            .collect::<Vec<String>>()
    })
    .await;

    assert!(
        names.iter().any(|n| n == "keep.rs"),
        "regular file remains visible: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "secret.env"),
        ".tongsignore hides *.env files: {names:?}"
    );
    assert!(
        !names.iter().any(|n| n == "ignored.log"),
        ".gitignore still hides unmatched *.log files: {names:?}"
    );
    assert!(
        names.iter().any(|n| n == "wanted.log"),
        ".tongsignore negation !wanted.log overrides .gitignore at the same depth: {names:?}"
    );
}
