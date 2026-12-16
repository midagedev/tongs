use super::adapter::{ConnectError, OpenAi, OpenAiConfig};
use super::error::{LoadProgress, ServerState};
use crate::clock::Clock;
use crate::run::Timer;
use crate::units::Millis;

// PIN(2026-12-12): one second: the line a person watches counts seconds, and an ask of a server that answers 503 at once
// costs one small request.
pub const POLL: Millis = Millis::new(1_000);

#[derive(Clone, Copy)]
pub struct Wait<'a> {
    pub clock: &'a dyn Clock,
    pub timer: &'a dyn Timer,
    pub limit: Millis,
}

impl std::fmt::Debug for Wait<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Wait")
            .field("limit", &self.limit)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loading {
    pub elapsed: Millis,
    pub progress: Option<LoadProgress>,
}

impl OpenAi {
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
            notice(Loading {
                elapsed,
                progress: error.progress().cloned(),
            });
            wait.timer.sleep(left.min(POLL)).await;
        }
    }
}
