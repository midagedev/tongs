//! The permission mode on the screen: Shift-Tab and `/mode` ask the host, the host's word is what the status rule shows
//! (the word, never only a colour), at the four sizes the snapshots use, and a switch never touches a card that waits.

use super::super::*;
use super::{committed, enter, event, screen, state, type_text};
use crate::event::{Ask, Cut, FileListing, Held};
use crate::msg::Mods;
use crate::permission::ApprovalMode;

/// The key Shift-Tab.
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

/// A state with the header drawn and the host's word for the mode, if it gave one.
fn opened(cols: u16, rows: u16, mode: Option<ApprovalMode>) -> State {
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
    if let Some(mode) = mode {
        event(&mut s, UiEvent::ModeIs { mode });
    }
    committed(&mut s);
    s
}

/// The status rule: the row of rule glyphs (the first row of the screen's region that holds them).
fn rule_row(s: &State) -> String {
    screen(s)
        .0
        .into_iter()
        .find(|row| row.contains('─'))
        .unwrap_or_default()
}

/// What the waiting card asks, in the words the status rule uses; `None` when no card waits.
fn question(s: &State) -> Option<String> {
    s.mode
        .run()
        .and_then(Run::card)
        .map(|(approval, _)| approval.what())
}

fn press(s: &mut State, key: Key) -> Vec<Effect> {
    reduce(s, Msg::Key(key))
}

#[test]
fn shift_tab_asks_the_host_for_the_next_mode_and_the_label_changes_only_when_the_host_says() {
    let mut s = opened(100, 24, Some(ApprovalMode::Ask));
    assert_eq!(press(&mut s, shift_tab()), [Effect::CycleMode]);
    assert!(
        rule_row(&s).contains("mode ask"),
        "the UI keeps the label it was told until the host says another: {:?}",
        rule_row(&s)
    );
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::Edits,
        },
    );
    assert!(rule_row(&s).contains("mode edits"), "{:?}", rule_row(&s));
}

#[test]
fn a_chat_with_no_modes_rings_the_bell_on_shift_tab_and_draws_no_label() {
    let mut s = opened(100, 24, None);
    assert_eq!(press(&mut s, shift_tab()), [Effect::Bell]);
    assert!(
        !rule_row(&s).contains("mode"),
        "the host named no mode: {:?}",
        rule_row(&s)
    );
}

#[test]
fn only_shift_alone_cycles_the_mode_and_plain_tab_still_completes() {
    let mut s = opened(100, 24, Some(ApprovalMode::Ask));
    for mods in [
        Mods {
            shift: true,
            ctrl: true,
            alt: false,
        },
        Mods {
            shift: true,
            ctrl: false,
            alt: true,
        },
        Mods::default(),
    ] {
        let effects = press(
            &mut s,
            Key {
                code: KeyCode::Tab,
                mods,
            },
        );
        assert!(
            !effects.contains(&Effect::CycleMode),
            "{mods:?} is not Shift-Tab: {effects:?}"
        );
    }
    type_text(&mut s, "/ses");
    assert_eq!(
        press(&mut s, Key::plain(KeyCode::Tab)),
        [],
        "plain Tab still writes out the one name"
    );
    assert_eq!(s.composer.text(), "/sessions");
}

#[test]
fn shift_tab_works_under_a_waiting_card_without_touching_it() {
    let mut s = opened(100, 24, Some(ApprovalMode::Ask));
    type_text(&mut s, "x");
    enter(&mut s);
    event(
        &mut s,
        UiEvent::ApprovalRequested {
            id: 7,
            tool: "shell".to_owned(),
            ask: Ask::Command {
                command: "rm -rf target".to_owned(),
                folder: None,
            },
            always: None,
            guard: None,
        },
    );
    let waiting = question(&s);
    assert!(waiting.is_some(), "a card waits for the person");
    assert_eq!(
        press(&mut s, shift_tab()),
        [Effect::CycleMode],
        "the mode can be switched while a card waits"
    );
    assert_eq!(
        question(&s),
        waiting,
        "and the card is still the question it was: the new mode judges the calls after it"
    );
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::Plan,
        },
    );
    assert_eq!(
        question(&s),
        waiting,
        "the host's answer to the switch does not close the card either"
    );
}

/// The hint row: the last row of the screen.
fn hint_row(s: &State) -> String {
    screen(s)
        .0
        .last()
        .cloned()
        .unwrap_or_default()
        .trim_end()
        .to_owned()
}

#[test]
fn shift_tab_moves_the_mode_under_an_open_at_row_and_an_open_search_and_touches_neither() {
    // The `@` row and the history search are the composer's; Shift-Tab is the chat's, answered before the composer
    // sees a key, so it moves the mode and the row, the search and the text stay as they were.
    let mut s = opened(60, 14, Some(ApprovalMode::Ask));
    type_text(&mut s, "see @mai");
    event(
        &mut s,
        UiEvent::FilesListed {
            listing: FileListing {
                files: vec!["src/main.rs".to_owned()],
                cut: Cut::Whole,
                left_out: 0,
            },
        },
    );
    let row = hint_row(&s);
    assert!(row.starts_with("  src/main.rs  tab insert"), "{row:?}");
    assert_eq!(press(&mut s, shift_tab()), [Effect::CycleMode]);
    assert_eq!(hint_row(&s), row, "the row is open as it was");
    assert_eq!(s.composer.text(), "see @mai", "and the text is untouched");
    assert_eq!(
        press(&mut s, Key::plain(KeyCode::Tab)),
        [],
        "plain Tab still writes the path"
    );
    assert_eq!(s.composer.text(), "see src/main.rs");

    let mut s = opened(60, 14, Some(ApprovalMode::Ask));
    for line in ["fix the parser", "run cargo test"] {
        type_text(&mut s, line);
        enter(&mut s);
        event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    }
    press(&mut s, Key::ctrl('r'));
    assert!(s.composer.is_searching(), "the search is open");
    let found = s.composer.text().to_owned();
    assert_eq!(press(&mut s, shift_tab()), [Effect::CycleMode]);
    assert!(s.composer.is_searching(), "the search stays open");
    assert_eq!(s.composer.text(), found, "on the match it showed");
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::Edits,
        },
    );
    assert!(rule_row(&s).contains("mode edits"), "{:?}", rule_row(&s));
    assert!(
        s.composer.is_searching(),
        "the host's answer leaves it open too"
    );
    assert!(
        !State::edits(shift_tab()),
        "Shift-Tab is no key of the composer's table, so a draft made of held keys leaves it out"
    );
}

#[test]
fn an_open_overlay_keeps_shift_tab_and_the_mode_does_not_change_under_it() {
    let mut s = opened(100, 24, Some(ApprovalMode::Ask));
    let opened_by = press(&mut s, Key::ctrl('t'));
    assert!(
        !opened_by.contains(&Effect::CycleMode),
        "Ctrl-T asks for the tree, not for a mode: {opened_by:?}"
    );
    let effects = press(&mut s, shift_tab());
    assert!(
        !effects.contains(&Effect::CycleMode),
        "the overlay has the keys while it is up: {effects:?}"
    );
    press(&mut s, Key::plain(KeyCode::Esc));
    assert_eq!(
        press(&mut s, shift_tab()),
        [Effect::CycleMode],
        "closed, the key cycles again"
    );
}

#[test]
fn the_mode_command_asks_the_host_lists_the_modes_and_refuses_what_is_no_mode() {
    let mut s = opened(100, 24, Some(ApprovalMode::Edits));
    type_text(&mut s, "/mode plan");
    assert_eq!(
        enter(&mut s),
        [Effect::SetMode {
            mode: ApprovalMode::Plan
        }]
    );
    type_text(&mut s, "/mode");
    assert_eq!(enter(&mut s), [], "a bare /mode asks nothing of the host");
    // 2026-12-13: the answer is a menu over the status rule, windowed to the rows the terminal has, until Esc (or any
    // other row of the transcript) puts it there whole. What the transcript holds of it is asserted below, as before.
    assert_eq!(
        committed(&mut s),
        Vec::<String>::new(),
        "the menu is open, not written"
    );
    assert!(
        screen(&s).0.iter().any(|row| row.contains("▸ edits")),
        "the menu is on the screen: {:?}",
        screen(&s).0
    );
    press(&mut s, Key::plain(KeyCode::Esc));
    let rows = committed(&mut s);
    for mode in ApprovalMode::MODES {
        assert!(
            rows.iter().any(|row| row.contains(mode.word())),
            "/mode lists {}: {rows:?}",
            mode.word()
        );
    }
    assert!(
        rows.iter().any(|row| row.contains("▸ edits")),
        "the mode in force is marked: {rows:?}"
    );
    type_text(&mut s, "/mode yolo");
    assert_eq!(enter(&mut s), [], "an unknown word asks nothing");
    assert_eq!(
        s.composer.text(),
        "/mode yolo",
        "a refused line stays in the composer"
    );
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row.contains("not a mode") && !row.is_empty()),
        "the refusal names the word"
    );
}

#[test]
fn the_mode_command_in_a_chat_with_no_modes_is_refused_by_name() {
    let mut s = opened(100, 24, None);
    type_text(&mut s, "/mode edits");
    assert_eq!(
        enter(&mut s),
        [],
        "nothing is asked of a host that offered no modes"
    );
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row.contains("no permission modes")),
        "the refusal says why"
    );
}

#[test]
fn the_host_s_refusal_of_a_switch_is_drawn_as_a_refusal_and_ends_no_turn() {
    let mut s = opened(100, 24, Some(ApprovalMode::Ask));
    type_text(&mut s, "x");
    enter(&mut s);
    assert!(s.is_running(), "a turn runs");
    event(
        &mut s,
        UiEvent::ModeRefused {
            reason: "mode all is not allowed in this chat".to_owned(),
            next_step: "start the chat with --allow-all".to_owned(),
        },
    );
    assert!(s.is_running(), "a refused switch ends nothing");
    assert!(
        committed(&mut s)
            .iter()
            .any(|row| row.contains("mode all is not allowed")),
        "the refusal is in the transcript"
    );
}

#[test]
fn the_mode_word_is_on_the_rule_at_all_four_sizes_and_the_left_words_give_way_to_it() {
    for (cols, rows) in [(100, 30), (80, 24), (40, 12), (20, 3)] {
        for mode in ApprovalMode::MODES {
            let s = opened(cols, rows, Some(mode));
            let rule = rule_row(&s);
            assert!(
                rule.contains(mode.word()),
                "{cols}x{rows} {}: the rule says the mode in words: {rule:?}",
                mode.word()
            );
            assert!(
                rule.ends_with(" ─") && rule.chars().count() <= usize::from(cols),
                "{cols}x{rows}: the word sits at the rule's right end: {rule:?}"
            );
        }
    }
    // A turn running at the narrowest size: the left words (the ember and `thinking`) are cut, the word is whole.
    let mut s = opened(20, 3, Some(ApprovalMode::Edits));
    type_text(&mut s, "x");
    enter(&mut s);
    let rule = rule_row(&s);
    assert!(
        rule.contains("edits ─"),
        "the mode word keeps the right end of a narrow rule beside a running turn: {rule:?}"
    );
}

/// The status rule of a 60x4 chat (too short for a card, so the question is on the rule) that waits on an approval of
/// `command`, in a chat whose host said `mode`.
fn rule_while_asked(mode: Option<ApprovalMode>, command: &str) -> String {
    let mut s = opened(60, 4, mode);
    type_text(&mut s, "x");
    enter(&mut s);
    event(
        &mut s,
        UiEvent::ApprovalRequested {
            id: 1,
            tool: "shell".to_owned(),
            ask: Ask::Command {
                command: command.to_owned(),
                folder: None,
            },
            always: None,
            guard: None,
        },
    );
    rule_row(&s)
}

/// The row with the rule glyphs and spaces cut off its end: it ends in the label, in whatever form it took.
fn without_rule(row: &str) -> &str {
    row.trim_end_matches(['─', ' '])
}

#[test]
fn the_label_takes_the_widest_form_the_question_leaves_room_for_and_never_overflows_the_row() {
    // While the question is on the rule (a command longer than the row has room for moves it to the card), a longer
    // command leaves the label less: `mode ask`, then `ask`, then nothing, and the question is whole all the while.
    let mut seen = Vec::new();
    for len in 1..=60 {
        let command = "x".repeat(len);
        let row = rule_while_asked(Some(ApprovalMode::Ask), &command);
        if !row.contains(&command) {
            break;
        }
        assert!(
            row.chars().count() <= 60,
            "{len} cells of command: the row is wider than the screen: {row:?}"
        );
        let shown = without_rule(&row);
        seen.push(
            match (shown.ends_with(" mode ask"), shown.ends_with(" ask")) {
                (true, _) => 2,
                (false, true) => 1,
                (false, false) => 0,
            },
        );
    }
    assert!(
        seen.windows(2).all(|pair| pair[0] >= pair[1]),
        "the form only narrows as the question grows: {seen:?}"
    );
    assert!(
        [2, 1, 0].iter().all(|form| seen.contains(form)),
        "the full form, the word alone and no label each show at some length: {seen:?}"
    );
}

#[test]
fn a_question_on_the_rule_is_whole_and_the_mode_word_gives_way_only_when_they_cannot_both_fit() {
    // 60x4 is too short for a card: the question is on the rule.
    let rule = rule_while_asked(Some(ApprovalMode::Ask), "ls");
    assert!(
        rule.contains("ls") && rule.contains("ask"),
        "a short command and the word both fit: {rule:?}"
    );
    // The same card in a chat with no mode, and in one with a mode, at a width where the label could take cells from
    // the question: the question's words are the same, the label only has what they leave.
    for command in ["ls", "cargo build --release --all-targets"] {
        let bare = rule_while_asked(None, command);
        let labelled = rule_while_asked(Some(ApprovalMode::Ask), command);
        let question = bare.split('─').next().unwrap_or_default().trim_end();
        assert!(
            labelled.starts_with(question),
            "the label never takes cells from the question: {labelled:?} against {bare:?}"
        );
    }
}

#[test]
fn the_open_menu_follows_the_mode_in_force_and_keeps_its_option_in_view_on_a_short_terminal() {
    // Five rows: the input, the rule and three rows of the menu, which are a window around the marked option.
    let mut s = opened(80, 5, Some(ApprovalMode::Ask));
    type_text(&mut s, "/mode");
    enter(&mut s);
    let rows = screen(&s).0;
    assert!(
        rows.iter().any(|row| row.contains("▸ ask")),
        "the first option is marked and in view: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("… 2 more")),
        "what is below it is counted: {rows:?}"
    );
    // The host says the mode is `all` (Shift-Tab went round): the mark moves, and the window with it.
    event(
        &mut s,
        UiEvent::ModeIs {
            mode: ApprovalMode::All,
        },
    );
    let rows = screen(&s).0;
    assert!(
        rows.iter().any(|row| row.contains("▸ all"))
            && !rows.iter().any(|row| row.contains("▸ ask")),
        "the mark follows the mode in force, and the last option is in view: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("… 2 more")),
        "what is above it is counted: {rows:?}"
    );
    // Esc puts the menu in the transcript, whole, as the mode in force reads now.
    press(&mut s, Key::plain(KeyCode::Esc));
    let written = committed(&mut s);
    assert!(
        written.iter().any(|row| row.contains("▸ all")) && written.len() >= 6,
        "the transcript has the whole menu: {written:?}"
    );
}
