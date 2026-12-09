//! The timer seat: where the run waits (a retry's delay). The host passes one; [`TokioTimer`] waits on tokio's clock,
//! and [`FixedTimer`] returns at once and moves a [`FixedClock`] instead, so a test waits no wall time and still reads
//! the instants a real wait would give (R18).

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::BoxFuture;
use crate::clock::FixedClock;
use crate::units::Millis;

/// Where the run waits.
pub trait Timer: Send + Sync {
    /// Completes after `duration`.
    ///
    /// # Cancel safety
    ///
    /// Dropped before it completes, nothing happened: the run's token races it, and a wait cut short changes no
    /// state.
    fn sleep(&self, duration: Millis) -> BoxFuture<'_, ()>;
}

/// Waits on tokio's clock. It needs a tokio runtime with its time driver, as `#[tokio::main]` and Tauri build; tokio
/// itself refuses a runtime built without `enable_time`.
#[derive(Clone, Copy, Debug, Default)]
pub struct TokioTimer;

impl Timer for TokioTimer {
    fn sleep(&self, duration: Millis) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(Duration::from_millis(duration.get())))
    }
}

/// A test seat: each sleep returns at once, moves the shared clock by its duration and is recorded.
#[derive(Debug)]
pub struct FixedTimer {
    /// The clock the sleeps move; share it with the harness's clock seat.
    clock: Arc<FixedClock>,
    /// Every duration asked for, in order.
    slept: Mutex<Vec<Millis>>,
}

impl FixedTimer {
    /// A timer that moves `clock`.
    #[must_use]
    pub fn new(clock: Arc<FixedClock>) -> Self {
        Self {
            clock,
            slept: Mutex::new(Vec::new()),
        }
    }

    /// Every duration slept so far, in order.
    #[must_use]
    pub fn slept(&self) -> Vec<Millis> {
        self.slept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Timer for FixedTimer {
    fn sleep(&self, duration: Millis) -> BoxFuture<'_, ()> {
        self.slept
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(duration);
        self.clock.advance(duration);
        Box::pin(std::future::ready(()))
    }
}
