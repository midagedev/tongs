//! The help texts, checked against lists written here, not against the tables they are generated from.

use std::str::FromStr;

use tongs_core::facts::ReuseModel;

use super::{REUSE_FORMS, WIDTH, chat, config, paragraph, run, top};
use crate::args::tests::{literals, sources_of_the_crates};

mod docs;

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
    // 2026-12-11: the two codes of `tongs run PROMPT` (spec tongs122).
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
    // 2026-12-11: a PROMPT word is a third way to say what to run (spec tongs122), so the row says one of the three.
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
            "Only that one name is read: no CLAUDE.md, no parent folder's file, no file in your home folder",
            "The name may be a link, which is read through. A link to nothing, a name that is not a file, a file over 32768 bytes, and one that is not UTF-8 are refused by name (exit 78) and never cut",
            "no file is no refusal",
            "--no-project-file does not look for it",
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
        "sends one call, with the same arguments, 2 times after its result was given (repeat_limit)",
        "sends no usable call 2 times in a row (slip_limit)",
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
/// a slash. 2026-12-11 (tongs144): `tmp` is the folder the sandbox's session temp folder is made in when `$TMPDIR`
/// names none (`chat/sandbox.rs`); the walk read its string as `/tmp`, a slash command no chat has.
const NOT_COMMANDS: [&str; 4] = ["models", "props", "type", "tmp"];

#[test]
fn every_command_an_advice_names_exists_and_resume_is_named_as_the_directive_or_the_call() {
    // 2026-12-11 (tongs140): a `tongs …` command line that an advice writes in backticks is read by the parser in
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
