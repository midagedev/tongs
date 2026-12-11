//! A request's retries as one state (design §6.3, R40): being attempted, waiting out a refusal, or given up. Each
//! transition is one function, and the policy that decides between them is [`super::retry::next`].

use super::jitter::Jitter;
use super::retry::{Earlier, GaveUp, Next, Retries, Tries, next};
use super::turn::Sending;
use crate::engine::EngineError;
use crate::events::{Refusal, RetryCause, Wait};
use crate::units::{Millis, UnixMillis};

/// Where a request stands.
#[derive(Debug)]
pub(super) enum Phase {
    /// The request is being sent, `tries` retries after it was first.
    Attempting(Tries),
    /// The last attempt was refused, and the next goes when the wait ends.
    Waiting(Waiting),
    /// The policy retries no more: the refusal stands, and the request ends with it.
    GaveUp {
        /// The refusal of the last attempt, as the engine sent it.
        error: EngineError,
        /// Why it was the last.
        why: GaveUp,
    },
}

/// A refusal being waited out.
#[derive(Debug)]
pub(super) struct Waiting {
    /// What the request had used before this retry.
    tries: Tries,
    /// How long the run waits.
    after: Millis,
    /// What refused the attempt.
    cause: RetryCause,
    /// The refusal, as the engine sent it.
    error: EngineError,
}

impl Phase {
    /// What a refused attempt becomes, or how its request ends: a retry is [`Phase::Waiting`], a retry the policy will not
    /// make is [`Phase::GaveUp`], and every other failure ends the request as it is.
    ///
    /// # Errors
    ///
    /// The [`Sending`] (boxed: it is large) that ends the request when the failure is not one the run retries: the context full, an unreadable
    /// call, or an error that ends the run.
    pub(super) fn refused(
        error: EngineError,
        tries: Tries,
        earlier: Earlier,
        now: UnixMillis,
        jitter: &dyn Jitter,
        rule: &Retries,
    ) -> Result<Self, Box<Sending>> {
        match next(&error, tries, earlier, now, jitter, rule) {
            Next::Retry { after, cause } => Ok(Self::Waiting(Waiting {
                tries,
                after,
                cause,
                error,
            })),
            Next::GiveUp(why) => Ok(Self::GaveUp { error, why }),
            Next::ContextFull(sent) => Err(Box::new(Sending::ContextFull(sent))),
            Next::Unreadable(sent) => Err(Box::new(Sending::Unreadable {
                answer: error.partial().cloned().unwrap_or_default(),
                error: sent,
            })),
            Next::Fail => Err(Box::new(Sending::Failed(error))),
        }
    }
}

impl Waiting {
    /// The event that says what is waited for: this is retry `attempt` of the `of` the rule allows.
    pub(super) fn event(&self, of: u32) -> Wait {
        Wait::Retry {
            attempt: self.tries.retried.saturating_add(1),
            of,
            after: self.after,
            cause: self.cause,
            why: Refusal::of(&self.error),
        }
    }

    /// How long the run waits.
    pub(super) const fn after(&self) -> Millis {
        self.after
    }

    /// The request after the wait: one retry more, and the wait spent.
    pub(super) fn elapsed(&self) -> Phase {
        Phase::Attempting(self.tries.then(self.after))
    }
}
