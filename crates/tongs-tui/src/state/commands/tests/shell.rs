//! A shell line (`!cmd`) through the state: what Enter does with it, what the transcript and the live region show, the
//! phase the chat is in while it runs, the rule for what is typed meanwhile, and the refusals.

use crate::event::{ShellEnd, Stop, UiEvent};
use crate::msg::{Effect, Key, KeyCode, Msg};
use crate::state::tests::{committed, delta, enter, event, screen, state, type_text};
use crate::state::{State, reduce};

/// A state with a session open, its opening rows read.
fn opened(cols: u16, rows: u16) -> State {
    let mut s = state(cols, rows);
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen-27b".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/work".to_owned(),
            held: crate::event::Held::Empty,
        },
    );
    committed(&mut s);
    s
}

fn run_line(s: &mut State, line: &str) -> Vec<Effect> {
    type_text(s, line);
    enter(s)
}

fn press(s: &mut State, code: KeyCode) -> Vec<Effect> {
    reduce(s, Msg::Key(Key::plain(code)))
}

fn ran(command: &str, end: ShellEnd, output: &str) -> UiEvent {
    UiEvent::ShellRan {
        command: command.to_owned(),
        end,
        output: output.to_owned(),
    }
}

fn shell(command: &str) -> Effect {
    Effect::Shell {
        command: command.to_owned(),
    }
}

fn ended() -> UiEvent {
    UiEvent::TurnEnded { stop: Stop::Done }
}

#[test]
fn a_shell_line_asks_for_a_run_is_no_prompt_and_its_rows_come_when_it_ends() {
    let mut s = opened(100, 24);
    assert_eq!(
        run_line(&mut s, "!ls -la"),
        [shell("ls -la")],
        "the line is a command to run, with the `!` taken off: nothing is submitted to the model"
    );
    assert!(s.is_running(), "the chat is in the shell phase");
    assert!(s.composer.is_empty(), "the line was used");
    assert_eq!(
        committed(&mut s),
        Vec::<String>::new(),
        "no prompt echo: the command's own rows come with its end"
    );
    event(
        &mut s,
        ran("ls -la", ShellEnd::Exited { code: 0 }, "a.txt\nb.txt\n"),
    );
    event(&mut s, ended());
    let rows = committed(&mut s);
    assert_eq!(
        rows.iter().map(String::as_str).take(4).collect::<Vec<_>>(),
        ["! ls -la", "  a.txt", "  b.txt", "✓ exit 0"],
        "the line, its output, how it ended: {rows:?}"
    );
    assert!(
        !rows.iter().any(|row| row.starts_with('›')),
        "never echoed as the person's prompt: {rows:?}"
    );
    assert!(!s.is_running(), "the run ended");
}

#[test]
fn the_ending_row_names_every_way_a_command_ends_and_a_restored_one_shows_no_time() {
    for (end, words) in [
        (ShellEnd::Exited { code: 0 }, "✓ exit 0"),
        (ShellEnd::Exited { code: 101 }, "✗ exit 101"),
        (ShellEnd::Signaled { signal: 9 }, "✗ killed by signal 9"),
        (
            ShellEnd::TimedOut { after_ms: 600_000 },
            "! timed out after 10m00s",
        ),
        (
            ShellEnd::TimedOut { after_ms: 250 },
            "! timed out after 250 ms",
        ),
        (ShellEnd::Cancelled, "◌ cancelled"),
    ] {
        let mut s = opened(100, 24);
        event(&mut s, ran("make", end, ""));
        let rows = committed(&mut s);
        assert_eq!(
            rows.iter().map(String::as_str).collect::<Vec<_>>(),
            ["! make", words, ""],
            "a command from the journal: its line and how it ended, no time, a blank row after"
        );
    }
}

#[test]
fn the_live_row_names_the_command_and_the_time_while_it_runs() {
    let mut s = opened(100, 24);
    run_line(&mut s, "!sleep 30");
    reduce(
        &mut s,
        Msg::Tick {
            at: crate::event::Mono(3_100),
        },
    );
    let (rows, _) = screen(&s);
    assert!(
        rows.iter()
            .any(|row| row.contains("! sleep 30") && row.contains("(3s)")),
        "the running command has a live row with its clock: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("esc stop")),
        "Esc stops it: the hint row says so: {rows:?}"
    );
}

#[test]
fn a_space_before_the_bang_is_a_message_for_the_model() {
    let mut s = opened(100, 24);
    assert_eq!(
        run_line(&mut s, " !ls"),
        [Effect::Submit {
            text: " !ls".to_owned()
        }],
        "the escape: an ordinary message, sent as typed"
    );
}

#[test]
fn a_bang_that_does_not_start_the_draft_is_part_of_a_message() {
    let mut s = opened(100, 24);
    s.composer.insert("hello\n!ls");
    assert_eq!(
        enter(&mut s),
        [Effect::Submit {
            text: "hello\n!ls".to_owned()
        }],
        "a message of two lines, sent as typed: nothing ran"
    );
}

#[test]
fn the_hint_says_runs_as_a_command_only_for_a_draft_enter_would_run() {
    // 2026-12-11 (tongs105, review finding): `!` alone and a draft of several lines are refused on Enter, so the hint
    // that said they run as a command was not true of them.
    for (draft, runs) in [
        ("!ls", true),
        ("! ls -la", true),
        ("!", false),
        ("!   ", false),
        ("!ls\nwhoami", false),
    ] {
        let mut s = opened(100, 24);
        s.composer.insert(draft);
        let (rows, _) = screen(&s);
        assert_eq!(
            rows.iter().any(|row| row.contains("shell line")),
            runs,
            "{draft:?}: {rows:?}"
        );
    }
}

#[test]
fn a_bang_alone_and_a_draft_of_several_lines_are_refused_by_name_and_stay_in_the_composer() {
    let mut s = opened(100, 24);
    assert_eq!(run_line(&mut s, "!  "), [], "nothing is run");
    assert_eq!(s.composer.text(), "!  ", "the line stays as typed");
    assert!(!s.is_running());
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("a ! with no command after it"),
        "the refusal names the reason: {rows}"
    );

    let mut s = opened(100, 24);
    s.composer.insert("!ls\nwhoami");
    assert_eq!(enter(&mut s), [], "neither run nor sent");
    assert_eq!(s.composer.text(), "!ls\nwhoami", "the draft is kept");
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("a ! line is one line")
            && rows.contains("a space before the ! sends the text as a message"),
        "the refusal says what to do: {rows}"
    );
}

#[test]
fn a_shell_line_typed_while_a_turn_runs_is_queued_like_a_message_and_runs_when_it_ends() {
    let mut s = opened(100, 24);
    run_line(&mut s, "go");
    committed(&mut s);
    event(&mut s, delta("Working."));
    assert_eq!(
        run_line(&mut s, "!git status"),
        [],
        "queued behind the turn, as a message is"
    );
    let (rows, _) = screen(&s);
    assert!(
        rows.iter()
            .any(|row| row.contains("↳ !git status") && row.contains("queued")),
        "the queued line is in view under the composer, with its `!`: {rows:?}"
    );
    assert_eq!(
        event(&mut s, ended()),
        [shell("git status")],
        "the turn ended on its own: the queued shell line runs, as the first queued message would"
    );
    assert!(s.is_running(), "and the chat is in the shell phase");
}

#[test]
fn a_stopped_turn_gives_a_queued_shell_line_back_as_typed_and_enter_runs_it_again() {
    let mut s = opened(100, 24);
    run_line(&mut s, "go");
    run_line(&mut s, "!pwd");
    press(&mut s, KeyCode::Esc);
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        s.composer.text(),
        "!pwd",
        "back in the composer exactly as typed, never sent into a stopped turn"
    );
    assert_eq!(
        enter(&mut s),
        [shell("pwd")],
        "Enter runs it, as it would have"
    );
}

#[test]
fn a_stopped_turn_gives_a_queue_of_messages_and_shell_lines_back_in_the_order_they_were_typed() {
    let mut s = opened(100, 24);
    run_line(&mut s, "go");
    for line in ["first", "!pwd", "second", "!ls -la"] {
        assert_eq!(
            run_line(&mut s, line),
            [],
            "{line:?} is queued behind the turn"
        );
    }
    press(&mut s, KeyCode::Esc);
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(
        s.composer.text(),
        "first\n!pwd\nsecond\n!ls -la",
        "one text, each line where it was typed"
    );

    // A queue that opens with a shell line comes back in order too.
    let mut s = opened(100, 24);
    run_line(&mut s, "go");
    for line in ["!pwd", "then this", "!ls"] {
        assert_eq!(
            run_line(&mut s, line),
            [],
            "{line:?} is queued behind the turn"
        );
    }
    press(&mut s, KeyCode::Esc);
    event(
        &mut s,
        UiEvent::TurnEnded {
            stop: Stop::Cancelled,
        },
    );
    assert_eq!(s.composer.text(), "!pwd\nthen this\n!ls");
}

#[test]
fn up_takes_a_queued_shell_line_back_as_typed() {
    let mut s = opened(100, 24);
    run_line(&mut s, "go");
    run_line(&mut s, "!pwd");
    press(&mut s, KeyCode::Up);
    assert_eq!(s.composer.text(), "!pwd");
    assert_eq!(enter(&mut s), [], "queued again behind the turn");
}

#[test]
fn while_a_command_runs_a_message_is_queued_and_escape_stops_the_command() {
    let mut s = opened(100, 24);
    run_line(&mut s, "!make");
    assert_eq!(
        run_line(&mut s, "and then explain"),
        [],
        "a message typed in the shell phase waits behind it"
    );
    assert_eq!(
        press(&mut s, KeyCode::Esc),
        [Effect::Interrupt],
        "Esc stops the command, as it stops a turn"
    );
    event(&mut s, ran("make", ShellEnd::Cancelled, "half\n"));
    event(&mut s, ended());
    assert_eq!(
        s.composer.text(),
        "and then explain",
        "what was queued behind a stopped command is the person's again"
    );
    let rows = committed(&mut s);
    assert!(rows.contains(&"◌ cancelled".to_owned()), "{rows:?}");
}

#[test]
fn a_message_queued_behind_a_command_that_ended_on_its_own_is_sent_then() {
    let mut s = opened(100, 24);
    run_line(&mut s, "!make");
    run_line(&mut s, "and then explain");
    event(&mut s, ran("make", ShellEnd::Exited { code: 2 }, ""));
    assert_eq!(
        event(&mut s, ended()),
        [Effect::Submit {
            text: "and then explain".to_owned()
        }],
        "the command ended without a stop: the message goes, as the first queued one does"
    );
}

#[test]
fn a_queue_of_a_message_and_a_shell_line_goes_one_run_at_a_time_in_order() {
    let mut s = opened(100, 24);
    run_line(&mut s, "!first");
    run_line(&mut s, "second");
    run_line(&mut s, "!third");
    event(&mut s, ran("first", ShellEnd::Exited { code: 0 }, ""));
    assert_eq!(
        event(&mut s, ended()),
        [Effect::Submit {
            text: "second".to_owned()
        }],
        "the message starts its turn; the shell line waits behind it"
    );
    event(&mut s, delta("Reply."));
    assert_eq!(event(&mut s, ended()), [shell("third")]);
}

#[test]
fn a_slash_command_beside_a_running_command_is_answered_and_does_not_end_it() {
    let mut s = opened(100, 24);
    run_line(&mut s, "!make");
    assert_eq!(run_line(&mut s, "/help"), [], "a command is never queued");
    assert!(s.is_running(), "the command it was typed beside goes on");
}

#[test]
fn what_a_command_wrote_is_neutralised_and_bounded() {
    let mut s = opened(40, 24);
    let hostile = "ok\n\u{1b}]52;c;AAAA\u{7}\nrow with a very long line that does not fit the terminal width at all\n";
    event(&mut s, ran("cat x", ShellEnd::Exited { code: 0 }, hostile));
    let rows = committed(&mut s);
    assert!(
        rows.iter()
            .all(|row| !row.contains('\u{1b}') && !row.contains('\u{7}')),
        "no control character reaches the terminal as itself: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains('\u{241b}')),
        "an escape is shown as its visible symbol: {rows:?}"
    );
    assert!(
        rows.iter().all(|row| row.chars().count() <= 40),
        "no row is wider than the terminal: {rows:?}"
    );

    let mut s = opened(100, 24);
    let many = (1..=100).fold(String::new(), |mut all, n| {
        all.push_str("line ");
        all.push_str(&n.to_string());
        all.push('\n');
        all
    });
    event(&mut s, ran("seq", ShellEnd::Exited { code: 0 }, &many));
    let rows = committed(&mut s);
    assert_eq!(
        rows.iter().filter(|row| row.starts_with("  line ")).count(),
        15,
        "eight from the head and seven from the tail: {rows:?}"
    );
    // The cut row also says how many bytes of the output the model reads: all of what the core kept, not the rows shown.
    assert!(
        rows.contains(&format!(
            "  … 85 rows not shown · the model reads {} bytes",
            many.len()
        )),
        "{rows:?}"
    );
    assert!(rows.contains(&"  line 1".to_owned()) && rows.contains(&"  line 100".to_owned()));

    // A screen too narrow for the bytes keeps the count of rows, which is what the cut is about.
    let mut s = opened(30, 24);
    event(&mut s, ran("seq", ShellEnd::Exited { code: 0 }, &many));
    let rows = committed(&mut s);
    assert!(
        rows.contains(&"  … 85 rows not shown".to_owned()),
        "{rows:?}"
    );
    assert!(
        rows.iter().all(|row| row.chars().count() <= 30),
        "no row is wider than the terminal: {rows:?}"
    );

    // Output that fits the screen has no cut row, so it says nothing of bytes.
    let mut s = opened(100, 24);
    event(&mut s, ran("seq", ShellEnd::Exited { code: 0 }, "a\nb\n"));
    assert!(
        committed(&mut s)
            .iter()
            .all(|row| !row.contains("the model reads")),
        "nothing was left out"
    );
}

#[test]
fn a_command_that_wrote_nothing_has_its_line_and_its_ending_only() {
    let mut s = opened(100, 24);
    event(&mut s, ran("true", ShellEnd::Exited { code: 0 }, ""));
    let rows = committed(&mut s);
    assert_eq!(
        rows.iter().map(String::as_str).collect::<Vec<_>>(),
        ["! true", "✓ exit 0", ""]
    );
}

#[test]
fn a_command_longer_than_a_row_wraps_by_words() {
    let mut s = opened(20, 24);
    event(
        &mut s,
        ran(
            "cargo test --workspace --all-features",
            ShellEnd::Exited { code: 0 },
            "",
        ),
    );
    let rows = committed(&mut s);
    assert_eq!(
        rows.iter().map(String::as_str).take(3).collect::<Vec<_>>(),
        ["! cargo test", "  --workspace", "  --all-features"],
        "{rows:?}"
    );
}

#[test]
fn the_hint_row_says_a_bang_line_is_a_shell_line() {
    let mut s = opened(100, 24);
    type_text(&mut s, "!ls");
    let (rows, _) = screen(&s);
    assert!(
        rows.iter()
            .any(|row| row.contains("shell line") && row.contains("not sent to the model")),
        "the composer shows it is a shell line: {rows:?}"
    );
    let mut s = opened(100, 24);
    type_text(&mut s, " !ls");
    let (rows, _) = screen(&s);
    assert!(
        !rows.iter().any(|row| row.contains("shell line")),
        "a space before the `!` is a message, and the hint does not call it a shell line: {rows:?}"
    );
}

#[test]
fn held_enters_never_run_a_shell_line_from_a_screen_the_person_did_not_see() {
    let mut s = opened(100, 24);
    type_text(&mut s, "!ls");
    assert!(
        s.runs_command(Key::plain(KeyCode::Enter)),
        "an Enter over a shell line runs a command, like one over a slash command: a host holds it while the terminal is handed over"
    );
    let mut s = opened(100, 24);
    type_text(&mut s, " !ls");
    assert!(!s.runs_command(Key::plain(KeyCode::Enter)));
}
