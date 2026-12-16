use std::io::{self, IsTerminal};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, ioctl_fionread};
use rustix::termios::{LocalModes, QueueSelector, tcflush, tcgetattr};

// PIN(2026-12-16): design value; the thread looks at the terminal ten times a second, so that a person who pressed
// Ctrl-D waits no longer than that, and it ends within one look of the wait that holds it.
const LOOK: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Seen {
    Quiet,
    Typed,
    Ended,
}

// WHY: never read (a read waits for, and keeps, the next key of a terminal the chat has taken); the mark is flushed.
pub(super) fn look<F: AsFd>(input: &F, wait: Duration) -> io::Result<Seen> {
    let timeout = Timespec::try_from(wait).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "the wait does not fit a timespec",
        )
    })?;
    let mut fds = [PollFd::new(input, PollFlags::IN)];
    match poll(&mut fds, Some(&timeout)) {
        Ok(0) | Err(Errno::INTR) => return Ok(Seen::Quiet),
        Ok(_) => {}
        Err(error) => return Err(io::Error::from(error)),
    }
    let line_mode = tcgetattr(input)
        .map_err(io::Error::from)?
        .local_modes
        .contains(LocalModes::ICANON);
    let hung_up = fds[0].revents().contains(PollFlags::HUP);
    if !line_mode || (!hung_up && ioctl_fionread(input).map_err(io::Error::from)? > 0) {
        return Ok(Seen::Typed);
    }
    tcflush(input, QueueSelector::IFlush).map_err(io::Error::from)?;
    Ok(Seen::Ended)
}

struct Stops(Arc<AtomicBool>);

impl Drop for Stops {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) async fn ctrl_d() {
    if io::stdin().is_terminal() {
        let stop = Arc::new(AtomicBool::new(false));
        let _stops = Stops(Arc::clone(&stop));
        let pressed = tokio::task::spawn_blocking(move || {
            while !stop.load(Ordering::Relaxed) {
                match look(&io::stdin(), LOOK) {
                    Ok(Seen::Ended) => return true,
                    Ok(Seen::Quiet) => {}
                    Ok(Seen::Typed) => std::thread::sleep(LOOK),
                    // WHY: a terminal that cannot be looked at leaves the wait to Ctrl-C, which is a signal and
                    // does not need it; the chat is not stopped for a key that is a convenience.
                    Err(_) => return false,
                }
            }
            false
        })
        .await;
        if pressed.unwrap_or(false) {
            return;
        }
    }
    std::future::pending::<()>().await;
}
