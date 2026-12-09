//! The errors of running the fake server itself. A failure of one request is an HTTP answer, never one of these.

use std::{fmt, io};

use tokio::task::JoinError;

use crate::reuse::ReuseModel;

/// Why the fake server could not start, kept serving or stopped cleanly.
#[derive(Debug)]
pub enum FakeError {
    /// The reuse model is one the fake cannot run: a doubling grid whose first checkpoint is 0 tokens, or a granular
    /// cache whose step is 0.
    InvalidReuse {
        /// The model that was asked for.
        reuse: ReuseModel,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The listener could not bind `127.0.0.1:0`, or could not report the address it got.
    Bind(io::Error),
    /// Accepting a connection failed, and the server stopped serving.
    Accept(io::Error),
    /// The serving task panicked or was cancelled before it could report its result.
    Task(JoinError),
}

impl fmt::Display for FakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidReuse { reuse, reason } => write!(
                f,
                "invalid_reuse: {reuse:?} cannot run, {reason} — give the builder another reuse model"
            ),
            Self::Bind(source) => write!(f, "cannot bind 127.0.0.1:0: {source}"),
            Self::Accept(source) => write!(
                f,
                "cannot accept a connection, the server stopped: {source}"
            ),
            Self::Task(source) => write!(f, "the serving task did not finish: {source}"),
        }
    }
}

impl std::error::Error for FakeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidReuse { .. } => None,
            Self::Bind(source) | Self::Accept(source) => Some(source),
            Self::Task(source) => Some(source),
        }
    }
}
