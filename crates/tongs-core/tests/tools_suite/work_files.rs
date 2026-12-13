//! The list of the work folder's files the `@` mention offers: the shared walk, bounded, with every omission counted.

use std::fs;

use tokio_util::sync::CancellationToken;
use tongs_core::tools::{Reach, ToolError, WalkBounds, WorkFiles, list_work_files};
use tongs_core::workfolder::WorkFolder;

use crate::support::TempDir;

const WIDE: WalkBounds = WalkBounds {
    entries: 1000,
    depth: 12,
    set_aside: 1000,
};

async fn walked(dir: &TempDir, bounds: WalkBounds) -> WorkFiles {
    let work = WorkFolder::new([dir.path()]).expect("grant the folder");
    list_work_files(&work, bounds, &CancellationToken::new())
        .await
        .expect("the walk")
}

#[tokio::test]
async fn files_come_back_in_byte_order_folder_by_folder_with_no_folder_and_no_git_in_them() {
    let dir = TempDir::new("wf_order");
    dir.file("b.txt", "1");
    dir.file("a/z.rs", "1");
    dir.file("a/B.rs", "1");
    dir.file("my notes/read me.md", "1");
    dir.file("문서/설명.md", "1");
    dir.file(".git/config", "1");
    dir.dir("empty");
    let found = walked(&dir, WIDE).await;
    assert_eq!(
        found.files,
        [
            "a/B.rs",
            "a/z.rs",
            "b.txt",
            "my notes/read me.md",
            "문서/설명.md"
        ],
        "paths below the start, `/`-separated, uppercase before lowercase (byte order), spaces and CJK as they are"
    );
    assert_eq!(found.reach, Reach::Whole);
    assert_eq!((found.not_utf8, found.links, found.unreadable), (0, 0, 0));
}

#[tokio::test]
async fn gitignore_rules_hide_names_and_a_deeper_file_overrides_a_shallower_one() {
    let dir = TempDir::new("wf_ignore");
    dir.file(".gitignore", "target/\n*.log\n");
    dir.file("keep.rs", "1");
    dir.file("target/out.o", "1");
    dir.file("a.log", "1");
    dir.file("sub/.gitignore", "!debug.log\nskip.txt\n");
    dir.file("sub/debug.log", "1");
    dir.file("sub/skip.txt", "1");
    let found = walked(&dir, WIDE).await;
    assert_eq!(
        found.files,
        [".gitignore", "keep.rs", "sub/.gitignore", "sub/debug.log"],
        "the root's rules apply below it and the nested file's `!` brings one back"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_is_not_followed_not_listed_and_counted() {
    let outside = TempDir::new("wf_outside");
    outside.file("secret.txt", "1");
    let dir = TempDir::new("wf_links_listing");
    dir.file("real.txt", "1");
    dir.link("to_file", dir.join("real.txt"));
    dir.link("to_dir", outside.path());
    let found = walked(&dir, WIDE).await;
    assert_eq!(
        found.files,
        ["real.txt"],
        "a link to a folder is not entered and a link to a file is not a file of the folder"
    );
    assert_eq!(found.links, 2, "both links are counted");
    assert_eq!(found.not_utf8, 0, "and every name here is UTF-8");
}

// macOS file systems refuse a name that is not UTF-8 (`Illegal byte sequence` on create), so the case cannot be made
// there; the walk's handling of such a name is the same code on every Unix.
#[cfg(all(unix, not(target_os = "macos")))]
#[tokio::test]
async fn a_name_that_is_not_utf8_is_counted_and_not_listed() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = TempDir::new("wf_not_utf8");
    dir.file("real.txt", "1");
    fs::write(dir.path().join(OsStr::from_bytes(b"bad-\xff.txt")), "1")
        .expect("a name that is not UTF-8");
    let found = walked(&dir, WIDE).await;
    assert_eq!(found.files, ["real.txt"], "the name is not listed");
    assert_eq!(found.links, 0, "no link here");
    assert_eq!(found.not_utf8, 1, "the name that is not UTF-8 is counted");
}

#[tokio::test]
async fn the_entry_bound_stops_the_walk_and_says_the_list_is_cut() {
    let dir = TempDir::new("wf_entries");
    for name in ["a", "b", "c", "d", "e", "f"] {
        dir.file(&format!("{name}.txt"), "1");
    }
    let cut = walked(
        &dir,
        WalkBounds {
            entries: 4,
            depth: 12,
            set_aside: 1000,
        },
    )
    .await;
    // PIN(2026-12-11): this said `["a.txt", "b.txt", "c.txt", "d.txt"]`. A bounded walk reads a folder
    // only as far as it can still visit it (4 and one more of the 6 names, in the order the file system returns them), so
    // which four it holds is the file system's, not the byte order's; what stays pinned is the count, the byte order of
    // the four, and the cut. The new tree tests (`a_directory_is_read_only_as_far_as_the_walk_can_still_visit_it`) FAIL
    // when the folder is read whole.
    assert_eq!(cut.files.len(), 4, "four of the six");
    assert!(
        cut.files.windows(2).all(|pair| pair[0] < pair[1]),
        "in byte order, whichever four the directory gave first: {:?}",
        cut.files
    );
    assert_eq!(cut.reach, Reach::CutAtEntries);
    let exact = walked(
        &dir,
        WalkBounds {
            entries: 6,
            depth: 12,
            set_aside: 1000,
        },
    )
    .await;
    assert_eq!(exact.files.len(), 6, "a tree of exactly the bound is whole");
    assert_eq!(
        exact.reach,
        Reach::Whole,
        "the bound is crossed only by a seventh entry"
    );
}

#[tokio::test]
async fn the_depth_bound_leaves_a_folder_unentered_and_says_the_list_is_cut() {
    let dir = TempDir::new("wf_depth");
    dir.file("top.txt", "1");
    dir.file("a/mid.txt", "1");
    dir.file("a/b/deep.txt", "1");
    let two = walked(
        &dir,
        WalkBounds {
            entries: 1000,
            depth: 2,
            set_aside: 1000,
        },
    )
    .await;
    assert_eq!(
        two.files,
        ["a/mid.txt", "top.txt"],
        "two levels: a/b is a folder at the last level"
    );
    assert_eq!(two.reach, Reach::CutAtDepth);
    let three = walked(
        &dir,
        WalkBounds {
            entries: 1000,
            depth: 3,
            set_aside: 1000,
        },
    )
    .await;
    assert_eq!(three.files, ["a/b/deep.txt", "a/mid.txt", "top.txt"]);
    assert_eq!(
        three.reach,
        Reach::Whole,
        "no folder lies at the last level"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_folder_that_cannot_be_read_is_counted_and_the_rest_is_listed() {
    use std::os::unix::fs::PermissionsExt;

    struct Restore(std::path::PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755)).ok();
        }
    }

    let dir = TempDir::new("wf_unreadable");
    dir.file("ok/a.txt", "1");
    dir.file("locked/b.txt", "1");
    dir.file("z.txt", "1");
    let locked = dir.join("locked");
    let _restore = Restore(locked.clone());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).expect("chmod");
    if fs::read_dir(&locked).is_ok() {
        eprintln!(
            "skipped: this user reads a folder with no permission, so the failure cannot be made"
        );
        return;
    }
    let found = walked(&dir, WIDE).await;
    assert_eq!(
        found.files,
        ["ok/a.txt", "z.txt"],
        "the rest of the tree is listed"
    );
    assert_eq!(
        found.unreadable, 1,
        "the folder is counted, not dropped without a word"
    );
    assert_eq!(found.reach, Reach::Whole);
}

#[tokio::test]
async fn a_walk_whose_token_has_fired_ends_with_cancelled() {
    let dir = TempDir::new("wf_cancel");
    dir.file("a.txt", "1");
    let work = WorkFolder::new([dir.path()]).expect("grant the folder");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let result = list_work_files(&work, WIDE, &cancel).await;
    assert!(
        matches!(result, Err(ToolError::Cancelled { .. })),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_tree_of_ignored_names_past_the_set_aside_bound_says_the_list_is_cut_by_it() {
    let dir = TempDir::new("wf_set_aside");
    dir.file(".gitignore", "*.tmp\n");
    dir.file("keep.txt", "1");
    for at in 0..40 {
        dir.file(&format!("junk{at}.tmp"), "1");
    }
    let cut = walked(
        &dir,
        WalkBounds {
            entries: 1000,
            depth: 12,
            set_aside: 10,
        },
    )
    .await;
    assert_eq!(cut.reach, Reach::CutAtSetAside, "{cut:?}");
    let whole = walked(
        &dir,
        WalkBounds {
            entries: 1000,
            depth: 12,
            set_aside: 100,
        },
    )
    .await;
    assert_eq!(whole.reach, Reach::Whole);
    assert_eq!(
        whole.files,
        [".gitignore", "keep.txt"],
        "under the bound the ignored names are only left out"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_named_pipe_and_a_socket_are_counted_and_are_not_files_of_the_list() {
    use crate::support::make_pipe;

    let dir = TempDir::new("wf_special");
    dir.file("a.txt", "1");
    make_pipe(&dir.join("pipe"));
    let _bound =
        std::os::unix::net::UnixListener::bind(dir.join("sock")).expect("a socket is bound");
    let found = walked(&dir, WIDE).await;
    assert_eq!(
        found.files,
        ["a.txt"],
        "neither is offered as a file, and neither was opened"
    );
    assert_eq!(found.specials, 2, "each is counted, never dropped silently");
    assert_eq!(
        (found.not_utf8, found.links, found.unreadable),
        (0, 0, 0),
        "and neither is counted as a link or an unreadable folder"
    );
}
