use super::super::*;
use super::{at, committed, delta, enter, event, screen, state, type_text};
use crate::event::{Held, Stop};
use crate::msg::{Effect, Key, KeyCode, Msg};
use crate::permission::ApprovalMode;

fn opened(cols: u16, rows: u16) -> State {
    let mut s = state(cols, rows);
    event(
        &mut s,
        UiEvent::Opened {
            model: "qwen-27b".to_owned(),
            engine: "bloomery".to_owned(),
            folder: "~/work".to_owned(),
            held: Held::Empty,
        },
    );
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::Ask,
            all_allowed: false,
        },
    );
    committed(&mut s);
    s
}

fn press(s: &mut State, key: Key) -> Vec<Effect> {
    reduce(s, Msg::Key(key))
}

fn plain(s: &mut State, code: KeyCode) -> Vec<Effect> {
    press(s, Key::plain(code))
}

fn run_line(s: &mut State, line: &str) -> Vec<Effect> {
    type_text(s, line);
    enter(s)
}

fn hint(s: &State) -> String {
    screen(s).0.last().cloned().unwrap_or_default()
}

fn shown(s: &State, text: &str) -> bool {
    screen(s).0.iter().any(|row| row.contains(text))
}

#[test]
fn the_constant_the_terminal_tests_wait_by_is_what_the_idle_row_opens_on() {
    for (cols, rows) in [(100, 24), (40, 24), (200, 40)] {
        let s = opened(cols, rows);
        assert!(
            hint(&s).trim_start().starts_with(crate::IDLE_HINT),
            "{cols} columns: {:?} does not open on {:?}",
            hint(&s),
            crate::IDLE_HINT
        );
    }
}

#[test]
fn the_idle_hint_row_names_the_command_key_and_the_way_out_before_every_other_key() {
    for (cols, wanted) in [
        (
            100,
            "  / commands  ^D quit  ⏎ send  ⇧⏎ newline  ^T tree  ^O sessions",
        ),
        (40, "  / commands  ^D quit"),
    ] {
        let s = opened(cols, 24);
        assert!(
            hint(&s).starts_with(wanted),
            "{cols} columns: the row opens on the two keys a stranger needs: {:?}",
            hint(&s)
        );
    }
    let mut s = opened(100, 24);
    type_text(&mut s, "x");
    assert!(
        hint(&s).starts_with("  ⏎ send") && !hint(&s).contains("^D quit"),
        "with text in the composer the row is the composer's: {:?}",
        hint(&s)
    );
}

#[test]
fn exit_quit_and_colon_q_typed_alone_leave_as_slash_quit_does() {
    for word in ["exit", "quit", ":q", "  exit  ", "QUIT"] {
        let mut s = opened(80, 24);
        assert_eq!(
            run_line(&mut s, word),
            [Effect::Quit],
            "`{word}` alone is the way out"
        );
    }
    for line in ["exit now", "quit the loop in main.rs", ":q!", "exit()"] {
        let mut s = opened(80, 24);
        let effects = run_line(&mut s, line);
        assert!(
            matches!(effects.as_slice(), [Effect::Submit { .. }]),
            "`{line}` is a prompt as ever: {effects:?}"
        );
    }
}

#[test]
fn a_bare_exit_beside_a_running_turn_is_a_message_to_the_model_not_a_quit() {
    let mut s = opened(80, 24);
    run_line(&mut s, "fix the parser");
    event(&mut s, UiEvent::TurnStarted);
    let effects = run_line(&mut s, "exit");
    assert!(
        !effects.contains(&Effect::Quit),
        "a word typed while the model works is a message: {effects:?}"
    );
}

#[test]
fn help_typed_alone_shows_the_help_card_and_asks_nothing_of_the_model() {
    let mut s = opened(100, 24);
    assert_eq!(run_line(&mut s, "help"), [], "no prompt is sent");
    let rows = committed(&mut s);
    assert_eq!(
        rows.first().map(String::as_str),
        Some("› help"),
        "echoed as typed: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("/quit")),
        "and the card is /help's: {rows:?}"
    );
    let effects = run_line(&mut s, "help me with the parser");
    assert!(
        matches!(effects.as_slice(), [Effect::Submit { .. }]),
        "a sentence that begins with the word is a prompt: {effects:?}"
    );
}

// RE-PIN(2026-12-16, review fix): `?` opened the `/help` card, which lists commands (`/sessions`) and no keys; it opens the
// key card now, so the row asserted is a key's (`Shift-Tab`) and the command card's `/sessions` is absent. FAIL-first: red
// against the code before, whose card had `/sessions` and no `Shift-Tab`.
#[test]
fn a_question_mark_on_an_empty_composer_opens_the_key_help_and_is_a_character_elsewhere() {
    let mut s = opened(100, 24);
    assert_eq!(press(&mut s, Key::char('?')), []);
    assert!(s.composer.is_empty(), "the key is taken, not typed");
    let rows = committed(&mut s);
    assert_eq!(rows.first().map(String::as_str), Some("› ?"), "{rows:?}");
    assert!(
        rows.iter().any(|row| row.contains("Shift-Tab"))
            && rows.iter().all(|row| !row.contains("/sessions")),
        "the card is the key card, not the command card: {rows:?}"
    );
    type_text(&mut s, "why");
    press(&mut s, Key::char('?'));
    assert_eq!(s.composer.text(), "why?", "after a character it is typing");
    assert_eq!(committed(&mut s), Vec::<String>::new());
}

#[test]
fn the_first_ctrl_c_on_an_idle_empty_composer_asks_for_a_second_and_the_row_says_so() {
    let mut s = opened(100, 24);
    assert!(!s.quits(Key::ctrl('c')), "nothing was pressed yet");
    assert_eq!(press(&mut s, Key::ctrl('c')), []);
    assert!(
        hint(&s).starts_with("  Ctrl-C again to quit"),
        "one line says what the next press does: {:?}",
        hint(&s)
    );
    assert!(
        s.quits(Key::ctrl('c')),
        "a host asks before it applies the key"
    );
    assert_eq!(press(&mut s, Key::ctrl('c')), [Effect::Quit]);
}

#[test]
fn the_question_lapses_after_a_second_and_a_new_press_asks_again() {
    let mut s = opened(100, 24);
    at(&mut s, 5_000);
    press(&mut s, Key::ctrl('c'));
    assert!(
        s.tick_interval().is_some_and(|ms| ms <= QUIT_WINDOW_MS),
        "the host is woken to take the question back: {:?}",
        s.tick_interval()
    );
    at(&mut s, 5_900);
    assert!(
        hint(&s).contains("Ctrl-C again to quit"),
        "inside the second"
    );
    at(&mut s, 6_000);
    assert!(
        !hint(&s).contains("Ctrl-C again") && hint(&s).contains("/ commands"),
        "after the second the row is the idle row again: {:?}",
        hint(&s)
    );
    assert!(!s.quits(Key::ctrl('c')));
    assert_eq!(press(&mut s, Key::ctrl('c')), [], "late: it asks again");
    assert_eq!(press(&mut s, Key::ctrl('c')), [Effect::Quit]);
}

#[test]
fn any_other_key_between_two_ctrl_c_presses_takes_the_question_back() {
    let mut s = opened(100, 24);
    press(&mut s, Key::ctrl('c'));
    assert!(hint(&s).contains("Ctrl-C again to quit"), "{:?}", hint(&s));
    type_text(&mut s, "x");
    assert!(!hint(&s).contains("Ctrl-C again"), "{:?}", hint(&s));
    assert_eq!(
        press(&mut s, Key::ctrl('c')),
        [],
        "the press clears the typed text, it does not quit"
    );
    assert!(s.composer.is_empty());
}

#[test]
fn ctrl_c_with_text_clears_it_and_in_a_menu_closes_only_that_menu() {
    let mut s = opened(100, 24);
    type_text(&mut s, "a draft");
    assert_eq!(press(&mut s, Key::ctrl('c')), []);
    assert!(s.composer.is_empty(), "the first press clears the text");
    assert!(!s.quits(Key::ctrl('c')), "and asks nothing yet");
    run_line(&mut s, "/mode");
    assert!(s.menu.is_some());
    assert_eq!(press(&mut s, Key::ctrl('c')), []);
    assert!(s.menu.is_none(), "the menu closed");
    assert!(
        !s.quits(Key::ctrl('c')) && !hint(&s).contains("Ctrl-C again"),
        "closing a menu is not the first of two presses: {:?}",
        hint(&s)
    );
}

#[test]
fn ctrl_c_in_a_view_closes_only_that_view() {
    let mut s = opened(100, 24);
    event(
        &mut s,
        UiEvent::TreeChanged {
            tree: super::tree_with_prompts(),
        },
    );
    press(&mut s, Key::ctrl('t'));
    assert!(s.tree_open());
    assert_eq!(press(&mut s, Key::ctrl('c')), []);
    assert!(!s.tree_open(), "the view is closed");
    assert!(
        !s.quits(Key::ctrl('c')) && !hint(&s).contains("Ctrl-C again"),
        "and no question was asked: {:?}",
        hint(&s)
    );
}

#[test]
fn ctrl_d_leaves_at_once_on_an_empty_composer() {
    let mut s = opened(100, 24);
    assert_eq!(press(&mut s, Key::ctrl('d')), [Effect::Quit]);
}

#[test]
fn esc_closes_the_slash_popup_of_one_name_or_of_several_and_it_returns_with_the_next_character() {
    let mut s = opened(100, 24);
    type_text(&mut s, "/");
    assert!(shown(&s, "list these commands"), "the popup is open");
    assert_eq!(plain(&mut s, KeyCode::Esc), []);
    assert!(
        !shown(&s, "list these commands") && s.composer.text() == "/",
        "Esc closes the list and keeps the text: {:?}",
        screen(&s).0
    );
    type_text(&mut s, "s");
    assert!(
        shown(&s, "open a saved session"),
        "the next character brings it back"
    );
    plain(&mut s, KeyCode::Backspace);
    plain(&mut s, KeyCode::Backspace);
    type_text(&mut s, "/hel");
    assert!(shown(&s, "list these commands"), "one name is a popup too");
    assert_eq!(plain(&mut s, KeyCode::Esc), []);
    assert!(
        !shown(&s, "list these commands") && s.composer.text() == "/hel",
        "{:?}",
        screen(&s).0
    );
    assert_eq!(
        plain(&mut s, KeyCode::Esc),
        [],
        "a second Esc has nothing to close and nothing to interrupt"
    );
}

#[test]
fn the_popup_is_eight_rows_from_24_rows_and_five_below_that_with_quit_second() {
    let names = |rows: u16| {
        let mut s = opened(100, rows);
        type_text(&mut s, "/");
        screen(&s)
            .0
            .into_iter()
            .filter(|row| !row.starts_with('›') && row.trim_start().starts_with('/'))
            .map(|row| row.split_whitespace().next().unwrap_or_default().to_owned())
            .collect::<Vec<_>>()
    };
    let tall = names(24);
    assert_eq!(
        tall.len(),
        7,
        "seven names and the row that counts the rest: {tall:?}"
    );
    assert_eq!(
        tall.get(..2),
        Some(&["/help".to_owned(), "/quit".to_owned()][..])
    );
    let short = names(23);
    assert_eq!(short.len(), 4, "four names and that row: {short:?}");
    assert_eq!(short.get(1).map(String::as_str), Some("/quit"));
}

#[test]
fn the_popup_names_its_keys_in_the_hint_row_with_esc_as_close() {
    let mut s = opened(100, 24);
    type_text(&mut s, "/");
    assert!(
        hint(&s).starts_with("  ^N/^P pick  esc close"),
        "several names, none picked: {:?}",
        hint(&s)
    );
    type_text(&mut s, "sess");
    assert!(
        hint(&s).starts_with("  tab complete  ⏎ run  esc close"),
        "one name the letters start: {:?}",
        hint(&s)
    );
}

#[test]
fn a_typed_command_is_echoed_dim_above_its_card_and_a_command_that_opens_a_menu_is_not() {
    let mut s = opened(100, 24);
    run_line(&mut s, "/todo");
    let rows = committed(&mut s);
    assert_eq!(
        rows.first().map(String::as_str),
        Some("› /todo"),
        "{rows:?}"
    );
    run_line(&mut s, "/mode");
    press(&mut s, Key::ctrl('c'));
    assert_eq!(
        committed(&mut s),
        Vec::<String>::new(),
        "a menu is not an answer: no echo, nothing left when it closes"
    );
}

// RE-PIN(2026-12-16): a slash card read `› /stats` then `/stats · speed of the last run …`, the command said twice.
// FAIL-first: red against the head that carried the command under its echo.
// RE-PIN(2026-12-16, review fix): the `?` card is the key card now, headed `the keys (…)`, where it was `/help`'s card;
// FAIL-first: red against the code before at the last assertion.
#[test]
fn a_card_under_the_echo_of_its_command_says_what_it_is_and_not_the_command_again() {
    let mut s = opened(100, 24);
    run_line(&mut s, "/stats");
    event(
        &mut s,
        UiEvent::StatsListed {
            card: crate::event::StatsCard {
                last_run: Vec::new(),
                session: crate::event::StatsSession {
                    requests: 0,
                    reused: None,
                    computed: None,
                    completion: None,
                    figures: crate::event::Figures::NONE,
                    wall_ms: 0,
                },
            },
        },
    );
    let rows = committed(&mut s);
    assert_eq!(
        rows.get(..2),
        Some(
            [
                "› /stats".to_owned(),
                "speed of the last run and of this session".to_owned()
            ]
            .as_slice()
        ),
        "{rows:?}"
    );
    run_line(&mut s, "?");
    let rows = committed(&mut s);
    assert_eq!(
        rows.get(..2),
        Some(
            [
                "› ?".to_owned(),
                "the keys (`tongs chat --help` lists them all)".to_owned()
            ]
            .as_slice()
        ),
        "the key's echo is above its card too: {rows:?}"
    );
}

#[test]
fn a_card_that_comes_after_other_rows_keeps_its_command_in_the_head() {
    let mut s = opened(100, 24);
    run_line(&mut s, "go");
    committed(&mut s);
    event(&mut s, delta("Hello"));
    run_line(&mut s, "/hooks");
    event(&mut s, delta(" world.\n\n"));
    event(
        &mut s,
        UiEvent::HooksListed {
            listing: crate::event::HookListing::default(),
        },
    );
    let rows = committed(&mut s);
    let echo = rows.iter().position(|row| row == "› /hooks");
    let head = rows
        .iter()
        .position(|row| row.starts_with("/hooks · commands that run"));
    assert!(
        echo.is_some() && head.is_some() && echo < head,
        "the answer text came between the echo and the card, so the head names the command: {rows:?}"
    );
}

#[test]
fn the_approval_card_names_esc_as_the_way_to_reject() {
    let mut s = opened(100, 24);
    run_line(&mut s, "fix it");
    event(&mut s, UiEvent::TurnStarted);
    event(
        &mut s,
        UiEvent::ApprovalRequested {
            id: 7,
            tool: "shell".to_owned(),
            ask: crate::event::Ask::Command {
                command: "cargo test".to_owned(),
                folder: None,
            },
            always: None,
            guard: None,
        },
    );
    at(&mut s, 2_000);
    assert!(
        hint(&s).contains("←→ choose  ⏎ confirm  esc reject"),
        "{:?}",
        hint(&s)
    );
}

#[test]
fn a_live_thought_grows_a_row_at_a_time_under_its_head_and_has_no_frame_of_its_own() {
    let under_head = |lines: usize| {
        let mut s = opened(100, 30);
        run_line(&mut s, "q");
        committed(&mut s);
        let text = (0..lines)
            .map(|n| format!("thought row {n}"))
            .collect::<Vec<_>>()
            .join("\n");
        event(&mut s, UiEvent::ReasoningDelta { text });
        at(&mut s, 3_000);
        let rows = screen(&s).0;
        let head = rows
            .iter()
            .position(|row| row.starts_with("· thinking 3s"))
            .unwrap_or(rows.len());
        let body = rows
            .iter()
            .skip(head + 1)
            .take_while(|row| row.starts_with("  thought row"))
            .count();
        (rows.get(head).cloned().unwrap_or_default(), body)
    };
    for lines in [1, 2, 5] {
        let (head, body) = under_head(lines);
        assert_eq!(
            body, lines,
            "{lines} lines of thought are {lines} rows: {head:?}"
        );
        assert!(
            !head.contains("^E"),
            "nothing is cut, so no key is named: {head:?}"
        );
    }
}

#[test]
fn a_thought_that_ends_folds_to_its_one_row_unless_it_was_opened_with_ctrl_e() {
    let thought = (0..8)
        .map(|n| format!("row {n} of the thought"))
        .collect::<Vec<_>>()
        .join("\n");
    let ended = |open: bool| {
        let mut s = opened(100, 24);
        run_line(&mut s, "q");
        committed(&mut s);
        event(
            &mut s,
            UiEvent::ReasoningDelta {
                text: thought.clone(),
            },
        );
        at(&mut s, 3_000);
        if open {
            press(&mut s, Key::ctrl('e'));
        }
        event(&mut s, delta("Answer."));
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
        committed(&mut s)
    };
    let rows = ended(false);
    assert!(
        rows.iter()
            .any(|row| row.starts_with("· thought for 3s · ~")
                && row.ends_with("row 0 of the thought (+7 more)"))
            && rows.iter().all(|row| !row.starts_with("  row 1")),
        "folded to the one row `line` mode writes: {rows:?}"
    );
    let rows = ended(true);
    assert!(
        (1..8).all(|n| rows
            .iter()
            .any(|row| row.starts_with(&format!("  row {n} of")))),
        "opened with Ctrl-E: its rows stay in the transcript: {rows:?}"
    );
}

// RE-PIN(2026-12-16, review fix): `/new` wrote `new session · the old one stays in /sessions` the moment it was typed,
// before the chat had made the session, and the make can fail; the controller writes the row when it has made one
// (`controller/tests.rs`). Here the command asks and says nothing. FAIL-first: red against the code before, which wrote
// the row at once.
#[test]
fn new_asks_for_a_session_and_writes_no_row_before_the_chat_has_made_one() {
    let mut s = opened(100, 24);
    assert_eq!(run_line(&mut s, "/new"), [Effect::NewSession]);
    let rows = committed(&mut s);
    assert!(
        rows.iter().all(|row| !row.contains("new session")),
        "{rows:?}"
    );
}

#[test]
fn the_popup_beside_a_running_turn_says_esc_stops_and_esc_does_stop() {
    let mut s = opened(100, 24);
    run_line(&mut s, "fix the parser");
    event(&mut s, UiEvent::TurnStarted);
    type_text(&mut s, "/");
    assert!(
        shown(&s, "list these commands"),
        "the list opens beside a turn: {:?}",
        screen(&s).0
    );
    assert!(
        hint(&s).contains("esc stop") && !hint(&s).contains("esc close"),
        "the row does not promise a close that Esc does not do: {:?}",
        hint(&s)
    );
    assert_eq!(
        plain(&mut s, KeyCode::Esc),
        [Effect::Interrupt],
        "and Esc stops the turn, as the row says"
    );
}

#[test]
fn a_paste_takes_the_quit_question_back_so_the_next_ctrl_c_only_clears_the_text() {
    let mut s = opened(100, 24);
    at(&mut s, 1_000);
    press(&mut s, Key::ctrl('c'));
    assert!(hint(&s).contains("Ctrl-C again to quit"), "asked");
    at(&mut s, 1_200);
    reduce(
        &mut s,
        Msg::Paste {
            text: "draft".to_owned(),
        },
    );
    assert!(
        !hint(&s).contains("Ctrl-C again"),
        "the paste took the question back: {:?}",
        hint(&s)
    );
    at(&mut s, 1_400);
    assert_eq!(press(&mut s, Key::ctrl('c')), [], "clears the text");
    assert!(s.composer.is_empty());
    at(&mut s, 1_600);
    assert!(
        !s.quits(Key::ctrl('c')),
        "the first press was a second ago in the person's eyes: the question is asked again"
    );
    assert_eq!(press(&mut s, Key::ctrl('c')), [], "it asks again");
    assert_eq!(press(&mut s, Key::ctrl('c')), [Effect::Quit]);
}

#[test]
fn a_second_ctrl_c_after_the_window_asks_again_even_when_no_tick_ran_in_between() {
    let mut s = opened(100, 24);
    at(&mut s, 5_000);
    press(&mut s, Key::ctrl('c'));
    assert!(s.quits_at(Key::ctrl('c'), Mono(5_900)), "inside the second");
    assert!(
        !s.quits_at(Key::ctrl('c'), Mono(6_000)),
        "a host that asks with the key's own time is told the window is over"
    );
    assert_eq!(
        reduce_at(&mut s, Msg::Key(Key::ctrl('c')), Mono(6_500)),
        [],
        "late: it asks again, it does not quit"
    );
    assert_eq!(
        reduce_at(&mut s, Msg::Key(Key::ctrl('c')), Mono(6_700)),
        [Effect::Quit]
    );
}

#[test]
fn the_key_card_names_the_keys_a_person_needs_and_no_command() {
    let (cols, rows) = (100, 40);
    let mut s = opened(cols, rows);
    press(&mut s, Key::char('?'));
    let card = committed(&mut s).join("\n");
    for key in [
        "/",
        "^D",
        "⏎",
        "⇧⏎",
        "^T",
        "^O",
        "^C",
        "Esc",
        "Shift-Tab",
        "^E",
        "^Y",
    ] {
        assert!(
            card.lines()
                .any(|row| row.trim_start().starts_with(&format!("{key} "))),
            "a row for {key}: {card}"
        );
    }
    let flat = card.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("a second press within a second quits") && flat.contains("tongs chat --help"),
        "{card}"
    );
    for width in 20..=120u16 {
        let mut s = opened(width, 40);
        press(&mut s, Key::char('?'));
        for row in committed(&mut s) {
            assert!(
                crate::width::display_width(&row) <= width,
                "{width} columns: {row:?}"
            );
        }
    }
}
