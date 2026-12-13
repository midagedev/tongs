//! What the chat holds of the terminal while it holds it, one value shared by the loop, the drop and the panic hook.
//!
//! The phase is [`Phase`]: held (with how keys are encoded and which screen the UI is on), handed over to a program
//! that needs the terminal (the person's editor), or given back. The transition from held to given back is
//! [`Phase::give_back`]; whoever makes it first writes the undoing of what was set, and everyone after finds the
//! terminal already given back and writes nothing. The two between held and handed over are [`Shared::hand_over`] and
//! [`Shared::take_back`]: the first undoes the modes in the order a give back does and keeps what it undid, with the
//! terminal's cooked attributes as they are once raw mode is off (the ones the chat found when it started: raw mode's
//! own undoing restores them); the second sets the attributes kept, then the modes, exactly as before. The attributes
//! are the chat's to keep: raw mode remembers as "prior" whatever it finds when it is entered, and an editor that was
//! killed in raw mode would otherwise have its leftover remembered, and restored when the chat ends. A give back that
//! finds the terminal handed over has nothing to undo, since the modes are off already. Writes and the transitions take
//! one lock, so a frame is never cut by the undoing, and a frame written while the terminal is not held is refused by
//! name instead of being drawn on a cooked terminal or under an editor.

use std::fmt;
use std::io;
use std::mem;
use std::panic::{self, PanicHookInfo};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tongs_tui::title;
use tongs_tui::{Keys, Surface, fresh_line, scrub, setup, teardown};

/// The terminal as the chat reaches it: raw mode is entered and left, and bytes go to it. The real one is [`Real`]; a
/// test's is a recorder.
pub(super) trait Tty {
    /// The terminal's attributes (on Unix its termios), as [`Tty::cooked`] reads them and [`Tty::restore`] sets them.
    type Cooked: Send;
    /// Writes all of `bytes`.
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    /// Enters raw mode.
    fn raw_on(&self) -> io::Result<()>;
    /// Leaves raw mode, which sets the attributes it found when it was entered.
    fn raw_off(&self) -> io::Result<()>;
    /// Throws away what the terminal has received and nobody has read.
    fn flush_input(&self) -> io::Result<()>;
    /// The attributes the terminal has now. Read with raw mode off, they are the ones the chat found.
    fn cooked(&self) -> io::Result<Self::Cooked>;
    /// Sets the terminal's attributes to `cooked`, whatever they are now.
    fn restore(&self, cooked: &Self::Cooked) -> io::Result<()>;
}

/// The terminal's attributes: its termios on Unix; a console has none the chat keeps.
#[cfg(unix)]
pub(super) type Attributes = rustix::termios::Termios;
/// The terminal's attributes: its termios on Unix; a console has none the chat keeps.
#[cfg(not(unix))]
pub(super) type Attributes = ();

/// The terminal on standard output's descriptor.
pub(super) struct Real;

impl Tty for Real {
    type Cooked = Attributes;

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

    fn raw_on(&self) -> io::Result<()> {
        crossterm::terminal::enable_raw_mode()
    }

    fn raw_off(&self) -> io::Result<()> {
        crossterm::terminal::disable_raw_mode()
    }

    #[cfg(unix)]
    fn flush_input(&self) -> io::Result<()> {
        rustix::termios::tcflush(io::stdin(), rustix::termios::QueueSelector::IFlush)
            .map_err(io::Error::from)
    }

    #[cfg(not(unix))]
    fn flush_input(&self) -> io::Result<()> {
        // No such call on a console through crossterm: what a console holds unread is left to the input thread, which
        // reads it as the chat's.
        Ok(())
    }

    #[cfg(unix)]
    fn cooked(&self) -> io::Result<Attributes> {
        rustix::termios::tcgetattr(io::stdin()).map_err(io::Error::from)
    }

    #[cfg(not(unix))]
    fn cooked(&self) -> io::Result<Attributes> {
        Ok(())
    }

    #[cfg(unix)]
    fn restore(&self, cooked: &Attributes) -> io::Result<()> {
        rustix::termios::tcsetattr(io::stdin(), rustix::termios::OptionalActions::Now, cooked)
            .map_err(io::Error::from)
    }

    #[cfg(not(unix))]
    fn restore(&self, _cooked: &Attributes) -> io::Result<()> {
        Ok(())
    }
}

/// How the keys come, from a terminal's answer to the question whether it speaks the keyboard protocol. A terminal that
/// said no is one without it, and so is one whose answer could not be had (the question failed or timed out): the chat
/// cannot tell the two apart, and its keys are then the legacy ones it has always read, so it loses nothing it had.
pub(super) fn keys_of(answer: io::Result<bool>) -> Keys {
    match answer.ok() {
        Some(true) => Keys::Disambiguated,
        Some(false) | None => Keys::Legacy,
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

/// What a write to a terminal that a panic gave back fails with: nothing is drawn on a terminal that is cooked again.
/// A value of its own, so that the loop can tell this failure from the terminal's own ([`is_given_back`]): the panic's
/// message is what the person reads, and this error is only the consequence of it.
#[derive(Debug)]
struct GivenBack;

impl fmt::Display for GivenBack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the terminal was given back after a panic, and nothing more is drawn on it")
    }
}

impl std::error::Error for GivenBack {}

/// The refusal of a write to a terminal that a panic gave back.
pub(crate) fn given_back() -> io::Error {
    io::Error::other(GivenBack)
}

/// Whether `error` is the refusal of a write to a terminal that a panic gave back, and not the terminal's own failure.
pub(crate) fn is_given_back(error: &io::Error) -> bool {
    matches!(error.get_ref(), Some(inner) if inner.is::<GivenBack>())
}

/// What a write to a terminal that is handed over to the editor fails with: the frame is not drawn under the program that
/// has the screen. A value of its own, as [`GivenBack`] is: the loop draws nothing while the editor is out, so this is
/// a defect of the loop's, named.
#[derive(Debug)]
struct HandedOver;

impl fmt::Display for HandedOver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the terminal is handed over to the editor, and nothing is drawn on it until it is taken back")
    }
}

impl std::error::Error for HandedOver {}

/// The refusal of a write to a terminal that is handed over.
pub(crate) fn handed_over() -> io::Error {
    io::Error::other(HandedOver)
}

/// What the chat has set on the terminal, and so what giving it back has to undo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    /// What was pushed for the keys.
    keys: Keys,
    /// The screen the terminal is on, read from the bytes written to it.
    surface: Surface,
    /// Whether the terminal's own title is saved on its stack (the chat set its title), read from the bytes written.
    title: bool,
}

impl Held {
    /// The bytes that undo it: the alternate screen left if the UI is on it (the keyboard stack popped is the main
    /// screen's, where it was pushed), then the modes.
    fn undo(self) -> Vec<u8> {
        let mut bytes = self.surface.leave().to_vec();
        bytes.extend(teardown(self.keys));
        if self.title {
            // The terminal's own title comes back with the terminal: what it had before the chat named itself.
            bytes.extend_from_slice(title::POP);
        }
        bytes
    }
}

/// Whether the chat holds the terminal. `C` is the terminal's attributes ([`Tty::Cooked`]).
#[derive(Debug)]
enum Phase<C> {
    /// The modes are on and raw mode is on.
    Held(Held),
    /// Lent to a program that needs the terminal as the shell gave it (the editor): the modes are undone and raw mode
    /// is off. `held` is what was set, and `cooked` the attributes the terminal had then, so that taking the terminal
    /// back sets them and the modes again and nothing else.
    HandedOver {
        /// What was set.
        held: Held,
        /// The terminal's attributes with raw mode off.
        cooked: C,
    },
    /// Given back: nothing more is written.
    GivenBack,
}

/// What the one transition to given back found to undo. `C` is the terminal's attributes ([`Tty::Cooked`]).
enum Undo<C> {
    /// The terminal was held: this is what to undo.
    Modes(Held),
    /// The terminal was handed over: the chat's modes were undone when it was and raw mode is off, but the program
    /// that has it may have left its own. These are the attributes to set again.
    Lent(C),
    /// The terminal was given back already.
    Done,
}

impl<C> Phase<C> {
    /// The transition to given back, handing the caller what is left to undo. The first caller gets [`Undo::Modes`] or
    /// [`Undo::Lent`]; every caller after it gets [`Undo::Done`].
    fn give_back(&mut self) -> Undo<C> {
        match mem::replace(self, Phase::GivenBack) {
            Phase::Held(held) => Undo::Modes(held),
            Phase::HandedOver { cooked, .. } => Undo::Lent(cooked),
            Phase::GivenBack => Undo::Done,
        }
    }
}

/// How the program the terminal was handed to parted from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Parting {
    /// It ended by itself (an exit, with any status): it put the terminal back as it found it.
    Clean,
    /// A signal ended it, or how it ended is not known: whatever it set may be set still (the alternate screen, mouse
    /// reporting, bracketed paste), and the terminal is scrubbed before the chat sets its own modes.
    Abrupt,
}

/// Why the terminal was not handed over or taken back: a phase it is not in, or the terminal's own error.
#[derive(Debug)]
pub(crate) enum Handover {
    /// The terminal is not held: it is handed over already (one editor at a time) or given back.
    NotHeld,
    /// The terminal is not handed over: there is nothing to take back.
    NotHandedOver,
    /// The UI is on the alternate screen, which the editor's return could not put back: only the main screen's inline
    /// region is erased and drawn again.
    OnAltScreen,
    /// The terminal failed; it is given back (as far as it could be) and the chat ends with this error.
    Terminal(io::Error),
}

impl fmt::Display for Handover {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Handover::NotHeld => {
                f.write_str("the terminal is not held: it is handed over already or given back")
            }
            Handover::NotHandedOver => {
                f.write_str("the terminal is not handed over: there is nothing to take back")
            }
            Handover::OnAltScreen => {
                f.write_str("the terminal is on the alternate screen, which cannot be handed over")
            }
            Handover::Terminal(error) => {
                write!(f, "the terminal failed while it changed hands: {error}")
            }
        }
    }
}

impl std::error::Error for Handover {}

/// The terminal and its phase, shared by the chat's loop and the panic hook.
pub(super) struct Shared<T: Tty> {
    phase: Mutex<Phase<T::Cooked>>,
    tty: T,
}

impl<T: Tty> Shared<T> {
    /// Takes the terminal on `tty`: raw mode on, then `ask` the question whether it speaks the keyboard protocol (with
    /// raw mode on, so the answer arrives as bytes and is not echoed, and before any byte of the chat's is written),
    /// then the modes' setup, with the protocol's first level only when the answer was yes ([`keys_of`]). Returns the
    /// terminal and the keys its answer gave.
    ///
    /// # Errors
    ///
    /// The terminal's error when raw mode or the first write fails; the terminal is given back (raw mode off) by then.
    pub(super) fn take(
        tty: T,
        ask: impl FnOnce(&T) -> io::Result<bool>,
    ) -> io::Result<(Self, Keys)> {
        tty.raw_on()?;
        let keys = keys_of(ask(&tty));
        let shared = Self::new(tty, keys);
        if let Err(error) = shared.write(&setup(keys)) {
            // R4 reason: the first write's error is the one reported; the undoing is tried whatever it does.
            shared.give_back(&[], &[]).ok();
            return Err(error);
        }
        Ok((shared, keys))
    }

    /// A terminal just taken, with the keys `keys` its answer gave and the main screen on.
    pub(super) fn new(tty: T, keys: Keys) -> Self {
        Self {
            phase: Mutex::new(Phase::Held(Held {
                keys,
                surface: Surface::Main,
                title: false,
            })),
            tty,
        }
    }

    /// The phase. A thread that panicked holding the lock left it consistent (nothing under it can panic), so a
    /// poisoned lock is taken as it is.
    fn lock(&self) -> MutexGuard<'_, Phase<T::Cooked>> {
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
                held.title = title::saved_after(held.title, bytes);
                Ok(())
            }
            Phase::HandedOver { .. } => Err(handed_over()),
            Phase::GivenBack => Err(given_back()),
        }
    }

    /// Gives the terminal back if it is held or handed over: `last` is written first, then the undoing of the modes,
    /// then raw mode is left, then `after` is written (into a cooked terminal). When the terminal was handed over the
    /// chat's modes are undone and raw mode is off already, so neither is done again; the chat is ending under a
    /// program that still has the terminal and is ended with it, so what that program may have left is repaired first,
    /// as after a program that was killed: the attributes kept at the hand-over set, and the terminal scrubbed. Every
    /// step is tried whatever an earlier one did.
    /// Writes nothing, and is `Ok`, when the terminal was given back already.
    ///
    /// # Errors
    ///
    /// The first error of the steps.
    pub(super) fn give_back(&self, last: &[u8], after: &[u8]) -> io::Result<()> {
        let mut phase = self.lock();
        match phase.give_back() {
            Undo::Done => Ok(()),
            Undo::Lent(cooked) => {
                let restored = self.tty.restore(&cooked);
                let scrubbed = self.tty.write_all(scrub());
                let wrote = self.tty.write_all(last);
                let tail = self.tty.write_all(after);
                restored.and(scrubbed).and(wrote).and(tail)
            }
            Undo::Modes(mut held) => {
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
    }

    /// Hands the terminal to a program that needs it as the shell gave it, in the order a give back has: `last` (what
    /// leaves the UI's region as the editor finds the screen: it is erased), the modes undone, raw mode off, and the
    /// attributes it left kept. The phase is then [`Phase::HandedOver`], and a write is refused until
    /// [`Shared::take_back`]. Every step is tried; a step that failed gives the terminal back instead, and the first
    /// error is returned.
    ///
    /// # Errors
    ///
    /// [`Handover::NotHeld`] when the terminal is handed over or given back, and [`Handover::OnAltScreen`] when the UI
    /// is on the alternate screen (nothing is written in either case); [`Handover::Terminal`] for a step's own error.
    pub(super) fn hand_over(&self, last: &[u8]) -> Result<(), Handover> {
        let mut phase = self.lock();
        let mut held = match &*phase {
            Phase::Held(held) => *held,
            Phase::HandedOver { .. } | Phase::GivenBack => return Err(Handover::NotHeld),
        };
        if held.surface == Surface::Alternate {
            return Err(Handover::OnAltScreen);
        }
        let wrote = self.tty.write_all(last);
        if wrote.is_ok() {
            held.surface = held.surface.after(last);
        }
        let undone = self.tty.write_all(&held.undo());
        let off = self.tty.raw_off();
        // Read once raw mode is off: these are the attributes raw mode's own undoing restored, the chat's original ones.
        let kept = wrote.and(undone).and(off).and_then(|()| self.tty.cooked());
        match kept {
            Ok(cooked) => {
                *phase = Phase::HandedOver { held, cooked };
                Ok(())
            }
            Err(error) => {
                *phase = Phase::GivenBack;
                Err(Handover::Terminal(error))
            }
        }
    }

    /// Takes the terminal back from the program it was handed to: the attributes kept at the hand-over set (before raw
    /// mode is entered, so that raw mode remembers these and no leftover of the program's), the terminal scrubbed when
    /// the program parted [`Parting::Abrupt`]ly, raw mode on, what the terminal received meanwhile and nobody read
    /// thrown away, then the modes set again exactly as they were set (the first keyboard level only if it was
    /// pushed). The flush is before the modes' bytes, so an answer the terminal gives to them is read. The phase is
    /// then held, on the main screen.
    ///
    /// # Errors
    ///
    /// [`Handover::NotHandedOver`] when the terminal is held or given back (nothing is done);
    /// [`Handover::Terminal`] for a step's own error, after which the terminal is given back.
    pub(super) fn take_back(&self, parting: Parting) -> Result<(), Handover> {
        let mut phase = self.lock();
        let (held, cooked) = match &*phase {
            Phase::HandedOver { held, cooked } => (*held, cooked),
            Phase::Held(_) | Phase::GivenBack => return Err(Handover::NotHandedOver),
        };
        let taken = self
            .tty
            .restore(cooked)
            .and_then(|()| match parting {
                Parting::Clean => Ok(()),
                Parting::Abrupt => self.tty.write_all(scrub()),
            })
            .and_then(|()| self.tty.raw_on())
            .and_then(|()| self.tty.flush_input())
            .and_then(|()| self.tty.write_all(&setup(held.keys)))
            // The editor's return undid the saved title with the rest ([`Held::undo`]): it is saved again, and the chat
            // writes its title anew.
            .and_then(|()| {
                if held.title {
                    self.tty.write_all(title::PUSH)
                } else {
                    Ok(())
                }
            });
        match taken {
            Ok(()) => {
                *phase = Phase::Held(held);
                Ok(())
            }
            Err(error) => {
                *phase = Phase::GivenBack;
                // R4 reason: the first error is the one reported; the terminal is left as the shell expects, as far
                // as it can be.
                self.tty.write_all(&held.undo()).ok();
                self.tty.raw_off().ok();
                Err(Handover::Terminal(error))
            }
        }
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
