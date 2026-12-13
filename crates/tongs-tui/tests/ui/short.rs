//! The live region on a short terminal: a phone's terminal with the keyboard open has 6 to 12 rows and 40 to 80
//! columns. Whatever the rows, the input line with the caret, the status rule and a menu's selected row are on the
//! screen, nothing of the region is left in the scrollback by tongs's own drawing, and a resize redraws it at once.
//! The shares themselves are tested in `layout`; this is what the emulator shows.

use super::scenes;
use super::snapshots::play;
use super::support::Term;
use std::fmt::Write as _;
use tongs_tui::{Config, Depth, Keys, Motion, Msg, Theme, Ui};

/// An 80-column terminal with the keyboard open in landscape, one in portrait with it open, and the one between.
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

/// Whether `row` is a status rule: a run of rule glyphs, with the words the rule carries at either end. A card's frame has
/// one rule glyph beside its corner and never four in a row.
fn is_rule(row: &str) -> bool {
    row.contains("────")
}

fn rules(rows: &[String]) -> usize {
    rows.iter().filter(|row| is_rule(row)).count()
}

/// What the person sees: the screen's rows (numbered, so a blank row shows) and where the caret is.
fn screen_text(term: &Term) -> String {
    let mut out = String::new();
    for (y, row) in term.screen_rows().iter().enumerate() {
        writeln!(out, "{y:>2}|{row}").unwrap_or_default();
    }
    let (x, y) = term.cursor();
    write!(out, "cursor ({x}, {y})").unwrap_or_default();
    out
}

/// The invariants of a screen with the chat's own live region on it: one status rule, none in the scrollback, the input
/// row right under it with the caret on it (when the chat takes input).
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

/// Plays `msgs` on a terminal of `cols` by `rows` and returns it with the UI that drew it.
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

    // The keyboard opens: 24 rows become 8. Whatever the terminal pushed into its scrollback, the screen is the
    // menu, the rule and the input, redrawn from where the region began.
    resize(&mut term, &mut ui, 80, 8);
    let shrunk = term.screen_rows();
    assert!(
        shrunk.iter().any(|row| row.contains("▸ edits")),
        "the selected row is on the 8-row screen: {shrunk:?}"
    );
    assert!(
        shrunk.first().is_some_and(|row| row.contains("mode edits")),
        "and the menu's title, with the room there is: {shrunk:?}"
    );
    check_the_screen(&mut term, "80x8 after 80x24", true);

    // And to 5 rows, and to 3: the options a window, the selected one kept, then the input and the rule alone.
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

    // The keyboard closes: the rows come back and so does the whole menu, above the rule, with the rule where it was.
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
            screen.iter().any(|row| row.ends_with("last")),
            "{what}: the caret's own row is drawn: {screen:?}"
        );
        let (_, caret) = term.cursor();
        assert!(
            usize::from(caret) > rule
                && screen
                    .get(usize::from(caret))
                    .is_some_and(|row| row.ends_with("last")),
            "{what}: the caret is on the last line: {screen:?} caret row {caret}"
        );
        assert!(
            screen.iter().any(|row| row.contains("▸ edits")),
            "{what}: the menu's selected row stays: {screen:?}"
        );
    }
}

/// The round trip the keyboard makes: 24 rows to 8 and back with the menu open. The contract asks that it ends as if it
/// never happened, and it does not: the emulator (an xterm-style terminal) pushes the old region's top rows into the
/// scrollback on the way down, so the menu's rows are there twice, and on the way up it pulls them back and the region,
/// which holds the rows the terminal gave, pushes them out again. Which rows a real terminal pulls back is not known
/// without asking it where the cursor is, so the presenter does not guess; run with `--ignored` to see the difference.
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
