use std::future::Future;
use std::io;
#[cfg(unix)]
use std::task::Poll;

use tokio::select;

use crate::exit::Exit;

#[cfg(unix)]
pub(crate) struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
    quit: tokio::signal::unix::Signal,
}

#[cfg(unix)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Which {
    Terminate,
    Hangup,
    Interrupt,
    Quit,
}

#[cfg(unix)]
const ORDER: [Which; 4] = [
    Which::Terminate,
    Which::Hangup,
    Which::Interrupt,
    Which::Quit,
];

#[cfg(unix)]
impl Which {
    const fn exit(self) -> Exit {
        match self {
            Self::Terminate => Exit::Terminated,
            Self::Hangup => Exit::HungUp,
            Self::Interrupt => Exit::Interrupted,
            Self::Quit => Exit::Quit,
        }
    }
}

#[cfg(unix)]
fn first_arrived(mut arrived: impl FnMut(Which) -> bool) -> Option<Which> {
    ORDER.into_iter().find(|which| arrived(*which))
}

#[cfg(unix)]
impl Signals {
    pub(crate) fn new() -> io::Result<Self> {
        use tokio::signal::unix::{SignalKind, signal};
        Ok(Self {
            interrupt: signal(SignalKind::interrupt())?,
            terminate: signal(SignalKind::terminate())?,
            hangup: signal(SignalKind::hangup())?,
            quit: signal(SignalKind::quit())?,
        })
    }

    fn listener(&mut self, which: Which) -> &mut tokio::signal::unix::Signal {
        match which {
            Which::Terminate => &mut self.terminate,
            Which::Hangup => &mut self.hangup,
            Which::Interrupt => &mut self.interrupt,
            Which::Quit => &mut self.quit,
        }
    }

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
    pub(crate) async fn or_exit<F: Future>(&mut self, future: F) -> Result<F::Output, Exit> {
        tokio::pin!(future);
        select! {
            biased;
            exit = self.next() => Err(exit),
            output = &mut future => Ok(output),
        }
    }
}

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
            Err(_) => std::future::pending().await,
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
