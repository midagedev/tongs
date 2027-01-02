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
            all_allowed: true,
        },
    );
    event(
        &mut s,
        UiEvent::Engines {
            engines: vec![
                Engine::named("fast"),
                Engine {
                    host: Some("127.0.0.1:8081".to_owned()),
                    ..Engine::named("local")
                },
                Engine {
                    model: Some("glm-4.6".to_owned()),
                    host: Some("api.example.com".to_owned()),
                    ..Engine::named("zai")
                },
            ],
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
    assert_eq!(press(&mut s, KeyCode::Down), []);
    assert!(has(&s, "▸ plan"), "{:?}", rows(&s));
    assert!(
        rows(&s)
            .iter()
            .any(|row| row.starts_with("    edits") && row.trim_end().ends_with("in use")),
        "the mode in force is still marked: {:?}",
        rows(&s)
    );
    for _ in 0..3 {
        press(&mut s, KeyCode::Down);
    }
    assert!(has(&s, "▸ all"), "{:?}", rows(&s));
    for _ in 0..5 {
        press(&mut s, KeyCode::Up);
    }
    assert!(has(&s, "▸ ask"), "{:?}", rows(&s));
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
        has(&s, "  ▸ local  qwen-27b · 127.0.0.1:8081"),
        "{:?}",
        rows(&s)
    );
    assert!(has(&s, "▸ local"), "the cursor starts on the engine in use");
    press(&mut s, KeyCode::Down);
    assert!(
        has(&s, "▸ zai")
            && has(&s, "    local  qwen-27b · 127.0.0.1:8081")
            && has(&s, "  in use")
            && has(&s, "  ▸ zai    glm-4.6 · api.example.com"),
        "{:?}",
        rows(&s)
    );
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
fn esc_closes_the_menu_and_leaves_nothing_of_it_in_the_transcript_or_on_the_screen() {
    let mut s = opened(80, 8);
    run_line(&mut s, "/mode");
    press(&mut s, KeyCode::Down);
    press(&mut s, KeyCode::Down);
    assert_eq!(press(&mut s, KeyCode::Esc), []);
    assert!(s.menu.is_none());
    assert_eq!(
        committed(&mut s),
        Vec::<String>::new(),
        "a menu closed with nothing chosen is not an answer: nothing is written"
    );
    assert!(
        !has(&s, "▸ edits"),
        "nor is it on the screen: {:?}",
        rows(&s)
    );
    assert_eq!(
        press(&mut s, KeyCode::Esc),
        [],
        "a second Esc has no menu to close"
    );
}

#[test]
fn a_menu_opened_and_closed_leaves_the_transcript_as_if_it_had_never_been_opened() {
    let written = |through_the_menu: bool| {
        let mut s = opened(80, 24);
        event(&mut s, UiEvent::TurnStarted);
        event(&mut s, super::delta("An answer."));
        event(
            &mut s,
            UiEvent::TurnEnded {
                stop: crate::event::Stop::Done,
            },
        );
        let mut all = committed(&mut s);
        if through_the_menu {
            run_line(&mut s, "/mode");
            press(&mut s, KeyCode::Esc);
        }
        run_line(&mut s, "/help");
        all.extend(committed(&mut s));
        all
    };
    assert_eq!(
        written(true),
        written(false),
        "the rows written, blank rows included, are the same with or without the menu"
    );
}

#[test]
fn the_all_row_is_offered_only_to_a_chat_started_with_allow_all_or_already_in_it() {
    let has_all = |s: &State| {
        rows(s).iter().any(|row| {
            row.trim_start_matches([' ', '▸', '✓'])
                .trim_start()
                .starts_with("all")
        })
    };
    let mode = |mode, all_allowed| UiEvent::ModeIs { mode, all_allowed };
    let mut s = opened(80, 24);
    event(&mut s, mode(ApprovalMode::Edits, false));
    run_line(&mut s, "/mode");
    assert!(
        has(&s, "▸ edits") && has(&s, "ask") && has(&s, "plan") && !has_all(&s),
        "without --allow-all the menu lists the three modes a person can reach: {:?}",
        rows(&s)
    );
    for _ in 0..5 {
        press(&mut s, KeyCode::Down);
    }
    assert!(
        has(&s, "▸ plan") && !has_all(&s),
        "and the cursor stops on the last of them: {:?}",
        rows(&s)
    );
    press(&mut s, KeyCode::Esc);
    event(&mut s, mode(ApprovalMode::Edits, true));
    run_line(&mut s, "/mode");
    assert!(has_all(&s), "with --allow-all it is there: {:?}", rows(&s));
    press(&mut s, KeyCode::Esc);
    event(&mut s, mode(ApprovalMode::All, false));
    run_line(&mut s, "/mode");
    assert!(
        has(&s, "▸ all"),
        "a chat already in it keeps the row so the mark has somewhere to stand: {:?}",
        rows(&s)
    );
}

#[test]
fn a_typed_mode_line_names_only_the_modes_it_offers() {
    let mut s = opened(100, 24);
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::Edits,
            all_allowed: false,
        },
    );
    run_line(&mut s, "/mode yolo");
    let shown = committed(&mut s).join(" ");
    assert!(
        shown.contains("not a mode") && shown.contains("ask") && !shown.contains("all"),
        "the refusal lists the modes on offer, not the one that is off: {shown:?}"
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
    let effects = enter(&mut s);
    assert!(
        matches!(effects.as_slice(), [Effect::Submit { .. }]),
        "{effects:?}"
    );
    assert!(s.menu.is_none());
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row.starts_with("    edits") && row.ends_with("  in use")),
        "the menu is in the transcript"
    );
}

#[test]
fn the_hint_row_names_the_menus_keys_while_it_has_them_and_the_composers_after() {
    let mut s = opened(80, 24);
    run_line(&mut s, "/mode");
    let hint = rows(&s).last().cloned().unwrap_or_default();
    assert!(
        hint.contains("↑↓ move") && hint.contains("enter choose") && hint.contains("esc close"),
        "{hint:?}"
    );
    type_text(&mut s, "x");
    let hint = rows(&s).last().cloned().unwrap_or_default();
    assert!(
        hint.contains("enter send") && !hint.contains("choose"),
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
    assert!(hint.contains("? keys"), "{hint:?}");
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
            all_allowed: true,
        },
    );
    assert!(
        rows(&s)
            .iter()
            .any(|row| row.starts_with("  ▸ all") && row.trim_end().ends_with("in use")),
        "the cursor went to the mode the host said: {:?}",
        rows(&s)
    );
}

#[test]
fn a_menu_is_for_an_idle_chat_with_something_to_choose_from() {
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
    let mut one = opened(80, 24);
    event(
        &mut one,
        UiEvent::Engines {
            engines: vec![Engine::named("local")],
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
    press(&mut s, KeyCode::Char('x'));
    assert_eq!(s.above, 0);
    assert!(!has(&s, "lines above"), "{:?}", rows(&s));
    let mut tall = opened(100, 40);
    run_line(&mut tall, "/help");
    assert_eq!(tall.above, 0);
    assert!(!has(&tall, "lines above"));
}

#[test]
fn the_hint_row_under_an_open_menu_names_the_keys_of_that_menu() {
    let mut s = opened(100, 24);
    for command in ["/mode", "/model"] {
        run_line(&mut s, command);
        assert!(
            has(&s, "↑↓ move  enter choose  esc close"),
            "{command}: the keys that choose and close: {:?}",
            rows(&s)
        );
        press(&mut s, KeyCode::Esc);
    }
    run_line(&mut s, "/theme");
    assert!(
        has(&s, "↑↓ move  tab dark/light  enter choose  esc close"),
        "/theme: Tab flips dark and light and Esc closes, as in every menu: {:?}",
        rows(&s)
    );
    let title = rows(&s)
        .into_iter()
        .find(|row| row.starts_with("  theme "))
        .expect("the theme menu has its title");
    assert!(
        !title.contains("tab") && !title.contains("esc") && !title.contains("enter"),
        "the title holds no key: {title:?}"
    );
}
