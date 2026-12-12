//! The `stop_checks` key of the config file: each row read with its name, command, glob and timeout, the default, and every refusal with
//! the key it names.

use std::path::Path;

use tongs_core::tools::{ShellConfig, StopChecks};
use tongs_core::units::Millis;

use super::file::{File, STOP_CHECK};
use crate::config::Error;

fn parse(text: &str) -> Result<File, Error> {
    File::parse(text, Path::new("c.json"))
}

fn checks(text: &str) -> StopChecks {
    parse(text)
        .unwrap_or_else(|error| panic!("{error}"))
        .stop_checks
}

/// The table's names, commands and timeouts, in the file's order.
fn rows(checks: &StopChecks) -> Vec<(String, String, Millis)> {
    checks
        .rows()
        .map(|row| {
            (
                row.name().to_owned(),
                row.command().to_owned(),
                row.timeout(),
            )
        })
        .collect()
}

const ONE: &str = r#"{ "name": "build", "command": "cargo check", "when": "**/*.rs" }"#;

#[test]
fn each_row_is_read_with_its_name_its_command_its_glob_and_its_timeout() {
    let read = checks(&format!(
        r#"{{ "stop_checks": [ {ONE}, {{ "name": "test", "command": "cargo test", "when": "src/**", "timeout": 300 }} ] }}"#
    ));
    assert_eq!(
        rows(&read),
        [
            (
                "build".to_owned(),
                "cargo check".to_owned(),
                ShellConfig::DEFAULT_TIMEOUT
            ),
            (
                "test".to_owned(),
                "cargo test".to_owned(),
                Millis::new(300_000)
            )
        ]
    );
    let wanted = StopChecks::none()
        .with(
            "build",
            "cargo check",
            "**/*.rs",
            ShellConfig::DEFAULT_TIMEOUT,
        )
        .and_then(|all| all.with("test", "cargo test", "src/**", Millis::new(300_000)))
        .expect("the same rows");
    assert_eq!(read, wanted, "the file's rows are the table the core runs");
    assert!(!read.is_empty());
}

#[test]
fn a_row_without_a_timeout_gets_the_shell_s_default_and_no_key_is_no_row() {
    assert_eq!(
        rows(&checks(&format!(r#"{{ "stop_checks": [ {ONE} ] }}"#))),
        [(
            "build".to_owned(),
            "cargo check".to_owned(),
            ShellConfig::DEFAULT_TIMEOUT
        )]
    );
    assert!(
        checks("{}").is_empty(),
        "a file that says nothing names none"
    );
    assert_eq!(ShellConfig::DEFAULT_TIMEOUT, Millis::new(120_000));
    assert_eq!(ShellConfig::MAX_TIMEOUT, Millis::new(600_000));
}

#[test]
fn a_glob_names_the_files_of_a_row_and_the_shape_lists_the_four_keys() {
    let read = checks(&format!(r#"{{ "stop_checks": [ {ONE} ] }}"#));
    let row = read.rows().next().expect("the row");
    assert!(row.names("src/lib.rs"), "a file at any depth under a `**`");
    assert!(!row.names("docs/lib.md"), "another extension");
    let shape = STOP_CHECK.names();
    assert_eq!(shape, ["name", "command", "when", "timeout"]);
}

#[test]
fn every_refusal_names_the_key_s_path_and_what_is_wrong() {
    let row = |fields: &str| format!(r#"{{ "stop_checks": [ {fields} ] }}"#);
    for (text, key, word) in [
        (
            row(r#"{ "name": "", "command": "cargo check", "when": "**/*.rs" }"#),
            "stop_checks[0].name",
            "empty",
        ),
        (
            row(r#"{ "name": "build", "command": "  ", "when": "**/*.rs" }"#),
            "stop_checks[0].command",
            "empty",
        ),
        (
            row(r#"{ "name": "build", "command": "cargo check", "when": "" }"#),
            "stop_checks[0].when",
            "empty",
        ),
        (
            row(r#"{ "name": "my build", "command": "cargo check", "when": "**/*.rs" }"#),
            "stop_checks[0].name",
            "letters",
        ),
        (
            row(&format!(
                r#"{{ "name": "{}", "command": "cargo check", "when": "**/*.rs" }}"#,
                "n".repeat(33)
            )),
            "stop_checks[0].name",
            "letters",
        ),
        (
            row(r#"{ "name": "build", "command": "cargo check", "when": "[" }"#),
            "stop_checks[0].when",
            "glob",
        ),
        (
            row(r#"{ "name": "build", "command": "cargo check", "when": "!*.rs" }"#),
            "stop_checks[0].when",
            "!",
        ),
        (
            row(
                r#"{ "name": "build", "command": "cargo check", "when": "**/*.rs", "timeout": 601 }"#,
            ),
            "stop_checks[0].timeout",
            "600",
        ),
        (
            row(
                r#"{ "name": "build", "command": "cargo check", "when": "**/*.rs", "timeout": 0 }"#,
            ),
            "stop_checks[0].timeout",
            "1",
        ),
    ] {
        let error = parse(&text).expect_err("the file is refused");
        let Error::BadValue { key: at, why, .. } = &error else {
            panic!("{text}: {error:?}");
        };
        assert_eq!(at, key, "{text}");
        assert!(why.contains(word), "{text}: {why}");
    }
    let twice = format!(
        r#"{{ "stop_checks": [ {ONE}, {{ "name": "build", "command": "cargo test", "when": "src/**" }} ] }}"#
    );
    let Error::BadValue { key, why, .. } = parse(&twice).expect_err("a name twice") else {
        panic!("a name twice is refused");
    };
    assert_eq!(key, "stop_checks[1].name", "the second row is named");
    assert!(why.contains("twice"), "{why}");
}

#[test]
fn a_key_the_row_does_not_list_a_key_it_needs_and_a_wrong_type_are_refused_by_name() {
    let unknown = r#"{ "stop_checks": [ { "name": "build", "command": "cargo check", "when": "**/*.rs", "often": "**" } ] }"#;
    let Error::UnknownKey { key, shape, .. } = parse(unknown).expect_err("an unknown key") else {
        panic!("an unknown key is refused");
    };
    assert_eq!(key, "stop_checks[0].often");
    assert_eq!(shape.of, "a stop check");

    let missing = r#"{ "stop_checks": [ { "name": "build", "when": "**/*.rs" } ] }"#;
    let Error::MissingKey { key, .. } = parse(missing).expect_err("a missing key") else {
        panic!("a missing key is refused");
    };
    assert_eq!(key, "stop_checks[0].command");

    for (text, key, wanted) in [
        (
            r#"{ "stop_checks": { "build": "cargo check" } }"#,
            "stop_checks",
            "an array",
        ),
        (
            r#"{ "stop_checks": [ "cargo check" ] }"#,
            "stop_checks[0]",
            "an object",
        ),
        (
            r#"{ "stop_checks": [ { "name": "build", "command": "cargo check", "when": "**/*.rs", "timeout": "fast" } ] }"#,
            "stop_checks[0].timeout",
            "a whole number",
        ),
        (
            r#"{ "stop_checks": [ { "name": 1, "command": "cargo check", "when": "**/*.rs" } ] }"#,
            "stop_checks[0].name",
            "a string",
        ),
    ] {
        let error = parse(text).expect_err("a wrong type");
        let Error::WrongType {
            key: at,
            wanted: got,
            ..
        } = &error
        else {
            panic!("{text}: {error:?}");
        };
        assert_eq!((at.as_str(), *got), (key, wanted), "{text}");
    }
}
