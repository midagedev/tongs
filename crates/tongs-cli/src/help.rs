//! The help texts, written from the tables the rest of the crate runs on: the flags of [`crate::args`], the directives
//! of [`crate::script`], the events of [`crate::eventlog`] and the exit codes of [`crate::exit`]. A flag, a directive, an
//! event or a code that exists is in the text; there is no second list to forget.

use std::fmt::Write as _;

use crate::args::{CHAT_FLAGS, CONFIG_FLAGS, Flag, RUN_FLAGS, SESSIONS_FLAGS};
use crate::chat::KEYS;
use crate::config::{ENGINE, LINES, MCP_SERVER, Shape, TOP};
use crate::eventlog::EVENTS;
use crate::exit::Exit;
use crate::script::DIRECTIVES;

/// The `--reuse` forms and what each says about the server: the grammar of `tongs_core::facts::ReuseModel`.
pub(crate) const REUSE_FORMS: [(&str, &str); 5] = [
    (
        "live-append:SLACK",
        "the slot keeps its last sequence and re-reads at least SLACK tokens (SLACK 1 or more)",
    ),
    ("message-starts", "reuse stops at the start of a message"),
    (
        "doubling:FIRST",
        "reuse restores at FIRST, 2*FIRST, 4*FIRST, ... tokens",
    ),
    (
        "whole",
        "all or nothing: only a request holding the whole held sequence reuses it",
    ),
    (
        "granular:MIN:STEP",
        "nothing under MIN tokens, then whole steps of STEP",
    ),
];

/// The columns of the outcome line, as `--help` explains them.
const LINE_FIELDS: [(&str, &str); 6] = [
    ("turn", "the line's number in the session, from 1"),
    (
        "prompt, cached",
        "the counts the server reported for the request; - when it reported none",
    ),
    ("reread", "prompt minus cached; - without counts"),
    (
        "floor",
        "the tokens the --reuse fact says the server must reuse; - without one",
    ),
    (
        "verdict",
        "met, missed, displaced, unknown, no_floor or not_reported",
    ),
    (
        "end",
        "the finish reason as sent, or cancelled, cut, error:TYPE",
    ),
];

/// Writes a two-column list: each name padded to the longest.
fn columns(out: &mut String, indent: &str, rows: &[(String, String)]) {
    let width = rows
        .iter()
        .map(|(name, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    for (name, text) in rows {
        // Writing to a `String` cannot fail.
        writeln!(out, "{indent}{name:<width$}  {text}").ok();
    }
}

fn exit_codes(out: &mut String) {
    out.push_str(
        "exit codes (a refusal prints `tongs: <name>: <what> — <next step>` to stderr):\n",
    );
    let rows: Vec<(String, String)> = Exit::ALL
        .iter()
        .map(|exit| {
            (
                format!("{:>2} {}", exit.code(), exit.name()),
                exit.meaning().to_owned(),
            )
        })
        .collect();
    columns(out, "  ", &rows);
}

/// The flags of a command as two columns, with `-h, --help` last.
fn flag_rows(out: &mut String, flags: &[Flag]) {
    let mut rows: Vec<(String, String)> = flags
        .iter()
        .map(|flag| {
            let name = match flag.value {
                Some(value) => format!("{} {value}", flag.name),
                None => flag.name.to_owned(),
            };
            let required = if flag.required { " (required)" } else { "" };
            (name, format!("{}{required}", flag.about))
        })
        .collect();
    rows.push(("-h, --help".to_owned(), "this text".to_owned()));
    columns(out, "  ", &rows);
}

/// The config file's place and keys, and the rule that combines it with the flags and the environment. The keys come
/// from the tables the parser runs on.
fn config_file(out: &mut String) {
    out.push_str("config file (JSON; no file is no config): --config FILE, else $TONGS_CONFIG, else $XDG_CONFIG_HOME/tongs/config.json\n");
    out.push_str("or $HOME/.config/tongs/config.json on Linux, macOS and the BSDs, %APPDATA%\\tongs\\config.json on Windows. A file named\n");
    out.push_str("by --config or $TONGS_CONFIG must exist. `tongs config` shows what it gives; `tongs config --init` writes a\n");
    out.push_str("starter. A key that is not listed is refused by name, never ignored.\n");
    for shape in [&TOP, &ENGINE, &MCP_SERVER] {
        shape_rows(out, shape);
    }
    out.push_str("\nsettings: a flag wins over the chosen engine's field. The engine is --engine NAME, else the file's `default`,\n");
    out.push_str("unless a server is given by hand (--endpoint or $TONGS_ENDPOINT): an address you give is a server of its own,\n");
    out.push_str("and no engine's model or key goes with it. With --engine NAME, $TONGS_ENDPOINT is not read, so an engine's key\n");
    out.push_str("goes to the engine's own address or to the one you typed as --endpoint, never to one that was only exported.\n");
    out.push_str("A switch (--exclusive, --reduced-motion) can only turn its setting on.\n\n");
}

/// The keys of one place in the config file as two columns.
fn shape_rows(out: &mut String, shape: &Shape) {
    // Writing to a `String` cannot fail.
    writeln!(out, "\nkeys of {}:", shape.of).ok();
    let rows: Vec<(String, String)> = shape
        .keys
        .iter()
        .map(|(key, about)| ((*key).to_owned(), (*about).to_owned()))
        .collect();
    columns(out, "  ", &rows);
}

/// `tongs --help`.
pub(crate) fn top(version: &str) -> String {
    let mut out = format!(
        "tongs {version}: an agent harness for OpenAI-compatible servers: a terminal chat, or a script run one outcome line a model turn\n\n"
    );
    out.push_str("usage:\n");
    let rows = [
        (
            "tongs chat [--endpoint URL] [flags]",
            "chat in this terminal, with tools in the work folder (tongs chat --help)",
        ),
        (
            "tongs run --endpoint URL --script FILE [flags]",
            "run a script (every flag, the script format and the output: tongs run --help)",
        ),
        (
            "tongs sessions [list] [--state-dir DIR]",
            "the sessions, one line each (tongs sessions --help)",
        ),
        (
            "tongs config [--init] [--engine NAME]",
            "the config file and the settings it gives, or a starter file (tongs config --help)",
        ),
        ("tongs --help, -h, help", "this text"),
        ("tongs --version, -V", "the version"),
    ]
    .map(|(name, text)| (name.to_owned(), text.to_owned()));
    columns(&mut out, "  ", &rows);
    out.push('\n');
    exit_codes(&mut out);
    out
}

/// `tongs run --help`.
pub(crate) fn run(version: &str) -> String {
    let mut out = format!(
        "tongs {version} run: run a script against an OpenAI-compatible server, one outcome line a model turn\n\n"
    );
    out.push_str("usage: tongs run --script FILE [--endpoint URL] [--engine NAME] [--config FILE] [--model NAME] [--reuse SPEC]\n");
    out.push_str(
        "                 [--exclusive] [--state-dir DIR] [--key-env NAME] [--show] [--events]\n\n",
    );
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &RUN_FLAGS);

    out.push_str("\nscript: one directive a line; blank lines and # lines are skipped; the text runs to the line's end,\n");
    out.push_str("with \\n for a newline and \\\\ for a backslash:\n");
    let rows: Vec<(String, String)> = DIRECTIVES
        .iter()
        .map(|(word, argument, text)| {
            (
                format!("{word} {argument}").trim_end().to_owned(),
                (*text).to_owned(),
            )
        })
        .collect();
    columns(&mut out, "  ", &rows);

    out.push_str("\nreuse forms (--reuse SPEC):\n");
    let rows: Vec<(String, String)> = REUSE_FORMS
        .iter()
        .map(|(form, text)| ((*form).to_owned(), (*text).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);

    out.push_str("\nstdout: one line a model turn, space-separated: turn prompt cached reread floor verdict end\n");
    let rows: Vec<(String, String)> = LINE_FIELDS
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);

    out.push_str("\nstderr, with --events: one JSON object a line, its `event` naming the kind. A refusal is the last line, plain\n");
    out.push_str("text (`tongs: <name>: <what> — <next step>`), after the `run_failed` line of the run that ended in it:\n");
    let rows: Vec<(String, String)> = EVENTS
        .iter()
        .map(|(kind, fields)| ((*kind).to_owned(), (*fields).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);

    out.push_str("\nstate directory: --state-dir DIR, else $XDG_DATA_HOME/tongs or $HOME/.local/share/tongs on Linux and\n");
    out.push_str("the BSDs, $HOME/Library/Application Support/tongs on macOS, %LOCALAPPDATA%\\tongs on Windows; a variable\n");
    out.push_str("that is unset, empty or not an absolute path is skipped. The journal of a run is DIR/sessions/<session id>.\n\n");
    config_file(&mut out);
    exit_codes(&mut out);
    out
}

/// `tongs chat --help`.
pub(crate) fn chat(version: &str) -> String {
    let mut out = format!(
        "tongs {version} chat: talk with a model in this terminal; the transcript stays in the terminal's scrollback\n\n"
    );
    out.push_str("usage: tongs chat [--endpoint URL] [--engine NAME] [--config FILE] [--session ID | --new] [--work DIR]\n");
    out.push_str("                  [--no-tools] [--theme NAME] [--reduced-motion] [--model NAME] [--reuse SPEC] [--exclusive]\n");
    out.push_str("                  [--state-dir DIR] [--key-env NAME]\n\n");
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &CHAT_FLAGS);
    out.push_str("\nkeys (an open tree or session list takes its keys first, then an open prompt, whose keys count from\n");
    out.push_str("0.4 s after it shows, then a running turn its stop and queue, then the composer the rest):\n");
    let rows: Vec<(String, String)> = KEYS
        .iter()
        .map(|(keys, what)| ((*keys).to_owned(), (*what).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);
    out.push_str("\ntools: read, list, grep, write, edit, move and shell, inside the work folder only. Reading asks nothing;\n");
    out.push_str("every other effect asks, showing the exact command or path. `a` (always) is kept in the session's journal\n");
    out.push_str("and covers the exact same command, or the same tool writing in the same folder. The work folder is a limit\n");
    out.push_str("on paths, not a sandbox: a command you allow runs as you.\n\n");
    out.push_str("state directory: as for tongs run (tongs run --help). The session's id is printed when the chat ends.\n\n");
    config_file(&mut out);
    exit_codes(&mut out);
    out
}

/// `tongs sessions --help`.
pub(crate) fn sessions(version: &str) -> String {
    let mut out = format!(
        "tongs {version} sessions: the sessions in the state directory, read without their locks (one may be open in a chat)

"
    );
    out.push_str(
        "usage: tongs sessions [list] [--state-dir DIR]

",
    );
    out.push_str(
        "flags (a value is the next argument or follows `=`):
",
    );
    flag_rows(&mut out, &SESSIONS_FLAGS);
    out.push_str(
        "
output: one line a session, in the order they were made:
",
    );
    out.push_str(
        "  ID  LAST-ACTIVITY (UTC)  TURNS  HEADS (the active one)  LAST-VERDICT  TITLE
",
    );
    out.push_str("a session whose journal cannot be read is listed with why; `tongs chat --session ID` opens one.

");
    exit_codes(&mut out);
    out
}

/// `tongs config --help`.
pub(crate) fn config(version: &str) -> String {
    let mut out = format!(
        "tongs {version} config: the config file, and the settings a command would run with\n\n"
    );
    out.push_str("usage: tongs config [--config FILE] [--engine NAME]\n");
    out.push_str("       tongs config --init [--config FILE]\n\n");
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &CONFIG_FLAGS);
    out.push_str("\noutput: one `key value` line a setting, `-` for one that is not set. Nothing secret is printed: a key is shown\n");
    out.push_str("by the name of its variable and whether it is set, an MCP server by its command and the names of its variables.\n");
    out.push_str("The file's shape is checked, not its values: a reuse fact or an address is checked when a command uses it.\n");
    let rows: Vec<(String, String)> = LINES
        .iter()
        .map(|(key, about)| ((*key).to_owned(), (*about).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);
    out.push('\n');
    config_file(&mut out);
    exit_codes(&mut out);
    out
}

#[cfg(test)]
mod tests;
