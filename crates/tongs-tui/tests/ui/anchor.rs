//! The composer on the terminal's last rows: from the first frame, wherever the shell left its cursor, and through
//! every commit, closing card, overlay and resize. Checked on the emulator's screen, a frame at a time.

use super::scenes;
use super::snapshots::SIZES;
use super::support::Term;
use tongs_tui::{Config, Depth, Keys, Motion, Msg, Theme, Ui};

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

/// A terminal a shell has used: `above` rows of its output, the cursor under them.
fn used(cols: u16, rows: u16, above: u16) -> Term {
    let mut term = Term::new(cols, rows);
    for n in 0..above {
        term.feed(format!("$ shell line {n}\r\n").as_bytes());
    }
    term
}

/// Whether the live region ends on the terminal's last row. From eight rows up its last row is the hint row, which
/// may be blank (a turn that is stopping has no keys to offer), under a composer row that never is; below that the
/// composer or a queued message is the last row.
fn on_the_last_row(term: &Term) -> bool {
    let rows = term.screen_rows();
    let filled = |back: usize| {
        rows.len()
            .checked_sub(back)
            .and_then(|at| rows.get(at))
            .is_some_and(|row| !row.is_empty())
    };
    filled(1) || (rows.len() >= 8 && filled(2))
}

#[test]
fn the_composer_is_on_the_last_rows_from_the_first_frame_wherever_the_cursor_was() {
    for (cols, rows) in SIZES {
        for above in [0, rows / 2, rows - 1, rows + 5] {
            let mut term = used(cols, rows, above);
            let mut ui = ui(cols, rows);
            term.feed(&ui.render());
            assert!(
                on_the_last_row(&term),
                "{cols}x{rows}, {above} shell rows above: {:?}",
                term.screen_rows()
            );
            let all = term.all_lines();
            for n in 0..above {
                assert!(
                    all.contains(&format!("$ shell line {n}")),
                    "{cols}x{rows}: the shell's row {n} is kept, on screen or in the scrollback"
                );
            }
        }
    }
}

#[test]
fn every_frame_of_every_scene_ends_on_the_last_row() {
    for (name, msgs) in scenes::all() {
        for (cols, rows) in SIZES {
            let mut term = used(cols, rows, rows / 3);
            let mut ui = ui(cols, rows);
            for (step, msg) in msgs.iter().enumerate() {
                ui.apply(msg.clone());
                term.feed(&ui.render());
                if term.alternate_screen() {
                    continue;
                }
                assert!(
                    on_the_last_row(&term),
                    "{name} {cols}x{rows}, message {step}: {:?}",
                    term.screen_rows()
                );
            }
        }
    }
}

#[test]
fn the_last_frame_ends_right_under_the_transcript() {
    let (cols, rows) = (80, 24);
    let mut term = used(cols, rows, 4);
    let mut ui = ui(cols, rows);
    for msg in scenes::idle() {
        ui.apply(msg);
        term.feed(&ui.render());
    }
    term.feed(&ui.finish());
    let screen = term.screen_rows();
    let rule = screen
        .iter()
        .position(|row| row.starts_with('─'))
        .unwrap_or(usize::MAX);
    let served = screen
        .iter()
        .rposition(|row| row.contains("bloomery"))
        .unwrap_or(usize::MAX - 2);
    assert_eq!(
        rule,
        served + 2,
        "the opening's last row, its blank row, then the status rule with no reserve between: {screen:?}"
    );
    let (_, cursor) = term.cursor();
    let last = screen.iter().rposition(|row| !row.is_empty()).unwrap_or(0);
    assert_eq!(
        usize::from(cursor),
        last + 1,
        "the shell's prompt comes right under the region: {screen:?}"
    );
}

#[test]
fn a_resize_keeps_the_composer_on_the_last_rows() {
    for (to_cols, to_rows) in [(80, 40), (80, 12), (60, 24), (100, 30)] {
        let (cols, rows) = (80, 24);
        let mut term = used(cols, rows, 3);
        let mut ui = ui(cols, rows);
        for msg in scenes::turn_done() {
            ui.apply(msg);
            term.feed(&ui.render());
        }
        term.resize(to_cols, to_rows);
        ui.apply(Msg::Resize {
            cols: to_cols,
            rows: to_rows,
        });
        term.feed(&ui.render());
        assert!(
            on_the_last_row(&term),
            "80x24 to {to_cols}x{to_rows}: {:?}",
            term.screen_rows()
        );
    }
}
