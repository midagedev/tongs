//! The signals that end a command (SIGINT, SIGTERM, SIGHUP, SIGQUIT), each with its exit: the chat listens for them for as
//! long as it runs, since a signal that kills the process outright would leave the process groups of its MCP servers
//! running. [`Signals::or_exit`] is the one way a step that can wait a long time (the engine's connect, the servers'
//! start and their shutdown) waits: for its end, or for a signal.

use std::future::Future;
use std::io;
#[cfg(unix)]
use std::task::Poll;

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

/// One of the four signals, named apart from its exit so that the order they are taken in is data.
#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Terminate,
    Hangup,
    Interrupt,
    Quit,
}

/// The order the signals are taken in when more than one is waiting. TERM is someone else's decision that this process
/// stops, so it comes first; HUP says the terminal is gone, and INT and QUIT are keys typed at that terminal, so they
/// follow in that order; QUIT is last because it asks for a core dump nobody here wants.
#[cfg(unix)]
const ORDER: [Which; 4] = [
    Which::Terminate,
    Which::Hangup,
    Which::Interrupt,
    Which::Quit,
];

#[cfg(unix)]
impl Which {
    /// The exit of a command this signal ended.
    const fn exit(self) -> Exit {
        match self {
            Self::Terminate => Exit::Terminated,
            Self::Hangup => Exit::HungUp,
            Self::Interrupt => Exit::Interrupted,
            Self::Quit => Exit::Quit,
        }
    }
}

/// The first of [`ORDER`] for which `arrived` says yes. The ones after it are not asked, so a signal that arrived and was
/// not taken stays waiting for the next call.
#[cfg(unix)]
fn first_arrived(mut arrived: impl FnMut(Which) -> bool) -> Option<Which> {
    ORDER.into_iter().find(|which| arrived(*which))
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

    /// The listener for `which`.
    fn listener(&mut self, which: Which) -> &mut tokio::signal::unix::Signal {
        match which {
            Which::Terminate => &mut self.terminate,
            Which::Hangup => &mut self.hangup,
            Which::Interrupt => &mut self.interrupt,
            Which::Quit => &mut self.quit,
        }
    }

    /// The exit of the next signal; when more than one is waiting, the first of [`ORDER`], by rule and never by which
    /// one the scheduler looks at first. Cancel safe: a signal that arrives while this is not awaited is kept for the
    /// next, and so is one that is waiting behind the one this took.
    pub(crate) async fn next(&mut self) -> Exit {
        std::future::poll_fn(|cx| {
            match first_arrived(|which| self.listener(which).poll_recv(cx).is_ready()) {
                Some(which) => Poll::Ready(which.exit()),
                None => Poll::Pending,
            }
        })
        .await
    }
}

impl Signals {
    /// `future`'s output, or the exit of the first signal that arrives before `future` is ready: a step that waits on the
    /// world is never one a Ctrl-C, a TERM or a hang-up waits behind. When both are ready the signal wins, by rule (a
    /// biased select): the person's ask to stop is not left queued behind a result that came with it. `future` is
    /// dropped with the call, and what it held ends.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe when `future` is: a signal that is not read is kept for the next call of [`next`](Self::next) or this.
    pub(crate) async fn or_exit<F: Future>(&mut self, future: F) -> Result<F::Output, Exit> {
        tokio::pin!(future);
        select! {
            biased;
            exit = self.next() => Err(exit),
            output = &mut future => Ok(output),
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

#[cfg(all(test, unix))]
mod tests;
