use std::fmt;
use std::io;
use std::mem;
use std::panic::{self, PanicHookInfo};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tongs_tui::{Keys, Surface, fresh_line, program_status, scrub, setup, teardown, title};

pub(super) trait Tty {
    type Cooked: Send;
    fn write_all(&self, bytes: &[u8]) -> io::Result<()>;
    fn raw_on(&self) -> io::Result<()>;
    fn raw_off(&self) -> io::Result<()>;
    fn flush_input(&self) -> io::Result<()>;
    fn cooked(&self) -> io::Result<Self::Cooked>;
    fn restore(&self, cooked: &Self::Cooked) -> io::Result<()>;
}

#[cfg(unix)]
pub(super) type Attributes = rustix::termios::Termios;
#[cfg(not(unix))]
pub(super) type Attributes = ();

pub(super) struct Real;

impl Tty for Real {
    type Cooked = Attributes;

    #[cfg(unix)]
    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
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

pub(super) fn keys_of(answer: io::Result<bool>) -> Keys {
    match answer.ok() {
        Some(true) => Keys::Disambiguated,
        Some(false) | None => Keys::Legacy,
    }
}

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

#[derive(Debug)]
struct GivenBack;

impl fmt::Display for GivenBack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the terminal was given back after a panic, and nothing more is drawn on it")
    }
}

impl std::error::Error for GivenBack {}

pub(crate) fn given_back() -> io::Error {
    io::Error::other(GivenBack)
}

pub(crate) fn is_given_back(error: &io::Error) -> bool {
    matches!(error.get_ref(), Some(inner) if inner.is::<GivenBack>())
}

#[derive(Debug)]
struct HandedOver;

impl fmt::Display for HandedOver {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the terminal is handed over to the editor, and nothing is drawn on it until it is taken back")
    }
}

impl std::error::Error for HandedOver {}

pub(crate) fn handed_over() -> io::Error {
    io::Error::other(HandedOver)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    keys: Keys,
    surface: Surface,
    title: bool,
    status: bool,
}

impl Held {
    fn undo(self) -> Vec<u8> {
        let mut bytes = self.surface.leave().to_vec();
        bytes.extend(teardown(self.keys));
        if self.title {
            bytes.extend_from_slice(title::POP);
        }
        if self.status {
            bytes.extend_from_slice(program_status::CLEAR);
        }
        bytes
    }
}

#[derive(Debug)]
enum Phase<C> {
    Held(Held),
    HandedOver { held: Held, cooked: C },
    GivenBack,
}

enum Undo<C> {
    Modes(Held),
    Lent(C),
    Done,
}

impl<C> Phase<C> {
    fn give_back(&mut self) -> Undo<C> {
        match mem::replace(self, Phase::GivenBack) {
            Phase::Held(held) => Undo::Modes(held),
            Phase::HandedOver { cooked, .. } => Undo::Lent(cooked),
            Phase::GivenBack => Undo::Done,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Parting {
    Clean,
    Abrupt,
}

#[derive(Debug)]
pub(crate) enum Handover {
    NotHeld,
    NotHandedOver,
    OnAltScreen,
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

pub(super) struct Shared<T: Tty> {
    phase: Mutex<Phase<T::Cooked>>,
    tty: T,
}

impl<T: Tty> Shared<T> {
    pub(super) fn take(
        tty: T,
        ask: impl FnOnce(&T) -> io::Result<bool>,
    ) -> io::Result<(Self, Keys)> {
        tty.raw_on()?;
        let keys = keys_of(ask(&tty));
        let shared = Self::new(tty, keys);
        if let Err(error) = shared.write(&setup(keys)) {
            // WHY: the first write's error is the one reported; the undoing is tried whatever it does.
            shared.give_back(&[], &[]).ok();
            return Err(error);
        }
        Ok((shared, keys))
    }

    pub(super) fn new(tty: T, keys: Keys) -> Self {
        Self {
            phase: Mutex::new(Phase::Held(Held {
                keys,
                surface: Surface::Main,
                title: false,
                status: false,
            })),
            tty,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Phase<T::Cooked>> {
        self.phase.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn write(&self, bytes: &[u8]) -> io::Result<()> {
        match &mut *self.lock() {
            Phase::Held(held) => {
                self.tty.write_all(bytes)?;
                held.surface = held.surface.after(bytes);
                held.title = title::saved_after(held.title, bytes);
                held.status = program_status::reported_after(held.status, bytes);
                Ok(())
            }
            Phase::HandedOver { .. } => Err(handed_over()),
            Phase::GivenBack => Err(given_back()),
        }
    }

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
        if undone.is_ok() {
            held.title = false;
            held.status = false;
        }
        let off = self.tty.raw_off();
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
            .and_then(|()| self.tty.write_all(&setup(held.keys)));
        match taken {
            Ok(()) => {
                *phase = Phase::Held(held);
                Ok(())
            }
            Err(error) => {
                *phase = Phase::GivenBack;
                // WHY: the first error is the one reported; the terminal is left as the shell expects, as far
                // as it can be.
                self.tty.write_all(&held.undo()).ok();
                self.tty.raw_off().ok();
                Err(Handover::Terminal(error))
            }
        }
    }
}

type Hook = dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static;

pub(super) struct Previous(Arc<Hook>);

impl Previous {
    pub(super) fn restore(self) {
        if std::thread::panicking() {
            return;
        }
        drop(panic::take_hook());
        let previous = self.0;
        panic::set_hook(Box::new(move |info| previous(info)));
    }
}

pub(super) fn install<T: Tty + Send + Sync + 'static>(shared: &Arc<Shared<T>>) -> Previous {
    let previous: Arc<Hook> = Arc::from(panic::take_hook());
    let hook = Previous(Arc::clone(&previous));
    let shared = Arc::clone(shared);
    panic::set_hook(Box::new(move |info| {
        // WHY: a hook has no one to report to, and the message the previous hook prints is the report; each step
        // of the undoing is tried whatever an earlier one did.
        shared.give_back(&[], fresh_line()).ok();
        previous(info);
    }));
    hook
}

#[cfg(test)]
mod tests;
