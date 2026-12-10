//! The signals that end a command (SIGINT, SIGTERM, SIGHUP, SIGQUIT), each with its exit: the chat listens for them for as
//! long as it runs, since a signal that kills the process outright would leave the process groups of its MCP servers
//! running.

use std::io;

use tokio::select;

use crate::exit::Exit;

/// The signals that end the command, each with its exit.
#[cfg(unix)]
pub(crate) struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
    quit: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    /// Listens for the four signals. Called inside a tokio runtime.
    ///
    /// # Errors
    ///
    /// The operating system's refusal, when one of them cannot be listened for.
    pub(crate) fn new() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
            quit: signal(SignalKind::quit())?,
        })
    }

    /// The exit of the next signal. Cancel safe: a signal that arrives while this is not awaited is kept for the next.
    pub(crate) async fn next(&mut self) -> Exit {
        select! {
            _ = self.interrupt.recv() => Exit::Interrupted,
            _ = self.terminate.recv() => Exit::Terminated,
            _ = self.hangup.recv() => Exit::HungUp,
            _ = self.quit.recv() => Exit::Quit,
        }
    }
}

/// The signal that ends the command where there are no Unix signals: Ctrl-C (or Ctrl-Break) at the console.
#[cfg(not(unix))]
pub(crate) struct Signals;

#[cfg(not(unix))]
impl Signals {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the Unix listener, which can fail"
    )]
    pub(crate) fn new() -> io::Result<Self> {
        Ok(Self)
    }

    pub(crate) async fn next(&mut self) -> Exit {
        match tokio::signal::ctrl_c().await {
            Ok(()) => Exit::Interrupted,
            // No console to listen on: no signal will ever come.
            Err(_) => std::future::pending().await,
        }
    }
}
