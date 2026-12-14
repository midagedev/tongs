use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::Notify;

use crate::BoxFuture;
use crate::engine::{CancellationToken, Completion, EngineError};
use crate::units::Millis;

use super::timer::Timer;

#[derive(Debug, Default)]
pub(super) struct Pulse {
    beat: Notify,
    begun: AtomicBool,
}

impl Pulse {
    pub(super) fn beat(&self) {
        self.begun.store(true, Ordering::Release);
        self.beat.notify_one();
    }

    pub(super) fn heard(&self) {
        if self.begun.load(Ordering::Acquire) {
            self.beat.notify_one();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Watching {
    Unbegun,
    Timing,
}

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
