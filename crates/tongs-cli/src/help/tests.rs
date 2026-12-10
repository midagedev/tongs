//! The help texts, checked against lists written here, not against the tables they are generated from.

use std::str::FromStr;

use tongs_core::facts::ReuseModel;

use super::{REUSE_FORMS, chat, config, run, top};

/// What `tongs run --help` must name, written out by hand.
const FLAGS: [&str; 12] = [
    "--endpoint URL",
    "--script FILE",
    "--engine NAME",
    "--config FILE",
    "--model NAME",
    "--reuse SPEC",
    "--exclusive",
    "--state-dir DIR",
    "--key-env NAME",
    "--show",
    "--events",
    "-h, --help",
];

const DIRECTIVES: [&str; 5] = [
    "system TEXT",
    "settings JSON",
    "user TEXT",
    "cancel N",
    "resume",
];

const EVENT_KINDS: [&str; 23] = [
    "session",
    "run_started",
    "turn_started",
    "waiting",
    "first_token",
    "text_delta",
    "thought_delta",
    "call_start",
    "call_args",
    "turn_ended",
    "slip",
    "call_planned",
    "approval_requested",
    "approval_decided",
    "call_started",
    "call_finished",
    "repeat_blocked",
    "run_ended",
    "run_failed",
    "journal_repaired",
    "branched",
    "head_switched",
    "lagged",
];

/// Exit codes by number and name.
const EXITS: [(u8, &str); 15] = [
    (0, "ok"),
    (64, "usage"),
    (65, "bad_script"),
    (66, "no_script"),
    (69, "unavailable"),
    (70, "internal"),
    (73, "cant_create"),
    (74, "output"),
    (75, "try_again"),
    (76, "protocol"),
    (77, "no_permission"),
    (78, "config"),
    (129, "hung_up"),
    (130, "interrupted"),
    (143, "terminated"),
];

const VERDICTS: [&str; 6] = [
    "met",
    "missed",
    "displaced",
    "unknown",
    "no_floor",
    "not_reported",
];

#[test]
fn run_help_names_every_flag_and_marks_the_required_ones() {
    let text = run("0.0.0");
    for flag in FLAGS {
        assert!(text.contains(flag), "--help lacks `{flag}`:\n{text}");
    }
    let row_of = |flag: &str| {
        text.lines()
            .find(|line| line.trim_start().starts_with(flag))
            .unwrap_or_default()
            .to_owned()
    };
    assert!(
        row_of("--script FILE").contains("(required)"),
        "{}",
        row_of("--script FILE")
    );
    let endpoint = row_of("--endpoint URL");
    assert!(
        !endpoint.contains("(required)") && endpoint.contains("required unless $TONGS_ENDPOINT"),
        "the address may come from the environment or an engine, and the row says so: {endpoint}"
    );
    let optional = text
        .lines()
        .find(|line| line.trim_start().starts_with("--model NAME"))
        .unwrap_or_default();
    assert!(!optional.contains("(required)"), "{optional}");
}

#[test]
fn run_help_names_every_directive_event_exit_code_and_verdict() {
    let text = run("0.0.0");
    for directive in DIRECTIVES {
        assert!(
            text.contains(directive),
            "--help lacks the directive `{directive}`"
        );
    }
    for kind in EVENT_KINDS {
        let found = text.lines().any(|line| line.trim_start().starts_with(kind));
        assert!(found, "--help lacks the event `{kind}`");
    }
    for (code, name) in EXITS {
        let found = text.lines().any(|line| {
            let mut words = line.split_whitespace();
            words.next() == Some(&code.to_string()) && words.next() == Some(name)
        });
        assert!(found, "--help lacks the exit code `{code} {name}`:\n{text}");
    }
    for verdict in VERDICTS {
        assert!(
            text.contains(verdict),
            "--help lacks the verdict `{verdict}`"
        );
    }
}

#[test]
fn run_help_gives_the_outcome_line_columns_in_order_and_the_state_directory_rule() {
    let text = run("0.0.0");
    assert!(
        text.contains("turn prompt cached reread floor verdict end"),
        "the line's columns, in order"
    );
    for rule in [
        "$XDG_DATA_HOME/tongs",
        "$HOME/.local/share/tongs",
        "Library/Application Support/tongs",
        "%LOCALAPPDATA%\\tongs",
    ] {
        assert!(
            text.contains(rule),
            "--help lacks the state directory `{rule}`"
        );
    }
    assert!(
        text.contains("tongs: <name>: <what> — <next step>"),
        "the shape of every refusal"
    );
}

#[test]
fn every_reuse_form_the_help_prints_is_one_the_core_accepts() {
    // A sample for each form; the form names themselves are the help's.
    let samples = [
        "live-append:8",
        "message-starts",
        "doubling:64",
        "whole",
        "granular:16:8",
    ];
    assert_eq!(
        REUSE_FORMS.len(),
        samples.len(),
        "one sample for each form the help prints"
    );
    for ((form, _), sample) in REUSE_FORMS.iter().zip(samples) {
        let name = form.split(':').next().unwrap_or_default();
        assert!(sample.starts_with(name), "{form} / {sample}");
        assert!(
            ReuseModel::from_str(sample).is_ok(),
            "the core refuses `{sample}`, which `{form}` documents"
        );
    }
    let text = run("0.0.0");
    for (form, _) in REUSE_FORMS {
        assert!(text.contains(form), "--help lacks the reuse form `{form}`");
    }
}

#[test]
fn the_top_help_points_to_run_and_lists_the_exit_codes() {
    let text = top("0.0.0");
    assert!(text.starts_with("tongs 0.0.0:"), "{text}");
    assert!(
        text.contains("tongs run --endpoint URL --script FILE"),
        "{text}"
    );
    assert!(
        text.contains("tongs run --help"),
        "it says where the rest is"
    );
    for (code, name) in EXITS {
        assert!(
            text.contains(&format!("{code} {name}")),
            "the top help lacks `{code} {name}`"
        );
    }
}

/// The config file's place and keys that `run`, `chat` and `config` must each print, written out by hand.
const CONFIG_WORDS: [&str; 18] = [
    "--config FILE, else $TONGS_CONFIG",
    "$XDG_CONFIG_HOME/tongs/config.json",
    "$HOME/.config/tongs/config.json",
    "%APPDATA%\\tongs\\config.json",
    "must exist",
    "default",
    "engines",
    "mcpServers",
    "reduced_motion",
    "endpoint",
    "key_env",
    "exclusive",
    "command",
    "args",
    "a flag wins over the chosen engine's field",
    "unless a server is given by hand",
    "With --engine NAME, $TONGS_ENDPOINT is not read",
    "can only turn its setting on",
];

#[test]
fn every_command_that_reads_the_config_file_says_where_it_is_what_it_holds_and_which_value_wins() {
    for (name, text) in [
        ("run", run("0.0.0")),
        ("chat", chat("0.0.0")),
        ("config", config("0.0.0")),
    ] {
        for word in CONFIG_WORDS {
            assert!(text.contains(word), "`tongs {name} --help` lacks `{word}`");
        }
    }
}

#[test]
fn the_config_help_names_its_flags_and_every_line_of_its_output() {
    let text = config("0.0.0");
    for word in [
        "--config FILE",
        "--engine NAME",
        "--init",
        "config_path",
        "config_file",
        "engine_source",
        "endpoint_source",
        "key_env_status",
        "mcp_servers",
        "mcp.NAME.command",
        "mcp.NAME.args",
        "mcp.NAME.env",
        "never the key",
        "exit codes",
    ] {
        assert!(text.contains(word), "`tongs config --help` lacks `{word}`");
    }
}

#[test]
fn the_top_help_lists_the_config_command() {
    assert!(top("0.0.0").contains("tongs config [--init] [--engine NAME]"));
}

#[test]
fn a_help_text_is_plain_text_a_terminal_can_wrap() {
    for text in [top("0.0.0"), run("0.0.0"), chat("0.0.0"), config("0.0.0")] {
        assert!(text.ends_with('\n'), "ends in a line end");
        assert!(!text.contains('\t'), "no tabs");
        assert!(!text.contains("  \n"), "no trailing blanks");
        assert!(
            text.chars().all(|c| c.is_ascii() || c == '—'),
            "only the dash of the refusal shape is not ASCII"
        );
    }
}
