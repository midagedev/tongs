//! The help texts, written from the tables the rest of the crate runs on: the flags of [`crate::args`], the directives
//! of [`crate::script`], the events of [`crate::eventlog`] and the exit codes of [`crate::exit`]. A flag, a directive, an
//! event or a code that exists is in the text; there is no second list to forget.

use std::fmt::Write as _;

use crate::app::input::STDIN_LIMIT;
use crate::app::project;
use crate::args::{CHAT_FLAGS, CONFIG_FLAGS, Flag, RUN_FLAGS, SESSIONS_FLAGS};
use crate::chat::KEYS;
use crate::config::{ENGINE, LINES, MCP_SERVER, MOTION_WORDS, Shape, TOP};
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

/// The flags of a command as two columns, with `-h, --help` last; a flag with a one-letter form is written `-p, --prompt`.
fn flag_rows(out: &mut String, flags: &[Flag]) {
    let mut rows: Vec<(String, String)> = flags
        .iter()
        .map(|flag| {
            let names = match flag.short {
                Some(short) => format!("{short}, {}", flag.name),
                None => flag.name.to_owned(),
            };
            let name = match flag.value {
                Some(value) => format!("{names} {value}"),
                None => names,
            };
            (name, flag.about.to_owned())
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
    out.push_str("A switch (--exclusive, --reduced-motion) can only turn its setting on. $TONGS_REDUCED_MOTION is read between the\n");
    out.push_str(
        "flag and the file, whichever engine is named. It accepts only these words, in any case:\n",
    );
    out.push_str(MOTION_WORDS);
    out.push_str(".\nAny other value is refused by name, never guessed at.\n\n");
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

/// The width the paragraphs are wrapped at.
const WIDTH: usize = 118;

/// Writes `text` word-wrapped to [`WIDTH`] columns, then a blank line.
fn paragraph(out: &mut String, text: &str) {
    let mut line = String::new();
    for word in text.split_whitespace() {
        if !line.is_empty() && line.chars().count() + 1 + word.chars().count() > WIDTH {
            out.push_str(&line);
            out.push('\n');
            line.clear();
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    out.push_str(&line);
    out.push_str("\n\n");
}

/// Which command's help the project-file rules are written into: they differ in where the work folder is and in what
/// else may give a system text.
#[derive(Clone, Copy)]
enum Commands {
    Run,
    Chat,
}

/// The project file's rules, from the constants the code runs on.
fn project_file(out: &mut String, command: Commands) {
    let (name, limit) = (project::NAME, project::LIMIT);
    let (when, folder, then) = match command {
        Commands::Run => (
            "tongs run -p starts its session",
            "the current directory: tongs run has no --work",
            "A script run (--script) never reads it: a script measures, so what it sends must not depend on the folder it is run from, and --no-project-file changes nothing for it; a script that wants a system text writes a `system` line.",
        ),
        Commands::Chat => (
            "a new session starts",
            "--work DIR, else the current directory",
            "Only a new session reads it: --session and --continue keep the system text their journal holds, because a session's header is fixed for its life.",
        ),
    };
    paragraph(
        out,
        &format!(
            "project file: when {when}, tongs reads {name} from the root of the work folder ({folder}) and makes its text the system text, as it is. {then} Only that one name is read: no CLAUDE.md, no parent folder's file, no file in your home folder. The name may be a link, which is read through. A link to nothing, a name that is not a file, a file over {limit} bytes, and one that is not UTF-8 are refused by name (exit 78) and never cut; no file is no refusal. --no-project-file does not look for it. `tongs config` prints a `project_file` line for the current directory."
        ),
    );
}

/// `tongs --help`.
pub(crate) fn top(version: &str) -> String {
    let mut out = format!(
        "tongs {version}: an agent harness for OpenAI-compatible servers: a terminal chat, or a script run one outcome line a model turn\n\n"
    );
    out.push_str("usage:\n");
    let rows = [
        (
            "tongs chat [--endpoint URL] [-c] [flags]",
            "chat in this terminal, with tools in the work folder; -c goes on from the last session (tongs chat --help)",
        ),
        (
            "tongs run --endpoint URL (--script FILE | -p TEXT) [flags]",
            "run a script, or one prompt (every flag, the script format and the output: tongs run --help)",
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
    out.push_str("usage: tongs run (--script FILE | -p TEXT) [--endpoint URL] [--engine NAME] [--config FILE] [--model NAME]\n");
    out.push_str("                 [--reuse SPEC] [--exclusive] [--state-dir DIR] [--key-env NAME] [--show] [--events] [--no-project-file]\n\n");
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &RUN_FLAGS);
    out.push('\n');
    paragraph(
        &mut out,
        &format!(
            "prompt: -p TEXT (--prompt TEXT) runs one user turn with no script file; give it or --script, not both. TEXT is the turn as typed, with no escapes. The answer's text goes to stdout as it streams (--show is implied) and the outcome line goes to stderr, so `tongs run -p \"...\" > answer.txt` holds the answer alone. When standard input is not a terminal it is read to its end, up to {STDIN_LIMIT} bytes (more is refused as stdin_too_large), and put after the text with a blank line between, so `git diff | tongs run -p \"review this\"` works; a caller that leaves it open and silent needs `< /dev/null`. A script is never given standard input, and standard input alone, with neither flag, is refused. An empty prompt is exit 64, standard input that is not UTF-8 or is too large is 65, and one that cannot be read is 66. The exit is 0 only when the model ended its turn by itself (finish reason stop) with an answer: an answer cut by the length limit, an empty one, or one that ended on another finish reason is exit 79 (incomplete), with what arrived on stdout and the reason on stderr."
        ),
    );
    project_file(&mut out, Commands::Run);

    out.push_str("script: one directive a line; blank lines and # lines are skipped; the text runs to the line's end,\n");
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
    out.push_str("usage: tongs chat [--endpoint URL] [--engine NAME] [--config FILE] [--session ID [--here] | --new | -c] [--work DIR]\n");
    out.push_str("                  [--no-tools] [--no-project-file] [--theme NAME] [--reduced-motion] [--model NAME] [--reuse SPEC]\n");
    out.push_str(
        "                  [--exclusive] [--state-dir DIR] [--key-env NAME] [--no-mcp]\n\n",
    );
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &CHAT_FLAGS);
    out.push('\n');
    paragraph(
        &mut out,
        "continue: -c (--continue) reopens the session of this folder used last, as --session ID would: of the sessions started in the folder this run works in (--work, or the current directory), not of every session in the state directory. A session records the folder it was started in, in its journal's first header; a one-shot `tongs run -p` session counts, as one started in the current directory. The session used last is the one whose journal's last entry is the newest, which is the LAST-ACTIVITY column of `tongs sessions` (that list is in the order the sessions were made, not by activity) and the order of the chat's own session list. Of two with the same time, the one with the smaller session id. A session that never asked anything, or whose journal cannot be read, is passed over; so is one started in another folder, and one whose journal records no folder (it is older than the record). With none left the refusal is no_session_to_continue (exit 64), which says how many sessions were started in other folders, how many record no folder and how many journals could not be read, each only when there are some. It cannot be combined with --session, --new or --here (exit 64).",
    );
    paragraph(
        &mut out,
        "session folder: --session ID opens a session in the folder it was started in. From another folder, or for a session whose journal records no folder, it is refused before the terminal is taken (session_in_another_folder or session_folder_not_recorded, exit 64), naming both folders: run it from its folder (or pass --work FOLDER), or pass --here to open it in this folder on purpose, with this folder's tools. --here goes only with --session (exit 64 otherwise) and does not change the folder the journal records.",
    );
    project_file(&mut out, Commands::Chat);
    paragraph(
        &mut out,
        "terminal: colours follow the environment. NO_COLOR set and not empty means none: bold and underline mark what must be noticed, and every state is also in its words. Else COLORTERM=truecolor or 24bit gives 24-bit colour, a TERM that names 256color gives 256, else 16. TERM unset, empty or `dumb` names a terminal that cannot move the cursor the live region is drawn with: the chat is refused as dumb_terminal (exit 78), and `tongs run -p` is the way there. Shift-Enter adds a line only where the terminal speaks the kitty keyboard protocol, which the chat asks once when it starts (the standard query, then the device attributes query every terminal answers; a terminal that answers neither is taken as not speaking it); Alt-Enter and Ctrl-J work everywhere.",
    );
    out.push_str("keys (an open tree or session list takes its keys first, then an open prompt, whose keys count from\n");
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
    paragraph(
        &mut out,
        "MCP tools: the servers under `mcpServers` of the config file start with the chat, all at once, before its first session; the model sees each tool as mcp__NAME__TOOL, and every call asks first (`a` covers that one tool of that one server). A server that cannot start is a named row (mcp_start_failed) and the chat goes on without it; /mcp shows how each one started. Ctrl-C while they start cancels the ones still starting. --no-mcp starts none and says nothing; --no-tools starts none either. Servers come only from the config file, never from the work folder.",
    );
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
        "  ID  LAST-ACTIVITY (UTC)  TURNS  HEADS (the active one)  LAST-VERDICT  FOLDER  TITLE
",
    );
    paragraph(
        &mut out,
        "FOLDER is the folder the session was started in, written from ~ when it is under the home folder, and followed by (here) when it is the folder this command is run in; `-` means the journal records none (it is older than the record), so it is not known to belong anywhere.",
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
