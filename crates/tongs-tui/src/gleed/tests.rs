//! Gleed against the design sheet: the sheet's text for the character is embedded below, and every state of it is
//! read back from the cells the module draws, so a changed glyph, a changed ink or a pose the sheet does not hold fails
//! by name.

use super::*;
use crate::art::Ink;
use crate::style::{Attrs, Depth, EMBER_HEAT, Palette, Style, Theme};
use std::collections::BTreeSet;
use unicode_width::UnicodeWidthChar;

/// The design sheet's section for Gleed, as the sheet gives it (glyph rows, then the ink rows beside them, cell for
/// cell). `e` ember glyph, `E` ember reverse (the cell filled with ember, the glyph cut out), `f` the
/// terminal's foreground, `F` foreground reverse, a blank is nothing drawn.
///
/// 2026-12-11, the vision verdict on the header (tongs131): the idle eyes, row 3 columns 4 and 5, are `▗▗` cut out of
/// the ember (`E`) where they were `▛▛` drawn in it (`e`), and the three working frames share that row and changed with
/// it; the failed tip, row 1 column 3, gained `▝` in the foreground, so that row starts `▝▖`. The sheet was changed
/// with these cells.
const SHEET: &str = r"== A Gleed: a single teardrop ember
-- idle
   |    ▗▘   |   |    ee   |
   |  ▗▟ ▐   |   |  eeEE   |
   | ▟ ▗▗▙   |   | eEEEe   |
   | ▜   ▛   |   | eEEEe   |
-- working frame 0
   |    ▗▘   |   |    ee   |
   |  ▗▟ ▐   |   |  eeEE   |
   | ▟ ▗▗▙   |   | eEEEe   |
   | ▜   ▛   |   | eEEEe   |
-- working frame 1
   |     ▞   |   |     e   |
   |  ▗▟ ▐   |   |  eeEE   |
   | ▟ ▗▗▙   |   | eEEEe   |
   | ▜   ▛   |   | eEEEe   |
-- working frame 2
   |    ▐    |   |    e    |
   |  ▗▟ ▐   |   |  eeEE   |
   | ▟ ▗▗▙   |   | eEEEe   |
   | ▜   ▛   |   | eEEEe   |
-- waiting
   |    ▐    |   |    e    |
   |  ▗▟ ▐   |   |  eeEE   |
   | ▟ ▐▐▙   |   | eEEEe   |
   | ▜   ▛   |   | eEEEe   |
-- done
   |    ▗    |   |    e    |
   |  ▗▟ ▐   |   |  eeEE   |
   | ▟ ╺╺▙   |   | eEEEe   |
   | ▜   ▛   |   | eEEEe   |
-- failed
   |  ▝▖     |   |  ff     |
   |  ▗▟ ▐   |   |  ffFF   |
   | ▟ ╺╺▙   |   | fFFFf   |
   | ▜   ▛   |   | fFFFf   |";

/// Columns of the character's box: the sheet's frame, nine wide.
const COLS: usize = 9;

/// The three working frames of the sheet's loop (`0 1 0 2`, 320 ms a frame). Nothing draws them yet; they are held
/// against the sheet here and move to `gleed.rs` with the animation that plays them.
static WORKING_0: Art<ROWS> = Art::new(
    ["    ▗▘   ", "  ▗▟ ▐   ", " ▟ ▗▗▙   ", " ▜   ▛   "],
    ["    ee   ", "  eeEE   ", " eEEEe   ", " eEEEe   "],
);
static WORKING_1: Art<ROWS> = Art::new(
    ["     ▞   ", "  ▗▟ ▐   ", " ▟ ▗▗▙   ", " ▜   ▛   "],
    ["     e   ", "  eeEE   ", " eEEEe   ", " eEEEe   "],
);
static WORKING_2: Art<ROWS> = Art::new(
    ["    ▐    ", "  ▗▟ ▐   ", " ▟ ▗▗▙   ", " ▜   ▛   "],
    ["    e    ", "  eeEE   ", " eEEEe   ", " eEEEe   "],
);

fn palette() -> Palette {
    Palette::new(Theme::Dark, Depth::TrueColor)
}

/// Every state of the sheet with the cells the module draws for it.
fn states() -> [(&'static str, &'static Art<ROWS>); 7] {
    [
        ("idle", Pose::Idle.art()),
        ("working frame 0", &WORKING_0),
        ("working frame 1", &WORKING_1),
        ("working frame 2", &WORKING_2),
        ("waiting", Pose::Waiting.art()),
        ("done", Pose::Done.art()),
        ("failed", Pose::Failed.art()),
    ]
}

/// One state of the sheet: its name and its rows.
struct Sheeted {
    name: String,
    glyphs: Vec<String>,
    inks: Vec<String>,
}

/// A row of the sheet, `   |<glyphs>|   |<inks>|`.
fn sheet_row(line: &str) -> Option<(&str, &str)> {
    let rest = line.strip_prefix("   |")?;
    let (glyphs, rest) = rest.split_once('|')?;
    let inks = rest.strip_prefix("   |")?.strip_suffix('|')?;
    Some((glyphs, inks))
}

fn sheet() -> Vec<Sheeted> {
    let mut out: Vec<Sheeted> = Vec::new();
    for line in SHEET.lines() {
        if let Some(name) = line.strip_prefix("-- ") {
            out.push(Sheeted {
                name: name.to_owned(),
                glyphs: Vec::new(),
                inks: Vec::new(),
            });
        } else if let Some((glyphs, inks)) = sheet_row(line) {
            let state = out.last_mut().expect("a row comes after a state's name");
            state.glyphs.push(glyphs.to_owned());
            state.inks.push(inks.to_owned());
        }
    }
    out
}

/// The sheet's letter for what a cell shows in the dark true-colour palette; the colours of the other depths are read
/// in the opening's own tests.
fn letter_of((glyph, style): (char, Style), palette: Palette) -> char {
    let ember = palette.heat(EMBER_HEAT);
    let cut = |style: Style| style.add(Attrs::REVERSE);
    if style == ember {
        'e'
    } else if style == cut(ember) {
        'E'
    } else if style == cut(Style::DEFAULT) {
        'F'
    } else if style == Style::DEFAULT && glyph != ' ' {
        'f'
    } else if style == Style::DEFAULT {
        ' '
    } else {
        '?'
    }
}

/// The cells of `art` as a screen holds them, read back as the sheet writes them: glyph rows and ink rows.
fn rendered(art: &Art<ROWS>, palette: Palette) -> (Vec<String>, Vec<String>) {
    let mut cells = [[(' ', Style::DEFAULT); COLS]; ROWS];
    for drawn in art.drawn() {
        cells[drawn.row][drawn.col] = (drawn.glyph, drawn.ink.style(palette));
    }
    let glyphs = cells
        .iter()
        .map(|row| row.iter().map(|(glyph, _)| *glyph).collect())
        .collect();
    let inks = cells
        .iter()
        .map(|row| row.iter().map(|cell| letter_of(*cell, palette)).collect())
        .collect();
    (glyphs, inks)
}

#[test]
fn the_sheet_holds_the_states_the_module_has_and_no_other() {
    let names: Vec<String> = sheet().into_iter().map(|state| state.name).collect();
    let ours: Vec<&str> = states().iter().map(|(name, _)| *name).collect();
    assert_eq!(
        names, ours,
        "the embedded sheet and the module name the same states in the same order"
    );
}

#[test]
fn every_state_is_the_sheets_cells_glyph_for_glyph_and_ink_for_ink() {
    let sheeted = sheet();
    for ((name, art), want) in states().into_iter().zip(&sheeted) {
        let (glyphs, inks) = rendered(art, palette());
        assert_eq!(
            glyphs, want.glyphs,
            "{name}: the rendered glyph rows are the sheet's"
        );
        assert_eq!(
            inks, want.inks,
            "{name}: the rendered inks are the sheet's letters, cell for cell"
        );
    }
}

#[test]
fn every_row_of_every_drawing_is_well_formed() {
    for (name, art) in states() {
        for (index, (glyphs, inks)) in art.glyphs.iter().zip(art.inks.iter()).enumerate() {
            assert_eq!(
                glyphs.chars().count(),
                COLS,
                "{name} row {index}: a glyph row fills the box"
            );
            assert_eq!(
                inks.chars().count(),
                COLS,
                "{name} row {index}: an ink row is as long as its glyph row, or a cell would go undrawn"
            );
            for (col, (glyph, letter)) in glyphs.chars().zip(inks.chars()).enumerate() {
                assert!(
                    matches!(letter, ' ' | 'e' | 'E' | 'f' | 'F'),
                    "{name} row {index} column {col}: `{letter}` is not an ink of the sheet"
                );
                assert!(
                    glyph == ' ' || letter != ' ',
                    "{name} row {index} column {col}: a glyph with no ink is never drawn, so it is a mistake"
                );
                assert_eq!(
                    Ink::of(letter).is_some(),
                    letter != ' ',
                    "{name} row {index} column {col}: a letter names an ink and a blank names none"
                );
            }
        }
    }
}

#[test]
fn only_the_lit_columns_are_drawn_and_the_idle_pose_reaches_the_last_of_them() {
    let mut reach = 0;
    for (name, art) in states() {
        for drawn in art.drawn() {
            assert!(
                drawn.col < LIT_COLS,
                "{name}: column {} is outside `0..LIT_COLS`, where the wordmark's column is counted from",
                drawn.col
            );
            reach = reach.max(drawn.col + 1);
        }
    }
    assert_eq!(
        reach, LIT_COLS,
        "`LIT_COLS` is the width the sheet's states reach, no wider: the wordmark does not sit further off than it must"
    );
}

#[test]
fn gleed_draws_only_glyphs_that_are_one_cell_wide_in_every_terminal() {
    // `▖▗▘▝▚▞▙▛▜▟` U+2596..U+259F and `▐` U+2590 (`EastAsianWidth-18.0.0.txt` lines 1158 and 1160, N), `╺╸` U+2578 and
    // U+257A (line 1156, N), `░` U+2591 (line 1158, N).
    let narrow: BTreeSet<char> = "▖▗▘▝▚▞▙▛▜▟▐░╸╺ ".chars().collect();
    for (name, art) in states() {
        for glyph in art.glyphs.iter().flat_map(|row| row.chars()) {
            assert!(
                narrow.contains(&glyph),
                "{name}: `{glyph}` is not in the narrow set"
            );
            assert!(
                glyph.width() == Some(1) && glyph.width_cjk() == Some(1),
                "{name}: `{glyph}` is one cell wide only in some terminals"
            );
        }
    }
}

#[test]
fn the_opening_paints_each_pose_as_the_sheet_has_it_from_the_second_row_and_column() {
    // The opening's rows 1 to 4 and columns from 1 hold the sheet's four rows, glyph for glyph and ink for ink, as the
    // screen has them: the placement and the inks of `cards::splash`, not only the statics behind it. The place is
    // written here again, not read from `cards`, so moving Gleed fails by name.
    const AT: (usize, usize) = (1, 1);
    let sheeted = sheet();
    for (held, name) in [
        (Held::Empty, "idle"),
        (Held::Warm, "done"),
        (Held::Cold, "waiting"),
        (Held::Unknown, "failed"),
    ] {
        let want = sheeted
            .iter()
            .find(|state| state.name == name)
            .expect("the sheet has the state");
        let rows = crate::cards::splash("m", "e", "f", held, 80, palette());
        let cells: Vec<Vec<(char, Style)>> = rows
            .iter()
            .map(|row| {
                row.spans()
                    .iter()
                    .flat_map(|span| span.text().chars().map(move |glyph| (glyph, span.style())))
                    .collect()
            })
            .collect();
        let at = |row: usize, col: usize| {
            cells
                .get(row)
                .and_then(|cells| cells.get(col))
                .copied()
                .unwrap_or((' ', Style::DEFAULT))
        };
        for (index, (glyphs, inks)) in want.glyphs.iter().zip(&want.inks).enumerate() {
            let read: Vec<(char, char)> = (0..COLS)
                .map(|col| {
                    let cell = at(AT.0 + index, AT.1 + col);
                    // A blank that is not filled draws nothing, whatever ink the row around it is in (the row of text
                    // under the wordmark pads its blanks in its own).
                    let drawn_blank = cell.0 == ' ' && cell.1.attrs.contains(Attrs::REVERSE);
                    let letter = if cell.0 == ' ' && !drawn_blank {
                        ' '
                    } else {
                        letter_of(cell, palette())
                    };
                    (cell.0, letter)
                })
                .collect();
            let sheet_cells: Vec<(char, char)> = glyphs.chars().zip(inks.chars()).collect();
            assert_eq!(
                read, sheet_cells,
                "{held:?} ({name}), row {index}: the opening's cells are the sheet's (glyph, ink) pairs"
            );
        }
    }
}

#[test]
fn every_held_has_its_own_pose() {
    let held = [Held::Empty, Held::Warm, Held::Cold, Held::Unknown];
    let poses: Vec<Pose> = held.into_iter().map(Pose::of).collect();
    assert_eq!(
        poses,
        [Pose::Idle, Pose::Done, Pose::Waiting, Pose::Failed],
        "new is idle, warm is done, must-re-read is waiting, unknown is failed"
    );
    let distinct: BTreeSet<String> = poses.iter().map(|pose| format!("{pose:?}")).collect();
    assert_eq!(
        distinct.len(),
        held.len(),
        "no two engine states share a pose: the picture tells them apart"
    );
}
