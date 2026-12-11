//! The wide-folder row on real folders: a work folder that is home (by name or through a link), one below it, and the
//! root of a volume.

use tongs_core::tools::{AllPermit, ModeSeat};
use tongs_core::workfolder::WorkFolder;

use super::wide_folder as row_for;
use crate::app::tests::dir::TempDir;

/// The row of a chat that has a mode, which is every chat but `--no-tools`.
fn wide_folder(work: &WorkFolder, home: Option<&str>) -> Option<String> {
    row_for(work, home, Some(&ModeSeat::new(AllPermit::Withheld)))
}

fn work_at(path: &std::path::Path) -> WorkFolder {
    WorkFolder::new([path]).expect("a folder to grant")
}

fn text(path: &std::path::Path) -> String {
    path.to_str().expect("a UTF-8 path").to_owned()
}

#[test]
fn a_work_folder_that_is_the_home_folder_says_so_and_one_below_it_or_elsewhere_does_not() {
    let home = TempDir::new("home");
    let below = home.path().join("project");
    std::fs::create_dir(&below).expect("a folder below home");
    let elsewhere = TempDir::new("elsewhere");

    let row = wide_folder(&work_at(home.path()), Some(&text(home.path())));
    assert!(
        row.as_deref().is_some_and(
            |row| row.starts_with("work_folder_is_home: ") && row.contains("mode edits")
        ),
        "{row:?}"
    );
    assert_eq!(
        wide_folder(&work_at(&below), Some(&text(home.path()))),
        None,
        "a project folder inside home is what the person means to work in"
    );
    assert_eq!(
        wide_folder(&work_at(elsewhere.path()), Some(&text(home.path()))),
        None
    );
    assert_eq!(
        wide_folder(&work_at(home.path()), None),
        None,
        "with no home folder named there is nothing to compare"
    );
}

#[cfg(unix)]
#[test]
fn a_link_to_the_home_folder_is_the_home_folder() {
    let home = TempDir::new("home");
    let links = TempDir::new("links");
    let link = links.path().join("h");
    std::os::unix::fs::symlink(home.path(), &link).expect("a link");
    let row = wide_folder(&work_at(&link), Some(&text(home.path())));
    assert!(
        row.as_deref()
            .is_some_and(|row| row.starts_with("work_folder_is_home: ")),
        "{row:?}"
    );
    // And the other way round: `$HOME` is the link and the work folder is the folder it leads to.
    let row = wide_folder(&work_at(home.path()), Some(&text(&link)));
    assert!(
        row.as_deref()
            .is_some_and(|row| row.starts_with("work_folder_is_home: ")),
        "{row:?}"
    );
}

#[cfg(unix)]
#[test]
fn the_root_of_a_volume_says_so_whether_or_not_it_is_home() {
    let root = WorkFolder::new(["/"]).expect("the root can be granted");
    for home in [None, Some("/"), Some("/home/x")] {
        let row = wide_folder(&root, home);
        assert!(
            row.as_deref()
                .is_some_and(|row| row.starts_with("work_folder_is_root: ")),
            "{home:?}: {row:?}"
        );
    }
}

#[test]
fn a_chat_with_no_mode_says_nothing_of_a_wide_folder_because_the_row_is_about_mode_edits() {
    // Review F6, 2026-12-11: with `--no-tools` the row spoke of mode edits in a chat that has none.
    let home = TempDir::new("home");
    assert_eq!(
        row_for(&work_at(home.path()), Some(&text(home.path())), None),
        None,
        "the home folder, with no mode"
    );
    #[cfg(unix)]
    assert_eq!(
        row_for(
            &WorkFolder::new(["/"]).expect("the root can be granted"),
            None,
            None
        ),
        None,
        "the root of a volume, with no mode"
    );
}
