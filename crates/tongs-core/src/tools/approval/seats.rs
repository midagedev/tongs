use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use super::{ApprovalError, ApprovalRequest, Approver, Decision};
use crate::tools::seam::BoxFuture;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AllowAll;

impl Approver for AllowAll {
    fn label(&self) -> &'static str {
        "allow_all"
    }

    fn decide<'a>(
        &'a self,
        _request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        Box::pin(async { Ok(Decision::AllowOnce) })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DenyAll {
    why: String,
}

impl DenyAll {
    #[must_use]
    pub fn new(why: &str) -> Self {
        Self {
            why: why.to_owned(),
        }
    }
}

impl Approver for DenyAll {
    fn label(&self) -> &'static str {
        "deny_all"
    }

    fn decide<'a>(
        &'a self,
        _request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        let why = self.why.clone();
        Box::pin(async move { Ok(Decision::RejectOnce { why }) })
    }
}

#[derive(Debug)]
pub struct Scripted {
    answers: Mutex<VecDeque<Result<Decision, ApprovalError>>>,
    asked: Mutex<Vec<ApprovalRequest>>,
}

impl Scripted {
    #[must_use]
    pub fn new(answers: Vec<Result<Decision, ApprovalError>>) -> Self {
        Self {
            answers: Mutex::new(answers.into()),
            asked: Mutex::new(Vec::new()),
        }
    }

    #[must_use]
    pub fn asked(&self) -> Vec<ApprovalRequest> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl Approver for Scripted {
    fn label(&self) -> &'static str {
        "scripted"
    }

    fn decide<'a>(
        &'a self,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        self.asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(request.clone());
        let next = self
            .answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front();
        Box::pin(async move {
            next.unwrap_or_else(|| {
                Err(ApprovalError::Transport {
                    detail: "the scripted approver has no answer left".to_owned(),
                })
            })
        })
    }
}
