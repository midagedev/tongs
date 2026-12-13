//! The menu `/mode` and `/model` open over the status rule: the keys it takes while the person has typed nothing, what
//! Enter asks for, what Esc writes, the row that names its keys, and the line that says rows of an answer are above the
//! screen.

use super::super::*;
use super::{committed, enter, event, screen, state, type_text};
use crate::event::{Engine, Held};
use crate::msg::Mods;
use crate::permission::ApprovalMode;

fn press(s: &mut State, code: KeyCode) -> Vec<Effect> {
    reduce(s, Msg::Key(Key::plain(code)))
}

fn shift_tab() -> Key {
    Key {
        code: KeyCode::Tab,
        mods: Mods {
            shift: true,
            ctrl: false,
            alt: false,
        },
    }
}

/// A state with the header drawn, `edits` in force and the config's engines named, the chat on `local`.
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
            mode: ApprovalMode::Edits,
        },
    );
    event(
        &mut s,
        UiEvent::Engines {
            engines: ["fast", "local", "zai"]
                .map(|name| Engine {
                    name: name.to_owned(),
                })
                .to_vec(),
            chosen: Some("local".to_owned()),
        },
    );
    committed(&mut s);
    s
}

fn run_line(s: &mut State, line: &str) -> Vec<Effect> {
    type_text(s, line);
    enter(s)
}

/// The live region's rows as text.
fn rows(s: &State) -> Vec<String> {
    screen(s).0
}

fn has(s: &State, text: &str) -> bool {
    rows(s).iter().any(|row| row.contains(text))
}

#[test]
fn up_and_down_move_the_cursor_and_enter_asks_for_the_mode_it_is_on() {
    let mut s = opened(80, 24);
    assert_eq!(run_line(&mut s, "/mode"), []);
    assert!(has(&s, "▸ edits"), "the cursor starts on the mode in force");
    // Down: the cursor is on `plan`, and the mode in force keeps its own mark.
    assert_eq!(press(&mut s, KeyCode::Down), []);
    assert!(has(&s, "▸ plan"), "{:?}", rows(&s));
    assert!(
        has(&s, "✓ edits"),
        "the mode in force is still marked: {:?}",
        rows(&s)
    );
    // The ends stop the cursor: three more downs stay on `all`, five ups stay on `ask`.
    for _ in 0..3 {
        press(&mut s, KeyCode::Down);
    }
    assert!(has(&s, "▸ all"), "{:?}", rows(&s));
    for _ in 0..5 {
        press(&mut s, KeyCode::Up);
    }
    assert!(has(&s, "▸ ask"), "{:?}", rows(&s));
    // Enter asks for what `/mode plan` asks for, and the menu is gone without a row in the transcript.
    press(&mut s, KeyCode::Down);
    press(&mut s, KeyCode::Down);
    assert_eq!(
        press(&mut s, KeyCode::Enter),
        [Effect::SetMode {
            mode: ApprovalMode::Plan
        }]
    );
    assert!(s.menu.is_none(), "a choice closes the menu");
    assert_eq!(
        committed(&mut s),
        Vec::<String>::new(),
        "the menu was answered: nothing of it is written"
    );
    assert!(!has(&s, "▸ plan"), "{:?}", rows(&s));
}

#[test]
fn enter_on_the_model_menu_asks_for_the_switch_the_typed_line_asks_for() {
    let mut s = opened(80, 24);
    assert_eq!(run_line(&mut s, "/model"), []);
    assert!(
        has(&s, "model qwen-27b · engine bloomery (config: local)"),
        "{:?}",
        rows(&s)
    );
    assert!(has(&s, "▸ local"), "the cursor starts on the engine in use");
    press(&mut s, KeyCode::Down);
    assert!(has(&s, "▸ zai") && has(&s, "✓ local"), "{:?}", rows(&s));
    assert_eq!(
        press(&mut s, KeyCode::Enter),
        [Effect::SwitchEngine {
            name: "zai".to_owned()
        }]
    );
    assert!(s.is_running(), "the chat is in the phase of the switch");
    assert!(has(&s, "connecting to zai"), "{:?}", rows(&s));
    assert!(s.menu.is_none());
    assert_eq!(committed(&mut s), Vec::<String>::new());
}

#[test]
fn enter_on_the_engine_in_use_says_so_as_the_typed_line_does() {
    let mut s = opened(100, 24);
    run_line(&mut s, "/model");
    assert_eq!(press(&mut s, KeyCode::Enter), [], "nothing to connect to");
    let written = committed(&mut s).join(" ");
    assert!(
        written.contains("already on local · qwen-27b on bloomery"),
        "{written:?}"
    );
    assert!(s.menu.is_none());
}

#[test]
fn esc_puts_the_menu_in_the_transcript_whole_as_the_answer_with_the_mode_in_force_marked() {
    let mut s = opened(80, 8);
    run_line(&mut s, "/mode");
    press(&mut s, KeyCode::Down);
    press(&mut s, KeyCode::Down);
    assert_eq!(press(&mut s, KeyCode::Esc), []);
    assert!(s.menu.is_none());
    let written = committed(&mut s);
    assert_eq!(
        written.iter().filter(|row| row.contains("✓")).count(),
        0,
        "the transcript copy marks the mode in force with the cursor's own mark: {written:?}"
    );
    assert!(
        written.iter().any(|row| row.contains("▸ edits")),
        "the mode in force, not where the cursor had been moved: {written:?}"
    );
    for mode in ["ask", "plan", "all", "mode edits"] {
        assert!(
            written.iter().any(|row| row.contains(mode)),
            "{mode} is in the transcript whole, however few rows the screen had: {written:?}"
        );
    }
    assert_eq!(
        press(&mut s, KeyCode::Esc),
        [],
        "a second Esc has no menu to close"
    );
}

#[test]
fn what_the_person_types_takes_the_keys_back_from_the_menu() {
    let mut s = opened(80, 24);
    run_line(&mut s, "/mode");
    type_text(&mut s, "x");
    let before = s.menu.map(|open| open.cursor);
    press(&mut s, KeyCode::Down);
    assert_eq!(
        s.menu.map(|open| open.cursor),
        before,
        "Down is the composer's once there is text"
    );
    assert!(
        has(&s, "▸ edits"),
        "the menu stays on screen until something is written or Esc: {:?}",
        rows(&s)
    );
    // Enter sends the text, as it always does; the menu goes into the transcript first.
    let effects = enter(&mut s);
    assert!(
        matches!(effects.as_slice(), [Effect::Submit { .. }]),
        "{effects:?}"
    );
    assert!(s.menu.is_none());
    assert!(
        committed(&mut s).iter().any(|row| row.contains("▸ edits")),
        "the menu is in the transcript"
    );
}

#[test]
fn the_hint_row_names_the_menus_keys_while_it_has_them_and_the_composers_after() {
    let mut s = opened(80, 24);
    run_line(&mut s, "/mode");
    let hint = rows(&s).last().cloned().unwrap_or_default();
    assert!(
        hint.contains("↑↓ move") && hint.contains("⏎ choose") && hint.contains("esc close"),
        "{hint:?}"
    );
    type_text(&mut s, "x");
    let hint = rows(&s).last().cloned().unwrap_or_default();
    assert!(
        hint.contains("⏎ send") && !hint.contains("choose"),
        "the keys are the composer's now, and the row says so: {hint:?}"
    );
    press(&mut s, KeyCode::Backspace);
    let hint = rows(&s).last().cloned().unwrap_or_default();
    assert!(
        hint.contains("↑↓ move"),
        "empty again, the menu has them: {hint:?}"
    );
    press(&mut s, KeyCode::Esc);
    let hint = rows(&s).last().cloned().unwrap_or_default();
    assert!(hint.contains("⏎ send"), "{hint:?}");
}

#[test]
fn shift_tab_still_cycles_the_mode_and_the_cursor_follows_the_mode_in_force() {
    let mut s = opened(80, 24);
    run_line(&mut s, "/mode");
    press(&mut s, KeyCode::Down);
    assert_eq!(
        reduce(&mut s, Msg::Key(shift_tab())),
        [Effect::CycleMode],
        "the key that cycles the modes keeps working with the menu open"
    );
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::All,
        },
    );
    assert!(
        has(&s, "▸ all") && !has(&s, "✓"),
        "the cursor went to the mode the host said: {:?}",
        rows(&s)
    );
}

#[test]
fn a_menu_is_for_an_idle_chat_with_something_to_choose_from() {
    // A turn running: the answer goes into the transcript at once, beside what is written.
    let mut s = opened(80, 24);
    type_text(&mut s, "explain the parser");
    enter(&mut s);
    run_line(&mut s, "/model");
    assert!(s.menu.is_none(), "no menu while a turn runs");
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row.contains("engines in the config")),
        "the rows it always was"
    );
    // One engine in the config: nothing to choose, the rows it always was.
    let mut one = opened(80, 24);
    event(
        &mut one,
        UiEvent::Engines {
            engines: vec![Engine {
                name: "local".to_owned(),
            }],
            chosen: Some("local".to_owned()),
        },
    );
    run_line(&mut one, "/model");
    assert!(one.menu.is_none());
    assert!(
        committed(&mut one)
            .iter()
            .any(|row| row == "  model qwen-27b · engine bloomery (config: local)")
    );
}

#[test]
fn an_enter_that_would_choose_is_held_back_like_one_that_runs_a_command() {
    let mut s = opened(80, 24);
    let enter_key = Key::plain(KeyCode::Enter);
    assert!(!s.runs_command(enter_key), "no menu, no text: nothing runs");
    run_line(&mut s, "/mode");
    assert!(
        s.runs_command(enter_key),
        "an Enter that came now would choose: a host that held it must not replay it on a screen the person did not see"
    );
    assert!(!s.runs_command(Key::plain(KeyCode::Down)));
    type_text(&mut s, "hello");
    assert!(!s.runs_command(enter_key), "a message, not a choice");
}

#[test]
fn the_line_that_says_rows_are_above_stands_over_the_rule_until_the_next_key() {
    let mut s = opened(40, 8);
    run_line(&mut s, "/help");
    let written = committed(&mut s).len();
    let (screen_rows, frame) = screen(&s);
    let at = screen_rows
        .iter()
        .position(|row| row.contains("lines above"))
        .unwrap_or(screen_rows.len());
    assert!(
        screen_rows.get(at + 1).is_some_and(|row| row.contains('─')),
        "the line is the row over the status rule: {screen_rows:?}"
    );
    // The number is the rows of the answer the screen cannot hold above the live region (the line itself is one of its
    // rows), counted once when the answer was put.
    let visible = usize::from(s.rows - frame.rows);
    assert_eq!(
        usize::from(s.above),
        written - visible,
        "{written} rows were written, {visible} are above the live region of {} rows",
        frame.rows
    );
    assert!(
        screen_rows[at].contains(&format!("↑ {} lines above", s.above)),
        "{screen_rows:?}"
    );
    // The next key takes it away: whatever it is.
    press(&mut s, KeyCode::Char('x'));
    assert_eq!(s.above, 0);
    assert!(!has(&s, "lines above"), "{:?}", rows(&s));
    // An answer the screen holds says nothing.
    let mut tall = opened(100, 40);
    run_line(&mut tall, "/help");
    assert_eq!(tall.above, 0);
    assert!(!has(&tall, "lines above"));
}

#[test]
fn the_hint_row_under_an_open_menu_names_the_keys_of_that_menu() {
    // 2026-12-13: written with the quieting pass. One row named the keys of every menu (`esc close`), and the theme's
    // own keys (`tab dark/light`, `esc cancel`: Esc reverts there) stood in its title. FAIL-first: the theme's hint row
    // said `esc close` and its title said `tab dark/light`.
    let mut s = opened(100, 24);
    for command in ["/mode", "/model"] {
        run_line(&mut s, command);
        assert!(
            has(&s, "↑↓ move  ⏎ choose  esc close"),
            "{command}: the keys that choose and close: {:?}",
            rows(&s)
        );
        press(&mut s, KeyCode::Esc);
    }
    run_line(&mut s, "/theme");
    assert!(
        has(&s, "↑↓ move  tab dark/light  ⏎ choose  esc cancel"),
        "/theme: Tab flips dark and light and Esc cancels: {:?}",
        rows(&s)
    );
    assert!(
        !has(&s, "esc close"),
        "/theme does not say Esc closes: {:?}",
        rows(&s)
    );
    let title = rows(&s)
        .into_iter()
        .find(|row| row.starts_with("  theme "))
        .expect("the theme menu has its title");
    assert!(
        !title.contains("tab") && !title.contains("esc") && !title.contains('⏎'),
        "the title holds no key: {title:?}"
    );
}
