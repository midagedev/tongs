//! Every refusal of the config file: the text a person reads, the exit code a script reads, and that none quotes a
//! value of the file.

use std::io;
use std::path::PathBuf;

use super::{EditRefused, Error};
use crate::config::file::{ENGINE, Name, TOP};
use crate::config::path::Named;
use crate::config::resolve::Pick;
use crate::exit::Exit;

fn path() -> PathBuf {
    PathBuf::from("/c/config.json")
}

fn names(list: &[&str]) -> Vec<Name> {
    list.iter()
        .map(|name| Name::new(name).unwrap_or_else(|why| panic!("{name}: {why}")))
        .collect()
}

fn json_error() -> serde_json::Error {
    serde_json::from_str::<serde_json::Value>("{").unwrap_err()
}

fn edit_key_refusal() -> Error {
    Error::EditRefused(EditRefused::Key {
        key: "engines.glm.contxt".to_owned(),
        why: "is not a key of an engine".to_owned(),
        next: "closest: engines.glm.context (`tongs config --help` lists every key)".to_owned(),
    })
}

/// One value of every variant, with the exit code each gives.
fn table() -> Vec<(Error, Exit)> {
    let unreadable = |named| Error::Unreadable {
        path: path(),
        named,
        error: io::Error::from(io::ErrorKind::NotFound),
    };
    let mut table = vec![
        (unreadable(Named::Flag), Exit::Config),
        (unreadable(Named::Variable), Exit::Config),
        (unreadable(Named::Platform), Exit::Config),
        (
            Error::NotUtf8 {
                path: path(),
                valid_up_to: 4,
            },
            Exit::Config,
        ),
        (
            Error::Json {
                path: path(),
                error: json_error(),
            },
            Exit::Config,
        ),
        (
            Error::UnknownKey {
                path: path(),
                key: "engines.a.apikey".to_owned(),
                shape: &ENGINE,
            },
            Exit::Config,
        ),
        (
            Error::MissingKey {
                path: path(),
                key: "mcpServers.f.command".to_owned(),
            },
            Exit::Config,
        ),
        (
            Error::WrongType {
                path: path(),
                key: "theme".to_owned(),
                wanted: "a string",
                found: "a number",
            },
            Exit::Config,
        ),
        (
            Error::BadValue {
                path: path(),
                key: "theme".to_owned(),
                why: "is empty",
            },
            Exit::Config,
        ),
        (
            Error::UnknownEngine {
                path: path(),
                name: "x".to_owned(),
                known: names(&["a", "b"]),
                pick: Pick::Flag,
            },
            Exit::Config,
        ),
        (
            Error::UnknownEngine {
                path: path(),
                name: "x".to_owned(),
                known: Vec::new(),
                pick: Pick::Default,
            },
            Exit::Config,
        ),
        (
            Error::NoFile {
                place: Some(path()),
                engine: "x".to_owned(),
            },
            Exit::Config,
        ),
        (
            Error::NoFile {
                place: None,
                engine: "x".to_owned(),
            },
            Exit::Config,
        ),
        (Error::Exists { path: path() }, Exit::Config),
        (
            Error::Write {
                path: path(),
                error: io::Error::from(io::ErrorKind::PermissionDenied),
            },
            Exit::CantCreate,
        ),
        (Error::EndpointNotUnicode, Exit::Usage),
    ];
    table.push((edit_key_refusal(), Exit::Usage));
    // The variables that hold a value that is none of the words they take.
    table.extend(
        [
            Error::BadReducedMotion {
                value: "maybe".into(),
            },
            Error::BadAskBudget {
                value: "maybe".into(),
            },
            Error::BadKeyboardProbe {
                value: "maybe".into(),
            },
            Error::BadBrowserGpu {
                value: "maybe".into(),
            },
        ]
        .map(|error| (error, Exit::Config)),
    );
    table
}

#[test]
fn every_refusal_gives_the_exit_code_the_design_table_names() {
    for (error, want) in table() {
        assert_eq!(error.exit(), want, "{error}");
    }
}

#[test]
fn every_refusal_reads_name_what_dash_next_step_on_one_line() {
    for (error, _) in table() {
        let text = error.to_string();
        let (name, rest) = text.split_once(": ").unwrap_or_default();
        assert!(
            !name.is_empty()
                && name.bytes().all(|byte| {
                    byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'
                }),
            "a snake-case name first: {text}"
        );
        assert!(rest.contains(" — "), "a next step after a dash: {text}");
        assert!(!text.contains('\n'), "one line: {text}");
    }
}

#[test]
fn an_unreadable_file_says_which_rule_named_it_and_what_to_check() {
    let text = |named| {
        Error::Unreadable {
            path: path(),
            named,
            error: io::Error::from(io::ErrorKind::NotFound),
        }
        .to_string()
    };
    assert!(
        text(Named::Flag).starts_with("config_unreadable: cannot read /c/config.json: ")
            && text(Named::Flag).ends_with("check the path given to --config"),
        "{}",
        text(Named::Flag)
    );
    assert!(
        text(Named::Variable).ends_with("check $TONGS_CONFIG, or unset it"),
        "{}",
        text(Named::Variable)
    );
    assert!(
        text(Named::Platform).ends_with("check the file's permissions, or move it away"),
        "{}",
        text(Named::Platform)
    );
}

#[test]
fn an_unknown_key_lists_the_keys_of_its_place() {
    let engine = Error::UnknownKey {
        path: path(),
        key: "engines.a.apikey".to_owned(),
        shape: &ENGINE,
    }
    .to_string();
    // RE-PIN(2026-12-12): the engine's keys grew `effort_field` and `effort_budgets`, after `effort_levels` in the key table's
    // order. FAIL-first: the first read `left: "... effort_levels, effort_field, effort_budgets, vision; ..."`.
    assert_eq!(
        engine,
        "config_unknown_key: /c/config.json: `engines.a.apikey` is not a key of an engine — its keys are endpoint, model, reuse, exclusive, key_env, context, compact_at, reasoning, effort, effort_levels, effort_field, effort_budgets, vision; remove it or fix its spelling"
    );
    let top = Error::UnknownKey {
        path: path(),
        key: "colour".to_owned(),
        shape: &TOP,
    }
    .to_string();
    assert!(
        top.contains("not a key of the file")
            // 2026-12-11 (permission modes): `permissions` is a top-level key now, listed between `mcpServers` and `theme`.
            // 2026-12-12: `system` is one too, listed between `permissions` and `theme`.
            // 2026-12-13: `language` is listed after `system`. Pre-edited with the key, no red run of the old expectation.
            && top.contains("default, engines, mcpServers, permissions, system, language, theme, reduced_motion"),
        "{top}"
    );
}

#[test]
fn an_unknown_engine_lists_the_engines_or_says_there_are_none() {
    let flag = Error::UnknownEngine {
        path: path(),
        name: "x".to_owned(),
        known: names(&["a", "b"]),
        pick: Pick::Flag,
    }
    .to_string();
    assert_eq!(
        flag,
        "unknown_engine: --engine x names no engine of /c/config.json — the engines are a, b"
    );
    let default = Error::UnknownEngine {
        path: path(),
        name: "x".to_owned(),
        known: Vec::new(),
        pick: Pick::Default,
    }
    .to_string();
    assert_eq!(
        default,
        "unknown_engine: `default` of /c/config.json names `x`, which is not under `engines` — the file has no engines: add one under `engines`"
    );
}

#[test]
fn an_engine_with_no_file_points_to_init_and_to_the_flag() {
    let text = Error::NoFile {
        place: Some(path()),
        engine: "x".to_owned(),
    }
    .to_string();
    assert!(
        text.contains("no config file at /c/config.json")
            && text.contains("tongs config --init")
            && text.contains("--config FILE"),
        "{text}"
    );
    let text = Error::NoFile {
        place: None,
        engine: "x".to_owned(),
    }
    .to_string();
    assert!(
        text.contains("no place to look for a config file"),
        "{text}"
    );
}

#[test]
fn a_file_that_init_would_overwrite_is_named_and_never_touched() {
    let text = Error::Exists { path: path() }.to_string();
    assert!(
        text.starts_with("config_exists: /c/config.json exists already")
            && text.contains("never overwrites"),
        "{text}"
    );
}
