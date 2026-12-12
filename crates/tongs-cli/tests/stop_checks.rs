#![cfg(test)]
//! `stop_checks` in the config file as the command reads it: `tongs config` lists each row and where the key came from,
//! and a row the file cannot use is refused by its key path before anything else is read.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;

use common::{DEADLINE, Ran, Res, Tmp, tongs};

/// `tongs config --config FILE` for a file of `text`.
async fn config(text: &str) -> Res<Ran> {
    let tmp = Tmp::new()?;
    let file = tmp.path().join("c.json");
    std::fs::write(&file, text)?;
    tongs(
        DEADLINE,
        &[
            OsStr::new("config"),
            OsStr::new("--config"),
            file.as_os_str(),
        ],
        &[],
    )
    .await
}

/// The line of the report that starts with `key `.
fn line<'a>(ran: &'a Ran, key: &str) -> Option<&'a str> {
    let start = format!("{key} ");
    ran.lines()
        .iter()
        .find(|line| line.starts_with(&start))
        .copied()
}

const TWO_ROWS: &str = r#"{
  "stop_checks": [
    { "name": "build", "command": "cargo check", "when": "**/*.rs" },
    { "name": "test", "command": "cargo test", "when": "src/**", "timeout": 300 }
  ]
}"#;

#[tokio::test]
async fn tongs_config_lists_each_stop_check_and_where_the_key_came_from() -> Res<()> {
    let ran = config(TWO_ROWS).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        line(&ran, "stop_checks"),
        Some(
            "stop_checks build=cargo check after **/*.rs; 120 s,test=cargo test after src/**; 300 s"
        ),
        "{}",
        ran.stdout
    );
    assert_eq!(
        line(&ran, "stop_checks_source"),
        Some("stop_checks_source stop_checks")
    );
    Ok(())
}

#[tokio::test]
async fn tongs_config_says_nothing_set_the_stop_checks_when_the_file_names_none() -> Res<()> {
    let ran = config("{}").await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(line(&ran, "stop_checks"), Some("stop_checks -"));
    assert_eq!(
        line(&ran, "stop_checks_source"),
        Some("stop_checks_source -")
    );
    Ok(())
}

#[tokio::test]
async fn a_stop_check_row_the_file_cannot_use_is_refused_by_its_key_path() -> Res<()> {
    for (row, key) in [
        (
            r#"{ "name": "build", "command": "cargo check", "when": "**/*.rs", "timeout": 601 }"#,
            "stop_checks[0].timeout",
        ),
        (
            r#"{ "name": "my build", "command": "cargo check", "when": "**/*.rs" }"#,
            "stop_checks[0].name",
        ),
        (
            r#"{ "name": "build", "command": "cargo check", "when": "**/*.rs", "timout": 3 }"#,
            "stop_checks[0].timout",
        ),
        (
            r#"{ "name": "build", "when": "**/*.rs" }"#,
            "stop_checks[0].command",
        ),
    ] {
        let ran = config(&format!(r#"{{ "stop_checks": [ {row} ] }}"#)).await?;
        assert_eq!(ran.code, Some(78), "{key}: stderr: {}", ran.stderr);
        assert_eq!(ran.stdout, "", "nothing is printed for a refused file");
        assert!(
            ran.stderr.contains(key),
            "{key}: the refusal names the key's path: {}",
            ran.stderr
        );
    }
    Ok(())
}
