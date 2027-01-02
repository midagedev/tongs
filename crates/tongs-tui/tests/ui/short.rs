use super::scenes;
use super::snapshots::play;
use super::support::{Lcg, Term};
use std::fmt::Write as _;
use tongs_tui::{Buffer, Config, Depth, Key, KeyCode, Keys, Motion, Msg, Theme, Ui, view};

const SHORT: [(u16, u16); 3] = [(80, 6), (80, 8), (40, 8)];

fn scene(name: &str) -> Vec<Msg> {
    scenes::all()
        .into_iter()
        .find(|(scene, _)| *scene == name)
        .map_or_else(|| panic!("no scene named {name}"), |(_, msgs)| msgs)
}

fn ui(cols: u16, rows: u16) -> Ui {
    Ui::new(Config {
        cols,
        rows,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Full,
        keys: Keys::Disambiguated,
    })
}

fn is_rule(row: &str) -> bool {
    row.contains("────")
}

fn rules(rows: &[String]) -> usize {
    rows.iter().filter(|row| is_rule(row)).count()
}

fn screen_text(term: &Term) -> String {
    let mut out = String::new();
    for (y, row) in term.screen_rows().iter().enumerate() {
        writeln!(out, "{y:>2}|{row}").unwrap_or_default();
    }
    let (x, y) = term.cursor();
    write!(out, "cursor ({x}, {y})").unwrap_or_default();
    out
}

fn check_the_screen(term: &mut Term, what: &str, input: bool) {
    let screen = term.screen_rows();
    assert_eq!(rules(&screen), 1, "{what}: one status rule: {screen:?}");
    let scrollback = term.scrollback_rows();
    assert_eq!(
        rules(&scrollback),
        0,
        "{what}: no status rule in the scrollback: {scrollback:?}"
    );
    if input {
        let rule = screen.iter().position(|row| is_rule(row));
        let (_, caret) = term.cursor();
        let input_row = rule.and_then(|rule| screen.get(rule + 1));
        assert!(
            input_row.is_some_and(|row| row.starts_with('›')),
            "{what}: the input row is right under the rule: {screen:?}"
        );
        assert_eq!(
            Some(usize::from(caret)),
            rule.map(|rule| rule + 1),
            "{what}: the caret is on the input row: {screen:?}"
        );
    }
}

#[test]
fn a_menu_on_a_short_terminal_keeps_its_selected_row_the_rule_and_the_input() {
    for (cols, rows) in SHORT {
        let mut played = play(
            &scene("slash_mode"),
            cols,
            rows,
            Theme::Dark,
            Depth::TrueColor,
        );
        let what = format!("/mode at {cols}x{rows}");
        let screen = played.term.screen_rows();
        assert!(
            screen.iter().any(|row| row.contains("▸ edits")),
            "{what}: the mode in force is on the screen: {screen:?}"
        );
        assert!(
            screen.len() == usize::from(rows),
            "{what}: the emulator has the rows asked for"
        );
        check_the_screen(&mut played.term, &what, true);
    }
}

#[test]
fn the_short_screens_are_what_the_priority_says() {
    for name in ["slash_mode", "slash_complete_several", "approval"] {
        for (cols, rows) in SHORT {
            let mut played = play(&scene(name), cols, rows, Theme::Dark, Depth::TrueColor);
            check_the_screen(
                &mut played.term,
                &format!("{name} at {cols}x{rows}"),
                name != "approval",
            );
            insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
                insta::assert_snapshot!(format!("short_{name}_{cols}x{rows}"), screen_text(&played.term));
            });
        }
    }
}

fn played_on(msgs: &[Msg], cols: u16, rows: u16) -> (Term, Ui) {
    let mut ui = ui(cols, rows);
    let mut term = Term::new(cols, rows);
    term.feed(&tongs_tui::setup(Keys::Legacy));
    for msg in msgs {
        ui.apply(msg.clone());
        term.feed(&ui.render());
    }
    (term, ui)
}

fn resize(term: &mut Term, ui: &mut Ui, cols: u16, rows: u16) {
    term.resize(cols, rows);
    ui.apply(Msg::Resize { cols, rows });
    let bytes = ui.render();
    assert!(
        !bytes.is_empty(),
        "a change of the rows alone is drawn at once ({cols}x{rows})"
    );
    term.feed(&bytes);
}

#[test]
fn a_shorter_terminal_redraws_the_open_menu_at_once_and_a_taller_one_shows_it_whole_again() {
    let (mut term, mut ui) = played_on(&scene("slash_mode"), 80, 24);
    let never_resized = term.screen_rows();
    check_the_screen(&mut term, "80x24", true);

    resize(&mut term, &mut ui, 80, 8);
    let shrunk = term.screen_rows();
    assert!(
        shrunk.iter().any(|row| row.contains("▸ edits")),
        "the selected row is on the 8-row screen: {shrunk:?}"
    );
    assert!(
        shrunk
            .first()
            .is_some_and(|row| row.starts_with("  mode  ")),
        "and the menu's title, with the room there is: {shrunk:?}"
    );
    check_the_screen(&mut term, "80x8 after 80x24", true);

    resize(&mut term, &mut ui, 80, 5);
    let five = term.screen_rows();
    assert!(five.iter().any(|row| row.contains("▸ edits")), "{five:?}");
    check_the_screen(&mut term, "80x5", true);
    resize(&mut term, &mut ui, 80, 3);
    let three = term.screen_rows();
    assert_eq!(
        three.first().map(|row| row.contains("▸ edits")),
        Some(true),
        "at three rows the selected row, the rule and the input: {three:?}"
    );
    check_the_screen(&mut term, "80x3", true);

    resize(&mut term, &mut ui, 80, 24);
    let back = term.screen_rows();
    check_the_screen(&mut term, "80x24 again", true);
    for mode in ["ask", "edits", "plan", "all"] {
        assert!(
            back.iter().any(|row| row.contains(&format!("{mode} "))),
            "{mode} is listed again: {back:?}"
        );
    }
    assert_eq!(
        back.iter().position(|row| is_rule(row)),
        never_resized.iter().position(|row| is_rule(row)),
        "the rule is on the row it was on"
    );
    assert_eq!(
        term.cursor(),
        (2, 22),
        "and the caret on the input row of the 24-row screen"
    );
}

#[test]
fn a_long_input_keeps_the_caret_row_the_rule_and_a_row_for_the_menu_at_every_height() {
    let mut text = String::new();
    for n in 1..=10 {
        writeln!(text, "line {n}").unwrap_or_default();
    }
    text.push_str("last");
    for rows in 3..=12u16 {
        let mut msgs = scene("slash_mode");
        msgs.push(Msg::Paste { text: text.clone() });
        let (mut term, _) = played_on(&msgs, 80, rows);
        let what = format!("a 11-line input at 80x{rows}");
        check_the_screen(&mut term, &what, false);
        let screen = term.screen_rows();
        let rule = screen.iter().position(|row| is_rule(row)).unwrap_or(0);
        assert!(
            screen.iter().any(|row| row
                .split("  [")
                .next()
                .is_some_and(|row| row.trim_end().ends_with("last"))),
            "{what}: the caret's own row is drawn, its `[N/M]` after it when the input is taller than its rows: {screen:?}"
        );
        let (_, caret) = term.cursor();
        assert!(
            usize::from(caret) > rule
                && screen
                    .get(usize::from(caret))
                    .and_then(|row| row.split("  [").next())
                    .is_some_and(|row| row.trim_end().ends_with("last")),
            "{what}: the caret is on the last line: {screen:?} caret row {caret}"
        );
        assert!(
            screen.iter().any(|row| row.contains("▸ edits")),
            "{what}: the menu's selected row stays: {screen:?}"
        );
    }
}

fn option_text(row: &str) -> &str {
    row.trim_start_matches([' ', '▸', '✓'])
}

fn counted(rows: &[String]) -> usize {
    rows.iter()
        .filter_map(|row| {
            row.trim()
                .strip_prefix("… ")?
                .strip_suffix(" more")?
                .parse::<usize>()
                .ok()
        })
        .sum()
}

const CURSORS: [(&str, usize); 3] = [("first", 0), ("middle", 5), ("last", 14)];

#[test]
fn a_dozen_engines_on_a_short_terminal_keep_the_cursor_row_the_rule_and_the_input_and_count_the_rest()
 {
    for (label, downs) in CURSORS {
        let selected = scenes::MANY_ENGINES[downs.min(scenes::MANY_ENGINES.len() - 1)];
        for (cols, rows) in SHORT {
            let mut played = play(
                &scenes::model_menu(downs),
                cols,
                rows,
                Theme::Dark,
                Depth::TrueColor,
            );
            let what = format!("/model, cursor {label}, {cols}x{rows}");
            check_the_screen(&mut played.term, &what, true);
            let screen = played.term.screen_rows();
            assert!(
                screen
                    .iter()
                    .any(|row| row.trim() == format!("▸ {selected}")),
                "{what}: the option the cursor is on is drawn: {screen:?}"
            );
            let listed = screen
                .iter()
                .filter(|row| scenes::MANY_ENGINES.contains(&option_text(row)))
                .count();
            assert_eq!(
                listed + counted(&screen),
                scenes::MANY_ENGINES.len(),
                "{what}: every engine is on the screen or counted on a `… N more` line: {screen:?}"
            );
            insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
                insta::assert_snapshot!(format!("short_model_{label}_{cols}x{rows}"), screen_text(&played.term));
            });
        }
    }
}

#[test]
fn the_row_over_the_rule_says_how_many_rows_of_an_answer_are_above_until_the_next_key() {
    for (cols, rows) in SHORT {
        let (mut term, mut ui) = played_on(&scenes::slash_help(), cols, rows);
        let what = format!("/help at {cols}x{rows}");
        let screen = term.screen_rows();
        let at = screen.iter().position(|row| row.contains("lines above"));
        assert!(
            at.is_some_and(|at| screen.get(at + 1).is_some_and(|row| is_rule(row))),
            "{what}: the line is the row over the rule: {screen:?}"
        );
        check_the_screen(&mut term, &what, true);
        insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
            insta::assert_snapshot!(format!("short_help_{cols}x{rows}"), screen_text(&term));
        });
        ui.apply(Msg::Key(Key::plain(KeyCode::Char('x'))));
        term.feed(&ui.render());
        let after = term.screen_rows();
        assert!(
            !after.iter().any(|row| row.contains("lines above")),
            "{what}: the next key takes the line away: {after:?}"
        );
        check_the_screen(&mut term, &format!("{what}, after a key"), true);
    }
}

#[test]
fn fifty_sessions_on_a_short_terminal_keep_the_selected_card_and_count_the_rest() {
    for (label, downs) in [("first", 0), ("middle", 25), ("last", 60)] {
        let played = play(
            &scenes::sessions_many(downs),
            80,
            8,
            Theme::Dark,
            Depth::TrueColor,
        );
        let what = format!("ctrl+o with 50 sessions, cursor {label}, 80x8");
        let screen = played.term.screen_rows();
        let selected = format!("▸ session {} of fifty", downs.min(49) + 1);
        assert!(
            screen.iter().any(|row| row.trim().starts_with(&selected)),
            "{what}: the selected card is drawn: {screen:?}"
        );
        let cards = screen
            .iter()
            .filter(|row| option_text(row).starts_with("session "))
            .count();
        assert_eq!(
            cards + counted(&screen),
            50,
            "{what}: every card is on the screen or counted on a `… N more` line: {screen:?}"
        );
        insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
            insta::assert_snapshot!(format!("short_sessions_{label}_80x8"), screen_text(&played.term));
        });
    }
}

#[test]
fn sixty_turns_in_the_tree_on_a_short_terminal_keep_the_selected_row_and_count_the_rest() {
    for (label, ups) in [("first", 100), ("middle", 30), ("last", 0)] {
        let played = play(
            &scenes::tree_many(ups),
            80,
            8,
            Theme::Dark,
            Depth::TrueColor,
        );
        let what = format!("ctrl+t with 60 turns, cursor {label}, 80x8");
        let screen = played.term.screen_rows();
        let selected = format!("turn {} of sixty", 60 - ups.min(59));
        assert!(
            screen
                .iter()
                .any(|row| row.trim_start().starts_with('▸') && row.contains(&selected)),
            "{what}: the selected row {selected} is drawn: {screen:?}"
        );
        let turns = screen
            .iter()
            .filter(|row| row.contains("of sixty") && !row.starts_with("enter "))
            .count();
        assert_eq!(
            turns + counted(&screen),
            60,
            "{what}: every turn is on the screen or counted on a `… N more` line: {screen:?}"
        );
        insta::with_settings!({ snapshot_path => "snapshots", prepend_module_to_snapshot => false, omit_expression => true }, {
            insta::assert_snapshot!(format!("short_tree_{label}_80x8"), screen_text(&played.term));
        });
    }
}

#[test]
fn whatever_the_rows_an_open_menu_is_no_taller_than_the_terminal_and_its_cursor_row_is_drawn() {
    let mut seed = Lcg(11);
    let widths = [20u16, 40, 80];
    for _ in 0..300 {
        let rows = 1 + u16::try_from(seed.below(40)).unwrap_or(1);
        let cols = widths[seed.below(widths.len())];
        let downs = seed.below(16);
        let (msgs, names, start) = if seed.below(2) == 0 {
            (scenes::model_menu(downs), scenes::MANY_ENGINES.to_vec(), 0)
        } else {
            let mut msgs = scene("slash_mode");
            for _ in 0..downs {
                msgs.push(Msg::Key(Key::plain(KeyCode::Down)));
            }
            (msgs, vec!["ask", "edits", "plan", "all"], 1)
        };
        let what = format!("{} options, {downs} downs at {cols}x{rows}", names.len());
        let (mut term, ui) = played_on(&msgs, cols, rows);
        let frame = view(ui.state(), &mut Buffer::new(cols, rows));
        assert!(
            frame.rows <= rows,
            "{what}: the live region is {} rows",
            frame.rows
        );
        let screen = term.screen_rows();
        assert_eq!(screen.len(), usize::from(rows), "{what}");
        assert_eq!(
            rules(&term.scrollback_rows()),
            0,
            "{what}: no part of the region was left in the scrollback"
        );
        assert!(
            screen.iter().any(|row| row.starts_with('›')),
            "{what}: the input line is drawn: {screen:?}"
        );
        if rows >= 3 {
            let selected = names[(start + downs).min(names.len() - 1)];
            assert!(
                screen
                    .iter()
                    .any(|row| row.trim().starts_with(&format!("▸ {selected}"))),
                "{what}: the selected option {selected} is drawn: {screen:?}"
            );
        }
    }
}

#[test]
#[ignore = "unmet: the terminal's own push and pull of the old region's rows (see the doc comment)"]
fn a_round_trip_through_a_shorter_terminal_ends_as_if_it_never_happened() {
    let (mut never, _) = played_on(&scene("slash_mode"), 80, 24);
    let (mut term, mut ui) = played_on(&scene("slash_mode"), 80, 24);
    resize(&mut term, &mut ui, 80, 8);
    resize(&mut term, &mut ui, 80, 24);
    assert_eq!(term.screen_rows(), never.screen_rows(), "the screen");
    assert_eq!(
        term.all_lines(),
        never.all_lines(),
        "the scrollback and the screen"
    );
}
