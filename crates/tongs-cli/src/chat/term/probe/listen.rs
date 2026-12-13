//! The wait for the terminal's answer: one bound, read from the clock it is given, so a test runs it without waiting.

use std::io;
use std::time::{Duration, Instant};

use super::parse::{ProbeParser, ProbeStep, Probed};

/// What one wait for the terminal's bytes came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Polled {
    /// This many bytes were read into the buffer.
    Bytes(usize),
    /// None came: the wait ended, or it was interrupted. The caller asks again, for what is left of the bound.
    Nothing,
    /// The terminal's input is closed: nothing more will come.
    Closed,
}

/// How much longer than the bound an answer the bound cut in the middle is waited for.
// PIN(2026-12-13): design value. The rest of an answer is on its way once its first bytes are in, and what was cut and
// never finishes must not hold the start for longer; without the wait its tail would reach the composer as text (`2c` of
// a device answer). It is added once, and only when the bound falls inside a sequence.
const TAIL: Duration = Duration::from_millis(100);

/// The time the wait runs to.
#[derive(Clone, Copy, Debug)]
enum Limit {
    /// The bound the setting gave.
    Bound(Instant),
    /// The bound ran out inside an escape sequence: the end of the extra wait for it.
    Tail(Instant),
}

impl Limit {
    const fn at(self) -> Instant {
        match self {
            Self::Bound(at) | Self::Tail(at) => at,
        }
    }
}

/// Reads the terminal's answer to the question with `read`, until the device answer arrives (at once), the terminal's input
/// closes, or `bound` has passed on `now`'s clock; then, when `bound` fell inside an escape sequence, [`TAIL`] longer for
/// the rest of it. `read` waits at most as long as it is given, and reads into the buffer.
///
/// # Errors
///
/// What `read` fails with: the answer cannot be had, and nothing read so far is used.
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
