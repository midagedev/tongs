//! The approver that asks the person at the terminal (design §7.3): the run's approval gate calls it, it hands the
//! question to the chat's loop and waits for the key that answers it.
//!
//! The question travels on a bounded channel and the answer on a one-shot one. The gate asks one call at a time, so at
//! most one question is ever open; the loop shows it from the `ApprovalRequested` event and answers it here.

use tokio::sync::{mpsc, oneshot};
use tongs_core::BoxFuture;
use tongs_core::tools::{ApprovalError, ApprovalRequest, Approver, Decision};

/// One question for the person: answer it through `reply`. A reply whose receiver is gone was withdrawn (the run was
/// cancelled or dropped while it waited).
#[derive(Debug)]
pub(crate) struct Ask {
    /// Where the decision goes.
    pub(crate) reply: oneshot::Sender<Decision>,
}

/// Asks the chat's loop; the loop asks the person.
#[derive(Debug)]
pub(crate) struct TerminalApprover {
    /// The loop's end of the questions.
    asks: mpsc::Sender<Ask>,
}

impl TerminalApprover {
    /// An approver that sends its questions to `asks`.
    pub(crate) const fn new(asks: mpsc::Sender<Ask>) -> Self {
        Self { asks }
    }
}

impl Approver for TerminalApprover {
    fn label(&self) -> &'static str {
        "terminal"
    }

    /// # Cancel safety
    ///
    /// Dropped while it waits (the gate drops it when the run's token fires), the question is withdrawn: the loop
    /// finds its reply closed and answers nothing.
    fn decide<'a>(
        &'a self,
        _request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        Box::pin(async move {
            let (reply, answer) = oneshot::channel();
            self.asks
                .send(Ask { reply })
                .await
                .map_err(|_| ApprovalError::Transport {
                    detail: "the chat's screen is gone".to_owned(),
                })?;
            answer.await.map_err(|_| ApprovalError::Transport {
                detail: "the chat ended before the question was answered".to_owned(),
            })
        })
    }
}
