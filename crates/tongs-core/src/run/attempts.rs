//! A request's retries as one state (design §6.3, R40): being attempted, waiting out a refusal, or given up. Each
//! transition is one function, and the policy that decides between them is [`super::retry::next`].

use super::jitter::Jitter;
use super::retry::{Earlier, GaveUp, Next, Retries, Tries, next};
use super::turn::Sending;
use crate::engine::EngineError;
use crate::events::{Refusal, RetryCause, Wait};
use crate::units::{Millis, UnixMillis};

/// An attempt about to be made: what the request has used of its retries, and whether the server has spoken yet in the run,
/// counting every outcome of the attempts before it. The one value the retry loop carries from attempt to attempt.
#[derive(Clone, Copy, Debug)]
pub(super) struct Attempt {
    /// The retries made, and the waits they took.
    tries: Tries,
    /// Whether the server has spoken in this run, as of this attempt.
    earlier: Earlier,
}

impl Attempt {
    /// The first attempt of a request, in a run in which the server has spoken as `earlier` says.
    pub(super) const fn first(earlier: Earlier) -> Self {
        Self {
            tries: Tries::NONE,
            earlier,
        }
    }
}

impl Earlier {
    /// What this is after a request ended as `sending`: the one transition for every way a request ends, so a run that
    /// goes on to another request (after an answer, or an answer the engine could not read) and one that ends read the
    /// same rule. An answer, a refusal in words, the engine's context being full and a stream that began all mean the server
    /// spoke; a cancel says nothing, and a failure says what [`Earlier::after_error`] says.
    pub(super) fn after(self, sending: &Sending) -> Self {
        match sending {
            Sending::Answered(_) | Sending::Unreadable { .. } | Sending::ContextFull(_) => {
                Self::Answered
            }
            Sending::Failed(error) | Sending::GaveUp { error, .. } => self.after_error(error),
            Sending::Cancelled => self,
        }
    }
}

/// Where a request stands.
#[derive(Debug)]
pub(super) enum Phase {
    /// The request is being sent as `Attempt` says.
    Attempting(Attempt),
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
    /// What the request had used before this retry, and what the run knew of the server before the refusal.
    attempt: Attempt,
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
        attempt: Attempt,
        now: UnixMillis,
        jitter: &dyn Jitter,
        rule: &Retries,
    ) -> Result<Self, Box<Sending>> {
        match next(&error, attempt.tries, attempt.earlier, now, jitter, rule) {
            Next::Retry { after, cause } => Ok(Self::Waiting(Waiting {
                attempt,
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
            attempt: self.attempt.tries.retried.saturating_add(1),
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

    /// The request after the wait: one retry more, the wait spent, and what the refusal told of the server counted
    /// ([`Earlier::after_error`]): a 503 is a server that spoke, so a connection lost on the next attempt is waited for.
    pub(super) fn elapsed(&self) -> Phase {
        Phase::Attempting(Attempt {
            tries: self.attempt.tries.then(self.after),
            earlier: self.attempt.earlier.after_error(&self.error),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{Answer, Completion, ServerError};
    use crate::outcome::{Reused, Usage};
    use crate::speed::{Observed, Told};

    fn answered() -> Sending {
        Sending::Answered(Box::new((
            Completion {
                answer: Answer::default(),
                usage: Usage {
                    reused: Reused::NotReported,
                    completion: None,
                },
                cache_refused: None,
                told: Told::default(),
                model: None,
            },
            Observed {
                first_token: None,
                span: None,
                wall: Millis::new(0),
            },
        )))
    }

    fn sent() -> ServerError {
        ServerError {
            kind: None,
            code: None,
            message: "m".to_owned(),
        }
    }

    fn connect() -> EngineError {
        EngineError::Connect {
            url: "u".to_owned(),
            detail: "refused".to_owned(),
        }
    }

    fn http() -> EngineError {
        EngineError::Http {
            status: 503,
            error: sent(),
            retry_after: None,
        }
    }

    /// Added 2026-12-13: every way a request ends moves `Earlier` by one rule, written over every [`Sending`]. The
    /// cases that go on to another request (an answer, one the engine could not read) and the ones that end the run read the
    /// same table.
    #[test]
    fn every_way_a_request_ends_says_whether_the_server_has_spoken() {
        use Earlier::{Answered, NoAnswer};
        let cases = [
            ("an answer", answered(), Answered),
            (
                "an answer the engine could not read",
                Sending::Unreadable {
                    error: sent(),
                    answer: Answer::default(),
                },
                Answered,
            ),
            ("a full context", Sending::ContextFull(sent()), Answered),
            (
                "retries given up on an HTTP answer",
                Sending::GaveUp {
                    error: http(),
                    why: GaveUp::Exhausted {
                        retries: 5,
                        waited: Millis::new(31_000),
                    },
                },
                Answered,
            ),
            (
                "retries given up on a lost connection",
                Sending::GaveUp {
                    error: connect(),
                    why: GaveUp::Exhausted {
                        retries: 5,
                        waited: Millis::new(31_000),
                    },
                },
                NoAnswer,
            ),
            (
                "a failure with an HTTP answer",
                Sending::Failed(http()),
                Answered,
            ),
            (
                "a failure with no connection",
                Sending::Failed(connect()),
                NoAnswer,
            ),
            ("a cancel", Sending::Cancelled, NoAnswer),
        ];
        for (name, sending, from_none) in cases {
            assert_eq!(
                NoAnswer.after(&sending),
                from_none,
                "{name}, from no answer"
            );
            assert_eq!(
                Answered.after(&sending),
                Answered,
                "{name}, once the server spoke it has"
            );
        }
    }
}
