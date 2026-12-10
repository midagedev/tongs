#![cfg(test)]
//! An engine a test never calls, for the tests that open, view and move a session without sending a request.

use tongs_core::BoxFuture;
use tongs_core::engine::{CancellationToken, Completion, Engine, EngineError, EngineId, Sink};
use tongs_core::wire::ChatRequest;

/// An engine the test never calls: opening, viewing and moving send nothing.
pub(crate) struct Silent {
    pub(crate) id: EngineId,
}

impl Engine for Silent {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn complete<'a>(
        &'a self,
        _request: &'a ChatRequest,
        _sink: &'a mut (dyn Sink + Send),
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async { panic!("this test sends no request") })
    }
}
