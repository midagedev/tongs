//! Which pages are due, read from a record of changes, looks and checks; and the lines a check gives a person. The run
//! loop's side is in `tests/run_api/check.rs`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use super::{Due, NotChecked, PAGES, RETURNS, Record, StopCheck, is_page};
use crate::tools::{By, CheckRecord, Concluded, ContentDigest};
use crate::workfolder::{WorkFolder, WorkPath};

struct Scratch(PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tongs-check-{what}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(dir.join("site")).expect("a folder");
        for file in [
            "index.html",
            "b.html",
            "c.htm",
            "d.HTML",
            "site/index.html",
            "site/app.js",
            "notes.txt",
        ] {
            fs::write(dir.join(file), "x").expect("a file");
        }
        Self(fs::canonicalize(&dir).expect("the folder resolves"))
    }

    fn work(&self) -> WorkFolder {
        WorkFolder::new([&self.0]).expect("the work folder")
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).ok();
    }
}

/// The pages `record` makes due in `scratch`, as shown, every page taken to exist unless `gone` names it.
fn due(scratch: &Scratch, record: &Record, gone: &[&str]) -> Vec<String> {
    let work = scratch.work();
    let places: BTreeMap<String, WorkPath> = record
        .requested()
        .into_iter()
        .filter_map(|requested| Some((requested.clone(), work.resolve(&requested).ok()?)))
        .collect();
    record
        .due(&places, |page| !gone.contains(&page.shown()))
        .into_iter()
        .map(|due| match due {
            Due::Page(page) => page.shown().to_owned(),
            Due::Command(_) => panic!("no stop check of the command kind is configured here"),
        })
        .collect()
}

fn record(changes: &[(usize, &str)], opened: &[(usize, &str)], checks: &[usize]) -> Record {
    let latest = |list: &[(usize, &str)]| {
        let mut map = BTreeMap::new();
        for &(at, path) in list {
            let entry = map.entry(path.to_owned()).or_insert(at);
            if at > *entry {
                *entry = at;
            }
        }
        map
    };
    Record {
        changes: latest(changes),
        opened: latest(opened),
        last_check_before_person: None,
        checks_since_person: checks.to_vec(),
        person: usize::MAX,
        syntax: BTreeMap::new(),
        last_ran: None,
        path_len: 0,
        pending_calls: BTreeMap::new(),
    }
}

/// A syntax check's record of `path` by `by`, with `open` findings left.
fn checked(path: &str, by: By, open: u32) -> CheckRecord {
    CheckRecord {
        path: path.to_owned(),
        by,
        concluded: if open == 0 {
            Concluded::Clean
        } else {
            Concluded::Found
        },
        open,
        new: open,
        skipped: None,
        digest: ContentDigest::of(path.as_bytes()),
    }
}

#[test]
fn each_file_whose_last_syntax_check_left_findings_open_is_named_once_by_its_last_record() {
    let mut record = record(&[], &[], &[]);
    for check in [
        checked("site/app.js", By::Scan, 1),
        checked("main.py", By::Parser("python compile".to_owned()), 2),
        checked("data.json", By::Json, 1),
        checked("data.json", By::Json, 0),
        checked("site/app.js", By::Parser("node --check".to_owned()), 3),
        checked("style.css", By::Scan, 0),
    ] {
        record.syntax.insert(check.path.clone(), check);
    }
    assert_eq!(
        record.open_findings(),
        vec![
            "main.py: 2 findings open at its last syntax check (python compile)".to_owned(),
            "site/app.js: 3 findings open at its last syntax check (node --check)".to_owned(),
        ],
        "a file fixed by its last write is not named, and a file is named by its last check alone"
    );
    let update = checked("main.py", By::Scan, 1);
    record.syntax.insert(update.path.clone(), update);
    assert_eq!(
        record.open_findings()[0],
        "main.py: 1 finding open at its last syntax check (balance scan)"
    );
}

#[test]
fn a_page_changed_and_not_looked_at_since_is_due() {
    let scratch = Scratch::new("changed");
    assert_eq!(
        due(&scratch, &record(&[(2, "index.html")], &[], &[]), &[]),
        ["index.html"]
    );
    assert_eq!(
        due(
            &scratch,
            &record(&[(2, "index.html")], &[(4, "index.html")], &[]),
            &[]
        ),
        Vec::<String>::new(),
        "the model's own look after the change"
    );
    assert_eq!(
        due(&scratch, &record(&[(2, "index.html")], &[], &[5]), &[]),
        Vec::<String>::new(),
        "a check after the change"
    );
    assert_eq!(
        due(
            &scratch,
            &record(
                &[(2, "index.html"), (6, "index.html")],
                &[(4, "index.html")],
                &[]
            ),
            &[]
        ),
        ["index.html"],
        "a change after the look"
    );
}

#[test]
fn a_check_that_handed_findings_back_in_this_turn_does_not_count_as_a_look() {
    let scratch = Scratch::new("returned");
    let mut returned = record(&[(2, "index.html")], &[], &[5]);
    returned.person = 1;
    assert_eq!(returned.returns(), 1);
    assert_eq!(
        due(&scratch, &returned, &[]),
        ["index.html"],
        "the findings still stand"
    );
    returned.person = 6;
    assert_eq!(returned.returns(), 0);
    assert_eq!(
        due(&scratch, &returned, &[]),
        Vec::<String>::new(),
        "a check of an earlier turn of the person's is a look"
    );
}

#[test]
fn a_change_beside_or_below_a_page_makes_it_due_again() {
    let scratch = Scratch::new("beside");
    let changed = record(
        &[(2, "site/index.html"), (6, "site/app.js")],
        &[(4, "site/index.html")],
        &[],
    );
    assert_eq!(
        due(&scratch, &changed, &[]),
        ["site/index.html"],
        "its script changed after the look"
    );
    let elsewhere = record(
        &[(2, "site/index.html"), (6, "notes.txt")],
        &[(4, "site/index.html")],
        &[],
    );
    assert_eq!(
        due(&scratch, &elsewhere, &[]),
        Vec::<String>::new(),
        "a file outside its folder"
    );
    assert_eq!(
        due(
            &scratch,
            &record(&[(2, "notes.txt"), (3, "site/app.js")], &[], &[]),
            &[]
        ),
        Vec::<String>::new(),
        "no page was changed"
    );
}

#[test]
fn the_most_recently_changed_pages_come_first_and_at_most_three() {
    let scratch = Scratch::new("order");
    let many = record(
        &[
            (1, "index.html"),
            (2, "b.html"),
            (3, "c.htm"),
            (4, "d.HTML"),
            (5, "site/index.html"),
        ],
        &[],
        &[],
    );
    assert_eq!(
        due(&scratch, &many, &[]),
        ["site/index.html", "d.HTML", "c.htm"]
    );
    assert_eq!(PAGES, 3);
    assert_eq!(
        due(&scratch, &many, &["site/index.html", "d.HTML"]),
        ["c.htm", "b.html", "index.html"],
        "a page gone is not opened"
    );
}

#[test]
fn a_page_is_named_by_its_extension_whatever_its_case() {
    for page in ["a.html", "a.htm", "a.HTML", "dir/a.Htm"] {
        assert!(is_page(Path::new(page)), "{page}");
    }
    for other in ["a.js", "a.html.txt", "html", "a.xhtml"] {
        assert!(!is_page(Path::new(other)), "{other}");
    }
}

#[test]
fn each_outcome_gives_a_person_lines_that_say_what_they_are() {
    let line =
        "world.html opened in Chrome 160 headless: no errors, 240 frames in 4.0 s".to_owned();
    assert_eq!(
        StopCheck::Clean {
            lines: vec![line.clone()]
        }
        .lines(),
        [format!("checked: {line}")]
    );
    assert_eq!(
        StopCheck::Returned {
            nth: 1,
            lines: vec!["world.html opened in Chrome 160 headless: 1 error".to_owned()]
        }
        .lines(),
        [format!(
            "checked: world.html opened in Chrome 160 headless: 1 error (handed back to the model, 1 of {RETURNS})"
        )]
    );
    assert_eq!(
        StopCheck::Failing {
            lines: vec!["world.html opened in Chrome 160 headless: 1 error".to_owned()]
        }
        .lines(),
        ["failing: world.html opened in Chrome 160 headless: 1 error"]
    );
    assert_eq!(
        StopCheck::NotChecked {
            pages: vec!["a.html".to_owned(), "b.html".to_owned()],
            why: NotChecked::Off
        }
        .lines(),
        ["not checked: a.html, b.html: the page check is off"]
    );
    assert_eq!(
        StopCheck::NotChecked {
            pages: Vec::new(),
            why: NotChecked::Failed("the work folder could not be read".to_owned())
        }
        .lines(),
        ["not checked: the work folder could not be read"]
    );
}
