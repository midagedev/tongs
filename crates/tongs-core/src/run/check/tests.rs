use std::collections::BTreeMap;

use super::{NotChecked, RETURNS, Record, StopCheck};
use crate::tools::{By, CheckRecord, Concluded, ContentDigest};

fn record(changes: &[(usize, &str)], checks: &[usize]) -> Record {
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
        last_check_before_person: None,
        checks_since_person: checks.to_vec(),
        person: usize::MAX,
        syntax: BTreeMap::new(),
        last_ran: None,
        path_len: 0,
        pending_calls: BTreeMap::new(),
    }
}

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
    let mut record = record(&[], &[]);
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
fn each_outcome_gives_a_person_lines_that_say_what_they_are() {
    let line = "`just test`: exit 0 in 4.0 s".to_owned();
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
            lines: vec!["`just test`: exit 1 in 4.0 s".to_owned()]
        }
        .lines(),
        [format!(
            "checked: `just test`: exit 1 in 4.0 s (handed back to the model, 1 of {RETURNS})"
        )]
    );
    assert_eq!(
        StopCheck::Failing {
            lines: vec!["`just test`: exit 1 in 4.0 s".to_owned()]
        }
        .lines(),
        ["failing: `just test`: exit 1 in 4.0 s"]
    );
    assert_eq!(
        StopCheck::NotChecked {
            why: NotChecked::Failed("the work folder could not be read".to_owned())
        }
        .lines(),
        ["not checked: the work folder could not be read"]
    );
}
