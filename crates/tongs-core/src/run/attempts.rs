use super::deadline::Deadline;
use super::jitter::Jitter;
use super::retry::{Earlier, GaveUp, Next, Retries, Tries, next};
use super::turn::Sending;
use crate::engine::EngineError;
use crate::events::{Refusal, RetryCause, Wait};
use crate::units::{Millis, UnixMillis};

#[derive(Clone, Copy, Debug)]
pub(super) struct Attempt {
    tries: Tries,
    earlier: Earlier,
}

impl Attempt {
    pub(super) const fn first(earlier: Earlier) -> Self {
        Self {
            tries: Tries::NONE,
            earlier,
        }
    }
}

impl Earlier {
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

#[derive(Debug)]
pub(super) enum Phase {
    Attempting(Attempt),
    Waiting(Waiting),
    GaveUp { error: EngineError, why: GaveUp },
}

#[derive(Debug)]
pub(super) struct Waiting {
    attempt: Attempt,
    after: Millis,
    cause: RetryCause,
    error: EngineError,
    of: u32,
}

impl Phase {
    pub(super) fn refused(
        error: EngineError,
        attempt: Attempt,
        now: UnixMillis,
        deadline: Option<Deadline>,
        jitter: &dyn Jitter,
        rule: &Retries,
    ) -> Result<Self, Box<Sending>> {
        match next(
            &error,
            attempt.tries,
            attempt.earlier,
            now,
            deadline,
            jitter,
            rule,
        ) {
            Next::Retry { after, cause, of } => Ok(Self::Waiting(Waiting {
                attempt,
                after,
                cause,
                error,
                of,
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
    pub(super) fn event(&self) -> Wait {
        Wait::Retry {
            attempt: self.attempt.tries.retried.saturating_add(1),
            of: self.of,
            after: self.after,
            cause: self.cause,
            why: Refusal::of(&self.error),
        }
    }

    pub(super) const fn after(&self) -> Millis {
        self.after
    }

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
    use crate::engine::{Answer, Completion, ServerError, TooLong};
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
            (
                "a full context",
                Sending::ContextFull(TooLong {
                    error: sent(),
                    request: None,
                    window: None,
                }),
                Answered,
            ),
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
