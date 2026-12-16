use std::ffi::OsString;
use std::path::{Path, PathBuf};

use tongs_core::ids::SessionId;

use super::{Placement, Resume};
use crate::args::{ArgError, Attached, Command, Opening, Placing, parse};
use crate::printed::{Shell, argument};

const ID: &str = "0123456789abcdef0123456789abcdef";

impl Resume<'_> {
    fn command(&self) -> String {
        self.rows(0).pop().expect("a command row")
    }
}

fn session() -> SessionId {
    ID.parse().expect("a session id")
}

fn line(work: Option<&str>, placing: Placing, shell: Shell) -> String {
    Resume {
        session: session(),
        engine: None,
        placement: &Placement::new(work.map(str::to_owned), None, None),
        placing,
        shell,
    }
    .command()
}

#[test]
fn a_session_of_the_folder_the_chat_ran_in_is_resumed_by_its_id_alone() {
    assert_eq!(
        line(None, Placing::OnlyHere, Shell::Posix),
        format!("tongs chat --session {ID}"),
        "the standing that was always right: here, no `--work`, no `--here`"
    );
}

#[test]
fn a_session_started_with_work_is_resumed_with_the_same_work_from_wherever_the_person_is() {
    assert_eq!(
        line(Some("/work/proj"), Placing::OnlyHere, Shell::Posix),
        format!("tongs chat --session {ID} --work /work/proj"),
        "typed in another folder, the bare id is refused as another folder's; `--work` names the one it belongs to"
    );
}

#[test]
fn a_session_opened_with_here_is_resumed_with_here_because_it_is_not_this_folders() {
    assert_eq!(
        line(None, Placing::HereAnyway, Shell::Posix),
        format!("tongs chat --session {ID} --here"),
        "elsewhere or unrecorded: without `--here` the command is refused where it is typed"
    );
    assert_eq!(
        line(Some("/work/proj"), Placing::HereAnyway, Shell::Posix),
        format!("tongs chat --session {ID} --work /work/proj --here"),
        "with `--work` as well when the chat was given one: the same place the chat had"
    );
}

#[test]
fn a_folder_that_needs_quoting_is_quoted_for_the_shell_the_person_types_in() {
    assert_eq!(
        line(Some("/work/my proj"), Placing::OnlyHere, Shell::Posix),
        format!("tongs chat --session {ID} --work '/work/my proj'"),
        "a space would split the word"
    );
    assert_eq!(
        line(Some("/work/it's"), Placing::OnlyHere, Shell::Posix),
        format!("tongs chat --session {ID} --work '/work/it'\\''s'"),
        "a quote is closed, escaped and reopened"
    );
    assert_eq!(
        line(Some("/work/a\nb"), Placing::HereAnyway, Shell::Posix),
        format!("tongs chat --session {ID} --work $'/work/a\\nb' --here"),
        "a newline is written as an escape: the line is one line and the shell reads the folder back"
    );
    assert_eq!(
        line(Some("C:\\My Work\\p"), Placing::OnlyHere, Shell::PowerShell),
        format!("tongs chat --session {ID} --work 'C:\\My Work\\p'"),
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

fn placed_by_all() -> Placement {
    Placement::new(
        Some("/work/proj".to_owned()),
        Some(Path::new("/etc/tongs/c.json")),
        Some(Path::new("/var/tongs")),
    )
}

fn exit_line(placement: &Placement, placing: Placing) -> String {
    Resume {
        session: session(),
        engine: None,
        placement,
        placing,
        shell: Shell::Posix,
    }
    .command()
}

#[test]
fn the_line_repeats_every_flag_that_placed_the_chat_in_one_order_with_here_last() {
    assert_eq!(
        exit_line(&placed_by_all(), Placing::HereAnyway),
        format!(
            "tongs chat --session {ID} --work /work/proj --config /etc/tongs/c.json --state-dir /var/tongs --here"
        ),
        "`--work`, `--config`, `--state-dir`, then `--here`"
    );
}

#[test]
fn the_line_repeats_the_config_the_chat_was_given() {
    let placement = Placement::new(None, Some(Path::new("c.json")), None);
    assert_eq!(
        exit_line(&placement, Placing::OnlyHere),
        format!("tongs chat --session {ID} --config c.json"),
        "`--config` as it was typed: the file's engines are the ones this chat used"
    );
}

#[test]
fn the_line_repeats_the_state_directory_the_chat_was_given_quoted_when_it_needs_it() {
    let placement = Placement::new(None, None, Some(Path::new("my state")));
    assert_eq!(
        exit_line(&placement, Placing::OnlyHere),
        format!("tongs chat --session {ID} --state-dir 'my state'"),
        "the session lives in that directory, and the bare id would look in the default one"
    );
}

fn moved_line(placement: &Placement, engine: &str, shell: Shell) -> String {
    Resume {
        session: session(),
        engine: Some(engine),
        placement,
        placing: Placing::OnlyHere,
        shell,
    }
    .command()
}

#[test]
fn a_chat_that_moved_to_another_engine_resumes_on_it_and_one_that_never_moved_is_as_it_was() {
    assert_eq!(
        moved_line(&Placement::default(), "fast", Shell::Posix),
        format!("tongs chat --session {ID} --engine=fast"),
        "the engine the chat ended on, in the one-word form"
    );
    assert_eq!(
        line(None, Placing::OnlyHere, Shell::Posix),
        format!("tongs chat --session {ID}"),
        "no move, no flag: the line every chat printed before the command moved engines"
    );
}

#[test]
fn the_engine_comes_before_the_flags_that_placed_the_chat_and_its_name_is_quoted_when_a_shell_would_split_it()
 {
    assert_eq!(
        moved_line(&placed_by_all(), "odd;name", Shell::Posix),
        format!(
            "tongs chat --session {ID} --engine='odd;name' --work /work/proj --config /etc/tongs/c.json --state-dir /var/tongs"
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
        let command = moved_line(&placement, name, Shell::Posix);
        let Ok(Command::Chat(args)) = parse(&words(&command), Attached::Elsewhere) else {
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
    let command = Resume {
        session: session(),
        engine: None,
        placement: &placement,
        placing: Placing::HereAnyway,
        shell: Shell::Posix,
    }
    .command();
    let Ok(Command::Chat(args)) = parse(&words(&command), Attached::Elsewhere) else {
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
    let odd = Placement::new(None, Some(Path::new("--odd.json")), None);
    assert_eq!(
        moved_line(&odd, "fast", Shell::Posix),
        format!("tongs chat --session {ID} --engine=fast --config=--odd.json")
    );
}

fn rows_of(placement: &Placement, placing: Placing, shell: Shell, cols: u16) -> Vec<String> {
    Resume {
        session: session(),
        engine: None,
        placement,
        placing,
        shell,
    }
    .rows(cols)
}

// RE-PIN(2026-12-16): the line was `session ID: resume it with `tongs chat --session ID``, the id twice in one prose
// row that the terminal cut wherever the width fell, inside the id at 100 and 66 columns (the start-screen audit). It
// is now a head row and the command alone, cut only between arguments, so the assertions on the command are the old
// ones minus the prose around it.
#[test]
fn the_rows_say_what_comes_next_and_then_the_command_alone_with_the_id_first() {
    assert_eq!(
        rows_of(&Placement::default(), Placing::OnlyHere, Shell::Posix, 100),
        [
            "resume this session with:",
            &format!("tongs chat --session {ID}")
        ],
        "one head row, one command row, the id once"
    );
    let placement = Placement::new(Some("/work/proj".to_owned()), None, None);
    assert_eq!(
        rows_of(&placement, Placing::HereAnyway, Shell::Posix, 100)[1],
        format!("tongs chat --session {ID} --work /work/proj --here"),
        "the command fits the row, so it is one row"
    );
    assert_eq!(
        rows_of(&placement, Placing::HereAnyway, Shell::Posix, 0)[1],
        format!("tongs chat --session {ID} --work /work/proj --here"),
        "an unknown width leaves the wrapping to the terminal"
    );
}

#[test]
fn a_command_wider_than_the_terminal_is_cut_between_arguments_and_the_id_is_never_cut() {
    let rows = rows_of(&placed_by_all(), Placing::HereAnyway, Shell::Posix, 66);
    assert_eq!(
        rows[1..],
        [
            format!("tongs chat --session {ID} \\"),
            "  --work /work/proj --config /etc/tongs/c.json \\".to_owned(),
            "  --state-dir /var/tongs --here".to_owned(),
        ],
        "a row is cut before the argument that would not fit; each but the last ends in the continuation and the next is indented"
    );
    for cols in 36..=140u16 {
        let rows = rows_of(&placed_by_all(), Placing::HereAnyway, Shell::Posix, cols);
        assert!(
            rows[1..].iter().any(|row| row.contains(ID)),
            "{cols} columns: the id is whole in one row: {rows:?}"
        );
        for row in &rows[1..] {
            assert!(
                row.chars().count() <= usize::from(cols),
                "{cols} columns: no row is wider than the terminal: {row:?}"
            );
        }
    }
}

#[test]
fn the_continued_rows_are_the_command_the_parser_reads_back_in_either_shell() {
    for (shell, mark) in [(Shell::Posix, '\\'), (Shell::PowerShell, '`')] {
        let rows = rows_of(&placed_by_all(), Placing::HereAnyway, shell, 50);
        assert!(
            rows.len() > 3,
            "{shell:?}: a narrow terminal cuts: {rows:?}"
        );
        let joined: Vec<OsString> = rows[1..]
            .iter()
            .flat_map(|row| row.split_whitespace())
            .filter(|word| *word != mark.to_string())
            .skip(1)
            .map(OsString::from)
            .collect();
        let Ok(Command::Chat(args)) = parse(&joined, Attached::Elsewhere) else {
            panic!("{shell:?}: {rows:?} is not a chat the parser reads");
        };
        assert_eq!(
            (args.opening, args.work, args.config, args.state_dir),
            (
                Opening::Resume {
                    id: ID.to_owned(),
                    placing: Placing::HereAnyway
                },
                Some(PathBuf::from("/work/proj")),
                Some(PathBuf::from("/etc/tongs/c.json")),
                Some(PathBuf::from("/var/tongs"))
            ),
            "{shell:?}: cut or not, the rows are the same command"
        );
    }
}

#[test]
fn a_folder_with_a_space_in_its_name_is_never_cut_inside_its_quotes() {
    let placement = Placement::new(Some("/work/my proj".to_owned()), None, None);
    let rows = rows_of(&placement, Placing::OnlyHere, Shell::Posix, 40);
    assert!(
        rows[1..].iter().any(|row| row.contains("'/work/my proj'")),
        "the quoted value stays in one row: {rows:?}"
    );
}

#[test]
fn a_dashed_value_with_a_space_is_one_word_with_its_flag_and_is_never_cut_inside_its_quotes() {
    let value = "--a folder name that is long";
    let placement = Placement::new(Some(value.to_owned()), None, None);
    for shell in [Shell::Posix, Shell::PowerShell] {
        let whole = format!("--work={}", argument(value, shell));
        for cols in 36..=60u16 {
            let rows = rows_of(&placement, Placing::OnlyHere, shell, cols);
            assert!(
                rows[1..].iter().any(|row| row.contains(&whole)),
                "{shell:?}, {cols} columns: `{whole}` stays in one row: {rows:?}"
            );
        }
    }
}

// WHY: a value wider than the terminal has no place to be cut (a path has none, and a quoted one must not be), so it is
// a row of its own, whole, and the terminal wraps it, which a person's copy joins again.
#[test]
fn a_value_wider_than_the_terminal_is_a_row_of_its_own_whole_and_the_rows_read_back_as_the_command()
{
    let long = format!(
        "/private/var/folders/jn/h2s6tv791h76hrvb66f711gm0000gn/T/{}",
        "x".repeat(40)
    );
    let placement = Placement::new(Some(long.clone()), None, Some(Path::new("/var/tongs")));
    for (shell, mark) in [(Shell::Posix, '\\'), (Shell::PowerShell, '`')] {
        for cols in 30..=80u16 {
            let rows = rows_of(&placement, Placing::OnlyHere, shell, cols);
            let holding: Vec<&String> =
                rows[1..].iter().filter(|row| row.contains(&long)).collect();
            assert_eq!(
                holding.len(),
                1,
                "{shell:?}, {cols} columns: the path is whole in one row: {rows:?}"
            );
            assert_eq!(
                holding[0]
                    .trim_start()
                    .strip_suffix(mark)
                    .map(str::trim_end),
                Some(long.as_str()),
                "{shell:?}, {cols} columns: nothing shares its row but the indent and the continuation: {rows:?}"
            );
            let joined: Vec<OsString> = rows[1..]
                .iter()
                .flat_map(|row| row.split_whitespace())
                .filter(|word| *word != mark.to_string())
                .skip(1)
                .map(OsString::from)
                .collect();
            let Ok(Command::Chat(args)) = parse(&joined, Attached::Elsewhere) else {
                panic!("{shell:?}, {cols} columns: {rows:?} is not a chat the parser reads");
            };
            assert_eq!(
                (args.work, args.state_dir),
                (
                    Some(PathBuf::from(&long)),
                    Some(PathBuf::from("/var/tongs"))
                ),
                "{shell:?}, {cols} columns: the rows are the same command"
            );
        }
    }
}
