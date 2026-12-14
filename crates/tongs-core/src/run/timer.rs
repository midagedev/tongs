use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use crate::BoxFuture;
use crate::clock::FixedClock;
use crate::units::Millis;

pub trait Timer: Send + Sync {
    fn sleep(&self, duration: Millis) -> BoxFuture<'_, ()>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TokioTimer;

impl Timer for TokioTimer {
    fn sleep(&self, duration: Millis) -> BoxFuture<'_, ()> {
        Box::pin(tokio::time::sleep(Duration::from_millis(duration.get())))
    }
}

#[derive(Debug)]
pub struct FixedTimer {
    clock: Arc<FixedClock>,
    slept: Mutex<Vec<Millis>>,
}

impl FixedTimer {
    #[must_use]
    pub fn new(clock: Arc<FixedClock>) -> Self {
        Self {
            clock,
            slept: Mutex::new(Vec::new()),
        }
    }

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
