use std::{fmt, io};

use tokio::task::JoinError;

use crate::reuse::ReuseModel;

#[derive(Debug)]
pub enum FakeError {
    InvalidReuse {
        reuse: ReuseModel,
        reason: &'static str,
    },
    NoRefusalWords,
    NoPropsDocument,
    Bind(io::Error),
    BindPort {
        port: u16,
        source: io::Error,
    },
    Accept(io::Error),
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
            Self::BindPort { port, source } => write!(
                f,
                "bind_failed: cannot bind 127.0.0.1:{port}: {source} — free that port or ask for another"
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
            Self::Bind(source) | Self::BindPort { source, .. } | Self::Accept(source) => {
                Some(source)
            }
            Self::Task(source) => Some(source),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            (
                FakeError::BindPort {
                    port: 8080,
                    source: io_error(),
                },
                "bind_failed: cannot bind 127.0.0.1:8080:",
            ),
            (FakeError::Accept(io_error()), "accept_failed:"),
            (FakeError::NoRefusalWords, "no_refusal_words:"),
            (FakeError::NoPropsDocument, "no_props_document:"),
        ];
        if let Err(source) = cancelled {
            cases.push((FakeError::Task(source), "task_failed:"));
        }
        assert_eq!(
            cases.len(),
            6,
            "Bind, BindPort, Accept, NoRefusalWords, NoPropsDocument and Task are all checked"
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
