//! Attaching to a server that is still loading its model: the wait, bounded, with a callback for each second it takes.
//!
//! A server that takes the connection and answers every route 503 "Loading model" is up and not ready (llama-server's
//! wording, which bloomery-serve repeats). [`OpenAi::connect_ready`] asks again, once a [`POLL`], until the model is loaded
//! or the limit is spent. It waits on no state but that one: a refused key or a server that is busy comes back as
//! it is, and so does every other failure. Time comes from the host's seats (R18), so a test waits no wall time.
//!
//! The wait is the attach's alone: it ends when the model list is first answered, before any request of a run is sent,
//! so none of it is in a request's first-token time. A 503 that comes back to a request is the run's retry policy's.

use super::adapter::{ConnectError, OpenAi, OpenAiConfig};
use super::error::ServerState;
use crate::clock::Clock;
use crate::run::Timer;
use crate::units::Millis;

/// How long to wait between two asks of a loading server.
// PIN(2026-12-12): one second: the line a person watches counts seconds, and an ask of a server that answers 503 at once
// costs one small request.
pub const POLL: Millis = Millis::new(1_000);

/// How the wait for a loading server goes.
#[derive(Clone, Copy)]
pub struct Wait<'a> {
    /// Where the wait reads the time.
    pub clock: &'a dyn Clock,
    /// Where the wait sleeps between asks.
    pub timer: &'a dyn Timer,
    /// How long the wait lasts at most, from the first refusal.
    pub limit: Millis,
}

impl std::fmt::Debug for Wait<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wait")
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

/// What the callback is told on each ask that finds the server still loading.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Loading {
    /// How long the wait has lasted.
    pub elapsed: Millis,
}

impl OpenAi {
    /// [`OpenAi::connect`], waiting while the server answers that it is loading its model: `notice` is told each time the
    /// server is found loading (the first time at 0 ms), then the wait sleeps one [`POLL`], or what is left of the limit.
    ///
    /// # Errors
    ///
    /// What [`OpenAi::connect`] gives for any failure other than the loading state, at once; and the loading failure
    /// itself, `ConnectError::Named` with [`ServerState::Loading`], when the limit is spent before the model is.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe: dropped at an await, the connection attempt and the sleep end and nothing is kept.
    pub async fn connect_ready(
        config: OpenAiConfig,
        wait: &Wait<'_>,
        notice: &mut impl FnMut(Loading),
    ) -> Result<Self, ConnectError> {
        let started = wait.clock.now();
        loop {
            let error = match Self::connect(config.clone()).await {
                Err(error) if error.state() == Some(ServerState::Loading) => error,
                other => return other,
            };
            let elapsed = Millis::new(wait.clock.now().get().saturating_sub(started.get()));
            let Some(left) = wait
                .limit
                .checked_sub(elapsed)
                .filter(|left| left.get() > 0)
            else {
                return Err(error);
            };
            notice(Loading { elapsed });
            wait.timer.sleep(left.min(POLL)).await;
        }
    }
}
