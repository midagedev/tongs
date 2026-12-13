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

#[test]
fn mode_picker_moves_with_arrows_and_applies_on_enter() {
    let mut s = opened(80, 24, Some(ApprovalMode::Ask));
    type_text(&mut s, "/mode");
    enter(&mut s);
    press(&mut s, Key::plain(KeyCode::Down));
    press(&mut s, Key::plain(KeyCode::Down));
    let rows = screen(&s).0;
    assert!(
        rows.iter().any(|row| row.contains("▸ plan")),
        "Down twice moves selection to plan: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("✓ ask")),
        "the mode in force stays marked while the cursor is elsewhere: {rows:?}"
    );
    assert_eq!(
        enter(&mut s),
        [Effect::SetMode {
            mode: ApprovalMode::Plan
        }],
        "Enter applies the highlighted mode"
    );
    assert!(s.menu.is_none(), "applying closes the picker");
}

#[test]
fn theme_picker_live_previews_reverts_on_esc_and_applies_on_enter() {
    use crate::style::{Scheme, Theme};

    let mut s = opened(80, 24, Some(ApprovalMode::Ask));
    let initial = s.palette;
    type_text(&mut s, "/theme");
    enter(&mut s);
    assert!(
        s.menu.is_some(),
        "bare /theme opens the interactive picker when idle"
    );
    press(&mut s, Key::plain(KeyCode::Down));
    assert_eq!(
        s.palette.scheme(),
        Scheme::TokyoNight,
        "moving cursor live-previews the next scheme"
    );
    press(&mut s, Key::plain(KeyCode::Tab));
    assert_eq!(s.palette.theme(), Theme::Light, "Tab flips dark/light live");
    press(&mut s, Key::plain(KeyCode::Esc));
    assert_eq!(
        s.palette, initial,
        "Esc restores the palette before opening"
    );
    assert!(s.menu.is_none(), "Esc closes the picker");

    // Reopen, move to Catppuccin, and confirm with Enter.
    type_text(&mut s, "/theme");
    enter(&mut s);
    press(&mut s, Key::plain(KeyCode::Down));
    press(&mut s, Key::plain(KeyCode::Down));
    enter(&mut s);
    assert_eq!(s.palette.scheme(), Scheme::Catppuccin);
    assert!(s.menu.is_none());
    let rows = committed(&mut s).join(" ");
    assert!(
        rows.contains("catppuccin (dark)"),
        "Enter confirms the previewed theme in the transcript: {rows:?}"
    );
}

#[test]
fn slash_popup_steps_with_down_and_completes_with_tab() {
    let mut s = opened(80, 24, Some(ApprovalMode::Ask));
    type_text(&mut s, "/");
    // Without stepping in, Tab leaves bare `/` alone.
    press(&mut s, Key::plain(KeyCode::Tab));
    assert_eq!(s.composer.text(), "/");
    // Step down twice: `/help` (0) -> `/sessions` (1), then Tab completes `/sessions`.
    press(&mut s, Key::plain(KeyCode::Down));
    press(&mut s, Key::plain(KeyCode::Down));
    let rows = screen(&s).0;
    assert!(
        rows.iter().any(|row| row.contains("▸ /sessions")),
        "the stepped command is highlighted in the popup: {rows:?}"
    );
    press(&mut s, Key::plain(KeyCode::Tab));
    assert_eq!(s.composer.text(), "/sessions");
}

#[test]
fn tree_and_sessions_overlays_support_slash_fuzzy_filtering() {
    use crate::event::{LeftOut, Price, SessionCard, SessionId, Tokens};

    let mut s = opened(80, 24, Some(ApprovalMode::Ask));
    event(
        &mut s,
        UiEvent::TreeChanged {
            tree: super::tree_with_prompts(),
        },
    );
    press(&mut s, Key::ctrl('t'));
    assert!(s.tree_open());
    press(&mut s, Key::char('/'));
    for ch in "test".chars() {
        press(&mut s, Key::char(ch));
    }
    let rows = screen(&s).0;
    assert!(
        rows.iter().any(|row| row.contains("/ test")),
        "tree filter bar shows query: {rows:?}"
    );
    let effects = enter(&mut s);
    assert!(
        matches!(effects.as_slice(), [Effect::SwitchTo { .. }]),
        "Enter switches to the filtered node: {effects:?}"
    );
    assert!(!s.tree_open());

    // Sessions overlay `/` fuzzy search.
    event(
        &mut s,
        UiEvent::SessionsListed {
            sessions: vec![
                SessionCard {
                    id: SessionId(1),
                    title: "fix parser".to_owned(),
                    folder: "~/work".to_owned(),
                    model: "qwen-27b".to_owned(),
                    age_secs: 60,
                    turns: 4,
                    tokens: Some(Tokens(2_000)),
                    price: Price::default(),
                },
                SessionCard {
                    id: SessionId(2),
                    title: "upgrade renderer".to_owned(),
                    folder: "~/work".to_owned(),
                    model: "qwen-27b".to_owned(),
                    age_secs: 120,
                    turns: 6,
                    tokens: Some(Tokens(4_000)),
                    price: Price::default(),
                },
            ],
            left_out: LeftOut::default(),
        },
    );
    press(&mut s, Key::char('/'));
    for ch in "rnd".chars() {
        press(&mut s, Key::char(ch));
    }
    assert_eq!(
        enter(&mut s),
        [Effect::Resume {
            session: SessionId(2)
        }],
        "fuzzy search matches `upgrade renderer` and resumes it on Enter"
    );
}

#[test]
fn ctrl_x_and_inspect_command_open_inspector_with_recorded_thoughts() {
    use crate::event::Stop;

    let mut s = opened(80, 20, Some(ApprovalMode::Ask));
    type_text(&mut s, "hi");
    enter(&mut s);
    event(
        &mut s,
        UiEvent::ReasoningDelta {
            text: "step one\nstep two details".to_owned(),
        },
    );
    event(
        &mut s,
        UiEvent::TextDelta {
            text: "answer".to_owned(),
        },
    );
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });

    press(&mut s, Key::ctrl('x'));
    assert!(s.holds_keys(), "Ctrl-X opens the inspector overlay");
    let rows = screen(&s).0;
    assert!(
        rows.iter().any(|row| row.contains("step two details")),
        "inspector shows full recorded reasoning: {rows:?}"
    );
    press(&mut s, Key::plain(KeyCode::Esc));
    assert!(!s.holds_keys(), "Esc closes the inspector overlay");

    type_text(&mut s, "/inspect");
    enter(&mut s);
    assert!(s.holds_keys(), "/inspect opens the same overlay");
}

#[test]
fn workspace_info_and_context_micro_bar_appear_on_status_rule_when_room_allows() {
    use crate::event::Tokens;

    let mut s = opened(90, 24, Some(ApprovalMode::Edits));
    event(
        &mut s,
        UiEvent::WorkspaceInfo {
            git_branch: Some("feat/tui".to_owned()),
            project_file: Some("AGENTS.md".to_owned()),
        },
    );
    event(
        &mut s,
        UiEvent::Context {
            used: Tokens(80_000),
            window: Some(Tokens(100_000)),
            images: 0,
        },
    );
    let rule = rule_row(&s);
    assert!(
        rule.contains("git:feat/tui"),
        "git branch badge appears on wide status rule: {rule:?}"
    );
    // 2026-12-13: re-pinned. The micro-bar repeated the hint row's `ctx (80%)`: it stands on the rule only where the
    // terminal has no hint row (under eight rows), and this one (24 rows) has one. The 7-row terminal below holds the
    // bar's own pin.
    assert!(
        !rule.contains('▪') && !rule.contains('▫'),
        "a terminal with a hint row says the context there, not on the rule: {rule:?}"
    );
    let mut short = opened(90, 7, Some(ApprovalMode::Edits));
    event(
        &mut short,
        UiEvent::Context {
            used: Tokens(80_000),
            window: Some(Tokens(100_000)),
            images: 0,
        },
    );
    let short_rule = rule_row(&short);
    assert!(
        short_rule.contains("▪▪▪▪▫"),
        "5-cell narrow context micro-bar reflects 80% fill where there is no hint row: {short_rule:?}"
    );
    // Narrow terminal drops optional badges so mode word stays intact.
    let mut narrow = opened(30, 12, Some(ApprovalMode::Edits));
    event(
        &mut narrow,
        UiEvent::WorkspaceInfo {
            git_branch: Some("feat/tui".to_owned()),
            project_file: None,
        },
    );
    event(
        &mut narrow,
        UiEvent::Context {
            used: Tokens(80_000),
            window: Some(Tokens(100_000)),
            images: 0,
        },
    );
    let narrow_rule = rule_row(&narrow);
    assert!(
        narrow_rule.contains("edits") && !narrow_rule.contains("git:"),
        "narrow status rule drops cockpit badges first: {narrow_rule:?}"
    );
}

#[test]
fn theme_shimmer_runs_a_bounded_sweep_and_returns_idle_clock_to_none() {
    use crate::state::THEME_PULSE_TICKS;
    use crate::status::TICK_MS;

    let mut s = opened(90, 24, Some(ApprovalMode::Edits));
    assert_eq!(s.tick_interval(), None, "idle UI starts with no clock");

    type_text(&mut s, "/theme");
    enter(&mut s);
    assert_eq!(s.tick_interval(), None, "opening /theme starts no pulse");

    // Stepping to Tokyo Night triggers a bounded horizon shimmer.
    press(&mut s, Key::plain(KeyCode::Down));
    assert_eq!(
        s.tick_interval(),
        Some(TICK_MS),
        "theme preview starts the bounded shimmer clock"
    );
    for step in 1..THEME_PULSE_TICKS {
        reduce(
            &mut s,
            Msg::Tick {
                at: Mono(step * TICK_MS),
            },
        );
        assert_eq!(
            s.tick_interval(),
            Some(TICK_MS),
            "shimmer stays active at tick {step}"
        );
    }
    reduce(
        &mut s,
        Msg::Tick {
            at: Mono(THEME_PULSE_TICKS * TICK_MS),
        },
    );
    assert_eq!(
        s.tick_interval(),
        None,
        "shimmer self-terminates cleanly so idle UI returns to zero wakeups"
    );

    // Under reduced motion, switching themes never requests a clock.
    let mut calm = State::new(Config {
        cols: 90,
        rows: 24,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Reduced,
        keys: Keys::Legacy,
    });
    type_text(&mut calm, "/theme tokyo-night");
    enter(&mut calm);
    assert_eq!(
        calm.tick_interval(),
        None,
        "reduced motion starts no theme shimmer"
    );
}
