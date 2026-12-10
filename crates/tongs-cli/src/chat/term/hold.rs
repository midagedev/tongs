//! What the chat holds of the terminal while it holds it, one value shared by the loop, the drop and the panic hook.
//!
//! The phase is [`Phase`]: held (with how keys are encoded and which screen the UI is on) or given back. The one
//! transition from the first to the second is [`Phase::give_back`]; whoever makes it first writes the undoing of what
//! was set, and everyone after finds the terminal already given back and writes nothing. Writes and the transition
//! take one lock, so a frame is never cut by the undoing, and a frame written after the terminal was given back is
//! refused by name instead of being drawn on a cooked terminal.

use std::io;
use std::mem;
use std::panic::{self, PanicHookInfo};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tongs_tui::{Keys, Surface, fresh_line, teardown};

/// The terminal as the chat reaches it: bytes go to it, and raw mode is left. The real one is [`Real`]; a test's is a
/// recorder.
pub(super) trait Tty {
    /// Writes all of `bytes`.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    /// Leaves raw mode.
    fn raw_off(&self) -> io::Result<()>;
}

/// The terminal on standard output's descriptor.
pub(super) struct Real;

impl Tty for Real {
    #[cfg(unix)]
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        // The descriptor itself, not `Stdout`: its line buffer would cut a frame at the last line break it holds, and
        // the bytes after it would leave as a second write(2).
        write_fully(
            |rest| rustix::io::write(io::stdout(), rest).map_err(io::Error::from),
            bytes,
        )
    }

    #[cfg(not(unix))]
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        use std::io::Write as _;
        let mut out = io::stdout().lock();
        out.write_all(bytes)?;
        out.flush()
    }

    fn raw_off(&self) -> io::Result<()> {
        crossterm::terminal::disable_raw_mode()
    }
}

/// Writes all of `bytes` through `write`, which may take fewer than it is given, or be interrupted by a signal before
/// it takes any: each call is given what is left. A write that takes everything is one call.
///
/// # Errors
///
/// The error of a write that failed for another reason than an interrupt, and [`io::ErrorKind::WriteZero`] for one
/// that took nothing from a non-empty rest.
pub(super) fn write_fully(
    mut write: impl FnMut(&[u8]) -> io::Result<usize>,
    mut bytes: &[u8],
) -> io::Result<()> {
    while !bytes.is_empty() {
        match write(bytes) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(taken) => bytes = bytes.get(taken..).unwrap_or_default(),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// What the chat has set on the terminal, and so what giving it back has to undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    /// What was pushed for the keys.
    keys: Keys,
    /// The screen the terminal is on, read from the bytes written to it.
    surface: Surface,
}

impl Held {
    /// The bytes that undo it: the alternate screen left if the UI is on it (the keyboard stack popped is the main
    /// screen's, where it was pushed), then the modes.
    fn undo(self) -> Vec<u8> {
        let mut bytes = self.surface.leave().to_vec();
        bytes.extend(teardown(self.keys));
        bytes
    }
}

/// Whether the chat holds the terminal.
#[derive(Debug)]
enum Phase {
    /// The modes are on and raw mode is on.
    Held(Held),
    /// Given back: nothing more is written.
    GivenBack,
}

impl Phase {
    /// The one transition: from held to given back, handing the undoing's facts to the caller that made it. `None`
    /// when the terminal was given back already.
    fn give_back(&mut self) -> Option<Held> {
        match mem::replace(self, Phase::GivenBack) {
            Phase::Held(held) => Some(held),
            Phase::GivenBack => None,
        }
    }
}

/// The terminal and its phase, shared by the chat's loop and the panic hook.
pub(super) struct Shared<T: Tty> {
    phase: Mutex<Phase>,
    tty: T,
}

impl<T: Tty> Shared<T> {
    /// A terminal just taken, with the keys `keys` its answer gave and the main screen on.
    pub(super) fn new(tty: T, keys: Keys) -> Self {
        Self {
            phase: Mutex::new(Phase::Held(Held {
                keys,
                surface: Surface::Main,
            })),
            tty,
        }
    }

    /// The phase. A thread that panicked holding the lock left it consistent (nothing under it can panic), so a
    /// poisoned lock is taken as it is.
    fn lock(&self) -> MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Writes `bytes` and notes the screen they leave the terminal on.
    ///
    /// # Errors
    ///
    /// The terminal's error; and an error by name when the terminal was given back already (a panic did it), since
    /// nothing is drawn on a terminal that is cooked again.
    pub(super) fn write(&self, bytes: &[u8]) -> io::Result<()> {
        match &mut *self.lock() {
            Phase::Held(held) => {
                self.tty.write_all(bytes)?;
                held.surface = held.surface.after(bytes);
                Ok(())
            }
            Phase::GivenBack => Err(io::Error::other(
                "the terminal was given back after a panic, and nothing more is drawn on it",
            )),
        }
    }

    /// Gives the terminal back if it is held: `last` is written first, then the undoing of the modes, then raw mode is
    /// left, then `after` is written (into a cooked terminal). Every step is tried whatever an earlier one did. Writes
    /// nothing, and is `Ok`, when the terminal was given back already.
    ///
    /// # Errors
    ///
    /// The first error of the steps.
    pub(super) fn give_back(&self, last: &[u8], after: &[u8]) -> io::Result<()> {
        let mut phase = self.lock();
        let Some(mut held) = phase.give_back() else {
            return Ok(());
        };
        let wrote = self.tty.write_all(last);
        if wrote.is_ok() {
            held.surface = held.surface.after(last);
        }
        let undone = self.tty.write_all(&held.undo());
        let cooked = self.tty.raw_off();
        let tail = self.tty.write_all(after);
        wrote.and(undone).and(cooked).and(tail)
    }
}

/// The panic hook that was in place before the chat's.
type Hook = dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static;

/// The hook to put back when the terminal is given back.
pub(super) struct Previous(Arc<Hook>);

impl Previous {
    /// Puts the hook that was there back in place of the chat's. Not while the thread is panicking (a drop during an
    /// unwind): `set_hook` and `take_hook` panic then, and the process is ending anyway.
    pub(super) fn restore(self) {
        if std::thread::panicking() {
            return;
        }
        drop(panic::take_hook());
        let previous = self.0;
        panic::set_hook(Box::new(move |info| previous(info)));
    }
}

/// Puts a panic hook in place that gives the terminal back before the hook that was there prints its message: the
/// alternate screen left if the UI is on it, the modes undone, raw mode left, and a clean row to print on. Returns the
/// hook that was there.
pub(super) fn install<T: Tty + Send + Sync + 'static>(shared: &Arc<Shared<T>>) -> Previous {
    let previous: Arc<Hook> = Arc::from(panic::take_hook());
    let hook = Previous(Arc::clone(&previous));
    let shared = Arc::clone(shared);
    panic::set_hook(Box::new(move |info| {
        // R4 reason: a hook has no one to report to, and the message the previous hook prints is the report; each step
        // of the undoing is tried whatever an earlier one did.
        shared.give_back(&[], fresh_line()).ok();
        previous(info);
    }));
    hook
}

#[cfg(test)]
mod tests;
