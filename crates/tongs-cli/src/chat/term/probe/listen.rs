use std::io;
use std::time::{Duration, Instant};

use super::parse::{ProbeParser, ProbeStep, Probed};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Polled {
    Bytes(usize),
    Nothing,
    Closed,
}

// PIN(2026-12-13): design value. The rest of an answer is on its way once its first bytes are in, and what was cut and
// never finishes must not hold the start for longer; without the wait its tail would reach the composer as text (`2c` of
// a device answer). It is added once, and only when the bound falls inside a sequence.
const TAIL: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
enum Limit {
    Bound(Instant),
    Tail(Instant),
}

impl Limit {
    const fn at(self) -> Instant {
        match self {
            Self::Bound(at) | Self::Tail(at) => at,
        }
    }
}

pub(super) fn listen(
    bound: Duration,
    now: impl Fn() -> Instant,
    mut read: impl FnMut(Duration, &mut [u8]) -> io::Result<Polled>,
) -> io::Result<Probed> {
    let mut parser = ProbeParser::default();
    let mut buf = [0u8; 64];
    let mut limit = Limit::Bound(now() + bound);
    loop {
        let Some(left) = limit
            .at()
            .checked_duration_since(now())
            .filter(|left| !left.is_zero())
        else {
            match limit {
                Limit::Bound(at) if parser.mid_sequence() => {
                    limit = Limit::Tail(at + TAIL);
                    continue;
                }
                Limit::Bound(_) | Limit::Tail(_) => break,
            }
        };
        match read(left, &mut buf)? {
            Polled::Bytes(count) => {
                if parser.feed(buf.get(..count).unwrap_or(&[])) == ProbeStep::Done {
                    break;
                }
            }
            Polled::Nothing => {}
            Polled::Closed => break,
        }
    }
    Ok(parser.finish())
}
