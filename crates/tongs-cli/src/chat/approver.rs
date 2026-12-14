use tokio::sync::{mpsc, oneshot};
use tongs_core::BoxFuture;
use tongs_core::tools::{ApprovalError, ApprovalRequest, Approver, Decision};

#[derive(Debug)]
pub(crate) struct Ask {
    pub(crate) reply: oneshot::Sender<Decision>,
}

#[derive(Debug)]
pub(crate) struct TerminalApprover {
    asks: mpsc::Sender<Ask>,
}

impl TerminalApprover {
    pub(crate) const fn new(asks: mpsc::Sender<Ask>) -> Self {
        Self { asks }
    }
}

impl Approver for TerminalApprover {
    fn label(&self) -> &'static str {
        "terminal"
    }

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
