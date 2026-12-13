//! The due rule of a Command row (design §7.10): (a) a file tool changed a file the row's glob names, or (b) a `shell`
//! or MCP call ran, whatever the glob. Read from a record of the path, so a resumed session counts the same.

use std::collections::BTreeMap;

use crate::tools::ShellConfig;
use crate::units::Millis;

use super::{Due, Record, may_change_files};

fn row(name: &str, when: &str) -> crate::tools::StopChecks {
    crate::tools::StopChecks::none()
        .with(name, "true", when, ShellConfig::DEFAULT_TIMEOUT)
        .expect("a row")
}

/// A record with a ran call at `ran`, a check note at `checks`, and the person's last message at `person`.
fn record(ran: &[usize], checks: Vec<usize>, person: usize) -> Record {
    Record {
        changes: BTreeMap::new(),
        opened: BTreeMap::new(),
        last_check_before_person: None,
        checks_since_person: checks,
        person,
        syntax: BTreeMap::new(),
        last_ran: ran.iter().copied().max(),
        path_len: 0,
        pending_calls: BTreeMap::new(),
    }
}

#[test]
fn only_a_shell_call_and_an_mcp_call_may_change_files_where_the_journal_cannot_see() {
    assert!(may_change_files("shell"), "a command of the model's");
    assert!(
        may_change_files("mcp__files__write"),
        "a tool of an MCP server, by its registered name"
    );
    for seen in [
        "read",
        "list",
        "grep",
        "write",
        "edit",
        "move",
        "page",
        "remember",
        "forget",
        "tell",
        "mcp",
        "mcp_",
        "shell_env",
        "",
    ] {
        assert!(
            !may_change_files(seen),
            "{seen}: its changes are on the path, or it changes no file"
        );
    }
}

#[test]
fn a_shell_or_mcp_call_that_ran_after_the_last_check_makes_every_row_due_whatever_its_glob() {
    let checks = crate::tools::StopChecks::none()
        .with("build", "true", "src/**", ShellConfig::DEFAULT_TIMEOUT)
        .and_then(|all| all.with("lint", "true", "*.md", Millis::new(1000)))
        .expect("rows");
    let places = BTreeMap::new();
    let due: Vec<String> = record(&[4], vec![], 9)
        .commands_due(&places, &checks)
        .into_iter()
        .map(|due| match due {
            Due::Command(spec) => spec.name().to_owned(),
            Due::Page(_) => "a page".to_owned(),
        })
        .collect();
    assert_eq!(
        due,
        ["build", "lint"],
        "rule (b) consults no glob, and keeps the file's order"
    );
}

#[test]
fn a_call_from_before_the_last_check_or_of_an_earlier_turn_of_the_person_s_makes_no_row_due() {
    let checks = row("build", "src/**");
    // The call ran at 2 and the check note stands at 5: the row ran after the call.
    assert!(
        record(&[2], vec![5], 9)
            .commands_due(&BTreeMap::new(), &checks)
            .is_empty()
    );
    // No call at all.
    assert!(
        record(&[], vec![], 9)
            .commands_due(&BTreeMap::new(), &checks)
            .is_empty()
    );
    // A check of the person's earlier turn is the marker; a call after it is due again.
    assert_eq!(
        record(&[7], vec![5], 6)
            .commands_due(&BTreeMap::new(), &checks)
            .len(),
        1,
        "the call is later than the last check before the person's message at 6"
    );
}
