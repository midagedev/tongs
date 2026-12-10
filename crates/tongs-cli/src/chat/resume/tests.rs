use tongs_core::ids::SessionId;

use super::Resume;
use crate::args::Placing;
use crate::printed::Shell;

const ID: &str = "0123456789abcdef0123456789abcdef";

fn session() -> SessionId {
    ID.parse().expect("a session id")
}

/// The line a chat ends with for `session` placed `placing`, run with `--work` `work`, typed into `shell`.
fn line(work: Option<&str>, placing: Placing, shell: Shell) -> String {
    Resume {
        session: session(),
        work,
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
        let resume = Resume::after(last, first, placed, Some("/work/p"), Shell::Posix);
        assert_eq!(
            (resume.session, resume.placing, resume.work),
            (last, expected, Some("/work/p")),
            "{what}: the line names the session open at the end and repeats `--work` as the chat had it"
        );
    }
}
