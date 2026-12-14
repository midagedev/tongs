use crate::cards::{MoveRead, move_read_row};
use crate::event::{Mono, Tokens, UiVerdict};
use crate::meter::{SETTLE_TICKS, meter_frame, meter_rows};
use crate::status::TICK_MS;
use crate::style::Palette;
use crate::text::Line;

pub const SETTLE_MS: u64 = SETTLE_TICKS * TICK_MS;

#[derive(Debug)]
pub(crate) enum Settling {
    Meter {
        reused: Tokens,
        reread: Tokens,
        verdict: Option<UiVerdict>,
        requests: u32,
        read: Option<MoveRead>,
    },
}

#[derive(Debug)]
pub(crate) struct Settle {
    pub(crate) what: Settling,
    pub(crate) since: Mono,
}

impl Settle {
    fn ticks(&self, now: Mono) -> u64 {
        now.since(self.since) / TICK_MS
    }

    fn length(&self) -> u64 {
        match self.what {
            Settling::Meter { .. } => SETTLE_TICKS,
        }
    }

    pub(crate) fn is_done(&self, now: Mono) -> bool {
        self.ticks(now) >= self.length()
    }

    pub(crate) fn rows(&self, now: Option<Mono>, width: u16, palette: Palette) -> Vec<Line> {
        let tick = now
            .map(|now| self.ticks(now))
            .filter(|tick| *tick < self.length());
        match &self.what {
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
