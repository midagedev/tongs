//! Gleed, the flame: a teardrop ember whose tip bends toward the text. In the opening it stands once, still, and says
//! what the engine holds of the session. While a turn runs, its eyes stand at the left end of the status rule, two
//! cells wide and one row high ([`Eyes`]), and say what the turn is doing. It is in no other screen (not the transcript,
//! an approval or an error).
//!
//! The cells are the design sheet's, copied exactly (the sheet is embedded in `gleed/tests.rs`, which pins them): four
//! rows of nine columns (the sheet's frame, which its other characters fill), each a glyph row beside an ink row (see
//! [`crate::art`]). Only columns `0..LIT_COLS` of the box are ever lit, so the wordmark sits a fixed distance from them
//! whatever the pose. The sheet's three working frames (the loop that would play while a turn runs) are not here: the
//! character is never drawn four rows high while it moves, since what moves is its eyes, and a drawing nothing calls is
//! dead code under `-D warnings`. They are transcribed and held against the sheet in `gleed/tests.rs`.

use crate::art::Art;
use crate::event::{Held, Mono};
use crate::status::{Motion, tick_of};
use crate::style::{EMBER_HEAT, Palette, Role, Style};
use crate::text::Line;

/// The narrowest terminal that draws Gleed in the opening: under it the opening is the one-row header, which draws no
/// character (`cards::SPLASH_COLS`).
// PIN(2026-12-12): design value, the opening's width since 2026-12-11.
pub(crate) const GLEED_COLS: u16 = 40;

/// The narrowest terminal whose status rule draws Gleed's eyes: under it the words start at the rule's first cell.
// PIN(2026-12-12): one more than [`GLEED_COLS`], so that the eyes never cost the breadcrumb. At 40 columns the
// three-cell lead (the eyes and their space) leaves the path 7 cells where it needs 8, and with a mode in force and a
// tree on screen the rule would drop the path; at 41 it keeps 8. Derived from the rule's widths in
// `view::draw_status`, held by `view::tests::a_narrow_row_drops_its_parts_in_order_by_its_width_alone`.
pub(crate) const EYES_COLS: u16 = 41;

/// Rows of the character's box.
pub(crate) const ROWS: usize = 4;
/// The columns of the box any pose lights: `0..LIT_COLS`. The wordmark's column follows from it.
pub(crate) const LIT_COLS: usize = 6;

/// How Gleed stands in the opening: a pose of the sheet, drawn still.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pose {
    /// `idle`: tip curled, eyes open. A session with nothing in it yet.
    Idle,
    /// `waiting`: the tip stands straight and the eyes are narrowed to slits. An engine that will read the session
    /// again before it answers.
    Waiting,
    /// `done`: the tip settled, the eyes shut. An engine that holds the whole session and continues at once.
    Done,
    /// `failed`: the tip bent away, in the terminal's own foreground instead of the ember. An engine state the core
    /// does not know: no heat is claimed.
    Failed,
}

impl Pose {
    /// The pose that says what the engine holds of the session. Every `Held` is named: a new variant of it does not
    /// compile until it has a pose.
    pub(crate) const fn of(held: Held) -> Pose {
        match held {
            Held::Empty => Pose::Idle,
            Held::Warm => Pose::Done,
            Held::Cold => Pose::Waiting,
            Held::Unknown => Pose::Failed,
        }
    }

    /// The cells of the pose.
    pub(crate) fn art(self) -> &'static Art<ROWS> {
        match self {
            Pose::Idle => &IDLE,
            Pose::Waiting => &WAITING,
            Pose::Done => &DONE,
            Pose::Failed => &FAILED,
        }
    }
}

/// What Gleed's eyes show at the left end of the status rule: while a turn runs, and for the ticks after one ends well.
/// Two cells, one row, and one space after them when words follow ([`Eyes::lead`]). Every state but one is still, and
/// each still one is the eyes of the pose the opening gives that meaning (a test reads them off the poses): open,
/// narrowed to slits, shut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Eyes {
    /// The machine works and the rule's indicator is the one that moves: the eyes flicker, in the ember.
    Working,
    /// The person decides (a tool call's card waits for them): still, narrowed to slits, dim.
    Waiting,
    /// The person asked the turn to stop: still, shut, dim.
    Failed,
    /// The turn works and another row carries the ember (a running tool, a thought, the output's cursor): still, open,
    /// dim.
    Idle,
    /// The turn ended well: still, shut, dim, until the rule's words take the cells.
    Done,
}

/// Ticks of the clock one frame of the flicker lasts.
// PIN(2026-12-12): the design sheet's frame interval while working, 320 ms, which is four ticks of the clock's 80 ms
// (the character's design sheet of 2026-12-11): the character never moves faster than that, the spinner's 80 ms aside.
const FRAME_TICKS: u64 = 4;

/// The flicker while the machine works: four frames, each the two cells of the eyes. The idle pose's open eyes wink, the
/// left one shut and open again, then the right one: both eyes keep their size, so it reads as a wink and not as a bar
/// that grows. A step changes one cell, the step from the last frame back to the first included. Two of the four frames
/// are the open eyes the idle state also draws; none is the waiting eyes (`▐▐`), so with no colour a working turn's
/// words and a waiting turn's are never behind the same cells.
// PIN(2026-12-12): the frames, the opening's open eye `▗` and shut eye `╺` as the idle and done poses draw them. A wink
// of the same-sized eyes replaced a flicker that grew a bar to the full height of the row: that read as a level meter,
// and its third frame was the waiting eyes.
const FLICKER: [&str; 4] = ["▗▗", "╺▗", "▗▗", "▗╺"];

/// The eyes narrowed to slits: the opening's `waiting`.
const SLITS: &str = "▐▐";
/// The eyes shut: the opening's `done` and `failed`.
const SHUT: &str = "╺╺";
/// The eyes open: the opening's `idle`.
const OPEN: &str = "▗▗";

impl Eyes {
    /// The two cells as text at an instant. While the machine works they advance one frame every [`FRAME_TICKS`] ticks
    /// of the clock, the tick the ember moves on, and with reduced motion they hold the loop's last frame, as every
    /// animation holds its end state. The other states never move.
    pub(crate) fn text(self, now: Mono, motion: Motion) -> &'static str {
        match self {
            Eyes::Working => {
                let frames = u64::try_from(FLICKER.len()).unwrap_or(1);
                let frame = match motion {
                    Motion::Full => tick_of(now) / FRAME_TICKS % frames,
                    Motion::Reduced => frames.saturating_sub(1),
                };
                FLICKER
                    .get(usize::try_from(frame).unwrap_or(0))
                    .copied()
                    .unwrap_or_default()
            }
            Eyes::Waiting => SLITS,
            Eyes::Failed | Eyes::Done => SHUT,
            Eyes::Idle => OPEN,
        }
    }

    /// The style of both cells: the opening's ember while the machine works, the theme's ash in every other state. With
    /// no colour it is the terminal's own text, and no cell is ever filled by reverse video: the glyphs alone are the
    /// shape, the same at every depth.
    pub(crate) fn style(self, palette: Palette) -> Style {
        match self {
            Eyes::Working => palette.heat(EMBER_HEAT),
            Eyes::Waiting | Eyes::Failed | Eyes::Idle | Eyes::Done => palette.style(Role::Dim),
        }
    }

    /// The eyes as a row's first cells: two, with nothing after them.
    pub(crate) fn line(self, now: Mono, motion: Motion, palette: Palette) -> Line {
        Line::styled(self.text(now, motion), self.style(palette))
    }

    /// The eyes and the space between them and the words that follow: three cells. A block of the eyes' glyphs stands in
    /// the right half of its cell, so the next letter would touch it. A state whose rule has no words after the eyes
    /// ([`Eyes::Done`], in the ticks before the turn's time is said) takes [`Eyes::line`]: the rule's own space follows.
    pub(crate) fn lead(self, now: Mono, motion: Motion, palette: Palette) -> Line {
        let mut line = self.line(now, motion, palette);
        line.push_text(" ", palette.style(Role::Text));
        line
    }
}

static IDLE: Art<ROWS> = Art::new(
    ["    ▗▘   ", "  ▗▟ ▐   ", " ▟ ▗▗▙   ", " ▜   ▛   "],
    ["    ee   ", "  eeEE   ", " eEEEe   ", " eEEEe   "],
);

static WAITING: Art<ROWS> = Art::new(
    ["    ▐    ", "  ▗▟ ▐   ", " ▟ ▐▐▙   ", " ▜   ▛   "],
    ["    e    ", "  eeEE   ", " eEEEe   ", " eEEEe   "],
);

static DONE: Art<ROWS> = Art::new(
    ["    ▗    ", "  ▗▟ ▐   ", " ▟ ╺╺▙   ", " ▜   ▛   "],
    ["    e    ", "  eeEE   ", " eEEEe   ", " eEEEe   "],
);

static FAILED: Art<ROWS> = Art::new(
    ["  ▝▖     ", "  ▗▟ ▐   ", " ▟ ╺╺▙   ", " ▜   ▛   "],
    ["  ff     ", "  ffFF   ", " fFFFf   ", " fFFFf   "],
);

#[cfg(test)]
mod tests;
