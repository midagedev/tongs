//! The help texts, checked against lists written here, not against the tables they are generated from.

use std::str::FromStr;

use tongs_core::facts::ReuseModel;
use tongs_core::run::Limits;

use super::{
    REUSE_FORMS, WIDTH, chat, completions, config, memory, paragraph, run, send, sessions, top,
};
use crate::args::tests::{literals, sources_of_the_crates};
use crate::args::{
    CHAT_FLAGS, COMPLETIONS_FLAGS, CONFIG_FLAGS, MEMORY_FLAGS, RUN_FLAGS, SEND_FLAGS,
    SESSIONS_FLAGS,
};
use crate::exit::Exit;

mod docs;

/// The design's exit table (design §11.2), and the documents that give an exit code beside its name.
const DESIGN: &str = include_str!("../../../../docs/design.md");
const README: &str = include_str!("../../../../README.md");
const COMMANDS: &str = include_str!("../../../../docs/commands.md");
const PERMISSIONS_DOC: &str = include_str!("../../../../docs/permissions.md");
// 2026-12-12: the README's reference sections moved here, whole; each gives its exit codes beside their names as it did.
const DOCTOR_DOC: &str = include_str!("../../../../docs/doctor.md");
const SERVERS: &str = include_str!("../../../../docs/servers.md");
const CHAT: &str = include_str!("../../../../docs/chat.md");
const RUN: &str = include_str!("../../../../docs/run.md");
const MODEL_CONTEXT: &str = include_str!("../../../../docs/model-context.md");
const CLI: &str = include_str!("../../../../docs/cli.md");

/// What `tongs run --help` must name, written out by hand.
const FLAGS: [&str; 14] = [
    "--endpoint URL",
    "--script FILE",
    "-p, --prompt TEXT",
    "--engine NAME",
    "--config FILE",
    "--model NAME",
    "--reuse SPEC",
    "--exclusive",
    "--state-dir DIR",
    "--key-env NAME",
    "--show",
    "--events",
    "--no-project-file",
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
const EXITS: [(u8, &str); 19] = [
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
    (79, "incomplete"),
    // 2026-12-11: the two codes of `tongs run PROMPT`.
    (80, "refused"),
    (81, "timed_out"),
    (129, "hung_up"),
    (130, "interrupted"),
    (143, "terminated"),
    (131, "quit"),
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
fn run_help_names_every_flag_and_marks_none_as_required() {
    let text = run("0.0.0");
    for flag in FLAGS {
        assert!(text.contains(flag), "--help lacks `{flag}`:\n{text}");
    }
    let marked: Vec<&str> = text
        .lines()
        .filter(|line| {
            let row = line.trim_start();
            (row.starts_with("--") || row.starts_with("-p,")) && row.contains("(required)")
        })
        .collect();
    assert!(
        marked.is_empty(),
        "no flag is required: the script and the prompt are one of two, and the address may come from elsewhere: {marked:?}"
    );
    let row_of = |flag: &str| {
        text.lines()
            .find(|line| line.trim_start().starts_with(flag))
            .unwrap_or_default()
            .to_owned()
    };
    let endpoint = row_of("--endpoint URL");
    assert!(
        endpoint.contains("required unless $TONGS_ENDPOINT"),
        "the address may come from the environment or an engine, and the row says so: {endpoint}"
    );
    let script = row_of("--script FILE");
    // 2026-12-11: a PROMPT word is a third way to say what to run, so the row says one of the three.
    assert!(
        script.contains("--prompt")
            && script.contains("PROMPT")
            && script.contains("one of the three"),
        "the script's row says it excludes the prompt: {script}"
    );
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
fn the_help_says_which_reuse_form_each_measured_server_wants_and_the_config_help_says_it_too() {
    let text = run("0.0.0");
    assert!(
        text.contains(
            "llama-server and bloomery-serve both want --reuse live-append:1 with --exclusive"
        ),
        "`tongs run --help` names the form of both servers: {text}"
    );
    for command in [run("0.0.0"), config("0.0.0"), chat("0.0.0")] {
        assert!(
            command.contains("llama-server and bloomery-serve both want live-append:1")
                && command.contains(
                    "llama-server and bloomery-serve both want it, or a request below its floor"
                ),
            "the `reuse` and `exclusive` rows of the engine keys say which servers want what"
        );
    }
    let config_text = config("0.0.0");
    assert!(
        config_text.contains("reads it from the server's /props"),
        "the `context` row says the window is read from the server when it is not written: {config_text}"
    );
}

#[test]
fn the_top_help_points_to_run_and_lists_the_exit_codes() {
    let text = top("0.0.0");
    assert!(text.starts_with("tongs 0.0.0:"), "{text}");
    assert!(
        text.contains("tongs run --endpoint URL (--script FILE | -p TEXT)"),
        "{text}"
    );
    assert!(
        text.contains("tongs chat [--endpoint URL] [-c]"),
        "the top help shows the one-letter way to continue: {text}"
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
fn every_help_that_names_the_motion_variable_says_the_words_it_accepts_and_that_another_is_refused()
{
    for (name, text) in [
        ("run", run("0.0.0")),
        ("chat", chat("0.0.0")),
        ("config", config("0.0.0")),
    ] {
        for word in [
            "$TONGS_REDUCED_MOTION is read between the",
            "1, true, on or yes for on; 0, false, off or no for off; empty for not given",
            "refused by name",
        ] {
            assert!(text.contains(word), "`tongs {name} --help` lacks `{word}`");
        }
    }
    assert!(
        config("0.0.0").contains(
            "$TONGS_REDUCED_MOTION (1, true, on or yes for on; 0, false, off or no for off; empty for not given)"
        ),
        "and the table of `tongs config`'s lines says them beside the line that shows the variable"
    );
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
    // RE-PIN(2026-12-12): the row said `[--init] [--engine NAME]`, which reads as both together, and the parser refuses
    // `--init` with `--engine` and with `--system` (`parse_config`); `--system` was not in it at all. The row is now
    // the grammar the parser has. Red first: the old row lacks `--system`.
    // RE-PIN(2026-12-12): the row also names `get KEY`, `set KEY VALUE` and `unset KEY`, the three words `parse_config_edit`
    // takes before the flags; the rest of the grammar is the row it was. Red first: the old row lacks them.
    assert!(top("0.0.0").contains(
        "tongs config (--init | [--system] [--engine NAME] | get KEY | set KEY VALUE | unset KEY)"
    ));
}

#[test]
fn the_top_help_s_usage_rows_name_only_flags_of_their_command_and_every_command_has_one() {
    // The rows are a summary written by hand (`[flags]` stands for the rest), so each flag a row names is read against
    // its command's table, and each command of the parser must have a row.
    let text = top("0.0.0");
    let commands = [
        ("chat", CHAT_FLAGS.as_slice()),
        ("run", RUN_FLAGS.as_slice()),
        ("sessions", SESSIONS_FLAGS.as_slice()),
        ("memory", MEMORY_FLAGS.as_slice()),
        ("send", SEND_FLAGS.as_slice()),
        ("completions", COMPLETIONS_FLAGS.as_slice()),
        ("config", CONFIG_FLAGS.as_slice()),
    ];
    let rows: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != "usage:")
        .skip(1)
        .take_while(|line| !line.trim().is_empty())
        .map(|line| line.trim_start().split("  ").next().unwrap_or_default())
        .collect();
    let mut wrong = Vec::new();
    let mut listed = Vec::new();
    for row in rows {
        let mut words = row.split_whitespace();
        let (Some("tongs"), Some(verb)) = (words.next(), words.next()) else {
            continue;
        };
        let Some((_, flags)) = commands.iter().find(|(name, _)| *name == verb) else {
            continue;
        };
        listed.push(verb);
        for word in flag_words(row) {
            let known = flags
                .iter()
                .any(|flag| flag.name == word || flag.short == Some(word.as_str()));
            if !known {
                wrong.push(format!("`{word}` in `{row}`"));
            }
        }
    }
    let unlisted: Vec<&str> = commands
        .iter()
        .map(|(name, _)| *name)
        .filter(|name| !listed.contains(name))
        .collect();
    assert!(
        wrong.is_empty() && unlisted.is_empty(),
        "the top help's usage rows name only flags of their command and every command has a row; wrong {wrong:?}, \
         no row for {unlisted:?}:\n{text}"
    );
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

#[test]
fn the_run_help_states_the_prompt_rules_with_the_limit_the_code_runs_on() {
    let text = run("0.0.0");
    // The paragraph is word-wrapped, so each rule is looked for as words in order, not as one line.
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for rule in [
        "-p TEXT (--prompt TEXT) runs one user turn with no script file",
        "give it or --script, not both",
        "The answer's text goes to stdout as it streams (--show is implied)",
        "the outcome line goes to stderr",
        "When standard input is not a terminal it is read to its end, up to 1048576 bytes",
        "refused as stdin_too_large",
        "put after the text with a blank line between",
        "`git diff | tongs run -p \"review this\"`",
        "`< /dev/null`",
        "A script is never given standard input",
        "An empty prompt is exit 64",
        "The exit is 0 only when the model ended its turn by itself (finish reason stop) with an answer",
        "an answer cut by the length limit, an empty one, or one that ended on another finish reason is exit 79 (incomplete), with what arrived on stdout and the reason on stderr",
    ] {
        assert!(
            flat.contains(rule),
            "`tongs run --help` lacks `{rule}`:\n{text}"
        );
    }
}

#[test]
fn both_helps_state_the_project_file_rules_with_the_name_and_limit_the_code_runs_on() {
    for (name, text) in [("run", run("0.0.0")), ("chat", chat("0.0.0"))] {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for rule in [
            "tongs reads AGENTS.md from the root of the work folder",
            "adds its text, as it is, to the system text after the chosen text and the heading `# Project instructions (from AGENTS.md)`",
            // RE-PIN(2026-12-12): the rule said "Only that one name is read: no CLAUDE.md, no parent folder's file, ...". A
            // folder with no AGENTS.md now has its CLAUDE.md read (a folder that kept its instructions in a CLAUDE.md had
            // them left out of the session without a word); the rest of the rule holds. The derivation is the two names
            // `project::Name` lists; FAIL-first is the mutant that reads one name only.
            "Where the folder has no AGENTS.md, its CLAUDE.md is read instead, under the heading `# Project instructions (from CLAUDE.md)`",
            "say which file was read when it is the CLAUDE.md, and when both are there (AGENTS.md wins, and the CLAUDE.md is named as not read)",
            "A line in a CLAUDE.md that imports another file (`@path`) is not followed: the model gets the line and not the file",
            "Only those two names are read: no other harness's file, no parent folder's file, no file in your home folder",
            "An AGENTS.md that is there and cannot be used is refused, and the CLAUDE.md is not read in its place",
            "The name may be a link, which is read through. A link to nothing, a name that is not a file, a file over 32768 bytes, and one that is not UTF-8 are refused by name (exit 78) and never cut",
            "no file is no refusal",
            "--no-project-file does not look for it (for either name)",
            "`tongs config` prints a `project_file` line",
        ] {
            assert!(
                flat.contains(rule),
                "`tongs {name} --help` lacks `{rule}`:\n{text}"
            );
        }
    }
    let flat = |text: String| text.split_whitespace().collect::<Vec<_>>().join(" ");
    // Behaviour change (a script run no longer reads the project file; the first-hour review, 2026-12-10): a script run never reads the file, so the help says that where it used
    // to say the order of the file's text and a script's own `system` line.
    assert!(
        flat(run("0.0.0")).contains(
            "A script run (--script) never reads it: a script measures, so what it sends must not depend on the folder it is run from, and --no-project-file changes nothing for it; a script that wants a system text writes a `system` line"
        ),
        "a script never reads the file, and says how to have a system text"
    );
    assert!(
        flat(chat("0.0.0")).contains(
            "Only a new session reads it: --session and --continue keep the system text their journal holds"
        ),
        "a reopened session does not read it"
    );
}

#[test]
fn both_helps_state_the_system_text_and_note_rules_with_the_limit_the_code_runs_on() {
    for (name, text) in [("run", run("0.0.0")), ("chat", chat("0.0.0"))] {
        let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
        for rule in [
            "--system SETTING (the config file's key `system`; the flag wins)",
            "`default` is the built-in text",
            "`none` is no text of its own",
            "is the path of a text file (at most 16384 bytes, UTF-8, read once when the session starts, from the folder tongs was started in) that replaces the default text",
            "Exactly `default` and `none` are the words, so a file called none is written ./none",
            "is refused by name (exit 78) before any request, and never cut or replaced by the default",
            "`tongs config --system` prints to stdout exactly what a new session started in this folder would send",
            "A session that is opened again keeps the header it was made with",
            "the date in UTC",
            "the place note once per session",
            "the unattended note at the start of a `tongs run`",
            "the attended note at the start of a chat run",
            "the limit note at the last turn",
            "A tongs older than this reads a journal with notes as an entry of a kind it does not know and refuses it by name",
        ] {
            assert!(
                flat.contains(rule),
                "`tongs {name} --help` lacks `{rule}`:\n{text}"
            );
        }
    }
}

#[test]
fn the_run_help_states_the_turn_limit_the_harness_runs_on_and_what_happens_at_it() {
    let flat = run("0.0.0")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for rule in [
        "--max-turns N is the most model turns the run takes (default 100,",
        "asks the model once more, with the tool list unchanged and no call allowed",
        "is answered turn_limit",
        "shows N + 1",
        // RE-PIN(2026-12-12): the two guards' sentences say what the code counts. The repeat guard blocks the call
        // once and tells the model, then the next identical call ends the run; the first wording ("sends one call,
        // with the same arguments, 2 times after its result was given") named neither step. The slip guard counts
        // turns in a row whose calls were all unusable where one was due (`Slips` in run/turn.rs); the first wording
        // ("sends no usable call 2 times in a row") counted calls. Red first: the first wordings lack these.
        "after 2 such results in a row the next one is not run and the model is told once (repeat_blocked), and the same call once more ends the run (repeat_limit)",
        "The slip guard ends the run (slip_limit) when 2 turns in a row hold no usable call where one was due",
    ] {
        assert!(flat.contains(rule), "`tongs run --help` lacks `{rule}`");
    }
    assert!(
        !flat.contains("is looping"),
        "the stale sentence is gone: the limit says what it is"
    );
}

#[test]
fn the_chat_help_says_which_session_continue_goes_on_from() {
    let text = chat("0.0.0");
    assert!(text.contains("-c, --continue"), "the flag row: {text}");
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for rule in [
        "continue: -c (--continue) reopens the session of this folder used last, as --session ID would",
        "not of every session in the state directory",
        "A session records the folder it was started in, in its journal's first header",
        "a one-shot `tongs run -p` session counts",
        "the LAST-ACTIVITY column of `tongs sessions` (that list is in the order the sessions were made, not by activity)",
        "passed over",
        "so is one started in another folder, and one whose journal records no folder",
        "no_session_to_continue (exit 64), which says how many sessions were started in other folders, how many record no folder and how many journals could not be read, each only when there are some",
        "cannot be combined with --session, --new or --here (exit 64)",
        "session folder: --session ID opens a session in the folder it was started in",
        "session_in_another_folder or session_folder_not_recorded, exit 64",
        "or pass --here to open it in this folder on purpose",
        "--here goes only with --session (exit 64 otherwise) and does not change the folder the journal records",
    ] {
        assert!(
            flat.contains(rule),
            "`tongs chat --help` lacks `{rule}`:\n{text}"
        );
    }
}

#[test]
fn the_chat_help_says_a_new_chat_starts_in_ask_and_a_session_opened_inside_it_keeps_the_chat_s_mode()
 {
    // Review F3, 2026-12-11: "a new session starts in ask" was false: a session opened with Ctrl-O or `/new` inside a chat
    // in `edits` goes on in `edits`; only a new chat starts in `ask`.
    let text = chat("0.0.0");
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    for rule in [
        "a new chat still starts in ask and no key enters it, a session opened inside the chat keeps the chat's mode",
        "a new chat never starts in it",
        "a session opened inside the running chat (Ctrl-O, /new) keeps the mode the chat is in",
        "a chat quit meanwhile writes it first (a row says so by name when it cannot: mode_not_recorded)",
        "so does a move of a folder that holds the config file or the state directory",
    ] {
        assert!(
            flat.contains(rule),
            "`tongs chat --help` lacks `{rule}`:\n{text}"
        );
    }
    for wrong in [
        "a new session still starts in ask",
        "a new session never starts in it",
    ] {
        assert!(
            !flat.contains(wrong),
            "`tongs chat --help` still says `{wrong}`:\n{text}"
        );
    }
}

#[test]
fn a_paragraph_is_wrapped_at_the_width_without_trailing_blanks_and_ends_in_a_blank_line() {
    let words: Vec<String> = (0..60).map(|n| format!("word{n}")).collect();
    let mut out = String::new();
    paragraph(&mut out, &words.join("  \n "));
    assert!(out.ends_with("\n\n"), "a blank line closes it");
    let lines: Vec<&str> = out.trim_end().lines().collect();
    assert!(lines.len() > 1, "it was wrapped");
    for line in &lines {
        assert!(line.chars().count() <= WIDTH, "{line}");
        assert!(!line.ends_with(' ') && !line.starts_with(' '), "{line:?}");
    }
    assert_eq!(
        lines.join(" "),
        words.join(" "),
        "every word, once, in order, with single blanks"
    );
    let mut long = String::new();
    let word = "x".repeat(WIDTH + 20);
    paragraph(&mut long, &format!("a {word} b"));
    assert_eq!(
        long,
        format!("a\n{word}\nb\n\n"),
        "a word longer than the width has a line of its own"
    );
}

/// A string that is a place on a wire (an HTTP route, a JSON pointer) or on disk and not a command, though it starts with
/// a slash. 2026-12-11: `tmp` is the folder the sandbox's session temp folder is made in when `$TMPDIR`
/// names none (`chat/sandbox.rs`); the walk read its string as `/tmp`, a slash command no chat has.
const NOT_COMMANDS: [&str; 4] = ["models", "props", "type", "tmp"];

#[test]
fn every_command_an_advice_names_exists_and_resume_is_named_as_the_directive_or_the_call() {
    // 2026-12-11: a `tongs …` command line that an advice writes in backticks is read by the parser in
    // `args::tests::the_advice_of_the_cli_s_refusals_names_only_commands_that_exist`, the one walk over these sources,
    // which reads them with the same readers. What that walk does not look at is here: the slash commands an advice
    // names, and the word "resume".
    let slash = tongs_tui::slash_words();
    let files = sources_of_the_crates();
    assert!(
        files.len() > 100,
        "the walk found the sources: {}",
        files.len()
    );
    let mut walked = 0;
    for file in files {
        let source = std::fs::read_to_string(&file).unwrap_or_default();
        for text in literals(&source) {
            // `/word` at the start of a word, not the middle of a path (`/v1/models`) or a file name.
            let bytes = text.as_bytes();
            for (at, _) in text.match_indices('/') {
                let starts = at == 0
                    || bytes
                        .get(at - 1)
                        .is_some_and(|b| matches!(b, b' ' | b'`' | b'(' | b'"'));
                let word: String = text
                    .get(at + 1..)
                    .unwrap_or("")
                    .chars()
                    .take_while(|c| c.is_ascii_lowercase() || *c == '-')
                    .collect();
                let next = text
                    .get(at + 1 + word.len()..)
                    .and_then(|rest| rest.chars().next());
                let ends = next
                    .is_none_or(|c| !(c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_')));
                if !starts || word.is_empty() || !ends || NOT_COMMANDS.contains(&word.as_str()) {
                    continue;
                }
                walked += 1;
                assert!(
                    slash.contains(&word.as_str()),
                    "{}: `/{word}` is no slash command of the chat (they are {slash:?}), in {text:?}",
                    file.display()
                );
            }
            // An advice is what follows the last ` — `.
            let Some((_, advice)) = text.rsplit_once(" — ") else {
                continue;
            };
            for (at, _) in advice.match_indices("resum") {
                let before = advice.get(..at).unwrap_or("");
                let after = advice.get(at..).unwrap_or("");
                let named = before.ends_with('`')
                    && (after.starts_with("resume`") || after.starts_with("resume_run`"));
                assert!(
                    named,
                    "{}: an advice that says resume must name the call `resume_run` or the script line `resume`, as the \
                     chat has no command by that name: {advice:?}",
                    file.display()
                );
            }
        }
    }
    assert!(
        walked > 10,
        "the walk met the slash commands the advices name: {walked}"
    );
}

// ---- the hand-written paragraphs, held to the lists the code runs on (2026-12-12) -----
// The flag rows, the directives, the events and the exit table are printed from tables, so they cannot drift; the
// paragraphs and the usage blocks are written by hand, so each is read here against what the code does.

/// A text as one line: a help's paragraphs are word-wrapped, so a rule is looked for in its words.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The paragraph of `text` that opens with `start`, as one line.
fn paragraph_starting(text: &str, start: &str) -> String {
    text.split("\n\n")
        .find(|part| part.starts_with(start))
        .map(one_line)
        .unwrap_or_default()
}

/// The first row of a help's tables that opens with `word`.
fn row_starting<'a>(text: &'a str, word: &str) -> &'a str {
    text.lines()
        .find(|line| line.trim_start().starts_with(word))
        .unwrap_or_default()
}

/// The usage block of a help: the lines from `usage:` to the first blank one.
fn usage_block(text: &str) -> String {
    text.lines()
        .skip_while(|line| !line.starts_with("usage:"))
        .take_while(|line| !line.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The flags a usage block names: a `--long` word, or a one-letter `-x`.
fn flag_words(usage: &str) -> Vec<String> {
    usage
        .split([' ', '[', ']', '|', '(', ')'])
        .filter(|word| word.starts_with("--") || (word.len() == 2 && word.starts_with('-')))
        .map(str::to_owned)
        .collect()
}

/// The help of the top command and of each command that takes flags, as `tongs` prints them.
fn every_help() -> [(&'static str, String); 7] {
    [
        ("tongs --help", top("0.0.0")),
        ("tongs run --help", run("0.0.0")),
        ("tongs chat --help", chat("0.0.0")),
        ("tongs sessions --help", sessions("0.0.0")),
        ("tongs memory --help", memory("0.0.0")),
        ("tongs send --help", send("0.0.0")),
        ("tongs config --help", config("0.0.0")),
    ]
}

/// The signal an exit of a signal names in its meaning, as `SIGINT`.
fn signal_of(exit: Exit) -> &'static str {
    let meaning = exit.meaning();
    let at = meaning.find("SIG").unwrap_or_else(|| {
        panic!(
            "the meaning of `{}` names no signal: {meaning}",
            exit.name()
        )
    });
    let letters = 3 + meaning[at + 3..]
        .chars()
        .take_while(char::is_ascii_uppercase)
        .count();
    meaning.get(at..at + letters).unwrap_or_default()
}

/// The rows of the design's exit table (its columns are code, name and meaning), as `(code, name)`.
fn design_exits() -> Vec<(u8, String)> {
    let header = "| code | name | meaning |";
    let Some((_, table)) = DESIGN.split_once(header) else {
        panic!("docs/design.md has no exit table under `{header}`");
    };
    table
        .lines()
        .skip(1)
        .take_while(|line| line.trim_start().starts_with('|'))
        .filter_map(|row| {
            let mut cells = row.split('|').skip(1).map(str::trim);
            let code = cells.next()?.parse::<u8>().ok()?;
            let name = cells.next()?.trim_matches('`');
            Some((code, name.to_owned()))
        })
        .collect()
}

/// Every exit code `text` gives with its name, as `80 (`refused`)`: the two as they stand beside each other.
fn named_codes(text: &str) -> Vec<(u8, &str)> {
    let mut found = Vec::new();
    for line in text.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        for pair in words.windows(2) {
            let [code, named] = pair else {
                continue;
            };
            // A code and its name usually end a clause: `exit 81 (`timed_out`); for a signal ...`.
            let named = named.trim_end_matches([',', ';', ':', '.']);
            let Some(name) = named
                .strip_prefix("(`")
                .and_then(|rest| rest.strip_suffix("`)"))
            else {
                continue;
            };
            let Ok(code) = code.parse::<u8>() else {
                continue;
            };
            found.push((code, name));
        }
    }
    found
}

/// What `text` says against the code: the rules of `rules` it lacks, and the wrong ones of `wrong` it still says.
fn disagreements<'a>(
    text: &str,
    rules: &[&'a str],
    wrong: &[&'a str],
) -> (Vec<&'a str>, Vec<&'a str>) {
    (
        rules
            .iter()
            .filter(|rule| !text.contains(**rule))
            .copied()
            .collect(),
        wrong
            .iter()
            .filter(|said| text.contains(**said))
            .copied()
            .collect(),
    )
}

#[test]
fn the_run_help_names_every_signal_a_run_answers_in_its_paragraph_on_bounds() {
    // The signals a run answers are the exits a signal ends a command with (`Exit::by_signal`: the list `signals`
    // listens for), and each of them names its signal in its meaning. The exit table every help prints names them all
    // too, so the paragraph that says what a signal does to a run is read on its own.
    let bounds = paragraph_starting(&run("0.0.0"), "bounds:");
    let mut rules: Vec<String> = Exit::ALL
        .into_iter()
        .filter(|exit| exit.by_signal())
        .map(|exit| signal_of(exit).to_owned())
        .collect();
    rules.push(
        "SIGINT, SIGTERM, SIGHUP and SIGQUIT cancel the run the same way and exit with their own code (130, 143, \
         129, 131)"
            .to_owned(),
    );
    let rules: Vec<&str> = rules.iter().map(String::as_str).collect();
    let (missing, still) = disagreements(&bounds, &rules, &["SIGINT, SIGTERM and SIGHUP cancel"]);
    assert!(
        missing.is_empty() && still.is_empty(),
        "`tongs run --help` must name every signal a run answers, with its exit, where it says what a signal does; \
         it lacks {missing:?} and still says {still:?}:\n{bounds}"
    );
}

#[test]
fn every_exit_code_is_a_row_of_every_help_by_its_number_and_its_name() {
    let mut lacking = Vec::new();
    for (help, text) in every_help() {
        for exit in Exit::ALL {
            let (code, name) = (exit.code().to_string(), exit.name());
            let found = text.lines().any(|line| {
                let mut words = line.split_whitespace();
                words.next() == Some(code.as_str()) && words.next() == Some(name)
            });
            if !found {
                lacking.push(format!("`{code} {name}` in `{help}`"));
            }
        }
    }
    assert!(
        lacking.is_empty(),
        "every help prints each exit of the enum in exit.rs by its number and its name; lacking {lacking:?}"
    );
}

#[test]
fn every_exit_code_is_a_row_of_the_design_s_exit_table_and_the_table_has_no_other() {
    let table = design_exits();
    let lacking: Vec<String> = Exit::ALL
        .iter()
        .filter(|exit| !table.contains(&(exit.code(), exit.name().to_owned())))
        .map(|exit| format!("`{} {}`", exit.code(), exit.name()))
        .collect();
    let unknown: Vec<String> = table
        .iter()
        .filter(|(code, name)| {
            !Exit::ALL
                .iter()
                .any(|exit| exit.code() == *code && exit.name() == name.as_str())
        })
        .map(|(code, name)| format!("`{code} {name}`"))
        .collect();
    assert!(
        !table.is_empty() && lacking.is_empty() && unknown.is_empty(),
        "docs/design.md's exit table and the enum in exit.rs say the same codes by number and name: the table was \
         read as {table:?}, it lacks {lacking:?}, and it has {unknown:?}, which is no exit of tongs"
    );
}

#[test]
fn an_exit_code_a_document_gives_beside_its_name_is_the_number_of_that_exit() {
    let mut given = 0;
    let mut wrong = Vec::new();
    for (doc, text) in [
        ("README.md", README),
        ("docs/commands.md", COMMANDS),
        ("docs/permissions.md", PERMISSIONS_DOC),
        ("docs/doctor.md", DOCTOR_DOC),
        ("docs/servers.md", SERVERS),
        ("docs/chat.md", CHAT),
        ("docs/run.md", RUN),
        ("docs/model-context.md", MODEL_CONTEXT),
        ("docs/cli.md", CLI),
    ] {
        for (code, name) in named_codes(text) {
            given += 1;
            let known = Exit::ALL
                .iter()
                .any(|exit| exit.code() == code && exit.name() == name);
            if !known {
                wrong.push(format!("`{code} (`{name}`)` in {doc}"));
            }
        }
    }
    assert!(
        given > 0 && wrong.is_empty(),
        "every exit code a document gives beside its name is that exit's number and name ({given} given); wrong \
         {wrong:?}"
    );
}

#[test]
fn the_usage_block_of_each_help_names_every_flag_of_its_command_and_no_other() {
    // The flag rows are printed from these tables; the usage block above them is written by hand. Every help is read
    // before the assertion, so a red names each usage block that disagrees, not the first.
    let mut disagreeing = Vec::new();
    for (help, text, flags) in [
        ("tongs run --help", run("0.0.0"), RUN_FLAGS.as_slice()),
        ("tongs chat --help", chat("0.0.0"), CHAT_FLAGS.as_slice()),
        (
            "tongs sessions --help",
            sessions("0.0.0"),
            SESSIONS_FLAGS.as_slice(),
        ),
        (
            "tongs memory --help",
            memory("0.0.0"),
            MEMORY_FLAGS.as_slice(),
        ),
        ("tongs send --help", send("0.0.0"), SEND_FLAGS.as_slice()),
        (
            "tongs completions --help",
            completions("0.0.0"),
            COMPLETIONS_FLAGS.as_slice(),
        ),
        (
            "tongs config --help",
            config("0.0.0"),
            CONFIG_FLAGS.as_slice(),
        ),
    ] {
        let usage = usage_block(&text);
        let named = flag_words(&usage);
        let unnamed: Vec<&str> = flags
            .iter()
            .filter(|flag| {
                !named
                    .iter()
                    .any(|word| word == flag.name || Some(word.as_str()) == flag.short)
            })
            .map(|flag| flag.name)
            .collect();
        let unknown: Vec<&str> = named
            .iter()
            .filter(|word| {
                !flags
                    .iter()
                    .any(|flag| flag.name == word.as_str() || flag.short == Some(word.as_str()))
            })
            .map(String::as_str)
            .collect();
        if !unnamed.is_empty() || !unknown.is_empty() {
            disagreeing.push(format!(
                "the usage block of `{help}` lacks {unnamed:?} and names {unknown:?}, which the command does not \
                 take:\n{usage}"
            ));
        }
    }
    assert!(disagreeing.is_empty(), "{}", disagreeing.join("\n\n"));
}

#[test]
fn the_run_help_says_when_the_timeout_starts_and_what_comes_before_it() {
    // `headless`: the deadline is armed right before the first request, after the engine's connect, the servers'
    // start and the opening of the session, and it stays armed through the waits of retries (a wait is cut by it) and
    // the compaction after the answer.
    let text = one_line(&run("0.0.0"));
    let (missing, still) = disagreements(
        &text,
        &[
            "--timeout SECONDS bounds the run from its first request to its end, the waits of retries and the \
             compaction after the answer included",
            "the engine's connect, the MCP servers' start and the opening of the session come before it and are not \
             counted (the connect and the servers' start have their own timeouts)",
        ],
        &["counted from when the run begins"],
    );
    assert!(
        missing.is_empty() && still.is_empty(),
        "`tongs run --help` says when `--timeout` starts and what comes before it: it lacks {missing:?} and still \
         says {still:?}:\n{text}"
    );
}

#[test]
fn the_run_help_states_the_turn_limit_and_the_two_guards_as_the_code_applies_them() {
    // The limits are `Limits`' defaults: a number written here would be a second list. 2026-12-12: the
    // paragraph said a model that cannot finish "is looping" and that the repeat guard acted after a result was
    // "given twice", though the guard counts identical calls only, under a limit of its own.
    let bounds = Limits::default();
    let text = one_line(&run("0.0.0"));
    let rules = [
        format!(
            "default {}, the limit the harness has for every client",
            bounds.turns
        ),
        "The run then stops as turn_limit (exit 79".to_owned(),
        "the session is saved to continue from with `tongs run -c PROMPT`".to_owned(),
        format!(
            "after {} such results in a row the next one is not run and the model is told once (repeat_blocked), and \
             the same call once more ends the run (repeat_limit)",
            bounds.repeats
        ),
        "any other call, or another result, starts the count again".to_owned(),
        format!(
            "The slip guard ends the run (slip_limit) when {} turns in a row hold no usable call where one was due",
            bounds.slips
        ),
    ];
    let rules: Vec<&str> = rules.iter().map(String::as_str).collect();
    let (missing, still) = disagreements(
        &text,
        &rules,
        &["is looping", "after its result was given twice"],
    );
    assert!(
        missing.is_empty() && still.is_empty(),
        "`tongs run --help` states the turn limit and the two guards as the code applies them: it lacks {missing:?} \
         and still says {still:?}:\n{text}"
    );
}

#[test]
fn the_run_help_says_where_an_allow_rule_lets_a_call_run() {
    // The gate's order (`ApprovalGate::judge_under`, design §7.3): a deny rule, plan mode and a protected place are
    // decided before an allow rule is read.
    let text = one_line(&run("0.0.0"));
    let (missing, still) = disagreements(
        &text,
        &[
            "a deny rule refuses the call in any mode (denied_by_rule)",
            "an allow rule lets its call run in ask, edits and all",
            "Plan mode refuses what changes anything before an allow rule is read, and a protected place asks \
             whatever the rules say",
        ],
        &["an allow rule lets its call run in any mode but plan"],
    );
    assert!(
        missing.is_empty() && still.is_empty(),
        "`tongs run --help` says where an allow rule lets a call run: it lacks {missing:?} and still says \
         {still:?}, which plan mode and a protected place contradict:\n{text}"
    );
}

#[test]
fn the_chat_help_states_the_order_a_call_is_decided_in_as_the_gate_decides_it() {
    // `ApprovalGate::judge_under` (design §7.3): a protected place asks before an allow rule is read, whatever the
    // rule says. The order sentence left that step out, so it read as an allow rule letting such a call run.
    let text = one_line(&chat("0.0.0"));
    let (missing, still) = disagreements(
        &text,
        &[
            "Order, first that applies wins: a deny rule refuses the call (the model is told which rule: \
             denied_by_rule), then plan mode refuses it, then a protected place asks whatever a rule or an earlier \
             answer says, then an allow rule lets it run, then the mode, then the person's earlier answers, then the \
             question",
        ],
        &["then plan mode refuses it, then an allow rule lets it run"],
    );
    assert!(
        missing.is_empty() && still.is_empty(),
        "`tongs chat --help` states the order a call is decided in as the gate decides it: it lacks {missing:?} and \
         still says {still:?}:\n{text}"
    );
}

#[test]
fn the_json_flag_says_what_still_reaches_standard_error() {
    // `headless`: under `--json` the rows and the summary line go, while a refusal's line, the `no sandbox` line and
    // the lines about the MCP servers are written as ever.
    // RE-PIN(2026-12-12): the `shell_env_not_set` line joins them: a name given to `--shell-env` that is not set is said
    // on stderr in every output, as the sandbox's state is, so a program reading `--json` sees it too. The two phrases
    // below name it; the test failed on the old text before the help said it.
    let text = run("0.0.0");
    let row = row_starting(&text, "--json");
    let whole = one_line(&text);
    let (lacking, still) = disagreements(
        row,
        &[
            "no row and no summary line on stderr",
            "a refusal's line",
            "`no sandbox` line",
            "`shell_env_not_set` line",
            "the lines about the MCP servers",
        ],
        &["keeps only refusals"],
    );
    let (unsaid, _) = disagreements(
        &whole,
        &[
            "stderr then has no row and no summary line, but still a refusal's line, the `no sandbox` line, the \
           `shell_env_not_set` line and the lines about the MCP servers",
        ],
        &[],
    );
    assert!(
        lacking.is_empty() && still.is_empty() && unsaid.is_empty(),
        "the `--json` row and the paragraph on the output say what `--json` leaves on standard error: the row \
         lacks {lacking:?} and still says {still:?} ({row}); the paragraph lacks {unsaid:?}"
    );
}

#[test]
fn the_run_help_says_every_way_a_turn_ends_in_the_line_and_where_a_refusal_line_stands() {
    // `lines::end` writes `refused:` for a turn whose call the engine could not read. A refusal is written by `app`
    // once `run` returns, after the lines the printer wrote as the events came (`app::run`, `player::play`): alone when
    // nothing ran, after `run_failed` when a run failed, and after `run_ended` when what a run ended on is refused
    // (`player::whole`, `PlayError::CancelNotReached`).
    let text = one_line(&run("0.0.0"));
    let (missing, _) = disagreements(
        &text,
        &[
            "the finish reason as sent, or cancelled, cut, error:TYPE or refused:TYPE",
            "A refusal is the last line, plain text (`tongs: <name>: <what> — <next step>`): alone when nothing \
             ran, else after the last line of the run it is about, the `run_failed` line of a run that failed or \
             the `run_ended` line of one that ended on what is refused (a prompt's answer that is not whole, a \
             `cancel` its answer never reached)",
        ],
        &[],
    );
    assert!(
        missing.is_empty(),
        "`tongs run --help` says every way a turn ends in the line and where a refusal line stands; it lacks \
         {missing:?}:\n{text}"
    );
}

#[test]
fn the_sessions_help_says_that_a_session_which_asked_nothing_has_no_line() {
    // `sessions::is_listed`: a session with no turn has nothing to go back to, so the list leaves it out.
    let text = sessions("0.0.0");
    assert!(
        text.contains("one that never asked anything is not listed"),
        "`tongs sessions --help` says which sessions are listed:\n{text}"
    );
}

#[test]
fn the_run_help_says_what_a_retry_shows_and_where_it_is_not_shown() {
    // `Sink::rows` writes `rate limited · retry 2 of 5 in 4s` for the wait before a retry, in the default output only
    // (`--json` has the `waiting` event, `--quiet` nothing), and the summary line adds the retries when there were any.
    // The number of retries is the retry rule's default, which the help writes as a word.
    let retries = Limits::default().retries.after.len();
    assert_eq!(
        retries, 5,
        "the help says `up to five times`; change it with the default"
    );
    let text = one_line(&run("0.0.0"));
    let (missing, _) = disagreements(
        &text,
        &[
            "one row for each wait before a retry (a request refused with 429, 529, 502, 503 or 504, or whose \
             connection was refused or reset after the server had answered this run before, is sent again up to \
             five times; the row says why, which retry of five, and in how long)",
            "and the retries and the time they waited when there were any",
            "--quiet: only the final text (no retry row)",
            // Added 2026-12-13: a stream that failed for load or went silent is retried too, its text dropped.
            "A stream that ended in an error naming a load, or went silent for --idle-timeout seconds after its first \
             piece, is sent again the same way, its text dropped",
        ],
        &[],
    );
    assert!(
        missing.is_empty(),
        "`tongs run --help` says what a retry shows and where it is not shown; it lacks {missing:?}:\n{text}"
    );
}
