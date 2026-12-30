use crate::args::{
    CHAT_FLAGS, COMPLETIONS_FLAGS, CONFIG_FLAGS, DOCTOR_FLAGS, Flag, MEMORY_FLAGS, RUN_FLAGS,
    SEND_FLAGS, SERVER_FLAGS, SESSIONS_FLAGS, Verb,
};
use crate::config::{ENGINE, HOOK, HOOKS, MCP_SERVER, PERMISSIONS, SHOW, STOP_CHECK, Shape, TOP};
use crate::exit::Exit;

const README: &str = include_str!("../../../../../README.md");
const AGENTS: &str = include_str!("../../../../../AGENTS.md");
const SECURITY: &str = include_str!("../../../../../SECURITY.md");
const CHANGELOG: &str = include_str!("../../../../../CHANGELOG.md");
const COMMANDS: &str = include_str!("../../../../../docs/commands.md");
const PERMISSIONS_DOC: &str = include_str!("../../../../../docs/permissions.md");
const MCP: &str = include_str!("../../../../../docs/mcp.md");
const FEATURES: &str = include_str!("../../../../../docs/features.md");
const CONFIG_DOC: &str = include_str!("../../../../../docs/config.md");
const SIZE: &str = include_str!("../../../../../docs/size.md");
const DOCTOR_DOC: &str = include_str!("../../../../../docs/doctor.md");
const SERVERS: &str = include_str!("../../../../../docs/servers.md");
const CHAT: &str = include_str!("../../../../../docs/chat.md");
const RUN: &str = include_str!("../../../../../docs/run.md");
const MODEL_CONTEXT: &str = include_str!("../../../../../docs/model-context.md");
const CLI: &str = include_str!("../../../../../docs/cli.md");
const SESSIONS: &str = include_str!("../../../../../docs/sessions.md");
const COMPARED: &str = include_str!("../../../../../docs/compared.md");
const BENCHMARKS: &str = include_str!("../../../../../docs/benchmarks.md");
const INSTALL: &str = include_str!("../../../../../docs/install.md");
const HOOKS_DOC: &str = include_str!("../../../../../docs/hooks.md");

const DOCS: [(&str, &str, bool); 21] = [
    ("README.md", README, true),
    ("AGENTS.md", AGENTS, false),
    ("SECURITY.md", SECURITY, true),
    ("CHANGELOG.md", CHANGELOG, true),
    ("docs/commands.md", COMMANDS, true),
    ("docs/config.md", CONFIG_DOC, true),
    ("docs/permissions.md", PERMISSIONS_DOC, true),
    ("docs/mcp.md", MCP, true),
    ("docs/hooks.md", HOOKS_DOC, true),
    ("docs/features.md", FEATURES, true),
    ("docs/size.md", SIZE, true),
    ("docs/doctor.md", DOCTOR_DOC, true),
    ("docs/servers.md", SERVERS, true),
    ("docs/chat.md", CHAT, true),
    ("docs/run.md", RUN, true),
    ("docs/model-context.md", MODEL_CONTEXT, true),
    ("docs/cli.md", CLI, true),
    ("docs/sessions.md", SESSIONS, true),
    ("docs/compared.md", COMPARED, true),
    ("docs/benchmarks.md", BENCHMARKS, false),
    ("docs/install.md", INSTALL, true),
];

const FOREIGN: [(&str, &str); 20] = [
    (
        "--icf",
        "the linkers' (lld, gold) identical-code folding, in `docs/size.md`'s measurements",
    ),
    (
        "--no-page-check",
        "tongs's own up to 0.1.4, gone with the page check: `CHANGELOG.md`'s earlier sections name it",
    ),
    (
        "--no-reasoning-preserve",
        "llama-server's, in `docs/servers.md`'s section on attaching to it",
    ),
    (
        "--root",
        "the example MCP server's own flag, in `docs/config.md`'s config file",
    ),
    ("--release", "cargo's, in `docs/install.md`'s build lines"),
    ("--locked", "cargo's, in `docs/install.md`'s build lines"),
    (
        "--git",
        "cargo install's, in `docs/install.md`'s build lines",
    ),
    (
        "--tag",
        "cargo install's, in `docs/install.md`'s build lines",
    ),
    (
        "--use-angle",
        "the browser's, in the changelog's entry on the graphics card",
    ),
    (
        "--check",
        "sha256sum's and shasum's, in `docs/install.md`'s archive lines",
    ),
    ("--repo", "gh's, in `docs/install.md`'s archive lines"),
    (
        "--verify",
        "codesign's, in `docs/install.md`'s archive lines",
    ),
    (
        "--strict",
        "codesign's, in `docs/install.md`'s archive lines",
    ),
    (
        "--verbose",
        "codesign's, in `docs/install.md`'s archive lines",
    ),
    (
        "--assess",
        "spctl's, in `docs/install.md`'s section on signing",
    ),
    (
        "--dry-run",
        "the install script's own, in `docs/install.md`",
    ),
    ("--wait", "an editor's, in `VISUAL='code --wait'`"),
    (
        "--dups",
        "`tools/check-size.sh`'s, in the changelog's and `docs/size.md`'s duplicate budget",
    ),
    (
        "--output",
        "git diff's, in the example of an open allow rule",
    ),
    (
        "--metrics",
        "llama-server's, which turns its `/metrics` endpoint on, in `docs/servers.md`",
    ),
];

const VERBS: [Verb; 9] = [
    Verb::Run,
    Verb::Chat,
    Verb::Sessions,
    Verb::Memory,
    Verb::Config,
    Verb::Doctor,
    Verb::Server,
    Verb::Send,
    Verb::Completions,
];

fn flags_of(verb: Verb) -> &'static [Flag] {
    match verb {
        Verb::Run => &RUN_FLAGS,
        Verb::Chat => &CHAT_FLAGS,
        Verb::Sessions => &SESSIONS_FLAGS,
        Verb::Memory => &MEMORY_FLAGS,
        Verb::Config => &CONFIG_FLAGS,
        Verb::Doctor => &DOCTOR_FLAGS,
        Verb::Server => &SERVER_FLAGS,
        Verb::Send => &SEND_FLAGS,
        Verb::Completions => &COMPLETIONS_FLAGS,
    }
}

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

fn bare(word: &str) -> &str {
    word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
}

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
                    continue;
                }
                if words.first().is_some_and(|word| word.ends_with(':')) {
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
                let flags = flags_of(*verb);
                if *verb == Verb::Sessions {
                    if let Err(wrong) =
                        sessions_words(words.iter().skip(1).map(|word| bare(word)), flags)
                    {
                        panic!("{name}: `{chunk}` {wrong}");
                    }
                    continue;
                }
                for word in words.iter().skip(1).map(|word| bare(word)) {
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

fn sessions_words<'a>(words: impl Iterator<Item = &'a str>, flags: &[Flag]) -> Result<(), String> {
    let mut export = false;
    let mut ids = 0;
    let mut value_next = false;
    for word in words {
        if value_next {
            value_next = false;
            continue;
        }
        let is_flag = word.starts_with('-')
            && word
                .chars()
                .nth(1)
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '-');
        if is_flag {
            let flag = word.split('=').next().unwrap_or(word);
            if flag == "--help" || flag == "-h" {
                continue;
            }
            let Some(known) = flags.iter().find(|f| f.name == flag) else {
                return Err(format!(
                    "gives `tongs sessions` the flag `{flag}`, which it does not take"
                ));
            };
            value_next = known.value.is_some() && !word.contains('=');
            continue;
        }
        if export {
            ids += 1;
            if ids > 1 {
                return Err(format!(
                    "gives `tongs sessions export` a second word, `{word}`: it takes one session id"
                ));
            }
        } else if word == "list" || word.is_empty() {
        } else if word == "export" {
            export = true;
        } else {
            return Err(format!(
                "gives `tongs sessions` the word `{word}`: it takes `list`, or `export ID`, and flags"
            ));
        }
    }
    Ok(())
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
fn the_cli_doc_has_a_row_for_every_command_the_parser_has_and_for_no_other() {
    let heading = "## Commands and flags";
    let rows = rows_under(CLI, heading)
        .unwrap_or_else(|| panic!("docs/cli.md has no `{heading}` section with a command table"));
    let mut want: Vec<String> = VERBS
        .iter()
        .map(|verb| format!("tongs {}", verb.word()))
        .collect();
    want.push("tongs --help".to_owned());
    want.push("tongs --version".to_owned());
    same_rows("docs/cli.md's command table", rows, want);
}

#[test]
fn the_cli_doc_has_a_row_for_every_flag_of_every_command_and_for_no_other() {
    for verb in VERBS {
        let heading = format!("### `tongs {}`", verb.word());
        let rows = rows_under(CLI, &heading)
            .unwrap_or_else(|| panic!("docs/cli.md has no `{heading}` section with a flag table"));
        let mut want: Vec<String> = flags_of(verb).iter().map(label).collect();
        want.push("-h, --help".to_owned());
        same_rows(
            &format!("docs/cli.md's flags of `tongs {}`", verb.word()),
            rows,
            want,
        );
    }
}

#[test]
fn the_config_doc_has_a_row_for_every_key_of_every_shape_of_the_file_and_for_no_other() {
    for shape in [
        &TOP,
        &SHOW,
        &ENGINE,
        &MCP_SERVER,
        &PERMISSIONS,
        &STOP_CHECK,
        &HOOKS,
        &HOOK,
    ] {
        let Shape { of, .. } = shape;
        let heading = format!("### Keys of {of}");
        let rows = rows_under(CONFIG_DOC, &heading).unwrap_or_else(|| {
            panic!("docs/config.md has no `{heading}` section with a key table")
        });
        let want = shape.names().into_iter().map(str::to_owned).collect();
        same_rows(&format!("docs/config.md's keys of {of}"), rows, want);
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
        ("docs/doctor.md", DOCTOR_DOC),
        ("docs/servers.md", SERVERS),
        ("docs/chat.md", CHAT),
        ("docs/run.md", RUN),
        ("docs/model-context.md", MODEL_CONTEXT),
        ("docs/cli.md", CLI),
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

enum Link {
    Key(&'static str),
    PerCommand(&'static str),
}

const FLAGS: &[(&str, Link)] = &[
    ("--endpoint", Link::Key("engines.NAME.endpoint")),
    ("--engine", Link::Key("default")),
    ("--model", Link::Key("engines.NAME.model")),
    ("--reuse", Link::Key("engines.NAME.reuse")),
    ("--exclusive", Link::Key("engines.NAME.exclusive")),
    ("--key-env", Link::Key("engines.NAME.key_env")),
    ("--system", Link::Key("system")),
    ("--language", Link::Key("language")),
    ("--theme", Link::Key("theme")),
    ("--reduced-motion", Link::Key("reduced_motion")),
    ("--sandbox", Link::Key("sandbox")),
    ("--no-memory", Link::Key("memory")),
    ("--no-skills", Link::Key("skills")),
    ("--no-hooks", Link::Key("hooks")),
    (
        "--trust-project-hooks",
        Link::PerCommand(
            "explicitly trusts this repository's hooks file by exact SHA-256 for this command alone",
        ),
    ),
    (
        "--trust-folder-config",
        Link::PerCommand(
            "applies the work folder's config keys that wait for trust when the file's exact SHA-256 matches, for this command alone",
        ),
    ),
    ("--max-turns", Link::Key("max_turns")),
    ("--timeout", Link::Key("timeout")),
    ("--idle-timeout", Link::Key("idle_timeout")),
    ("--shell-env", Link::Key("shell_env")),
    ("--add-dir", Link::Key("add_dirs")),
    ("--freeze", Link::Key("permissions.frozen")),
    (
        "--freeze-detect-only",
        Link::PerCommand(
            "opts a single run or chat into detect-only frozen tracking without restoration copies when a frozen set exceeds the default 10,000-file or 64 MiB bound",
        ),
    ),
    ("--effort", Link::Key("effort")),
    ("--config", Link::PerCommand("names the config file itself")),
    ("--script", Link::PerCommand("what to run: a task")),
    ("--prompt", Link::PerCommand("what to run: a task")),
    (
        "--show",
        Link::PerCommand("the output form of one script run"),
    ),
    (
        "--events",
        Link::PerCommand("the output form of one script run"),
    ),
    ("--json", Link::PerCommand("the output form of one run")),
    (
        "--json-deltas",
        Link::PerCommand("the output form of one run"),
    ),
    ("--quiet", Link::PerCommand("the output form of one run")),
    (
        "--output-schema",
        Link::PerCommand(
            "validates the final answer of one `tongs run PROMPT` against a JSON Schema",
        ),
    ),
    (
        "--session",
        Link::PerCommand("which session this command opens"),
    ),
    (
        "--here",
        Link::PerCommand("which folder's session this command opens"),
    ),
    (
        "--continue",
        Link::PerCommand("which session this command opens"),
    ),
    (
        "--new",
        Link::PerCommand("which session this command opens"),
    ),
    ("--work", Link::PerCommand("the folder a command works in")),
    (
        "--state-dir",
        Link::PerCommand("where the sessions are kept: the machine's, not a preference"),
    ),
    (
        "--mode",
        Link::PerCommand(
            "how much a run may do unasked; a file that held `all` would let every run act unasked",
        ),
    ),
    (
        "--allow-all",
        Link::PerCommand("the same: unasked action is asked for each time"),
    ),
    (
        "--no-tools",
        Link::PerCommand("a session's tools are chosen when it is made, each time"),
    ),
    (
        "--no-mcp",
        Link::PerCommand("the servers are the file's own `mcpServers`: leave them out of the file"),
    ),
    (
        "--no-project-file",
        Link::PerCommand("a per-folder choice made each time"),
    ),
    ("--edit", Link::PerCommand("an action of `tongs memory`")),
    ("--user", Link::PerCommand("an action of `tongs memory`")),
    ("--init", Link::PerCommand("an action of `tongs config`")),
    (
        "--save",
        Link::PerCommand(
            "an action of `tongs doctor`: whether what it measured is kept, each time",
        ),
    ),
    (
        "--hosted-cache",
        Link::PerCommand(
            "an action of `tongs doctor`: whether further pairs of a longer prompt measure a hosted prompt cache's rule, each time",
        ),
    ),
    ("--inbox", Link::PerCommand("names one run's files")),
    ("--outbox", Link::PerCommand("names one run's files")),
    (
        "--to",
        Link::PerCommand("which session's inbox one `tongs send` writes to, each time"),
    ),
    (
        "--from",
        Link::PerCommand("who one `tongs send` says it is from, each time"),
    ),
    (
        "--format",
        Link::PerCommand("the form of the one document `tongs sessions export` writes, each time"),
    ),
    (
        "--head",
        Link::PerCommand("which head of the session one `tongs sessions export` writes, each time"),
    ),
];

fn pairs_under(text: &str, heading: &str) -> Option<Vec<(String, String)>> {
    let mut lines = text.lines().skip_while(|line| *line != heading);
    lines.next()?;
    Some(
        lines
            .take_while(|line| !line.starts_with('#'))
            .filter(|line| line.starts_with("| "))
            .filter_map(|line| {
                let mut cells = line
                    .trim_matches('|')
                    .split('|')
                    .map(|cell| cell.trim().replace('`', ""));
                Some((cells.next()?, cells.next()?))
            })
            .filter(|(first, _)| first != "flag" && first != "key" && !first.starts_with("---"))
            .collect(),
    )
}

fn is_key_path(path: &str) -> bool {
    if let Some(key) = path.strip_prefix("engines.NAME.") {
        return ENGINE.names().contains(&key);
    }
    if let Some(key) = path.strip_prefix("show.") {
        return SHOW.names().contains(&key);
    }
    if let Some(key) = path.strip_prefix("permissions.") {
        return PERMISSIONS.names().contains(&key);
    }
    TOP.names().contains(&path)
}

#[test]
fn every_flag_is_a_key_of_the_config_file_or_belongs_to_one_command_and_the_doc_says_which() {
    let mut in_tables: Vec<&str> = [
        RUN_FLAGS.as_slice(),
        CHAT_FLAGS.as_slice(),
        SESSIONS_FLAGS.as_slice(),
        MEMORY_FLAGS.as_slice(),
        CONFIG_FLAGS.as_slice(),
        DOCTOR_FLAGS.as_slice(),
        SEND_FLAGS.as_slice(),
        COMPLETIONS_FLAGS.as_slice(),
    ]
    .into_iter()
    .flatten()
    .map(|flag| flag.name)
    .collect();
    in_tables.sort_unstable();
    in_tables.dedup();
    let classified: Vec<&str> = FLAGS.iter().map(|(flag, _)| *flag).collect();
    for flag in &in_tables {
        assert!(
            classified.contains(flag),
            "`{flag}` is a flag of a command and is in no row of FLAGS: say which key of the config file it is, or why it \
             belongs to its command alone (and give the row to `docs/config.md`)"
        );
    }
    for flag in &classified {
        assert!(
            in_tables.contains(flag),
            "`{flag}` is in FLAGS and no command has it any more: drop the row"
        );
    }
    let rows = pairs_under(CONFIG_DOC, "## Flags and keys")
        .unwrap_or_else(|| panic!("docs/config.md has no `## Flags and keys` table"));
    for (flag, link) in FLAGS {
        let said = match link {
            Link::Key(path) => {
                assert!(
                    is_key_path(path),
                    "`{flag}` names `{path}`, which is no key of the file"
                );
                (*path).to_owned()
            }
            Link::PerCommand(why) => {
                assert!(
                    !why.is_empty(),
                    "`{flag}` belongs to its command and says no why"
                );
                "none".to_owned()
            }
        };
        let row = rows.iter().find(|(first, _)| first == flag);
        assert_eq!(
            row.map(|(_, second)| second.as_str()),
            Some(said.as_str()),
            "docs/config.md's row for `{flag}`"
        );
    }
    let docs: Vec<&str> = rows.iter().map(|(first, _)| first.as_str()).collect();
    for flag in docs {
        assert!(
            classified.contains(&flag),
            "docs/config.md has a row for `{flag}`, which no command has"
        );
    }
}

#[test]
fn every_key_of_the_config_file_has_a_row_in_the_config_doc() {
    let rows = pairs_under(CONFIG_DOC, "## Every key")
        .unwrap_or_else(|| panic!("docs/config.md has no `## Every key` table"));
    let mut want: Vec<String> = crate::config::every_key()
        .into_iter()
        .map(|(key, _)| key.to_owned())
        .collect();
    want.extend(
        ENGINE
            .names()
            .into_iter()
            .map(|key| format!("engines.NAME.{key}")),
    );
    let have: Vec<String> = rows.into_iter().map(|(key, _)| key).collect();
    for key in &want {
        assert!(
            have.contains(key),
            "`{key}` is a key of the config file and has no row in docs/config.md's `## Every key`"
        );
    }
    for key in &have {
        assert!(
            want.contains(key),
            "docs/config.md's `## Every key` has a row for `{key}`, which the file does not take"
        );
    }
}

#[test]
fn the_config_doc_s_example_file_is_one_the_parser_takes() {
    let start = CONFIG_DOC.find("```json\n").map(|at| at + 8);
    let text = start
        .and_then(|at| CONFIG_DOC.get(at..))
        .and_then(|rest| rest.split("```").next())
        .unwrap_or_default();
    let parsed = crate::config::File::parse(text, std::path::Path::new("config.json"));
    assert!(
        parsed.is_ok(),
        "the example of docs/config.md is refused: {parsed:?}"
    );
    let file = parsed.unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(file.max_turns.map(std::num::NonZeroU32::get), Some(40));
    assert_eq!(file.timeout.map(std::num::NonZeroU64::get), Some(900));
    assert_eq!(file.show.len(), 3, "the example sets three show keys");
}

#[test]
fn the_documents_say_the_budget_table_and_the_default_the_code_holds() {
    use crate::config::Resolved;
    use crate::effort::{Budgets, EffortField, settle};

    const GUIDE: &str = include_str!("../../../../../docs/guide.md");
    const DESIGN: &str = include_str!("../../../../../docs/design.md");

    let words = Budgets::standard().words();
    let said = settle(&Resolved {
        effort_field: Some(EffortField::ReasoningBudget),
        ..Resolved::default()
    })
    .ok()
    .and_then(|settled| settled.default_line())
    .unwrap_or_else(|| panic!("a budget engine with no effort has a default line"));
    for (name, text) in [
        ("CHANGELOG.md", CHANGELOG),
        ("docs/commands.md", COMMANDS),
        ("docs/config.md", CONFIG_DOC),
        ("docs/features.md", FEATURES),
        ("docs/guide.md", GUIDE),
        ("docs/design.md", DESIGN),
    ] {
        assert!(
            text.replace('\n', " ").contains(&words),
            "{name} gives the table `{words}`"
        );
    }
    for (name, text) in [
        ("CHANGELOG.md", CHANGELOG),
        ("docs/commands.md", COMMANDS),
        ("docs/config.md", CONFIG_DOC),
        ("docs/guide.md", GUIDE),
    ] {
        assert!(
            text.replace('\n', " ").replace("  ", " ").contains(&said),
            "{name} gives the line a run says for the default: `{said}`"
        );
    }
    for (verb, gives_table) in [(Verb::Run, false), (Verb::Chat, true)] {
        let flag = flags_of(verb)
            .iter()
            .find(|flag| flag.name == "--effort")
            .unwrap_or_else(|| panic!("{verb:?} has --effort"));
        assert!(
            flag.about.contains("reasoning_budget"),
            "`tongs {verb:?} --help` names the way: {}",
            flag.about
        );
        assert!(
            !gives_table || flag.about.contains(&words),
            "`tongs {verb:?} --help` gives the table `{words}`: {}",
            flag.about
        );
    }
}

#[test]
fn security_md_names_every_toolchain_variable_a_command_gets() {
    for name in crate::chat::TOOLCHAIN_VARS {
        assert!(
            SECURITY.contains(&format!("`{name}`")),
            "SECURITY.md says which variables a command gets, and {name} is one"
        );
    }
}
