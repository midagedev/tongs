//! The documents say what the parser and the config tables say. Every command, flag and exit code a document names is
//! one the program has, and every command, flag and config key the program has is a row of the README's tables. The
//! slash commands are held the same way, by the table in `tongs-tui`'s `slash` module (its tests read the README and
//! `docs/commands.md`).

use crate::args::{
    CHAT_FLAGS, CONFIG_FLAGS, DOCTOR_FLAGS, Flag, MEMORY_FLAGS, RUN_FLAGS, SESSIONS_FLAGS, Verb,
};
use crate::config::{ENGINE, MCP_SERVER, PERMISSIONS, Shape, TOP};
use crate::exit::Exit;

const README: &str = include_str!("../../../../../README.md");
const AGENTS: &str = include_str!("../../../../../AGENTS.md");
const SECURITY: &str = include_str!("../../../../../SECURITY.md");
const CHANGELOG: &str = include_str!("../../../../../CHANGELOG.md");
const COMMANDS: &str = include_str!("../../../../../docs/commands.md");
const PERMISSIONS_DOC: &str = include_str!("../../../../../docs/permissions.md");
const MCP: &str = include_str!("../../../../../docs/mcp.md");
const FEATURES: &str = include_str!("../../../../../docs/features.md");
const SIZE: &str = include_str!("../../../../../docs/size.md");

/// Every document that says what the program does, with whether its prose is about tongs alone: a document that is not
/// (the contract's `cargo` lines) has its `tongs …` lines held to the parser and its other `--flags` left alone.
/// `docs/design.md` and `docs/ideas.md` are not here: they say what is planned or was designed, and name commands that
/// are not built (`tongs acp`).
const DOCS: [(&str, &str, bool); 9] = [
    ("README.md", README, true),
    ("AGENTS.md", AGENTS, false),
    ("SECURITY.md", SECURITY, true),
    ("CHANGELOG.md", CHANGELOG, true),
    ("docs/commands.md", COMMANDS, true),
    ("docs/permissions.md", PERMISSIONS_DOC, true),
    ("docs/mcp.md", MCP, true),
    ("docs/features.md", FEATURES, true),
    ("docs/size.md", SIZE, true),
];

/// The flags the documents name that no tongs command has, each with whose it is.
const FOREIGN: [(&str, &str); 6] = [
    (
        "--no-reasoning-preserve",
        "llama-server's, in the README's section on attaching to it",
    ),
    (
        "--root",
        "the example MCP server's own flag, in the README's config file",
    ),
    ("--release", "cargo's, in the README's build lines"),
    ("--locked", "cargo's, in the README's build lines"),
    ("--wait", "an editor's, in `VISUAL='code --wait'`"),
    (
        "--output",
        "git diff's, in the example of an open allow rule",
    ),
];

const VERBS: [Verb; 6] = [
    Verb::Run,
    Verb::Chat,
    Verb::Sessions,
    Verb::Memory,
    Verb::Config,
    Verb::Doctor,
];

/// The flags of a command, in the table `--help` is written from. No wildcard: a new command is a compile error here.
fn flags_of(verb: Verb) -> &'static [Flag] {
    match verb {
        Verb::Run => &RUN_FLAGS,
        Verb::Chat => &CHAT_FLAGS,
        Verb::Sessions => &SESSIONS_FLAGS,
        Verb::Memory => &MEMORY_FLAGS,
        Verb::Config => &CONFIG_FLAGS,
        Verb::Doctor => &DOCTOR_FLAGS,
    }
}

/// A flag as `--help` and the README's tables write it: `-p, --prompt TEXT`.
fn label(flag: &Flag) -> String {
    let names = match flag.short {
        Some(short) => format!("{short}, {}", flag.name),
        None => flag.name.to_owned(),
    };
    match flag.value {
        Some(value) => format!("{names} {value}"),
        None => names,
    }
}

/// The code of a document: each line inside a fence, and each backtick span of a line of prose that is a command line
/// (it starts with `tongs `, after an optional `$ `, or runs it after a pipe). A span that only has the word in it
/// (`protected: tongs state`, a card's words) is not one.
fn code(text: &str) -> Vec<String> {
    let mut chunks = Vec::new();
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        match fence {
            Some(marker) => {
                if trimmed.starts_with(marker) {
                    fence = None;
                } else {
                    chunks.push(line.to_owned());
                }
            }
            None => {
                if let Some(marker) = ["```", "~~~"]
                    .into_iter()
                    .find(|marker| trimmed.starts_with(marker))
                {
                    fence = Some(marker);
                } else {
                    chunks.extend(
                        line.split('`')
                            .skip(1)
                            .step_by(2)
                            .filter(|span| {
                                let span = span.trim_start();
                                span.strip_prefix("$ ")
                                    .unwrap_or(span)
                                    .starts_with("tongs ")
                                    || span.contains("| tongs ")
                            })
                            .map(str::to_owned),
                    );
                }
            }
        }
    }
    chunks
}

/// The words after each `tongs ` of a chunk of code, up to the next `tongs ` or a shell comment. A `tongs ` that ends
/// a longer word (`ctx-tongs `) is not one.
fn invocations(chunk: &str) -> Vec<Vec<&str>> {
    let starts: Vec<usize> = chunk
        .match_indices("tongs ")
        .map(|(at, _)| at)
        .filter(|&at| {
            chunk
                .get(..at)
                .and_then(|before| before.chars().next_back())
                .is_none_or(|c| !(c.is_alphanumeric() || "-_/.:".contains(c)))
        })
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, &start)| {
            let end = starts.get(n + 1).copied().unwrap_or(chunk.len());
            chunk
                .get(start..end)
                .unwrap_or_default()
                .split_whitespace()
                .skip(1)
                .take_while(|word| *word != "#")
                .collect()
        })
        .collect()
}

/// A word of a command line without the brackets, quotes and punctuation of the prose or the usage line round it.
fn bare(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
}

/// The `--long` flags written in a line, without any `=value`.
fn long_flags(line: &str) -> Vec<String> {
    let bytes = line.as_bytes();
    let mut flags = Vec::new();
    let mut at = 0;
    while at + 2 < bytes.len() {
        let starts_a_word = at == 0
            || !(bytes[at - 1].is_ascii_alphanumeric()
                || bytes[at - 1] == b'-'
                || bytes[at - 1] == b'_');
        if starts_a_word
            && bytes[at] == b'-'
            && bytes[at + 1] == b'-'
            && bytes[at + 2].is_ascii_lowercase()
        {
            let end = bytes[at + 2..]
                .iter()
                .position(|b| !(b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-'))
                .map_or(bytes.len(), |n| at + 2 + n);
            flags.push(line[at..end].trim_end_matches('-').to_owned());
            at = end;
        } else {
            at += 1;
        }
    }
    flags
}

#[test]
fn every_tongs_command_a_document_runs_is_one_the_parser_has_with_flags_it_takes() {
    let mut seen = 0;
    for (name, text, _) in DOCS {
        for chunk in code(text) {
            for words in invocations(&chunk) {
                let Some(first) = words.first().map(|word| bare(word)) else {
                    continue;
                };
                if first.starts_with('-') {
                    assert!(
                        ["--help", "-h", "--version", "-V"].contains(&first),
                        "{name}: `{chunk}` runs `tongs {first}`, which is no flag of the command itself"
                    );
                    seen += 1;
                    continue;
                }
                if !first.starts_with(|c: char| c.is_ascii_lowercase()) {
                    // `tongs 0.1.0 (…)` is the version line, not a command.
                    continue;
                }
                if words.first().is_some_and(|word| word.ends_with(':')) {
                    // 2026-12-12: `tongs will:` is the heading `tongs doctor` prints over what it will do, which a
                    // transcript holds in a fence; a command word is never followed by a colon, so such a line is
                    // output. Every other word after `tongs` is still checked against the parser.
                    continue;
                }
                if first == "help" {
                    seen += 1;
                    continue;
                }
                let verb = VERBS.iter().find(|verb| verb.word() == first);
                let Some(verb) = verb else {
                    panic!(
                        "{name}: `{chunk}` runs `tongs {first}`, which is not a command: the commands are {}",
                        VERBS.map(Verb::word).join(", ")
                    );
                };
                seen += 1;
                let mut rest = words.iter().skip(1).map(|word| bare(word));
                let flags = flags_of(*verb);
                for word in rest.by_ref() {
                    let flag = word.split('=').next().unwrap_or(word);
                    let is_flag = flag.starts_with('-')
                        && flag
                            .chars()
                            .nth(1)
                            .is_some_and(|c| c.is_ascii_alphabetic() || c == '-');
                    if is_flag {
                        let taken = flags
                            .iter()
                            .any(|f| f.name == flag || f.short == Some(flag))
                            || flag == "--help"
                            || flag == "-h";
                        assert!(
                            taken,
                            "{name}: `{chunk}` gives `tongs {}` the flag `{flag}`, which it does not take",
                            verb.word()
                        );
                    } else if *verb == Verb::Sessions {
                        assert!(
                            word == "list"
                                || word.is_empty()
                                || !word.starts_with(|c: char| c.is_ascii_lowercase()),
                            "{name}: `{chunk}` gives `tongs sessions` the word `{word}`: it takes `list` and flags"
                        );
                    }
                }
            }
        }
    }
    assert!(
        seen > 40,
        "the documents run `tongs` in many places and the scan saw {seen}: the scan itself is broken"
    );
}

#[test]
fn every_long_flag_a_document_names_is_a_flag_of_tongs_or_says_whose_it_is() {
    let tongs: Vec<&str> = VERBS
        .iter()
        .flat_map(|verb| flags_of(*verb).iter().map(|flag| flag.name))
        .chain(["--help", "--version"])
        .collect();
    let mut named = 0;
    for (name, text, plain) in DOCS {
        if !plain {
            continue;
        }
        for (at, line) in text.lines().enumerate() {
            for flag in long_flags(line) {
                named += 1;
                let known = tongs.contains(&flag.as_str())
                    || FOREIGN.iter().any(|(foreign, _)| *foreign == flag);
                assert!(
                    known,
                    "{name}:{}: `{flag}` is no flag of any tongs command; if it is another program's, add it to \
                     FOREIGN with whose it is",
                    at + 1
                );
            }
        }
    }
    assert!(
        named > 40,
        "the documents name many flags and the scan saw {named}"
    );
    let used: String = DOCS
        .iter()
        .filter(|(_, _, plain)| *plain)
        .map(|(_, text, _)| *text)
        .collect();
    for (flag, whose) in FOREIGN {
        assert!(
            long_flags(&used.replace('\n', " \n")).contains(&flag.to_owned()),
            "`{flag}` ({whose}) is in FOREIGN and no document names it any more: drop it from the list"
        );
    }
}

/// The first cells of the table rows under a heading, without their backticks, up to the next heading.
fn rows_under(text: &str, heading: &str) -> Option<Vec<String>> {
    let mut lines = text.lines().skip_while(|line| *line != heading);
    lines.next()?;
    Some(
        lines
            .take_while(|line| !line.starts_with('#'))
            .filter_map(|line| line.strip_prefix("| `"))
            .filter_map(|rest| rest.split('`').next())
            .map(str::to_owned)
            .collect(),
    )
}

/// Checks that `rows` are exactly `want`, each once.
fn same_rows(what: &str, mut rows: Vec<String>, mut want: Vec<String>) {
    rows.sort();
    want.sort();
    let missing: Vec<&String> = want.iter().filter(|row| !rows.contains(row)).collect();
    let extra: Vec<&String> = rows.iter().filter(|row| !want.contains(row)).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{what}: rows missing {missing:?}, rows the program has no such thing for {extra:?}"
    );
    let mut once = rows.clone();
    once.dedup();
    assert_eq!(once, rows, "{what}: a row is there twice");
}

#[test]
fn the_readme_has_a_row_for_every_command_the_parser_has_and_for_no_other() {
    let heading = "## Commands and flags";
    let rows = rows_under(README, heading)
        .unwrap_or_else(|| panic!("README.md has no `{heading}` section with a command table"));
    let mut want: Vec<String> = VERBS
        .iter()
        .map(|verb| format!("tongs {}", verb.word()))
        .collect();
    want.push("tongs --help".to_owned());
    want.push("tongs --version".to_owned());
    same_rows("README.md's command table", rows, want);
}

#[test]
fn the_readme_has_a_row_for_every_flag_of_every_command_and_for_no_other() {
    for verb in VERBS {
        let heading = format!("### `tongs {}`", verb.word());
        let rows = rows_under(README, &heading)
            .unwrap_or_else(|| panic!("README.md has no `{heading}` section with a flag table"));
        let mut want: Vec<String> = flags_of(verb).iter().map(label).collect();
        want.push("-h, --help".to_owned());
        same_rows(
            &format!("README.md's flags of `tongs {}`", verb.word()),
            rows,
            want,
        );
    }
}

#[test]
fn the_readme_has_a_row_for_every_key_of_the_config_file_and_for_no_other() {
    for shape in [&TOP, &ENGINE, &MCP_SERVER, &PERMISSIONS] {
        let Shape { of, .. } = shape;
        let heading = format!("### Keys of {of}");
        let rows = rows_under(README, &heading)
            .unwrap_or_else(|| panic!("README.md has no `{heading}` section with a key table"));
        let want = shape.names().into_iter().map(str::to_owned).collect();
        same_rows(&format!("README.md's keys of {of}"), rows, want);
    }
}

#[test]
fn an_exit_code_a_document_gives_is_one_tongs_ends_with() {
    let codes: Vec<u8> = Exit::ALL.iter().map(|exit| exit.code()).collect();
    let mut given = 0;
    for (name, text) in [
        ("README.md", README),
        ("SECURITY.md", SECURITY),
        ("docs/permissions.md", PERMISSIONS_DOC),
        ("docs/mcp.md", MCP),
    ] {
        for (at, line) in text.lines().enumerate() {
            for (start, _) in line.match_indices("exit ") {
                let after = line.get(start + 5..).unwrap_or_default();
                let after = after.strip_prefix("code ").unwrap_or(after);
                let digits: String = after.chars().take_while(char::is_ascii_digit).collect();
                let Ok(code) = digits.parse::<u8>() else {
                    continue;
                };
                given += 1;
                assert!(
                    codes.contains(&code),
                    "{name}:{}: `exit {code}` is no exit code of tongs (`tongs --help` lists them)",
                    at + 1
                );
            }
        }
    }
    assert!(
        given > 5,
        "the documents give exit codes and the scan saw {given}"
    );
}
