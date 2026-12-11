//! Gleed, the flame at the start of the header: a teardrop ember whose tip bends toward the text. It stands in the
//! opening once, still, and says what the engine holds of the session; it is in no other screen (not the status line,
//! the transcript, an approval or an error).
//!
//! The cells are the design sheet's, copied exactly (the sheet is embedded in `gleed/tests.rs`, which pins them): four
//! rows of nine columns (the sheet's frame, which its other characters fill), each a glyph row beside an ink row (see
//! [`crate::art`]). Only columns `0..LIT_COLS` of the box are ever lit, so the wordmark sits a fixed distance from them
//! whatever the pose. The sheet's three working frames (the loop that would play while a turn runs) are not here:
//! nothing draws them yet, and a drawing nothing calls is dead code under `-D warnings`. They are transcribed and held
//! against the sheet in `gleed/tests.rs`, and move into this file when the animation that plays them lands.

use crate::art::Art;
use crate::event::Held;

/// Rows of the character's box.
pub(crate) const ROWS: usize = 4;
/// The columns of the box any pose lights: `0..LIT_COLS`. The wordmark's column follows from it.
pub(crate) const LIT_COLS: usize = 6;

/// How Gleed stands: a pose of the sheet, drawn still.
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
