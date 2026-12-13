//! The idle limit of a stream (design §6.3): once an answer has begun, the longest the engine may say nothing before the
//! run ends the attempt as [`EngineError::StreamStalled`] and sends the request again under the retry rule.
//!
//! It bounds the silence *between* deltas, from the first one on, and the silence is the connection's: any bytes the
//! transport reads after the first delta (a comment, a keep-alive line, an empty delta, a usage chunk) say the server is
//! alive and re-arm the timer, as a delta does ([`Pulse::heard`]). What comes before the first delta has its own limits:
//! the first-token limit the run sets from the engine's recorded prefill rate ([`super::turn`]'s `first_token_within`)
//! and the transport's ceiling to the first byte of the body. An idle limit that also ran before the first delta would
//! cut a cold prompt that is still being read, which no fixed number is right for.
//!
//! The clock and the winner are rules, not scheduling (R42): the watch reads no clock, it re-arms the timer seat's sleep
//! at every delta, and when two things are ready in one poll the order is the call's own end, then a delta, then the
//! timer.

use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

use crate::BoxFuture;
use crate::engine::{CancellationToken, Completion, EngineError};
use crate::units::Millis;

use super::timer::Timer;

/// What the stream's sink tells the watch: a delta arrived, or the connection said something. A beat that comes while the
/// watch is not waiting is kept, so the watch reads it at its next wait and nothing is lost.
#[derive(Debug, Default)]
pub(super) struct Pulse {
    beat: Notify,
    /// A delta has arrived: from then on the limit runs, and anything the connection says re-arms it.
    begun: AtomicBool,
}

impl Pulse {
    /// A delta arrived: the first one begins the limit, every one re-arms it.
    pub(super) fn beat(&self) {
        self.begun.store(true, Ordering::Release);
        self.beat.notify_one();
    }

    /// The connection said something that is not a delta. Before the first delta that is nothing for this limit (a cold
    /// prompt is still being read, and a server may send keep-alives meanwhile); after it, the connection is alive, so the
    /// timer is armed again as a delta arms it.
    pub(super) fn heard(&self) {
        if self.begun.load(Ordering::Acquire) {
            self.beat.notify_one();
        }
    }
}

/// What the watch is doing: it begins only when the first delta has arrived.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watching {
    /// No delta yet: there is nothing for this limit to bound, so no timer runs.
    Unbegun,
    /// A delta arrived, and the timer is armed from it: a delta re-arms it, and the timer running out is the stall.
    Timing,
}

/// `call`'s answer, or [`EngineError::StreamStalled`] when the stream, from its first delta on, says nothing for `limit`.
///
/// `stop` is the token `call` was started with, a child of `outer`, the run's own: on a stall the watch fires `stop`, so
/// the engine returns what arrived as [`EngineError::Cancelled`] and the watch gives it back as the stalled attempt's
/// partial. The outer token wins by rule: a run that was cancelled in the same moment ends [`EngineError::Cancelled`],
/// and an answer that finished as `stop` fired is the answer.
///
/// # Cancel safety
///
/// Dropped, `call` is dropped with it, as the run drops an engine call; the timer's sleep is dropped and nothing happened.
pub(super) async fn idle_within(
    call: BoxFuture<'_, Result<Completion, EngineError>>,
    pulse: &Pulse,
    timer: &dyn Timer,
    limit: Millis,
    stop: &CancellationToken,
    outer: &CancellationToken,
) -> Result<Completion, EngineError> {
    let mut call = call;
    let mut watching = Watching::Unbegun;
    loop {
        watching = match watching {
            Watching::Unbegun => {
                tokio::select! {
                    biased;
                    answered = &mut call => return answered,
                    () = pulse.beat.notified() => Watching::Timing,
                }
            }
            Watching::Timing => {
                tokio::select! {
                    biased;
                    answered = &mut call => return answered,
                    () = pulse.beat.notified() => Watching::Timing,
                    // The sleep is asked for when this branch is first polled, after the call and the pulse were both
                    // pending: an attempt that ends or speaks again in this poll asked the timer seat for nothing.
                    () = async { timer.sleep(limit).await } => break,
                }
            }
        };
    }
    stop.cancel();
    match call.await {
        Err(EngineError::Cancelled { partial }) if !outer.is_cancelled() => {
            Err(EngineError::StreamStalled {
                idle: limit,
                partial,
            })
        }
        ended @ (Ok(_) | Err(_)) => ended,
    }
}

#[cfg(test)]
mod tests;
