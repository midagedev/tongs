//! The terminal `tongs chat` draws on: taken into raw mode with the UI's modes on, and given back on every way out.
//!
//! - **One owner of the modes.** [`Terminal::take`] turns raw mode and the UI's modes (bracketed paste, focus reports,
//!   and the keyboard protocol when the terminal answers that it has it) on; [`Terminal::give_back`] writes the UI's
//!   last bytes and the modes' undoing, and turns raw mode off. If the guard is dropped without that (an error
//!   returned through `?`, an unwinding panic), its `Drop` gives the terminal back all the same, so a shell is never
//!   left raw.
//! - **A panic gives the terminal back before it speaks.** `take` puts a panic hook in place that leaves the alternate
//!   screen if the UI is on it, undoes the modes, leaves raw mode and moves to a clean row, and only then calls the
//!   hook that was there, which prints the message into a cooked terminal. The terminal's state is one value
//!   ([`hold`]) that the loop, the drop and the hook share; whoever gives the terminal back first writes the undoing,
//!   and nobody after writes it again.
//! - **A frame is one write(2).** Bytes go to the terminal's descriptor directly, never through standard output's
//!   line buffer, which would cut a frame at its last line break.
//! - **The size is standard output's.** crossterm asks `/dev/tty` first, which is the controlling terminal; the chat
//!   draws on standard output, so its size is read there.
//! - **Input on its own thread**, which only reads, converts and sends ([`Input`]): a slow frame never delays a key.
//!   It polls with a short timeout so it can be told to stop and be joined.

mod hold;

use std::io::{self, IsTerminal};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::{self, Event as TermEvent, KeyCode as TermKey, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc;
use tongs_tui::{Key, KeyCode, Keys, Mods, Msg, setup};

use self::hold::{Previous, Real, Shared};

/// How long the input thread waits for input before it looks at its stop flag: the longest a quit waits for it.
// PIN(2026-12-09): design value; a person does not notice 50 ms at exit, and the thread wakes 20 times a second at
// most while idle.
const POLL: Duration = Duration::from_millis(50);

/// Whether standard input and standard output are both terminals: the chat reads keys from one and draws on the
/// other.
pub(crate) fn is_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

/// The size of the terminal on standard output, columns then rows.
///
/// # Errors
///
/// The system's error when standard output is not a terminal or its size cannot be read.
#[cfg(unix)]
pub(crate) fn size() -> io::Result<(u16, u16)> {
    let size = rustix::termios::tcgetwinsize(io::stdout())?;
    Ok((size.ws_col, size.ws_row))
}

/// The size of the terminal, columns then rows.
///
/// # Errors
///
/// The system's error when the size cannot be read.
#[cfg(not(unix))]
pub(crate) fn size() -> io::Result<(u16, u16)> {
    crossterm::terminal::size()
}

/// The terminal while the chat holds it.
pub(crate) struct Terminal {
    shared: Arc<Shared<Real>>,
    /// The panic hook that was in place before the chat's, to be put back; `None` once it was.
    previous: Option<Previous>,
    /// The debug build's seam for the panic hook's tests.
    #[cfg(debug_assertions)]
    seam: Seam,
}

/// Asks the terminal whether it speaks the keyboard protocol: `CSI ? u` and then the primary device attributes query
/// `CSI c`, which every terminal answers, so the wait ends with an answer. A terminal that answers the second only
/// has no protocol. crossterm sends the pair and reads the reply from the same queue the input thread reads, so a key
/// the person typed meanwhile stays in that queue, in order, for the input thread to take.
fn probe() -> Keys {
    match crossterm::terminal::supports_keyboard_enhancement() {
        Ok(true) => Keys::Disambiguated,
        // `Ok(false)` is a terminal that answered the device attributes query and no flags. `Err` is R4's reason:
        // crossterm waits two seconds for that answer, and a terminal that gives none (or a tty that cannot be asked)
        // is one the chat cannot tell apart from one without the protocol; its keys are then the legacy ones the chat
        // has always read, so it loses nothing it had, and its key help names only what works there.
        Ok(false) | Err(_) => Keys::Legacy,
    }
}

impl Terminal {
    /// Takes the terminal: raw mode, the question whether it has the keyboard protocol, then the UI's modes (and the
    /// protocol's first level, when it has it) and the panic hook.
    ///
    /// # Errors
    ///
    /// The terminal's error when raw mode or the first write fails; raw mode is off again by then.
    pub(crate) fn take() -> io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        let keys = probe();
        let mut terminal = Self {
            shared: Arc::new(Shared::new(Real, keys)),
            previous: None,
            #[cfg(debug_assertions)]
            seam: Seam::read(),
        };
        terminal.write(&setup(keys))?;
        terminal.previous = Some(hold::install(&terminal.shared));
        Ok(terminal)
    }

    /// Writes `bytes` to the terminal in one write(2) (more only where the terminal takes less than it is given).
    ///
    /// # Errors
    ///
    /// The terminal's error when it cannot be written (it went away), or when a panic has already given the terminal
    /// back: nothing is drawn on a terminal that is cooked again.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(debug_assertions)]
        self.seam.before(bytes);
        self.shared.write(bytes)
    }

    /// Gives the terminal back: `last` (the UI's last frame and its end), the modes' undoing, raw mode off.
    ///
    /// # Errors
    ///
    /// The first error of the writes or of leaving raw mode; every step is tried whatever an earlier one did.
    pub(crate) fn give_back(mut self, last: &[u8]) -> io::Result<()> {
        self.leave(last)
    }

    fn leave(&mut self, last: &[u8]) -> io::Result<()> {
        let given = self.shared.give_back(last, &[]);
        if let Some(previous) = self.previous.take() {
            previous.restore();
        }
        given
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        // R4 reason: a drop has no one to report to; the bytes and the mode change are each tried, and a terminal
        // that cannot take them is gone already. After a give back (or a panic hook's) this writes nothing.
        self.leave(&[]).ok();
    }
}

/// The debug build's seam for the pty test of the panic hook: while `$TONGS_DEBUG_PANIC_AFTER` names text, the write
/// after the first one that carried it panics. A release build has no such code, so no flag of the product does it.
#[cfg(debug_assertions)]
struct Seam {
    /// The bytes whose write arms the seam; `None` when the variable is not set, and an empty text never matches.
    needle: Option<Vec<u8>>,
    /// A write has carried the needle.
    armed: bool,
}

#[cfg(debug_assertions)]
impl Seam {
    #[expect(
        clippy::disallowed_methods,
        reason = "R18: the debug-build seam of the panic hook's pty test reads its one variable here, once"
    )]
    fn read() -> Self {
        Self {
            needle: std::env::var_os("TONGS_DEBUG_PANIC_AFTER")
                .map(|text| text.as_encoded_bytes().to_vec()),
            armed: false,
        }
    }

    // R2 bans the panicking macros in shipped code, and `tools/check-asserts.sh` holds that for every form of them. This
    // is code that exists only in a debug build, whose one job is to panic on the loop's thread when a test asks, so the
    // panic hook can be tested end to end in a pty. It raises the panic with `panic_any`, which that grep does not
    // match, under the `#[expect]` clippy's `panic` lint asks for. The exception is this function and no other, and a
    // release build has none of it.
    #[expect(
        clippy::panic,
        reason = "the seam exists to make the chat panic on the loop's thread, for the panic hook's pty test"
    )]
    fn before(&mut self, bytes: &[u8]) {
        let Some(needle) = &self.needle else {
            return;
        };
        if self.armed {
            std::panic::panic_any(String::from(
                "TONGS_DEBUG_PANIC_AFTER: the write after the one that carried the text",
            ));
        }
        self.armed =
            !needle.is_empty() && bytes.windows(needle.len()).any(|window| window == needle);
    }
}

/// What the input thread sends: a message for the UI, or the error that ended the reading.
pub(crate) type Read = Result<Msg, io::Error>;

/// The input thread: reads the terminal and sends what it read, until it is stopped or the reader is gone.
pub(crate) struct Input {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    /// Starts reading into `sent`.
    pub(crate) fn start(sent: mpsc::Sender<Read>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::spawn(move || read(&flag, &sent));
        Self {
            stop,
            thread: Some(thread),
        }
    }

    /// Stops the thread and waits for it: at most one poll's wait.
    pub(crate) fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            // R4 reason: the thread only reads and sends; a panic in it has nothing to hand back here.
            thread.join().ok();
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.halt();
    }
}

/// The thread's loop: poll, read, convert, send.
fn read(stop: &AtomicBool, sent: &mpsc::Sender<Read>) {
    while !stop.load(Ordering::Relaxed) {
        let message = match event::poll(POLL) {
            Ok(false) => continue,
            Ok(true) => match event::read() {
                Ok(event) => convert(event).map(Ok),
                Err(error) => Some(Err(error)),
            },
            Err(error) => Some(Err(error)),
        };
        let failed = matches!(message, Some(Err(_)));
        if let Some(message) = message
            && sent.blocking_send(message).is_err()
        {
            return;
        }
        if failed {
            return;
        }
    }
}

/// A terminal event in the UI's words; `None` for what the UI does not take (a key release, the mouse).
fn convert(event: TermEvent) -> Option<Msg> {
    match event {
        TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
            convert_key(key.code, key.modifiers).map(Msg::Key)
        }
        TermEvent::Paste(text) => Some(Msg::Paste { text }),
        // crossterm reads the new size from /dev/tty; the size that counts is standard output's.
        TermEvent::Resize(cols, rows) => {
            let (cols, rows) = size().unwrap_or((cols, rows));
            Some(Msg::Resize { cols, rows })
        }
        TermEvent::FocusGained => Some(Msg::Focus { focused: true }),
        TermEvent::FocusLost => Some(Msg::Focus { focused: false }),
        TermEvent::Key(_) | TermEvent::Mouse(_) => None,
    }
}

#[expect(
    clippy::wildcard_enum_match_arm,
    reason = "crossterm has a key for every function and media key; the chat takes the dozen the UI knows"
)]
fn convert_key(code: TermKey, modifiers: KeyModifiers) -> Option<Key> {
    let code = match code {
        TermKey::Char(c) => KeyCode::Char(c),
        TermKey::Enter => KeyCode::Enter,
        TermKey::Tab => KeyCode::Tab,
        TermKey::Backspace => KeyCode::Backspace,
        TermKey::Delete => KeyCode::Delete,
        TermKey::Left => KeyCode::Left,
        TermKey::Right => KeyCode::Right,
        TermKey::Up => KeyCode::Up,
        TermKey::Down => KeyCode::Down,
        TermKey::Home => KeyCode::Home,
        TermKey::End => KeyCode::End,
        TermKey::PageUp => KeyCode::PageUp,
        TermKey::PageDown => KeyCode::PageDown,
        TermKey::Esc => KeyCode::Esc,
        _ => return None,
    };
    let mods = Mods {
        shift: modifiers.contains(KeyModifiers::SHIFT),
        ctrl: modifiers.contains(KeyModifiers::CONTROL),
        alt: modifiers.contains(KeyModifiers::ALT),
    };
    Some(Key { code, mods })
}

#[cfg(test)]
mod tests;
