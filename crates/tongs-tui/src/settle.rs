//! Lines that are final but still moving: held at the top of the live region while they animate, then committed once,
//! in their end state.
//!
//! A committed line is never touched again, so a line that animates (the header heating into place, the reuse meter
//! filling) cannot be written to the scrollback until it stops. It waits here, drawn by `view` as a function of the
//! clock, and `reduce` commits it on the first tick after its last frame. Anything else that commits first commits it,
//! in its end state, so the order of the transcript never depends on timing. With reduced motion nothing waits: the
//! end state is committed at once.

use crate::cards::{HEADER_TICKS, MoveRead, SPLASH_COLS, header, move_read_row, splash};
use crate::event::{Mono, Tokens, UiVerdict};
use crate::meter::{SETTLE_TICKS, meter_frame, meter_rows};
use crate::status::TICK_MS;
use crate::style::Palette;
use crate::text::Line;

/// The longest any settling piece moves, in milliseconds: a tick this long after a piece began finds it in its end
/// state and commits it. A transcript replayed into the UI ends with such a tick, so a replayed meter is drawn at its
/// final value and never counts up again.
pub const SETTLE_MS: u64 = if SETTLE_TICKS > HEADER_TICKS {
    SETTLE_TICKS
} else {
    HEADER_TICKS
} * TICK_MS;

/// What is settling.
#[derive(Debug)]
pub(crate) enum Settling {
    /// The session's header: tongs that heat a billet beside the wordmark, or on a narrow terminal the wordmark alone,
    /// heating letter by letter.
    Header {
        model: String,
        engine: String,
        folder: String,
    },
    /// A turn's reuse meter: the bar fills, the percentage counts up.
    Meter {
        reused: Tokens,
        reread: Tokens,
        verdict: Option<UiVerdict>,
        /// How many requests the turn made (the counts are the last one's).
        requests: u32,
        /// What the first request after a move re-read: a row under the meter, still while the meter fills.
        read: Option<MoveRead>,
    },
}

/// A settling piece and when it began.
#[derive(Debug)]
pub(crate) struct Settle {
    pub(crate) what: Settling,
    pub(crate) since: Mono,
}

impl Settle {
    /// Whole ticks since it began.
    fn ticks(&self, now: Mono) -> u64 {
        now.since(self.since) / TICK_MS
    }

    /// The tick of its last frame: from then on it is its end state.
    fn length(&self) -> u64 {
        match self.what {
            Settling::Header { .. } => HEADER_TICKS,
            Settling::Meter { .. } => SETTLE_TICKS,
        }
    }

    /// Whether its last frame has been shown and it can be committed.
    pub(crate) fn is_done(&self, now: Mono) -> bool {
        self.ticks(now) >= self.length()
    }

    /// Its rows at `now`, or in its end state (`None`); every frame has the end state's rows, in number and order.
    pub(crate) fn rows(&self, now: Option<Mono>, width: u16, palette: Palette) -> Vec<Line> {
        let tick = now
            .map(|now| self.ticks(now))
            .filter(|tick| *tick < self.length());
        match &self.what {
            Settling::Header {
                model,
                engine,
                folder,
            } if width >= SPLASH_COLS => splash(model, engine, folder, tick, width, palette),
            Settling::Header {
                model,
                engine,
                folder,
            } => vec![
                header(model, engine, folder, tick, width, palette),
                Line::new(),
            ],
            Settling::Meter {
                reused,
                reread,
                verdict,
                requests,
                read,
            } => {
                let verdict = verdict.as_ref();
                let meter = match tick {
                    Some(tick) => {
                        meter_frame(*reused, *reread, verdict, *requests, tick, width, palette)
                    }
                    None => meter_rows(*reused, *reread, verdict, *requests, width, palette),
                };
                let mut rows = vec![Line::new()];
                rows.extend(meter);
                rows.extend(read.map(|read| move_read_row(read, width, palette)));
                rows.push(Line::new());
                rows
            }
        }
    }
}
