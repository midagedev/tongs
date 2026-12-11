//! The errors of running the fake server itself. A failure of one request is an HTTP answer, never one of these.

use std::{fmt, io};

use tokio::task::JoinError;

use crate::reuse::ReuseModel;

/// Why the fake server could not start, kept serving or stopped cleanly.
#[derive(Debug)]
pub enum FakeError {
    /// The reuse model is one the fake cannot run: a doubling grid whose first checkpoint is 0 tokens, a granular
    /// cache whose step is 0, or a live-append slot whose slack is 0.
    InvalidReuse {
        /// The model that was asked for.
        reuse: ReuseModel,
        /// What is wrong with it.
        reason: &'static str,
    },
    /// The profile writes OpenAI's wire, for which no refusal of an image is captured, and the builder asked for a server
    /// that refuses images.
    NoRefusalWords,
    /// The profile writes OpenAI's wire, for which no `GET /props` document is captured, and the builder asked for the
    /// route.
    NoPropsDocument,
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
            Self::NoRefusalWords => f.write_str(
                "no_refusal_words: no server of the OpenAI wire has a captured refusal of an image, so Profile::Plain and Profile::Hosted cannot refuse one — use Profile::Slot or Profile::Bloomery",
            ),
            Self::NoPropsDocument => f.write_str(
                "no_props_document: no server of the OpenAI wire has a captured GET /props document, so Profile::Plain and Profile::Hosted cannot serve one — use Profile::Slot or Profile::Bloomery",
            ),
            Self::Bind(source) => write!(
                f,
                "bind_failed: cannot bind 127.0.0.1:0: {source} — free a port or check that loopback is up"
            ),
            Self::Accept(source) => write!(
                f,
                "accept_failed: cannot accept a connection, the server stopped: {source} — start a new server"
            ),
            Self::Task(source) => write!(
                f,
                "task_failed: the serving task did not finish: {source} — start a new server"
            ),
        }
    }
}

impl std::error::Error for FakeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidReuse { .. } | Self::NoRefusalWords | Self::NoPropsDocument => None,
            Self::Bind(source) | Self::Accept(source) => Some(source),
            Self::Task(source) => Some(source),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// R3: every message is `<name>: <what> — <next step>`.
    #[tokio::test]
    async fn every_message_is_a_name_what_and_a_next_step() {
        let io_error = || io::Error::other("the port is taken");
        let pending = tokio::spawn(std::future::pending::<()>());
        pending.abort();
        let cancelled = pending.await;
        assert!(
            cancelled.is_err(),
            "an aborted task ends in the JoinError that FakeError::Task wraps"
        );
        let mut cases = vec![
            (FakeError::Bind(io_error()), "bind_failed:"),
            (FakeError::Accept(io_error()), "accept_failed:"),
            (FakeError::NoRefusalWords, "no_refusal_words:"),
            (FakeError::NoPropsDocument, "no_props_document:"),
        ];
        if let Err(source) = cancelled {
            cases.push((FakeError::Task(source), "task_failed:"));
        }
        assert_eq!(
            cases.len(),
            5,
            "Bind, Accept, NoRefusalWords, NoPropsDocument and Task are all checked"
        );
        for (error, name) in cases {
            let shown = error.to_string();
            assert!(
                shown.starts_with(name) && shown.contains(" — "),
                "{error:?} reads as <name>: <what> — <next step>, got: {shown}"
            );
        }
    }
}
