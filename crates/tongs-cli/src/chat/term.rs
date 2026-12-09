//! The terminal `tongs chat` draws on: taken into raw mode with the UI's modes on, and given back on every way out.
//!
//! - **One owner of the modes.** [`Terminal::take`] turns raw mode and the UI's modes (bracketed paste, focus reports)
//!   on; [`Terminal::give_back`] writes the UI's last bytes and the modes' undoing, and turns raw mode off. If the
//!   guard is dropped without that (an error returned through `?`, an unwinding panic), its `Drop` gives the terminal
//!   back all the same, so a shell is never left raw.
//! - **The size is standard output's.** crossterm asks `/dev/tty` first, which is the controlling terminal; the chat
//!   draws on standard output, so its size is read there.
//! - **Input on its own thread**, which only reads, converts and sends ([`Input`]): a slow frame never delays a key.
//!   It polls with a short timeout so it can be told to stop and be joined.

use std::io::{self, IsTerminal, Stdout, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossterm::event::{self, Event as TermEvent, KeyCode as TermKey, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc;
use tongs_tui::{Key, KeyCode, Mods, Msg, setup, teardown};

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
    out: Stdout,
    /// Whether the modes are still on (cleared by [`Terminal::give_back`]).
    held: bool,
}

impl Terminal {
    /// Takes the terminal: raw mode, then the UI's modes.
    ///
    /// # Errors
    ///
    /// The terminal's error when raw mode or the first write fails; raw mode is off again by then.
    pub(crate) fn take() -> io::Result<Self> {
        crossterm::terminal::enable_raw_mode()?;
        let mut terminal = Self {
            out: io::stdout(),
            held: true,
        };
        terminal.write(&setup())?;
        Ok(terminal)
    }

    /// Writes `bytes` and flushes them: one write a frame.
    ///
    /// # Errors
    ///
    /// The terminal's error when it cannot be written (it went away).
    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        let mut out = self.out.lock();
        out.write_all(bytes)?;
        out.flush()
    }

    /// Gives the terminal back: `last` (the UI's last frame and its end), the modes' undoing, raw mode off.
    ///
    /// # Errors
    ///
    /// The first error of the writes or of leaving raw mode; every step is tried whatever an earlier one did.
    pub(crate) fn give_back(mut self, last: &[u8]) -> io::Result<()> {
        self.held = false;
        let wrote = self.write(last);
        let undone = self.write(&teardown());
        let cooked = crossterm::terminal::disable_raw_mode();
        wrote.and(undone).and(cooked)
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if self.held {
            // R4 reason: a drop has no one to report to; the bytes and the mode change are each tried, and a terminal
            // that cannot take them is gone already.
            self.write(&teardown()).ok();
            crossterm::terminal::disable_raw_mode().ok();
        }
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
