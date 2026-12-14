use super::*;
use crate::art::Ink;
use crate::status::{TICK_MS, tick_of};
use crate::style::{Attrs, Depth, EMBER_HEAT, Palette, Role, Style, Theme};
use crate::text::Line;
use crate::width::display_width;
use std::collections::BTreeSet;
use unicode_width::UnicodeWidthChar;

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

const COLS: usize = 9;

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

struct Sheeted {
    name: String,
    glyphs: Vec<String>,
    inks: Vec<String>,
}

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

fn pose_eyes(pose: Pose) -> String {
    pose.art()
        .glyphs
        .get(2)
        .into_iter()
        .flat_map(|row| row.chars())
        .skip(3)
        .take(2)
        .collect()
}

fn cells_apart(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    assert_eq!(
        (a.len(), b.len()),
        (2, 2),
        "`{a:?}` and `{b:?}` are two cells each"
    );
    a.iter().zip(&b).filter(|(a, b)| a != b).count()
}

fn every() -> [Eyes; 5] {
    [
        Eyes::Working,
        Eyes::Waiting,
        Eyes::Failed,
        Eyes::Idle,
        Eyes::Done,
    ]
}

fn cells_of(line: &Line) -> Vec<(char, Style)> {
    line.spans()
        .iter()
        .flat_map(|span| span.text().chars().map(move |glyph| (glyph, span.style())))
        .collect()
}

#[test]
fn while_the_machine_works_the_eyes_wink_four_frames_a_step_apart_in_one_cell() {
    // RE-PIN(2026-12-12): The frames were `▗▗ ▐▗ ▐▐ ▗▐`, a bar that grew to the full height of the row and shrank, read
    // as a level meter, and its third frame was the waiting eyes. They are the idle eyes winking: the open eye `▗` and
    // the shut eye `╺` of the opening, the left one shut and open again, then the right one. A step still changes one
    // cell, the step back to the first frame included. FAIL-first: red against the old frames.
    let cycle = ["▗▗", "╺▗", "▗▗", "▗╺"];
    let frame = |tick: u64| Eyes::Working.text(Mono(tick * TICK_MS), Motion::Full);
    for tick in 0..16u64 {
        assert_eq!(
            frame(tick),
            cycle[usize::try_from(tick / 4).unwrap_or(0)],
            "tick {tick}: the frame of the flicker, one every four ticks of the clock"
        );
    }
    assert_eq!(
        frame(16),
        cycle[0],
        "and at the seventeenth tick the loop starts again"
    );
    for step in 0..cycle.len() {
        let (from, to) = (cycle[step], cycle[(step + 1) % cycle.len()]);
        assert_eq!(
            cells_apart(from, to),
            1,
            "step {step}, `{from}` to `{to}`: exactly one cell changes, the step back to the first frame included"
        );
    }
    let idle = pose_eyes(Pose::Idle);
    assert_eq!(
        cycle.iter().filter(|frame| **frame == idle).count(),
        2,
        "two of the four frames are the idle eyes: {cycle:?}"
    );
    assert_eq!(
        cycle.iter().collect::<BTreeSet<_>>().len(),
        3,
        "and the other two frames are each their own: {cycle:?}"
    );
    for now in [0, 319, 320, 640, 960, 1_279, 1_280, 60_000] {
        let tick = tick_of(Mono(now));
        assert_eq!(
            Eyes::Working.text(Mono(now), Motion::Full),
            cycle[usize::try_from((tick / 4) % 4).unwrap_or(0)],
            "{now} ms (tick {tick})"
        );
    }
}

#[test]
fn every_still_state_is_the_eyes_of_the_pose_the_opening_gives_that_meaning() {
    for (eyes, pose, cells, why) in [
        (Eyes::Idle, Pose::Idle, "▗▗", "open"),
        (Eyes::Waiting, Pose::Waiting, "▐▐", "narrowed to slits"),
        (Eyes::Failed, Pose::Failed, "╺╺", "shut"),
        (Eyes::Done, Pose::Done, "╺╺", "shut"),
    ] {
        assert_eq!(
            pose_eyes(pose),
            cells,
            "{pose:?}: the cells the opening draws"
        );
        assert_eq!(
            eyes.text(Mono(0), Motion::Full),
            cells,
            "{eyes:?}: {why}, the eyes of {pose:?}"
        );
        assert_eq!(
            eyes.text(Mono(9 * TICK_MS), Motion::Full),
            eyes.text(Mono(0), Motion::Full),
            "{eyes:?}: still at every instant"
        );
        assert_eq!(
            eyes.text(Mono(9 * TICK_MS), Motion::Reduced),
            eyes.text(Mono(0), Motion::Full),
            "{eyes:?}: reduced motion changes nothing that is still"
        );
    }
}

#[test]
fn the_wink_is_drawn_with_the_open_eye_and_the_shut_eye_and_nothing_else() {
    let idle = pose_eyes(Pose::Idle);
    let done = pose_eyes(Pose::Done);
    let mut open = idle.chars();
    let mut shut = done.chars();
    let (open, shut) = (open.next().unwrap_or(' '), shut.next().unwrap_or(' '));
    assert_ne!(open, shut, "an open eye and a shut eye are different cells");
    for tick in 0..16u64 {
        let frame = Eyes::Working.text(Mono(tick * TICK_MS), Motion::Full);
        assert_eq!(
            frame.chars().count(),
            2,
            "tick {tick}: the eyes are two cells: {frame:?}"
        );
        for cell in frame.chars() {
            assert!(
                cell == open || cell == shut,
                "tick {tick}: `{cell}` is the eye the opening draws open or the one it draws shut, nothing else"
            );
        }
        assert!(
            frame.chars().any(|cell| cell == open),
            "tick {tick}: a wink shuts one eye, never both: {frame:?}"
        );
    }
}

#[test]
fn no_frame_of_the_working_loop_is_the_waiting_eyes_or_the_shut_ones() {
    let waiting = Eyes::Waiting.text(Mono(0), Motion::Full);
    let shut = Eyes::Failed.text(Mono(0), Motion::Full);
    assert_eq!(waiting, pose_eyes(Pose::Waiting), "the cells compared");
    assert_ne!(waiting, shut, "the two are different cells");
    for motion in [Motion::Full, Motion::Reduced] {
        for tick in (0..64u64).chain([u64::MAX / TICK_MS]) {
            let frame = Eyes::Working.text(Mono(tick * TICK_MS), motion);
            assert_ne!(
                frame, waiting,
                "{motion:?} tick {tick}: a working frame is never the waiting eyes"
            );
            assert_ne!(
                frame, shut,
                "{motion:?} tick {tick}: a working frame is never both eyes shut"
            );
        }
    }
}

#[test]
fn the_lead_is_the_eyes_and_one_space_three_cells() {
    for eyes in every() {
        for motion in [Motion::Full, Motion::Reduced] {
            for tick in [0u64, 3, 4, 9, 12] {
                let now = Mono(tick * TICK_MS);
                let lead = eyes.lead(now, motion, palette());
                let text = eyes.text(now, motion);
                assert_eq!(
                    lead.plain(),
                    format!("{text} "),
                    "{eyes:?} {motion:?} tick {tick}: the eyes' two cells and a space"
                );
                assert_eq!(
                    (lead.width(), display_width(&lead.plain())),
                    (3, 3),
                    "{eyes:?} {motion:?} tick {tick}: three columns"
                );
                let cells = cells_of(&lead);
                assert_eq!(
                    cells
                        .iter()
                        .map(|(glyph, _)| *glyph)
                        .take(2)
                        .collect::<String>(),
                    text,
                    "{eyes:?}: the first two cells are the eyes"
                );
                assert!(
                    cells
                        .iter()
                        .take(2)
                        .all(|(_, style)| *style == eyes.style(palette())),
                    "{eyes:?}: in the eyes' style"
                );
                assert_eq!(
                    cells.get(2),
                    Some(&(' ', palette().style(Role::Text))),
                    "{eyes:?}: and the space in the text's"
                );
            }
        }
    }
}

#[test]
fn with_reduced_motion_the_eyes_hold_the_last_frame_which_no_still_state_draws() {
    let last = Eyes::Working.text(Mono(12 * TICK_MS), Motion::Full);
    assert_eq!(
        last, "▗╺",
        "the loop's last frame is the animation's end state"
    );
    for tick in [0, 1, 4, 5, 9, 12, 100, u64::MAX / TICK_MS] {
        assert_eq!(
            Eyes::Working.text(Mono(tick * TICK_MS), Motion::Reduced),
            last,
            "tick {tick}: reduced motion has one frame at every instant"
        );
    }
    for still in [Eyes::Waiting, Eyes::Failed, Eyes::Idle, Eyes::Done] {
        assert_ne!(
            still.text(Mono(0), Motion::Reduced),
            last,
            "{still:?}: with no colour and no motion, a terminal that does not move still tells the machine at work from {still:?}"
        );
    }
}

#[test]
fn only_the_flicker_is_in_the_flame_colour_and_the_still_states_are_ash() {
    assert_eq!(
        Ink::Ember.style(palette()),
        palette().heat(EMBER_HEAT),
        "the opening's flame colour is the ember"
    );
    assert_eq!(
        Eyes::Working.style(palette()),
        Ink::Ember.style(palette()),
        "the machine's work is in the opening's flame colour"
    );
    for still in [Eyes::Waiting, Eyes::Failed, Eyes::Idle, Eyes::Done] {
        assert_eq!(
            still.style(palette()),
            palette().style(Role::Dim),
            "{still:?}: the theme's ash, with no key of its own"
        );
    }
    for theme in [Theme::Dark, Theme::Light] {
        let plain = Palette::new(theme, Depth::NoColor);
        for eyes in every() {
            assert_eq!(
                eyes.style(plain),
                Style::DEFAULT,
                "{theme:?} {eyes:?}: with no colour, no colour and no mark: the same cells, uncoloured"
            );
        }
        for depth in [
            Depth::TrueColor,
            Depth::Ansi256,
            Depth::Ansi16,
            Depth::NoColor,
        ] {
            let palette = Palette::new(theme, depth);
            for eyes in every() {
                for motion in [Motion::Full, Motion::Reduced] {
                    let tick = u64::from(motion == Motion::Reduced) * 9;
                    let cells = cells_of(&eyes.line(Mono(tick * TICK_MS), motion, palette));
                    assert!(
                        cells
                            .iter()
                            .all(|(_, style)| !style.attrs.contains(Attrs::REVERSE)),
                        "{theme:?} {depth:?} {eyes:?}: no cell of the eyes is filled by reverse video: the glyphs alone are the shape"
                    );
                    assert!(
                        cells.iter().all(|(_, style)| *style == eyes.style(palette)),
                        "{theme:?} {depth:?} {eyes:?} {motion:?}: both cells in the eyes' one style"
                    );
                }
            }
        }
    }
}

#[test]
fn the_eyes_are_exactly_two_cells_one_wide_in_every_terminal() {
    for eyes in every() {
        for motion in [Motion::Full, Motion::Reduced] {
            for tick in 0..16u64 {
                let line = eyes.line(Mono(tick * TICK_MS), motion, palette());
                let cells = cells_of(&line);
                let text = line.plain();
                assert_eq!(
                    (line.width(), display_width(&text), cells.len()),
                    (2, 2, 2),
                    "{eyes:?} {motion:?} tick {tick}: exactly two columns: {text:?}"
                );
                for (glyph, style) in cells {
                    assert!(
                        glyph.width() == Some(1) && glyph.width_cjk() == Some(1),
                        "{eyes:?}: `{glyph}` is one cell wide in every terminal"
                    );
                    assert_eq!(
                        style,
                        eyes.style(palette()),
                        "{eyes:?} tick {tick}: each cell in the eyes' style"
                    );
                }
            }
        }
    }
    assert_eq!(
        Line::new().width(),
        0,
        "and no eyes at all is an empty row piece: the rule's words then start at its first cell"
    );
}
