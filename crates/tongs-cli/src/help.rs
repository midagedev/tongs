use std::fmt::Write as _;

use crate::app::input::STDIN_LIMIT;
use crate::app::project;
use crate::args::{
    CHAT_FLAGS, COMPLETIONS_FLAGS, CONFIG_FLAGS, DOCTOR_FLAGS, Flag, MEMORY_FLAGS, RUN_FLAGS,
    SEND_FLAGS, SERVER_FLAGS, SESSIONS_FLAGS,
};
use crate::chat::KEYS;
use crate::config::{
    ENGINE, HOOK, HOOKS, MCP_SERVER, MOTION_WORDS, PERMISSIONS, SHOW, Shape, TOP, lines,
};
use crate::eventlog::EVENTS;
use crate::exit::Exit;
use crate::headless::RESULT;
use crate::script::DIRECTIVES;
use crate::system;
use tongs_core::inbox::{LINE_MAX as MAIL_LINE_MAX, PER_TURN, SENDER_MAX};
use tongs_core::memory::{FILE_MAX, LINE_MAX};
use tongs_core::outbox::{PER_RUN, TEXT_MAX};
use tongs_core::run::Limits;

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

const REUSE_SERVERS: &str = "llama-server and bloomery-serve both want --reuse live-append:1 with --exclusive (a request below its\nfloor is then never unknown); another server wants the form its documentation says, and with none given a request\nthat reports counts is no_floor.\n";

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
        "the finish reason as sent, or cancelled, cut, error:TYPE or refused:TYPE",
    ),
];

fn columns(out: &mut String, indent: &str, rows: &[(String, String)]) {
    let width = rows
        .iter()
        .map(|(name, _)| name.chars().count())
        .max()
        .unwrap_or(0);
    for (name, text) in rows {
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

fn config_file(out: &mut String) {
    out.push_str("config file (JSON; no file is no config): --config FILE, else $TONGS_CONFIG, else $XDG_CONFIG_HOME/tongs/config.json\n");
    out.push_str("or $HOME/.config/tongs/config.json on Linux, macOS and the BSDs, %APPDATA%\\tongs\\config.json on Windows. A file named\n");
    out.push_str("by --config or $TONGS_CONFIG must exist. `tongs config` shows what it gives; `tongs config --init` writes a\n");
    out.push_str("starter. A key that is not listed is refused by name, never ignored.\n");
    for shape in [
        &TOP,
        &SHOW,
        &ENGINE,
        &MCP_SERVER,
        &PERMISSIONS,
        &HOOKS,
        &HOOK,
    ] {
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
    out.push_str(".\nAny other value is refused by name, never guessed at. $TONGS_ASK_BUDGET takes the same words and wins over the\n");
    out.push_str("file's `ask_budget`: off makes a start send no request to find out whether its server takes a thinking budget.\n");
    out.push_str("$TONGS_KEYBOARD_PROBE takes off or a whole number of milliseconds from 1 to 10000 (empty is not given) and wins\n");
    out.push_str("over the file's `keyboard_probe`: it is how long `tongs chat` waits at start for the terminal to say whether it\n");
    out.push_str("speaks the kitty keyboard protocol, and off asks nothing.\n\n");
}

fn shape_rows(out: &mut String, shape: &Shape) {
    writeln!(out, "\nkeys of {}:", shape.of).ok();
    let rows: Vec<(String, String)> = shape
        .keys
        .iter()
        .map(|(key, about)| ((*key).to_owned(), (*about).to_owned()))
        .collect();
    columns(out, "  ", &rows);
}

const WIDTH: usize = 118;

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

#[derive(Clone, Copy)]
enum Commands {
    Run,
    Chat,
}

fn system_text(out: &mut String, command: Commands) {
    let limit = system::FILE_LIMIT;
    let (who, script) = match command {
        Commands::Run => (
            "tongs run -p or tongs run PROMPT",
            " A script run (--script) refuses --system and ignores the config file's `system`: a script writes its own `system` line.",
        ),
        Commands::Chat => ("tongs chat", ""),
    };
    paragraph(
        out,
        &format!(
            "system text: a new session of {who} starts with a system text that never changes in the session and is kept in its header: the chosen text, and the project file after it. --system SETTING (the config file's key `system`; the flag wins) chooses the chosen text: `default` is the built-in text (one for a session with tools, a shorter one for a session with none: --no-tools, and `tongs run -p`); `none` is no text of its own, so the project file alone, or nothing; anything else is the path of a text file (at most {limit} bytes, UTF-8, read once when the session starts, from the folder tongs was started in) that replaces the default text. Exactly `default` and `none` are the words, so a file called none is written ./none. A file that is not there, is not a file, cannot be read, is longer than {limit} bytes or is not UTF-8 is refused by name (exit 78) before any request, and never cut or replaced by the default.{script} `tongs config --system` prints to stdout exactly what a new session started in this folder would send (`--no-tools` for a session with no tools), and one line a part on stderr with its source and byte length; `tongs config` prints the `system` and `system_source` lines. A session that is opened again keeps the header it was made with. What is true only now (the work folder, the platform, the date in UTC, whether the folder is in a git repository; that nobody is at the terminal, or that a person is back; that the run has used its turns) is never in the system text: tongs writes it as a note, a message of its own, to the journal before the message of the run that needs it, once and never again: the place note once per session, the date being that of the session's first run and never refreshed; the unattended note at the start of a `tongs run` whose session's last such note is not `unattended`; the attended note at the start of a chat run whose session's last such note is `unattended`; the limit note at the last turn. The chat shows each as one dim row; --json and --events name its kind and entry. A tongs older than this reads a journal with notes as an entry of a kind it does not know and refuses it by name, asking for an upgrade."
        ),
    );
    let (who, scope) = match command {
        Commands::Run => (
            "tongs run PROMPT",
            " A -p run and a script are never told one: --language is refused there and the config file's `language` is not read.",
        ),
        Commands::Chat => ("tongs chat", ""),
    };
    paragraph(
        out,
        &format!(
            "reply language: --language NAME (the config file's key `language`; the flag wins) says which language the model answers in, whatever language the files, tool results and notes are in. NAME is free text you write (Korean, Spanish, Brazilian Portuguese): one line of 1 to {max} characters with no control character, white space around it cut; a bad one is refused by name before any request (exit 64 from the flag, 78 from the file), never cut or replaced. A new session of {who} then has the sentence `Answer the user in NAME, whatever language the files, tool results and notes are in. Keep code, commands, file contents, identifiers and quoted output as they are.` in its system text in place of the built-in text's `Answer in the user's language.`; after a text file of your own (--system PATH) it is a last line and the file is not edited, and with --system none it adds nothing (`tongs config` says so; --language with --system none on one command line is refused). It is decided once, when the session starts, and kept in the header: a session that is opened again keeps the language it was made with, and the prompt cache's prefix does not move. Without it no byte of any request changes. No language is taken from the locale: a wrong guess is worse than none.{scope}",
            max = crate::language::MAX_CHARS
        ),
    );
}

fn mail_rules(out: &mut String, command: Commands) {
    let (who, reader, shown) = match command {
        Commands::Run => (
            "the run",
            "the run",
            "--json and --events name them (`received`, `inbox_refused`, `posted`).",
        ),
        Commands::Chat => (
            "the chat's sessions",
            "the chat",
            "The chat draws a message as a dim row `message from NAME: ...`, apart from what you typed, and a session opened later in the chat (/new, the session list) starts at the end of the file, so a line written before it opened is not read by it.",
        ),
    };
    paragraph(
        out,
        &format!(
            "inbox: --inbox FILE is a plain text file whoever started {reader} appends to, one JSON object a line, {{\"from\":\"NAME\",\"text\":\"...\"}} (`tongs send --inbox FILE TEXT` writes one whole, with one write call, so several senders lose nothing). {who} reads it before a request, never in the middle of an answer or a tool call, and gives each line to the model once, as a message from its sender; the journal keeps the sender and how far the file was read, so -c and --session read on from there and repeat nothing. A line that is not a message (not JSON of that shape, not UTF-8, over {MAIL_LINE_MAX} bytes, no text, a sender of more than {SENDER_MAX} characters) is skipped by name (inbox_line_not_a_message and its kin), said in the journal and as an event; at most {PER_TURN} lines are read before a request, the rest before the next. A turn that would end because the model made no call looks once more, without waiting: a message found then makes it go on. The file may be missing until the first line; one that is shorter than the session has read was replaced and is refused (inbox_cut). Keep it outside the work folder: a command the model runs can write inside it, and what it wrote would be read as the sender's. {shown}"
        ),
    );
    paragraph(
        out,
        &format!(
            "outbox: --outbox FILE gives the model of a new session a `tell` tool: one line appended to FILE, {{\"at\":\"UTC\",\"session\":\"ID\",\"turn\":N,\"text\":\"...\"}}, for whoever started {reader} to read while it works; at most {TEXT_MAX} bytes a call and {PER_RUN} calls a run, and a call over a bound is answered with its name (outbox_text_too_long, outbox_full). It asks nothing in any mode: it changes no file of the work folder. A session keeps the tools it was made with: --outbox on a session made without it is refused (outbox_not_in_session), and one made with it and opened without answers a `tell` call unknown_tool. A final answer is still the run's output, not a `tell`. --inbox and --outbox may not name one file (inbox_is_outbox); --outbox goes with tools, so not with --no-tools."
        ),
    );
}

fn project_file(out: &mut String, command: Commands) {
    let (name, fallback, limit) = (project::NAME, project::FALLBACK, project::LIMIT);
    let heading = system::PROJECT_JOIN.trim();
    let fallback_heading = system::CLAUDE_JOIN.trim();
    let (when, folder, then) = match command {
        Commands::Run => (
            "tongs run -p or tongs run PROMPT starts its session",
            "the current directory, or --work DIR for a PROMPT",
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
            "project file: when {when}, tongs reads {name} from the root of the work folder ({folder}) and adds its text, as it is, to the system text after the chosen text and the heading `{heading}` (with `system` set to none it is the system text alone, as it is). {then} Where the folder has no {name}, its {fallback} is read instead, under the heading `{fallback_heading}`; the first screen of a chat and the standard error of a run say which file was read when it is the {fallback}, and when both are there ({name} wins, and the {fallback} is named as not read). A line in a {fallback} that imports another file (`@path`) is not followed: the model gets the line and not the file. Only those two names are read: no other harness's file, no parent folder's file, no file in your home folder. The name may be a link, which is read through. A link to nothing, a name that is not a file, a file over {limit} bytes, and one that is not UTF-8 are refused by name (exit 78) and never cut; no file is no refusal. An {name} that is there and cannot be used is refused, and the {fallback} is not read in its place. --no-project-file does not look for it (for either name). `tongs config` prints a `project_file` line for the current directory."
        ),
    );
}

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
            "the sessions, one line each; `tongs sessions export ID` writes one out as a document (tongs sessions --help)",
        ),
        (
            "tongs memory [--edit [--user]] [--work DIR]",
            "the notes earlier sessions saved, and the files they are in; --edit opens one in your editor (tongs memory --help)",
        ),
        (
            "tongs send (--to ID | --inbox FILE) [--from NAME] (TEXT | -)",
            "append one message to the inbox of a run or a chat that was started with --inbox (tongs send --help)",
        ),
        (
            "tongs config (--init | [--system] [--engine NAME] | get KEY | set KEY VALUE | unset KEY)",
            "the config file and the settings it gives (with where each came from), the system text a new session would send (--system), a starter file (--init), or one key read, written or removed (tongs config --help)",
        ),
        (
            "tongs run PROMPT [flags]",
            "run one prompt with the chat's tools and nobody to ask (tongs run --help)",
        ),
        (
            "tongs doctor [--endpoint URL] [--save]",
            "ask a server what it can do, and see what tongs will do about each gap (tongs doctor --help)",
        ),
        (
            "tongs server [--endpoint URL] [--json] [--watch SECONDS]",
            "show what the configured server reports now: health, slots, cache and metrics (tongs server --help)",
        ),
        (
            "tongs completions (bash | zsh | fish)",
            "print a shell completion script generated from tongs's commands and flags (tongs completions --help)",
        ),
        (
            "tongs",
            "typed alone in a terminal: the same as `tongs chat`; with input or output piped it is refused as no_command",
        ),
        (
            "tongs --help, -h, help [COMMAND]",
            "this text, or the help of one command: `tongs help run` is `tongs run --help`",
        ),
        ("tongs --version, -V", "the version"),
    ]
    .map(|(name, text)| (name.to_owned(), text.to_owned()));
    columns(&mut out, "  ", &rows);
    out.push('\n');
    exit_codes(&mut out);
    out
}

pub(crate) fn run(version: &str) -> String {
    let mut out = format!(
        "tongs {version} run: run a prompt with the chat's tools and nobody to ask, or a script or one prompt with no tools, against an OpenAI-compatible server\n\n"
    );
    out.push_str("usage: tongs run (PROMPT | - | -p TEXT | --script FILE) [--endpoint URL] [--engine NAME] [--config FILE] [--model NAME]\n");
    out.push_str("                 [--reuse SPEC] [--exclusive] [--state-dir DIR] [--key-env NAME] [--show] [--events] [--no-project-file]\n");
    out.push_str("                 [--mode MODE] [--max-turns N] [--timeout SECONDS] [--idle-timeout SECONDS] [--json [--json-deltas WORD] | --quiet] [--work DIR] [-c | --session ID [--here]]\n");
    out.push_str("                 [--system SETTING] [--no-tools] [--no-mcp] [--no-memory] [--no-skills] [--no-hooks] [--trust-project-hooks SHA256] [--trust-folder-config SHA256] [--sandbox NAME]\n");
    out.push_str("                 [--shell-env NAME]... [--effort WORD] [--language NAME] [--add-dir PATH]... [--freeze GLOB]... [--freeze-detect-only]\n");
    out.push_str("                 [--inbox FILE] [--outbox FILE] [--output-schema FILE]\n\n");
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
    system_text(&mut out, Commands::Run);
    agent_run(&mut out);
    mail_rules(&mut out, Commands::Run);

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
    out.push_str(REUSE_SERVERS);

    out.push_str("\nstdout: one line a model turn, space-separated: turn prompt cached reread floor verdict end\n");
    let rows: Vec<(String, String)> = LINE_FIELDS
        .iter()
        .map(|(name, text)| ((*name).to_owned(), (*text).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);

    out.push_str("\nstderr, with --events: one JSON object a line, its `event` naming the kind. A refusal is the last line, plain\n");
    out.push_str("text (`tongs: <name>: <what> — <next step>`): alone when nothing ran, else after the last line of the run it is about,\n");
    out.push_str("the `run_failed` line of a run that failed or the `run_ended` line of one that ended on what is refused (a prompt's\n");
    out.push_str("answer that is not whole, a `cancel` its answer never reached):\n");
    let rows: Vec<(String, String)> = EVENTS
        .iter()
        .map(|(kind, fields)| ((*kind).to_owned(), (*fields).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);

    out.push_str("\nA character a terminal acts on that JSON leaves raw (DEL, the C1 controls and the bidirectional overrides) is\n");
    out.push_str("written in these lines as its `\\uXXXX` escape, whatever stream they go to: a terminal never acts on what the\n");
    out.push_str("model, a tool or the server wrote, and a parser reads back the same text.\n");

    out.push_str("\nstate directory: --state-dir DIR, else $XDG_DATA_HOME/tongs or $HOME/.local/share/tongs on Linux and\n");
    out.push_str("the BSDs, $HOME/Library/Application Support/tongs on macOS, %LOCALAPPDATA%\\tongs on Windows; a variable\n");
    out.push_str("that is unset, empty or not an absolute path is skipped. The journal of a run is DIR/sessions/<session id>.\n\n");
    config_file(&mut out);
    exit_codes(&mut out);
    out
}

fn agent_run(out: &mut String) {
    paragraph(
        out,
        &format!(
            "run PROMPT: `tongs run \"fix the failing test\"` (or `-` to read the prompt from standard input, up to {STDIN_LIMIT} bytes) runs one user turn with the chat's tools (read, list, grep, write, edit, shell and the MCP servers of the config file) in the work folder (--work DIR, else the current directory), by the same loop, config, journal and session store as `tongs chat`: the session it writes opens in `tongs chat -c`, and `tongs run -c PROMPT` (--session ID [--here] for another) goes on in the last one, its next request carrying the same prefix. --no-tools gives the model none, --no-mcp starts no MCP server. A saved session goes on where it last ran, by the chat's rule: -c and --session send the request to the engine the journal's last `engine` entry names, with the other flags applied to it, and --engine, --endpoint or --model on the command line move the session there and write that `engine` entry, as /model does in the chat (none of them: nothing is written for a session that holds no entry). An engine the config file no longer has and one whose settings cannot be used now (a key variable unset) are refused as session_engine_unavailable (exit 78) with the prompt not sent: name the engine with --engine NAME or --endpoint URL, or start a new session. A session that last ran on an address an earlier command line gave (the journal holds the engine that served, never the URL) goes on at the address $TONGS_ENDPOINT holds when the same model answers there, and writes nothing; another model answering there is the same refusal, which shows that address and both models, and a start on an engine of the config file, which cannot tell, is refused too. A prompt given as an argument never reads standard input. --show and --events belong to -p and --script, and the flags of this paragraph to PROMPT: a flag that does not belong is refused by name (exit 64)."
        ),
    );
    paragraph(
        out,
        "asks: nobody is there to answer, so a call that would ask in the chat is not run and not waited for: the model reads `needs_approval: <what it would do> asks, and `tongs run` has no one to ask — run with --mode edits, --mode all, or an allow rule for <the rule's text>` as that call's result, after the word `rejected:` the wire puts before a host's reason (the ways that would not let it run are left out), the run goes on, and the summary counts it; the calls after it in the same turn are not run, as after a rejection in the chat. One decision serves the chat and this: --mode ask (the default: the config file has no mode key) asks for everything but reading; edits lets a file write or edit inside the work folder run, and a command and an MCP call are refused; plan runs nothing that changes anything (the call is answered plan_mode); all runs every call except frozen paths. A write into .git, the config file, the state directory or repository hooks is refused in every mode but all; a write or edit touching a frozen path (--freeze / permissions.frozen) is refused in every mode including all (`frozen: <path> is read-only in this run`), counted in refusals.frozen without forcing exit 80, and the run goes on. The config file's permissions rules are read as in the chat: a deny rule refuses the call in any mode (denied_by_rule); an allow rule lets its call run in ask, edits and all. Plan mode refuses what changes anything before an allow rule is read, and a protected place asks whatever the rules say.",
    );
    let limits = Limits::default();
    paragraph(
        out,
        &format!(
            "bounds: --max-turns N is the most model turns the run takes (default {turns}, the limit the harness has for every client; the config file's `max_turns` and `timeout` give the same two bounds, and a flag wins; the session is saved to continue from with `tongs run -c PROMPT`). When the last of them still called tools, those calls run, then tongs writes a note that the run has reached its limit and asks the model once more, with the tool list unchanged and no call allowed: its answer is the run's last message, and a call it makes anyway is not run and is answered turn_limit. The run then stops as turn_limit (exit 79, whichever the answer was), and its summary counts that extra request among its turns, so a run that stopped at the limit shows N + 1. --timeout SECONDS bounds the run from its first request to its end, the waits of retries and the compaction after the answer included; the engine's connect, the MCP servers' start and the opening of the session come before it and are not counted (the connect and the servers' start have their own timeouts). When the time is up the request and the running tool are cancelled (a tool's whole process group) and the run is journaled, exit 81. The repeat guard looks for one call made again with the same arguments and given the same result: after {repeats} such results in a row the next one is not run and the model is told once (repeat_blocked), and the same call once more ends the run (repeat_limit); any other call, or another result, starts the count again, so the guard catches identical calls only, not a model that varies them, which the turn limit bounds. The slip guard ends the run (slip_limit) when {slips} turns in a row hold no usable call where one was due. SIGINT, SIGTERM, SIGHUP and SIGQUIT cancel the run the same way and exit with their own code (130, 143, 129, 131); a second one ends the run at once. --idle-timeout SECONDS (default 300; the config file's `idle_timeout`) bounds how long a stream that began may say nothing between two pieces: past it the request is stopped and sent again under the retry rule, and the retries gone the run ends engine_unavailable (exit 75); the wait before the first piece is not under it. The result reports every bound. No MCP server and no tool process is left behind.",
            turns = limits.turns,
            repeats = limits.repeats,
            slips = limits.slips,
        ),
    );
    paragraph(
        out,
        "sandbox: a command the model runs with shell is held by the OS (Landlock on Linux, sandbox-exec on macOS) to writing only in the work folder and a temp folder made for the run, as in `tongs chat`; --sandbox off or the config file's `sandbox` lifts it. It is settled once, by the chat's own rule, before the first request. Where this machine cannot enforce it and nothing was asked, the run says `no sandbox: <reason>` once on stderr (also with --quiet) and in the result's `sandbox`, and goes on unconfined; with work-folder asked for by name the run ends before its first request (exit 78). Reads, the network and MCP servers are not confined; a run with --no-tools has no shell, and -p and --script have no tools, so they confine nothing.",
    );
    paragraph(
        out,
        "partial result: a run that does not end whole (its exit is not 0: a bound, --timeout, a signal, a failure, or a refused call) says on stderr, after the refusal's line and before the summary line, what it changed in the work folder so far: `tongs: partial_result: as far as it got, the run wrote out.txt; edited a.txt — the session holds the run so far; `tongs run --session ID` goes on from it`, also with --quiet, and the exit does not change. It is read from the run's own tool calls that ran and returned, never from a scan of the folder: a file counts as written or edited when its call returned; a call cut off while it ran is named as one that may or may not have changed its path; a shell command and an MCP call are counted as calls whose changes are not listed, never named. More than six paths of a kind are cut with the count of the rest. With --json there is no such line and the result's `changed` holds every path.",
    );
    paragraph(
        out,
        "output: stdout is the final text alone, and stderr one row a tool call (a mark, the tool, its argument, the outcome and its time, as the chat's rows), one row for each wait before a retry (a request refused with 429, 529, 502, 503 or 504, or whose connection was refused or reset after the server had answered this run before, is sent again: a request-rate 429 up to 15 times, after 1, 2, 4, 8 and 16 s then 30 s for each of ten more (331 s in all), or under --timeout every 30 s for as long as a wait and 30 s more fit in the time left, and the rest up to five times; under --timeout no wait is begun that would not end before the limit, and the run ends with the failure's own exit, 75; the row says why, which retry of the count, and in how long; a 429 whose body says the quota or balance is spent is not retried and ends `quota_spent`, exit 69). A stream that ended in an error naming a load, or went silent for --idle-timeout seconds after its first piece, is sent again the same way, its text dropped, and last one line with the turns, tool calls, refusals, tokens and cache verdicts, and the retries and the time they waited when there were any. --json: stdout is one JSON object a line and nothing else: the session line, then the events as --events writes them (the kinds below), then a last `result` object; stderr then has no row and no summary line, but still a refusal's line, the `no sandbox` line, the `shell_env_not_set` line and the lines about the MCP servers; --json-deltas off writes the streamed text a block at a time: the pieces of one text or reasoning block are held and written as one `text_delta` or `thought_delta` line when the next event comes (or the run ends), holding all of the block's text in order, so a long answer is a few lines, not one a piece; no other event and not the `result` changes, and without the flag (or with `on`) the lines are the ones every earlier build wrote; --quiet: only the final text (no retry row), a refusal's line when the exit is not 0, and the `no sandbox` line when the machine could not give the sandbox; --json with --quiet is refused (exit 64). A refusal before the first request (a flag, the config file, the prompt, the work folder, a server that cannot be reached, a session that cannot be made) is its named line on stderr and its exit, with nothing on stdout; from the first request on, the last line of stdout is the result, also when a signal, --timeout or an engine failure ended the run (not when stdout cannot be written, or the events fell behind, which is a defect). Compaction: between two rounds of the tool loop, and after a whole answer, when the policy of the config file says the prompt reached its share of the window (the file's `context`, else the server's), as in the chat; a compaction inside the loop that fails stops the run's compactions with a `compaction_stopped` row, and one after the answer is in the result's `compaction`; neither changes the exit.",
    );
    out.push_str("result (the last --json line):\n");
    let rows: Vec<(String, String)> = RESULT
        .iter()
        .map(|(key, text)| ((*key).to_owned(), (*text).to_owned()))
        .collect();
    columns(out, "  ", &rows);
    out.push('\n');
    paragraph(
        out,
        "exit of a PROMPT run: 0 when the model ended its turn with an answer and no non-frozen call was refused (frozen-path refusals are counted in refusals.frozen and keep the run's own exit code); 80 (refused) when it did, and at least one non-frozen call was refused, so a script can tell a task it did not do; 79 (incomplete) at turn_limit, repeat_limit, slip_limit, an answer cut by the length limit three times in a row (two go-ons) or an empty one; 81 (timed_out); 130, 143, 129 or 131 for the signal; the other codes below as for any run (a failed engine is 69 or 75, a bad config 78).",
    );
}

pub(crate) fn chat(version: &str) -> String {
    let mut out = format!(
        "tongs {version} chat: talk with a model in this terminal; the transcript stays in the terminal's scrollback\n\n"
    );
    out.push_str("usage: tongs chat [--endpoint URL] [--engine NAME] [--config FILE] [--session ID [--here] | --new | -c] [--work DIR]\n");
    out.push_str("                  [--no-tools] [--no-project-file] [--theme NAME] [--reduced-motion] [--sandbox NAME] [--model NAME]\n");
    out.push_str(
        "                  [--reuse SPEC] [--exclusive] [--state-dir DIR] [--key-env NAME] [--no-mcp] [--allow-all] [--mode MODE]\n",
    );
    out.push_str("                  [--system SETTING] [--no-memory] [--no-skills] [--no-hooks] [--trust-project-hooks SHA256] [--trust-folder-config SHA256] [--shell-env NAME]...\n");
    out.push_str("                  [--effort WORD] [--language NAME] [--add-dir PATH]... [--freeze GLOB]... [--freeze-detect-only]\n");
    out.push_str("                  [--inbox FILE] [--outbox FILE]\n\n");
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
    system_text(&mut out, Commands::Chat);
    mail_rules(&mut out, Commands::Chat);
    paragraph(
        &mut out,
        "terminal: colours follow the environment. NO_COLOR set and not empty means none: bold and underline mark what must be noticed, and every state is also in its words. Else COLORTERM=truecolor or 24bit gives 24-bit colour, a TERM that names 256color gives 256, else 16. TERM unset, empty or `dumb` names a terminal that cannot move the cursor the live region is drawn with: the chat is refused as dumb_terminal (exit 78), and `tongs run -p` is the way there. Shift-Enter adds a line only where the terminal speaks the kitty keyboard protocol, which the chat asks once when it starts (the standard query, then the device attributes query every terminal answers; a terminal that answers neither is taken as not speaking it); Alt-Enter and Ctrl-J work everywhere.",
    );
    out.push_str("keys (an open tree or session list takes its keys first, then an open prompt, whose y, a, n and Enter count from\n");
    out.push_str("0.4 s after it shows and whose Esc counts at once, then a running turn its stop and queue, then the composer the rest):\n");
    let rows: Vec<(String, String)> = KEYS
        .iter()
        .map(|(keys, what)| ((*keys).to_owned(), (*what).to_owned()))
        .collect();
    columns(&mut out, "  ", &rows);
    out.push_str("\ntools: read, list, grep, write, edit and shell, inside the work folder only. Reading asks nothing;\n");
    out.push_str("every other effect asks, showing the exact command or path, unless the mode or a rule below says otherwise. `a` (always) is kept in the session's journal\n");
    out.push_str("and covers, on the branch you are on, the exact same command, that tool writing anywhere in the work folder, or that one tool of an MCP\n");
    out.push_str("server. The work folder is a limit on paths: a command you allow runs as you, held by the OS to writing only in the work folder\n");
    out.push_str("and the session's temp folder unless --sandbox off (reads and the network are not confined; `tongs config` says what holds).\n\n");
    paragraph(
        &mut out,
        "modes: four, shown at the right end of the status line in words (`mode ask`; on a narrow line just `ask`, and where an approval's question needs the line, the question). ask (the default) asks for every effect but reading. edits lets a file write or edit inside the work folder run without asking; a command and an MCP call still ask. plan runs nothing that changes anything: such a call is answered to the model as plan_mode and you are not asked; reads still run. all asks about nothing else, and only a chat started with --allow-all can be put in it (/mode all, or --mode all beside --allow-all); without --mode a new chat starts in ask, --mode is a command-line flag only (never a config key), and a session left in all and reopened with --allow-all is in all again (the chat says so). Shift-Tab goes ask, edits, plan, ask and never enters all; /mode NAME sets any; /mode lists them. A switch applies from the next call: an approval already on screen stays a question. A switch is written to the session's journal at once, or when the run or move that holds the session ends, and a chat quit meanwhile writes it first (a row says so by name when it cannot: mode_not_recorded). The session a chat starts with (--session, -c) is put back in the mode it was left in (a row says so when it is not ask) unless --mode overrides it, except that `all` comes back as ask unless the chat was started with --allow-all again (the chat says so); a session opened inside the running chat (Ctrl-O, /new) keeps the mode the chat is in. A write or a move into .git, the tongs config file or the tongs state directory asks in every mode but all, and so does a move of a folder that holds the config file or the state directory. A write or a move touching a path a frozen glob matches (`permissions.frozen` in the config file, then --freeze) asks one-shot as `protected: frozen path` in every mode including `all` (in `tongs run PROMPT`, where nobody can answer, the call is refused to the model as `frozen: <path> is read-only in this run` and the run continues, counted under `refusals: frozen N`).",
    );
    paragraph(
        &mut out,
        "rules: `permissions` in the config file has `allow` and `deny` lists and a `frozen` list of globs. A rule is a tool name (read, list, grep, write, edit or shell, which only a deny rule may name bare), mcp__SERVER__TOOL, mcp__SERVER__* for every tool of a server, or for the shell tool shell(PROGRAM ARG) for exactly those words, shell(PROGRAM ARG *) for those words and anything after them, shell(*) for any command: `*` only ends a pattern, there is no other wildcard and no regex. A shell command with an operator (; & | < > ` $ ( ) a backslash or a line break) never matches an allow rule, so it asks; a deny rule matches a command if any part between its operators fits. Order, first that applies wins: a deny rule refuses the call (the model is told which rule: denied_by_rule), then plan mode refuses it, then a protected place asks whatever a rule or an earlier answer says, then an allow rule lets it run, then the mode, then the person's earlier answers, then the question. A rule that does not parse stops the chat before it starts, naming the rule and its column (config_bad_rule, exit 78); so does a frozen glob that does not parse (config_bad_frozen_glob, exit 78). A glob of `frozen` is relative to the work folder (`tests/**`, `*.lock`), a `!` before one carves a path out, and the last match wins; --freeze GLOB adds globs after the file's. Rules match text: they are not a sandbox, and a command you allow runs as you.",
    );
    paragraph(
        &mut out,
        "MCP tools: the servers under `mcpServers` of the config file start with the chat, all at once, before its first session; the model sees each tool as mcp__NAME__TOOL, and every call asks first, unless the mode or a rule decides it (`a` covers that one tool of that one server). A server that cannot start is a named row (mcp_start_failed) and the chat goes on without it; /mcp shows how each one started. Ctrl-C while they start cancels the ones still starting. --no-mcp starts none and says nothing; --no-tools starts none either. Servers come only from the config file, never from the work folder.",
    );
    out.push_str("state directory: as for tongs run (tongs run --help). The session's id is printed when the chat ends.\n\n");
    config_file(&mut out);
    exit_codes(&mut out);
    out
}

pub(crate) fn sessions(version: &str) -> String {
    let mut out = format!(
        "tongs {version} sessions: the sessions in the state directory, read without their locks (one may be open in a chat), listed one line each or written out as a document

"
    );
    out.push_str(
        "usage: tongs sessions [list] [--state-dir DIR]
       tongs sessions export ID [--format WORD] [--head NAME] [--state-dir DIR]

",
    );
    out.push_str(
        "flags (a value is the next argument or follows `=`; --format and --head go with export alone):
",
    );
    flag_rows(&mut out, &SESSIONS_FLAGS);
    out.push_str(
        "
output of the list: one line a session, in the order they were made:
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
    out.push_str(
        "a session whose journal cannot be read is listed with why, and one that never asked anything is not listed;
`tongs chat --session ID` opens one.

",
    );
    out.push_str(
        "output of export: the path of one head of the session, from its root, as --format says. Without --head it is the
active head; a head the session does not have is refused by name, with the ones it has. Nothing is taken from the
session's lock and nothing is written to the journal, so a session a chat has open is written as it stands.
",
    );
    paragraph(
        &mut out,
        "md (or markdown, the default) writes a Markdown document: a title, what the journal records (the head, the folder, the counts), then a section a path entry in order, the user's words, the assistant's text and its tool calls, each tool's result, the commands the person ran, the notes and a compaction's summary. json writes one JSON object with sorted keys: the session, the head, the folder, the turns, and the entries in order, each with its id, its time in UTC, its kind and what it holds. atif writes the same path as one ATIF-v1.8 trajectory, the JSON a Harbor agent leaves as agent/trajectory.json: a step a system prompt, a user's words, a note or an answer, each tool's result inside the step of the answer that called it, and the token counts the server reported as the step's metrics, with their sums. An image is its hash and its size in all three, never its bytes, and the journal's bookkeeping is left out of the document.",
    );
    exit_codes(&mut out);
    out
}

pub(crate) fn memory(version: &str) -> String {
    let mut out = format!(
        "tongs {version} memory: what earlier sessions saved for later ones, in plain text files you own\n\n"
    );
    out.push_str("usage: tongs memory [--work DIR] [--state-dir DIR]\n");
    out.push_str("       tongs memory --edit [--user] [--work DIR] [--state-dir DIR]\n\n");
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &MEMORY_FLAGS);
    out.push('\n');
    paragraph(
        &mut out,
        "files: DIR/memory/user.md holds the notes for every folder, and DIR/memory/projects/<key>.md the notes of one work folder, where DIR is the state directory and the key is the one that names the folder's prompt history. A note is one line, `- YYYY-MM-DD text`; a person may write, change and delete lines by hand. A file that is not there holds no notes.",
    );
    paragraph(
        &mut out,
        &format!(
            "use: a new session in a folder is told the lines of both files once, as a note before its first message, when at least one line exists; what a session saves is read from the next session on, never by the one that saved it. The model saves a note with the remember tool and removes one with forget; both ask as a file edit does (mode edits lets them through). A line holds at most {LINE_MAX} bytes and a file at most {FILE_MAX}; a file that is over, or not UTF-8 text, is refused by name when a session starts, and `tongs chat --no-memory` starts without reading it."
        ),
    );
    paragraph(
        &mut out,
        "output: each file's path, then its lines, or `no notes` when it has none; `--edit` prints nothing and runs the editor named by $VISUAL, else $EDITOR, on the file (words split like a shell's, no shell run), refusing by name (no_editor) when neither is set. Memory is off with the config file's `memory` set to `off`, or for one command with --no-memory on `tongs chat` and `tongs run PROMPT`; `tongs memory` itself reads and edits the files whatever the setting says.",
    );
    exit_codes(&mut out);
    out
}

pub(crate) fn send(version: &str) -> String {
    let mut out = format!(
        "tongs {version} send: append one message to the inbox of a run or a chat, as one line written whole\n\n"
    );
    out.push_str(
        "usage: tongs send (--to ID | --inbox FILE) [--from NAME] [--state-dir DIR] (TEXT | -)\n\n",
    );
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &SEND_FLAGS);
    out.push('\n');
    paragraph(
        &mut out,
        &format!(
            "message: TEXT is one argument (quote it), or `-` reads standard input to its end, up to {STDIN_LIMIT} bytes, without its last line break. It is written as one line, {{\"from\":\"NAME\",\"text\":\"TEXT\"}}, with one write call to the file opened for appending, so two senders at once never mix their lines and the reader sees a line whole or not at all (a local file system; a network file system does not promise it). A line holds at most {MAIL_LINE_MAX} bytes: a longer message is refused (inbox_line_too_long) before anything is written, as is an empty one (inbox_text_empty) and a sender over {SENDER_MAX} characters (inbox_sender_refused). The default sender is `{sender}`.",
            sender = crate::mail::DEFAULT_SENDER
        ),
    );
    paragraph(
        &mut out,
        "where: --inbox FILE is the file the run or the chat was started with (a relative path starts at the current directory; the file is made if it is not there, its folder must exist). --to ID reads the session's journal, without taking its lock and without writing, for the file the session reads now, so a program that knows only the session id (printed by `tongs run --json` as its `session` line, and by the chat when it ends) can write to it from any folder: a session with no inbox is refused (session_has_no_inbox), an id the state directory does not hold is session_not_found. Nothing checks that the run is still alive: the line waits in the file for the next session that reads it from there.",
    );
    paragraph(
        &mut out,
        "output: `sent: N bytes to FILE` on stdout, exit 0, when the whole line was written. A refusal is its named line on stderr and a non-zero exit (64 for the command line, the message and the session; 73 when the file cannot be written).",
    );
    exit_codes(&mut out);
    out
}

pub(crate) fn completions(version: &str) -> String {
    let mut out = format!(
        "tongs {version} completions: print a shell completion script for bash, zsh or fish\n\n"
    );
    out.push_str("usage: tongs completions (bash | zsh | fish)\n\n");
    out.push_str("flags:\n");
    flag_rows(&mut out, &COMPLETIONS_FLAGS);
    out.push('\n');
    paragraph(
        &mut out,
        "output: the completion script on stdout, built directly from tongs's own command and flag tables. For bash: `source <(tongs completions bash)`. For zsh: `tongs completions zsh > ~/.zfunc/_tongs`. For fish: `tongs completions fish > ~/.config/fish/completions/tongs.fish`.",
    );
    exit_codes(&mut out);
    out
}

pub(crate) fn config(version: &str) -> String {
    let mut out = format!(
        "tongs {version} config: the config file, and the settings a command would run with\n\n"
    );
    out.push_str("usage: tongs config [--config FILE] [--engine NAME]\n");
    out.push_str("       tongs config --init [--config FILE]\n");
    out.push_str("       tongs config --system [--no-tools] [--config FILE] [--engine NAME]\n");
    out.push_str("       tongs config get KEY [--config FILE]\n");
    out.push_str("       tongs config set KEY VALUE [--config FILE]\n");
    out.push_str("       tongs config unset KEY [--config FILE]\n");
    out.push_str("       tongs config trust [--config FILE]\n");
    out.push_str("       tongs config untrust [--config FILE]\n\n");
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &CONFIG_FLAGS);
    out.push_str("\noutput: one `key value` line a setting, `-` for one that is not set. Nothing secret is printed: a key is shown\n");
    out.push_str("by the name of its variable and whether it is set, an MCP server by its command and the names of its variables.\n");
    out.push_str("The file's shape is checked, not its values: a reuse fact or an address is checked when a command uses it.\n");
    columns(&mut out, "  ", &lines());
    out.push('\n');
    paragraph(
        &mut out,
        "a folder's file: `.tongs/config.json` in the work folder is read over this file and under a flag. It sets at once `effort`, `idle_timeout`, `language`, `max_turns`, `overview`, `skills_off`, `timeout`, `todo`, `todo_nudge`, `permissions.deny` and `permissions.frozen` (a bound this file sets is a ceiling it only lowers; rules and skills turned off add up). Its `checks`, `stop_checks`, `mcpServers`, `permissions.allow`, `add_dirs`, `shell_env` and `sandbox` run a command or widen a session, so they apply only once the file is trusted at its exact SHA-256: `tongs config trust`, run in that folder, prints the file and records the digest under `trusted_folder_configs`; `tongs config untrust` records it declined; --trust-folder-config SHA256 trusts it for one chat or run. A change to the file needs trust again. Any other key it holds is not applied, and the session's start names it.",
    );
    config_file(&mut out);
    exit_codes(&mut out);
    out
}

pub(crate) fn doctor(version: &str) -> String {
    let mut out = format!(
        "tongs {version} doctor: ask a server what it can do, in at most four small requests, and say what tongs will do about each gap\n\n"
    );
    out.push_str("usage: tongs doctor [--endpoint URL | --engine NAME] [--config FILE] [--model NAME] [--key-env NAME]\n");
    out.push_str("                    [--state-dir DIR] [--json] [--save] [--hosted-cache]\n\n");
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &DOCTOR_FLAGS);
    out.push('\n');
    paragraph(
        &mut out,
        "what it asks: first nothing: the model list and what the server declares at /props (its name and build, its window, its slots, whether its template takes tools and parallel calls, whether it takes images); a key the server does not declare is `not declared`, never guessed. Then four small streamed requests, one after the other, each with a limit of its own and the whole run bound to one minute: a plain question (does the stream carry usage, does the server count cached tokens or send timings, how fast did it read the prompt); the same question again, and once more with its answer and a follow-up (how much of the prompt the server reports it did not read again, which gives the reuse rule); and one question with one tool offered (does a native call come back with arguments that parse; when the server declares parallel calls, two are asked for in that same request). That question may write 2048 tokens, room for a model that reasons first; an answer the limit still cut is not checked (cut_by_limit), never a failed call, and a plain answer cut before it said anything is sent back in the extension as a session would send it, the row says it was cut, and counts that then fit no rule are not checked, not failed. A plain answer the model ended with nothing is one a session asks again instead of sending back, so no extension is sent and the reuse check says so (held_nothing).",
    );
    paragraph(
        &mut out,
        "output: a header line (the software and build, the model asked for, the slots, the window), what the server declares, one row a check marked ✓ (passed, with its numbers), ✗ (failed, with its named reason) or – (not reported, unconfirmed, or not checked and why), then a `budget` row: ✓ when /props declares `reasoning_budget` as `request` (the server declares an integer `reasoning_budget` in each request, -1 for no cap), – `unconfirmed` when a probe got 2xx with no sign the server read the field, – `refused` or – `not settled` on a refusal or non-settling answer, – with the entry line to write when nothing declared or asked, and – with the server's own word when /props declares another word tongs does not read, then the heading \"tongs will:\" and one line for what tongs does about each fact or gap, then a last line that says what was saved or how to save. At most 80 columns. --json prints one object with the same facts: connected, model, declared, requests, checks (each with its status passed, failed, not_declared or not_checked), budget_ask, can_run_tools, will and kept. A server that is loading its model, is busy or refuses the key is not asked further: the refusal names which (loading, busy, key_refused) and what to do, and with --json the object says connected: false.",
    );
    paragraph(
        &mut out,
        "--save: without it nothing is written. With it, the reuse rule the counts showed (live-append or whole can be read from three counts; any other shape is shown with its numbers and no rule is made up) and the prompt rate of a prompt of at least 100 tokens (the first request's, or the tool question's when the first read under half as fast: a server's first request after it starts reads slowly) are written as this engine's facts in the state directory, with the source probed, over the facts already stored there (a fact the run did not measure stays). Sessions on the engine read them as they read a `--reuse` fact: the reopen card's seconds, the tree's prices and the first-token limit come from the rate. A flag or an engine entry that says a fact wins over the stored one. The usage, the cached counts and the tool check are shown and not stored: no part of tongs reads them as facts. A server whose /props declares `reasoning_budget` as `request` is kept as one more fact, the declared thinking budget, source declared at /props, so that it holds when a later start of the server does not declare it; a start reads that declaration itself, so --save is not what turns it on: a session on that engine whose entry declares no `effort_field` takes `--effort` as a budget of tokens by level and asks for medium (4096) when no effort is set; an entry that declares a field keeps it. A server that declares none is probed, as a start probes it, by one more request that is not one of the four (one short message, one answer token, carrying the configured `budget_field`, default `reasoning_budget`, at 4096, at most 10 seconds), unless $TONGS_ASK_BUDGET or the file's `ask_budget` is off: the `budget` row says what came of it (a 2xx is marked `– unconfirmed` because it gives no sign the server read the field), and --save keeps a 2xx as an unconfirmed probed fact and a 400 or 422 as `refused` (source probed), which undoes a refusal a start kept; any other answer keeps nothing.",
    );
    paragraph(
        &mut out,
        "exit: 0 when the engine can run a tool session (a native call came back). Otherwise the exit of what stopped it: 75 (try_again) for a server that is loading, busy or cut, or when the run's bound was spent; 77 (no_permission) for a refused key; 69 (unavailable) for a server that is not there, that refuses the request with tools in it, or whose model writes a call as text or never calls; 79 (incomplete) when the tool question's answer was cut by its length limit, so the call could not be judged; 76 (protocol) for bytes that are not an OpenAI chat stream; 73 (cant_create) for a fact file that cannot be read or written; 78 (config) and 64 (usage) as for every command.",
    );
    out.push_str("state directory: as for tongs run (tongs run --help); `tongs doctor --save` writes the engine's facts beside the journals.\n\n");
    paragraph(
        &mut out,
        "--hosted-cache: a hosted API's prompt cache often holds nothing under a minimum (1,024 to 4,096 tokens) and then whole steps (64 or 128), which the four questions' short prompts cannot show: their repeat reuses nothing, the reuse row fails (no_reuse) and every verdict stays no_floor. With the flag, where the reuse row failed that way or its counts fit no rule (no_rule_fits), the doctor sends further pairs of one longer prompt (from about 4,600 tokens, calibrated to the server's own count), each pair the same request twice, so the repeat's cached count shows the rule's step and then its minimum; at most 16 pairs (32 requests), under the same one-minute bound as the rest. The row then passes with the rule and what proved it (✓ reuse granular:MIN:STEP (hosted granular probe: N samples, R requests)), or says what else came of it: even the long prompt cached 0 (✗), the counts fit no granular rule such as a live-append slot's or a whole-sequence cache's (✗), the server reported no cached counts (– not reported), a request failed (✗), or the bound or the pair budget was spent first (– not measured). A rule measured is kept by --save as the engine's fact, source probed with the probe's requests, and sessions then judge every request against its floor, as against any measured rule. Without the flag nothing more is asked: the row and its line are as they were, and the line names the flag as the next step where the server's failure was a short prompt's.",
    );
    config_file(&mut out);
    exit_codes(&mut out);
    out
}

#[cfg(test)]
mod tests;

pub(crate) fn server(version: &str) -> String {
    let mut out = format!(
        "tongs {version} server: show what the configured server reports now, read-only, in one reading\n\n"
    );
    out.push_str(
        "usage: tongs server [--endpoint URL | --engine NAME] [--config FILE] [--key-env NAME]\n",
    );
    out.push_str("                  [--json] [--watch SECONDS]\n\n");
    out.push_str("flags (a value is the next argument or follows `=`):\n");
    flag_rows(&mut out, &SERVER_FLAGS);
    out.push('\n');
    paragraph(
        &mut out,
        "what it reads: each route is a section, asked at the same time under one 10 s bound. A section the server does not offer says `not offered`, one it refuses says `refused (401)`, one still loading its model says `loading`, one it cannot reach says `unreachable`, and one whose body does not parse says `unreadable` for that section only; a field the server did not send is `—`, and nothing is invented. The routes: `/health`, `/props` (model, path, build, window, slots, tools, vision, sleeping), `/slots` (each slot's state, window and decoded tokens), `/metrics` (llama-server with --metrics: the series its README names; every other series is counted and is in the JSON), bloomery-serve's `/cache` and `/cache/files` (each entry's tokens, state, age and time left, and the files it can load), and, when `/props` did not answer, Ollama's `/api/version` and `/api/ps` (loaded models, sizes, context length, expiry). A route that answered 404 or 501 is not asked again in a watch. In chat, `/server` reads the engine the chat is on now and shows the same rows.",
    );
    paragraph(
        &mut out,
        "output: rows grouped by section after an `endpoint` row, cut to 80 columns, with every string the server sent written out safely. --json prints one object on one line: `endpoint`, then a key for each section with `state` (answered, not_offered, loading, refused, unreadable or unreachable), `data` when it answered, `status` when it refused and `detail` when it could not be read (docs/servers.md, \"Seeing the server\"). --watch SECONDS (1 or more) reprints the reading every SECONDS seconds until interrupted (Ctrl-C ends it with exit 130); with --json it prints one object a reading.",
    );
    paragraph(
        &mut out,
        "exit: 0 when the server answered; 69 (unavailable) when no route could be reached; the code of the first refusal otherwise: 77 (no_permission) for a 401 or 403, as `tongs doctor` reports a refused key, 75 (try_again) for a 408, 425, 429 or 5xx; 75 too while the model is loading; 64 (usage) for a bad command line, as for every command.",
    );
    out.push_str("config file: as for tongs doctor (tongs doctor --help).\n\n");
    exit_codes(&mut out);
    out
}
