use crate::art::Art;
use crate::event::{Held, Mono};
use crate::status::{Motion, tick_of};
use crate::style::{EMBER_HEAT, Palette, Role, Style};
use crate::text::Line;

// PIN(2026-12-12): design value, the opening's width since 2026-12-11.
pub(crate) const GLEED_COLS: u16 = 40;

// PIN(2026-12-12): one more than [`GLEED_COLS`], so that the eyes never cost the breadcrumb. At 40 columns the
// three-cell lead (the eyes and their space) leaves the path 7 cells where it needs 8, and with a mode in force and a
// tree on screen the rule would drop the path; at 41 it keeps 8. Derived from the rule's widths in
// `view::draw_status`, held by `view::tests::a_narrow_row_drops_its_parts_in_order_by_its_width_alone`.
pub(crate) const EYES_COLS: u16 = 41;

pub(crate) const ROWS: usize = 4;
pub(crate) const LIT_COLS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pose {
    Idle,
    Waiting,
    Done,
    Failed,
}

impl Pose {
    pub(crate) const fn of(held: Held) -> Pose {
        match held {
            Held::Empty => Pose::Idle,
            Held::Warm => Pose::Done,
            Held::Cold => Pose::Waiting,
            Held::Unknown => Pose::Failed,
        }
    }

    pub(crate) fn art(self) -> &'static Art<ROWS> {
        match self {
            Pose::Idle => &IDLE,
            Pose::Waiting => &WAITING,
            Pose::Done => &DONE,
            Pose::Failed => &FAILED,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Eyes {
    Working,
    Waiting,
    Failed,
    Idle,
    Done,
}

// PIN(2026-12-12): the design sheet's frame interval while working, 320 ms, which is four ticks of the clock's 80 ms
// (the character's design sheet of 2026-12-11): the character never moves faster than that, the spinner's 80 ms aside.
const FRAME_TICKS: u64 = 4;

// PIN(2026-12-12): the frames, the opening's open eye `▗` and shut eye `╺` as the idle and done poses draw them. A wink
// of the same-sized eyes replaced a flicker that grew a bar to the full height of the row: that read as a level meter,
// and its third frame was the waiting eyes.
const FLICKER: [&str; 4] = ["▗▗", "╺▗", "▗▗", "▗╺"];

const SLITS: &str = "▐▐";
const SHUT: &str = "╺╺";
const OPEN: &str = "▗▗";

impl Eyes {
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

    pub(crate) fn style(self, palette: Palette) -> Style {
        match self {
            Eyes::Working => palette.heat(EMBER_HEAT),
            Eyes::Waiting | Eyes::Failed | Eyes::Idle | Eyes::Done => palette.style(Role::Dim),
        }
    }

    pub(crate) fn line(self, now: Mono, motion: Motion, palette: Palette) -> Line {
        Line::styled(self.text(now, motion), self.style(palette))
    }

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
