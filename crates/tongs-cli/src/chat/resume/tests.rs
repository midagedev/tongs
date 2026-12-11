use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tongs_core::ids::SessionId;

use super::{Placement, Resume};
use crate::args::{ArgError, Attached, Command, Opening, Placing, parse};
use crate::printed::Shell;

const ID: &str = "0123456789abcdef0123456789abcdef";

fn session() -> SessionId {
    ID.parse().expect("a session id")
}

/// The line a chat ends with for `session` placed `placing`, run with `--work` `work`, typed into `shell`.
fn line(work: Option<&str>, placing: Placing, shell: Shell) -> String {
    Resume {
        session: session(),
        engine: None,
        placement: &Placement::new(work.map(str::to_owned), None, None),
        placing,
        shell,
    }
    .to_string()
}

#[test]
fn a_session_of_the_folder_the_chat_ran_in_is_resumed_by_its_id_alone() {
    assert_eq!(
        line(None, Placing::OnlyHere, Shell::Posix),
        format!("session {ID}: resume it with `tongs chat --session {ID}`"),
        "the standing that was always right: here, no `--work`, no `--here`"
    );
}

#[test]
fn a_session_started_with_work_is_resumed_with_the_same_work_from_wherever_the_person_is() {
    assert_eq!(
        line(Some("/work/proj"), Placing::OnlyHere, Shell::Posix),
        format!("session {ID}: resume it with `tongs chat --session {ID} --work /work/proj`"),
        "typed in another folder, the bare id is refused as another folder's; `--work` names the one it belongs to"
    );
}

#[test]
fn a_session_opened_with_here_is_resumed_with_here_because_it_is_not_this_folders() {
    assert_eq!(
        line(None, Placing::HereAnyway, Shell::Posix),
        format!("session {ID}: resume it with `tongs chat --session {ID} --here`"),
        "elsewhere or unrecorded: without `--here` the command is refused where it is typed"
    );
    assert_eq!(
        line(Some("/work/proj"), Placing::HereAnyway, Shell::Posix),
        format!(
            "session {ID}: resume it with `tongs chat --session {ID} --work /work/proj --here`"
        ),
        "with `--work` as well when the chat was given one: the same place the chat had"
    );
}

#[test]
fn a_folder_that_needs_quoting_is_quoted_for_the_shell_the_person_types_in() {
    assert_eq!(
        line(Some("/work/my proj"), Placing::OnlyHere, Shell::Posix),
        format!("session {ID}: resume it with `tongs chat --session {ID} --work '/work/my proj'`"),
        "a space would split the word"
    );
    assert_eq!(
        line(Some("/work/it's"), Placing::OnlyHere, Shell::Posix),
        format!("session {ID}: resume it with `tongs chat --session {ID} --work '/work/it'\\''s'`"),
        "a quote is closed, escaped and reopened"
    );
    assert_eq!(
        line(Some("/work/a\nb"), Placing::HereAnyway, Shell::Posix),
        format!(
            "session {ID}: resume it with `tongs chat --session {ID} --work $'/work/a\\nb' --here`"
        ),
        "a newline is written as an escape: the line is one line and the shell reads the folder back"
    );
    assert_eq!(
        line(Some("C:\\My Work\\p"), Placing::OnlyHere, Shell::PowerShell),
        format!("session {ID}: resume it with `tongs chat --session {ID} --work 'C:\\My Work\\p'`"),
        "PowerShell reads a single-quoted word as it is, where double quotes would expand `$(…)` inside"
    );
}

#[test]
fn the_line_is_always_one_line_with_no_control_character() {
    for work in [
        "/w/a\nb",
        "/w/\x1b[2J",
        "/w/\u{9b}31m",
        "/w/tab\t",
        "/w/a\u{202e}b",
    ] {
        let text = line(Some(work), Placing::HereAnyway, Shell::Posix);
        assert!(
            !text.chars().any(tongs_tui::is_terminal_hazard),
            "{work:?}: no control character reaches the terminal: {text:?}"
        );
    }
}

#[test]
fn the_here_is_repeated_only_while_the_session_open_at_the_end_is_the_one_here_opened() {
    let first = session();
    let chosen = SessionId::from_bytes([9; 16]);
    for (what, last, placed, expected) in [
        (
            "opened here, still open",
            first,
            Placing::HereAnyway,
            Placing::HereAnyway,
        ),
        (
            "opened by `--here`, another chosen in the list",
            chosen,
            Placing::HereAnyway,
            Placing::OnlyHere,
        ),
        (
            "made or found here, still open",
            first,
            Placing::OnlyHere,
            Placing::OnlyHere,
        ),
        (
            "made or found here, another chosen",
            chosen,
            Placing::OnlyHere,
            Placing::OnlyHere,
        ),
    ] {
        let placement = Placement::new(Some("/work/p".to_owned()), None, None);
        let resume = Resume::after(last, first, placed, None, &placement, Shell::Posix);
        assert_eq!(
            (
                resume.session,
                resume.placing,
                resume.placement.work.as_deref()
            ),
            (last, expected, Some("/work/p")),
            "{what}: the line names the session open at the end and repeats `--work` as the chat had it"
        );
    }
}

/// The chat's `--work`, `--config` and `--state-dir` as a chat given all three has them.
fn placed_by_all() -> Placement {
    Placement::new(
        Some("/work/proj".to_owned()),
        Some(Path::new("/etc/tongs/c.json")),
        Some(Path::new("/var/tongs")),
    )
}

/// The line a chat ends with, for `placement` and `placing`, in a POSIX shell.
fn exit_line(placement: &Placement, placing: Placing) -> String {
    Resume {
        session: session(),
        engine: None,
        placement,
        placing,
        shell: Shell::Posix,
    }
    .to_string()
}

#[test]
fn the_line_repeats_every_flag_that_placed_the_chat_in_one_order_with_here_last() {
    assert_eq!(
        exit_line(&placed_by_all(), Placing::HereAnyway),
        format!(
            "session {ID}: resume it with `tongs chat --session {ID} --work /work/proj --config /etc/tongs/c.json --state-dir /var/tongs --here`"
        ),
        "`--work`, `--config`, `--state-dir`, then `--here`"
    );
}

#[test]
fn the_line_repeats_the_config_the_chat_was_given() {
    let placement = Placement::new(None, Some(Path::new("c.json")), None);
    assert_eq!(
        exit_line(&placement, Placing::OnlyHere),
        format!("session {ID}: resume it with `tongs chat --session {ID} --config c.json`"),
        "`--config` as it was typed: the file's engines are the ones this chat used"
    );
}

#[test]
fn the_line_repeats_the_state_directory_the_chat_was_given_quoted_when_it_needs_it() {
    let placement = Placement::new(None, None, Some(Path::new("my state")));
    assert_eq!(
        exit_line(&placement, Placing::OnlyHere),
        format!("session {ID}: resume it with `tongs chat --session {ID} --state-dir 'my state'`"),
        "the session lives in that directory, and the bare id would look in the default one"
    );
}

/// The line a chat that moved to engine `engine` ends with, placed as `placement` says, typed into `shell`.
fn moved_line(placement: &Placement, engine: &str, shell: Shell) -> String {
    Resume {
        session: session(),
        engine: Some(engine),
        placement,
        placing: Placing::OnlyHere,
        shell,
    }
    .to_string()
}

#[test]
fn a_chat_that_moved_to_another_engine_resumes_on_it_and_one_that_never_moved_is_as_it_was() {
    assert_eq!(
        moved_line(&Placement::default(), "fast", Shell::Posix),
        format!("session {ID}: resume it with `tongs chat --session {ID} --engine=fast`"),
        "the engine the chat ended on, in the one-word form"
    );
    assert_eq!(
        line(None, Placing::OnlyHere, Shell::Posix),
        format!("session {ID}: resume it with `tongs chat --session {ID}`"),
        "no move, no flag: the line every chat printed before the command moved engines"
    );
}

#[test]
fn the_engine_comes_before_the_flags_that_placed_the_chat_and_its_name_is_quoted_when_a_shell_would_split_it()
 {
    assert_eq!(
        moved_line(&placed_by_all(), "odd;name", Shell::Posix),
        format!(
            "session {ID}: resume it with `tongs chat --session {ID} --engine='odd;name' --work /work/proj --config /etc/tongs/c.json --state-dir /var/tongs`"
        ),
        "the session, the engine, then all three placing flags"
    );
}

#[test]
fn what_the_chat_prints_is_a_command_the_parser_reads_back_as_the_chat_it_describes() {
    let words = |command: &str| -> Vec<OsString> {
        command
            .split_whitespace()
            .skip(1)
            .map(OsString::from)
            .collect()
    };
    let placement = placed_by_all();
    for name in ["fast", "a-b_9", "-x", "--x", "--engine"] {
        let line = moved_line(&placement, name, Shell::Posix);
        let command = line.split('`').nth(1).expect("the command is in backticks");
        let Ok(Command::Chat(args)) = parse(&words(command), Attached::Elsewhere) else {
            panic!("`{command}` is not a chat the parser reads");
        };
        assert_eq!(
            (
                args.engine.as_deref(),
                args.work,
                args.config,
                args.state_dir,
                args.opening
            ),
            (
                Some(name),
                Some(PathBuf::from("/work/proj")),
                Some(PathBuf::from("/etc/tongs/c.json")),
                Some(PathBuf::from("/var/tongs")),
                Opening::Resume {
                    id: ID.to_owned(),
                    placing: Placing::OnlyHere
                }
            ),
            "`{command}` opens the session again on the engine `{name}` placed as the chat that printed it"
        );
    }
    let resume = Resume {
        session: session(),
        engine: None,
        placement: &placement,
        placing: Placing::HereAnyway,
        shell: Shell::Posix,
    }
    .to_string();
    let command = resume
        .split('`')
        .nth(1)
        .expect("the command is in backticks");
    let Ok(Command::Chat(args)) = parse(&words(command), Attached::Elsewhere) else {
        panic!("`{command}` is not a chat the parser reads");
    };
    assert_eq!(
        (args.opening, args.config, args.state_dir),
        (
            Opening::Resume {
                id: ID.to_owned(),
                placing: Placing::HereAnyway
            },
            Some(PathBuf::from("/etc/tongs/c.json")),
            Some(PathBuf::from("/var/tongs"))
        ),
        "the line opens the session again with the flags that placed it"
    );
}

#[test]
fn a_name_starting_with_two_dashes_is_one_word_only_attached_to_its_flag() {
    // Why the engine is written `--engine=NAME`: the parser takes the word after `--engine` for the next flag when it
    // starts with `--`, and a name may (the config's rule: letters, digits, `-` and `_`).
    let apart: Vec<OsString> = ["chat", "--engine", "--x"].map(OsString::from).to_vec();
    assert!(
        matches!(
            parse(&apart, Attached::Elsewhere),
            Err(ArgError::MissingValue {
                flag: "--engine",
                ..
            })
        ),
        "two words fail: {:?}",
        parse(&apart, Attached::Elsewhere)
    );
    let attached: Vec<OsString> = ["chat", "--engine=--x"].map(OsString::from).to_vec();
    assert!(
        matches!(parse(&attached, Attached::Elsewhere), Ok(Command::Chat(args)) if args.engine.as_deref() == Some("--x")),
        "one word reads: {:?}",
        parse(&attached, Attached::Elsewhere)
    );
    // A `--config` or `--state-dir` value that starts the same way is attached too, by the one function.
    let odd = Placement::new(None, Some(Path::new("--odd.json")), None);
    assert_eq!(
        moved_line(&odd, "fast", Shell::Posix),
        format!(
            "session {ID}: resume it with `tongs chat --session {ID} --engine=fast --config=--odd.json`"
        )
    );
}
