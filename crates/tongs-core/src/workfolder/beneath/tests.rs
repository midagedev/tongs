#![cfg(unix)]
//! `Dir` on Unix: a name below a held directory is opened with nothing followed, at every place a link can stand, by both
//! walks (the one `openat2` call Linux makes and the component walk macOS makes, which a test runs on Linux too), and a
//! swap between the resolve and the use is a refusal. Every swap here happens between two statements of the test, so
//! nothing depends on timing.

use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::symlink;
use std::path::PathBuf;

use super::{Dir, Kind, link_in_the_way};
use crate::workfolder::WorkFolder;

/// A temporary folder with a work folder `root` and a sibling `outside` that holds a file no tool may reach.
struct Scratch {
    top: PathBuf,
    root: PathBuf,
    outside: PathBuf,
}

impl Scratch {
    fn new(what: &str) -> Self {
        let top = std::env::temp_dir().join(format!("tongs-beneath-{what}-{}", std::process::id()));
        fs::remove_dir_all(&top).ok();
        fs::create_dir_all(top.join("root/real")).expect("the work folder");
        fs::create_dir_all(top.join("outside")).expect("the folder outside");
        let top = fs::canonicalize(&top).expect("the folder resolves");
        fs::write(top.join("root/real/file.txt"), "inside").expect("a file inside");
        fs::write(top.join("outside/secret.txt"), "secret").expect("a file outside");
        Self {
            root: top.join("root"),
            outside: top.join("outside"),
            top,
        }
    }

    /// The work folder, held open, by the walk `by_component` says.
    fn dir(&self, by_component: bool) -> Dir {
        let dir = Dir::root(self.root.to_str().expect("a UTF-8 path")).expect("the root opens");
        if by_component {
            dir.by_component()
        } else {
            dir
        }
    }

    /// Replaces the directory `name` in the work folder by a link to the folder outside, keeping the directory as
    /// `name.moved`: what a process that swaps them does between a check and a use.
    fn swap_for_a_link(&self, name: &str) {
        fs::rename(
            self.root.join(name),
            self.root.join(format!("{name}.moved")),
        )
        .expect("move the directory aside");
        symlink(&self.outside, self.root.join(name)).expect("a link in its place");
    }

    fn outside_names(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(&self.outside)
            .expect("the folder outside")
            .map(|entry| {
                entry
                    .expect("an entry")
                    .file_name()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        names.sort();
        names
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.top).ok();
    }
}

/// Runs `check` with each walk: the single `openat2` where there is one, and the walk by component.
fn on_both_walks(check: impl Fn(bool)) {
    check(false);
    check(true);
}

fn read(mut file: fs::File) -> String {
    let mut text = String::new();
    file.read_to_string(&mut text).expect("the file reads");
    text
}

#[test]
fn a_name_that_could_leave_the_directory_is_refused_by_every_method() {
    let scratch = Scratch::new("names");
    on_both_walks(|by_component| {
        let dir = scratch.dir(by_component);
        for bad in ["..", ".", "", "a/b", "/etc", "a\0b"] {
            let refused = |result: io::Result<()>, what: &str| {
                let error = result.expect_err(what);
                assert_eq!(
                    error.kind(),
                    io::ErrorKind::InvalidInput,
                    "{what} with {bad:?} is refused before any system call"
                );
            };
            refused(dir.dir(&[bad]).map(drop), "dir");
            refused(dir.dir(&["real", bad]).map(drop), "dir below");
            refused(dir.open(&[bad]).map(drop), "open");
            refused(dir.create_new(bad).map(drop), "create_new");
            refused(dir.make_dirs(&[bad]).map(drop), "make_dirs");
            refused(dir.stat(bad).map(drop), "stat");
            refused(dir.remove_file(bad), "remove_file");
            refused(dir.rename(bad, &dir, "x"), "rename from");
            refused(dir.rename("real", &dir, bad), "rename to");
        }
        assert_eq!(
            Dir::root("root/relative")
                .expect_err("a relative root")
                .kind(),
            io::ErrorKind::InvalidInput,
            "a root is an absolute path"
        );
    });
    assert_eq!(
        scratch.outside_names(),
        ["secret.txt"],
        "nothing was made outside"
    );
}

#[test]
fn a_link_is_refused_in_every_position_and_its_target_is_never_read() {
    let scratch = Scratch::new("links");
    symlink(&scratch.outside, scratch.root.join("out")).expect("a link to the folder outside");
    symlink("real/file.txt", scratch.root.join("inside")).expect("a link to a file inside");
    symlink("chain2", scratch.root.join("chain1")).expect("the first link of a chain");
    symlink(&scratch.outside, scratch.root.join("chain2")).expect("the last link of a chain");
    symlink("nowhere", scratch.root.join("dangling")).expect("a link to nothing");
    symlink(&scratch.outside, scratch.root.join("real/deep")).expect("a link below a folder");
    on_both_walks(|by_component| {
        let dir = scratch.dir(by_component);
        for (names, what) in [
            (&["out"][..], "a link to a folder, as the folder"),
            (
                &["out", "secret.txt"][..],
                "a link in the middle of a name list",
            ),
            (
                &["inside"][..],
                "a link to a file inside the root: the resolver follows it, this does not",
            ),
            (&["chain1"][..], "the first link of a chain"),
            (&["chain1", "secret.txt"][..], "a chain in the middle"),
            (&["dangling"][..], "a link to nothing"),
            (&["real", "deep"][..], "a link below a folder"),
            (
                &["real", "deep", "secret.txt"][..],
                "a link below a folder, in the middle",
            ),
        ] {
            let opened = dir.open(names).map(read);
            let error = opened.expect_err(what);
            assert!(
                link_in_the_way(&error),
                "{what}: a refusal that names a link, not {error:?} (by_component {by_component})"
            );
            if names.last() != Some(&"secret.txt") {
                let as_dir = dir.dir(names).map(drop).expect_err(what);
                assert!(
                    link_in_the_way(&as_dir),
                    "{what}, as a directory: {as_dir:?}"
                );
            }
        }
        assert_eq!(
            dir.stat("out")
                .expect("a link is stat'd, not followed")
                .kind,
            Kind::Link,
            "stat does not follow"
        );
        assert_eq!(
            read(dir.open(&["real", "file.txt"]).expect("a plain file")),
            "inside"
        );
    });
    assert_eq!(
        scratch.outside_names(),
        ["secret.txt"],
        "nothing was made outside"
    );
}

#[test]
fn a_root_whose_own_path_holds_a_link_is_refused() {
    let scratch = Scratch::new("rootlink");
    let via = scratch.top.join("via");
    symlink(&scratch.root, &via).expect("a link to the root");
    let error =
        Dir::root(via.to_str().expect("a UTF-8 path")).expect_err("a link in the root's path");
    assert!(link_in_the_way(&error), "{error:?}");
    let through = scratch.top.join("via/real");
    let error =
        Dir::root(through.to_str().expect("a UTF-8 path")).expect_err("a link above the root");
    assert!(link_in_the_way(&error), "{error:?}");
}

#[test]
fn a_directory_swapped_for_a_link_after_the_resolve_is_refused_and_nothing_outside_changes() {
    on_both_walks(|by_component| {
        let scratch = Scratch::new(if by_component { "swap-c" } else { "swap-f" });
        let work = WorkFolder::new([&scratch.root]).expect("grant the folder");
        let path = work.resolve("real/file.txt").expect("inside, and there");
        let stale = work
            .resolve("real/new/deeper.txt")
            .expect("inside, not made yet");
        assert_eq!(
            path.below(),
            ["real", "file.txt"],
            "the resolver's list of names"
        );
        // The directory is swapped for a link to the folder outside: after the check, before the use.
        scratch.swap_for_a_link("real");
        // Each use below starts from the root and opens by descriptor; the walk the path takes is the one under test.
        let dir = |p: &crate::workfolder::WorkPath| {
            let root = p.root_dir().expect("the root opens");
            if by_component {
                root.by_component()
            } else {
                root
            }
        };
        let error = dir(&path)
            .open(&path.names())
            .map(drop)
            .expect_err("a swapped folder");
        assert!(link_in_the_way(&error), "a read: {error:?}");
        let error = dir(&stale)
            .dir(&stale.names())
            .map(drop)
            .expect_err("a swapped folder");
        assert!(link_in_the_way(&error), "a directory: {error:?}");
        let (above, name) = stale.split().expect("a name below the root");
        let error = dir(&stale)
            .make_dirs(&above)
            .map(drop)
            .expect_err("a swapped folder");
        assert!(
            link_in_the_way(&error),
            "making the folders above {name}: {error:?}"
        );
        let held = dir(&path);
        let error = held
            .dir(&["real"])
            .and_then(|real| real.create_new("planted.txt").map(drop))
            .expect_err("a swapped folder");
        assert!(link_in_the_way(&error), "a creation: {error:?}");
        assert_eq!(
            scratch.outside_names(),
            ["secret.txt"],
            "nothing was created outside the folder (by_component {by_component})"
        );
        assert_eq!(
            fs::read_to_string(scratch.outside.join("secret.txt")).expect("the secret"),
            "secret"
        );
    });
}

#[test]
fn a_held_directory_is_the_directory_and_not_the_name_it_was_opened_by() {
    on_both_walks(|by_component| {
        let scratch = Scratch::new(if by_component { "held-c" } else { "held-f" });
        let dir = scratch.dir(by_component);
        let held = dir.dir(&["real"]).expect("the folder opens");
        scratch.swap_for_a_link("real");
        let mut file = held
            .create_new("late.txt")
            .expect("created in the held folder");
        file.write_all(b"x").expect("written");
        held.rename("late.txt", &held, "later.txt")
            .expect("renamed in the held folder");
        assert!(
            scratch.root.join("real.moved/later.txt").is_file(),
            "the held directory is the one that was moved aside, whatever the name now leads to"
        );
        assert_eq!(
            scratch.outside_names(),
            ["secret.txt"],
            "nothing reached the folder the name now leads to (by_component {by_component})"
        );
    });
}

#[test]
fn a_link_inside_the_root_that_points_inside_still_resolves_and_opens_by_the_list_the_resolver_gives()
 {
    let scratch = Scratch::new("inside");
    symlink("real", scratch.root.join("short")).expect("a link to a folder inside");
    symlink(&scratch.outside, scratch.root.join("out")).expect("a link to the folder outside");
    let work = WorkFolder::new([&scratch.root]).expect("grant the folder");
    let path = work
        .resolve("short/file.txt")
        .expect("a link that stays inside");
    assert_eq!(
        path.below(),
        ["real", "file.txt"],
        "the list has no link in it"
    );
    assert_eq!(read(path.open_file().expect("it opens")), "inside");
    let refused = work
        .resolve("out/secret.txt")
        .expect_err("a link that leaves the folder");
    assert_eq!(
        refused.name(),
        "outside_work_folder",
        "the early refusal is the resolver's"
    );
}

#[test]
fn a_folder_made_is_named_with_the_folders_it_was_made_in_deepest_first() {
    on_both_walks(|by_component| {
        let scratch = Scratch::new(if by_component { "made-c" } else { "made-f" });
        let dir = scratch.dir(by_component);
        let made = dir
            .make_dirs(&["real", "b", "c"])
            .expect("two folders made");
        assert_eq!(
            made.dir.path(),
            scratch.root.join("real/b/c"),
            "the deepest"
        );
        let above: Vec<PathBuf> = made
            .above
            .iter()
            .map(|dir| dir.path().to_path_buf())
            .collect();
        assert_eq!(
            above,
            [scratch.root.join("real/b"), scratch.root.join("real")],
            "the folder each was made in, deepest first, up to the one that was there"
        );
        let again = dir
            .make_dirs(&["real", "b", "c"])
            .expect("all there already");
        assert!(
            again.above.is_empty(),
            "a folder that is there is not made again"
        );
    });
}

#[test]
fn a_listing_names_what_each_entry_is_and_never_dot_entries() {
    let scratch = Scratch::new("list");
    symlink(&scratch.outside, scratch.root.join("out")).expect("a link");
    fs::write(scratch.root.join("plain.txt"), "x").expect("a file");
    on_both_walks(|by_component| {
        let mut seen: Vec<(String, Kind)> = scratch
            .dir(by_component)
            .entries()
            .expect("the folder lists")
            .map(|entry| {
                let entry = entry.expect("an entry");
                (entry.name.to_string_lossy().into_owned(), entry.kind)
            })
            .collect();
        seen.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            seen,
            [
                ("out".to_owned(), Kind::Link),
                ("plain.txt".to_owned(), Kind::File),
                ("real".to_owned(), Kind::Dir)
            ],
            "a link is listed as a link, and `.` and `..` are not listed"
        );
    });
}

#[test]
fn a_rename_between_two_held_folders_moves_the_name_and_stat_says_what_is_there() {
    let scratch = Scratch::new("rename");
    fs::create_dir(scratch.root.join("other")).expect("a second folder");
    on_both_walks(|by_component| {
        let dir = scratch.dir(by_component);
        let (from, to) = (
            dir.dir(&["real"]).expect("one"),
            dir.dir(&["other"]).expect("two"),
        );
        from.rename("file.txt", &to, "moved.txt").expect("moved");
        let meta = to.stat("moved.txt").expect("it is there");
        assert_eq!(
            (meta.kind, meta.len),
            (Kind::File, 6),
            "a file of six bytes"
        );
        assert_eq!(
            from.stat("file.txt").expect_err("it left").kind(),
            io::ErrorKind::NotFound
        );
        to.rename("moved.txt", &from, "file.txt")
            .expect("moved back");
        let error = from
            .create_new("file.txt")
            .expect_err("a name that is taken");
        assert_eq!(
            error.kind(),
            io::ErrorKind::AlreadyExists,
            "created exclusively"
        );
        from.create_new("scrap.txt").expect("a free name");
        from.remove_file("scrap.txt").expect("removed");
    });
}
