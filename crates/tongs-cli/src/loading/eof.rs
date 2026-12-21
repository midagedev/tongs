use std::io::{self, IsTerminal};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use rustix::event::{PollFd, PollFlags, Timespec, poll};
use rustix::io::{Errno, ioctl_fionread, read};
use rustix::termios::{LocalModes, QueueSelector, tcflush, tcgetattr};

// PIN(2026-12-16): design value; the thread looks at the terminal ten times a second, so that a person who pressed
// Ctrl-D waits no longer than that, and it ends within one look of the wait that holds it.
const LOOK: Duration = Duration::from_millis(100);

// WHY: the bytes a line holding only the end mark reports: macOS counts the mark (`ttnread` is the queue's length, the
// mark in it), Linux does not; an Enter alone is one byte on both.
#[cfg(target_os = "macos")]
pub(super) const MARK: u64 = 1;
#[cfg(not(target_os = "macos"))]
pub(super) const MARK: u64 = 0;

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
    let revents = fds[0].revents();
    if revents.intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL) {
        return Ok(Seen::Ended);
    }
    let line_mode = tcgetattr(input)
        .map_err(io::Error::from)?
        .local_modes
        .contains(LocalModes::ICANON);
    if !line_mode || !the_mark_alone(input, MARK)? {
        return Ok(Seen::Typed);
    }
    tcflush(input, QueueSelector::IFlush).map_err(io::Error::from)?;
    Ok(Seen::Ended)
}

fn the_mark_alone<F: AsFd>(input: &F, mark: u64) -> io::Result<bool> {
    let queued = ioctl_fionread(input).map_err(io::Error::from)?;
    only_the_mark(queued, mark, || first_byte(input))
}

// WHY: where the mark is counted, one queued byte is the mark or an Enter and only a read says which (0 bytes: the
// mark); an Enter typed first and alone during the wait is taken by it, and sends nothing in the chat either.
pub(super) fn only_the_mark(
    queued: u64,
    mark: u64,
    first_byte: impl FnOnce() -> io::Result<usize>,
) -> io::Result<bool> {
    if queued > mark {
        return Ok(false);
    }
    if queued == 0 || mark == 0 {
        return Ok(true);
    }
    Ok(first_byte()? == 0)
}

fn first_byte<F: AsFd>(input: &F) -> io::Result<usize> {
    let mut byte = [0_u8; 1];
    loop {
        match read(input, &mut byte) {
            Err(Errno::INTR) => {}
            done => return done.map_err(io::Error::from),
        }
    }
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
