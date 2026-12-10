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
//! - **A terminal lent to the editor** ([`Terminal::hand_over`], [`Terminal::take_back`]): the modes are undone in the
//!   order a give back has them and raw mode is off while the person's editor has the screen, and set again once, in
//!   the order `take` has them, when it is back. The input thread is parked first ([`Input::park_within`], answered by the
//!   thread at its next checkpoint, so it is never inside a read when the editor starts) and resumed last
//!   ([`Input::resume`]), after what the terminal received meanwhile was thrown away and what the thread itself had
//!   already parsed is dropped: bytes typed while the editor closes are not the chat's.

mod hold;

#[cfg(debug_assertions)]
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode as TermKey, KeyEventKind, KeyModifiers};
use tokio::sync::mpsc;
use tongs_tui::{Key, KeyCode, Keys, Mods, Msg};

#[cfg(test)]
pub(crate) use self::hold::given_back;
pub(crate) use self::hold::{Handover, is_given_back};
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
    /// How the terminal reports keys, as its answer at [`Terminal::take`] gave it.
    keys: Keys,
    /// The panic hook that was in place before the chat's, to be put back; `None` once it was.
    previous: Option<Previous>,
    /// The debug build's seam for the panic hook's tests.
    #[cfg(debug_assertions)]
    seam: Seam,
}

/// Asks the terminal on standard input and output whether it speaks the keyboard protocol, with crossterm 0.29's
/// `supports_keyboard_enhancement`. What that does, as read in the crate's source (`src/terminal/sys/unix.rs`,
/// `query_keyboard_enhancement_flags_raw`, and `src/event/read.rs`, `InternalEventReader::read`; read, not run against
/// a terminal that is silent):
///
/// - It writes `CSI ? u` and then `CSI c` (the primary device attributes) to `/dev/tty` when that can be written, and
///   else to standard output. It opens the device with `File::open`, which is read-only, so the write fails and the
///   query goes to standard output, the descriptor the chat draws on. The answers are read from standard input when
///   that is a terminal, which the chat requires of it.
/// - It waits up to 2 000 ms for the flags' answer and then returns an error (`Err`): a terminal that answers nothing
///   leaves a blank screen for two seconds at every start. Keys typed meanwhile stay in the reader's queue, in order,
///   and are read afterwards.
/// - Once the flags' answer is in, it reads the device attributes' answer with no time limit. A terminal that answered
///   the flags and never the device attributes would hold the chat here with no bound, in raw mode, where Ctrl-C is a
///   key byte and the signals the chat listens for (SIGINT, SIGTERM, SIGHUP) are only recorded until its loop starts.
///   No such terminal is known. A bounded query of the chat's own would close it, and the chat has none yet.
fn ask_the_terminal() -> io::Result<bool> {
    crossterm::terminal::supports_keyboard_enhancement()
}

impl Terminal {
    /// Takes the terminal: raw mode, the question whether it has the keyboard protocol ([`ask_the_terminal`]), then
    /// the UI's modes (and the protocol's first level, when it has it) and the panic hook.
    ///
    /// # Errors
    ///
    /// The terminal's error when raw mode or the first write fails; raw mode is off again by then.
    pub(crate) fn take() -> io::Result<Self> {
        let (shared, keys) = Shared::take(Real, |_| ask_the_terminal())?;
        let shared = Arc::new(shared);
        let previous = Some(hold::install(&shared));
        Ok(Self {
            shared,
            keys,
            previous,
            #[cfg(debug_assertions)]
            seam: Seam::default(),
        })
    }

    /// How the terminal reports keys: the answer it gave when it was taken, which the key help and the hint row's
    /// words follow.
    pub(crate) const fn keys(&self) -> Keys {
        self.keys
    }

    /// Arms the debug build's seam.
    #[cfg(debug_assertions)]
    pub(crate) fn arm(&mut self, seam: Seam) {
        self.seam = seam;
    }

    /// Writes `bytes` to the terminal in one write(2) (more only where the terminal takes less than it is given).
    ///
    /// # Errors
    ///
    /// The terminal's error when it cannot be written (it went away), or when a panic has already given the terminal
    /// back ([`is_given_back`]): nothing is drawn on a terminal that is cooked again.
    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(debug_assertions)]
        self.seam.before(bytes);
        self.shared.write(bytes)
    }

    /// Hands the terminal to the person's editor: `last` (the UI's erase of its region), the modes' undoing, raw mode
    /// off. Until [`Terminal::take_back`] nothing is drawn on it ([`Handover`]).
    ///
    /// # Errors
    ///
    /// [`Handover::NotHeld`] or [`Handover::OnAltScreen`] (nothing was done), or the terminal's own error, after which
    /// the terminal is given back.
    pub(crate) fn hand_over(&mut self, last: &[u8]) -> Result<(), Handover> {
        self.shared.hand_over(last)
    }

    /// Takes the terminal back from the editor: raw mode on, the unread input thrown away, the modes set again.
    ///
    /// # Errors
    ///
    /// [`Handover::NotHandedOver`] (nothing was done), or the terminal's own error, after which the terminal is given
    /// back.
    pub(crate) fn take_back(&mut self) -> Result<(), Handover> {
        self.shared.take_back()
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

/// The variable that arms the debug build's seam: the text whose write the panic follows.
#[cfg(debug_assertions)]
pub(crate) const SEAM_VAR: &str = "TONGS_DEBUG_PANIC_AFTER";

/// The debug build's seam for the pty test of the panic hook: while it holds text, the write after the first one that
/// carried it panics. A release build has no such code (the type, the field and the calls are all `cfg(debug_assertions)`),
/// so no flag or variable of a shipped binary does it. The variable is read where the command reads its environment
/// and handed in ([`Seam::new`]).
#[cfg(debug_assertions)]
#[derive(Default)]
pub(crate) struct Seam {
    /// The bytes whose write arms the seam; `None` when the variable is not set, and an empty text never matches.
    needle: Option<Vec<u8>>,
    /// A write has carried the needle.
    armed: bool,
}

#[cfg(debug_assertions)]
impl Seam {
    /// The seam the value of [`SEAM_VAR`] arms (`None`: unset, no seam).
    pub(crate) fn new(value: Option<OsString>) -> Self {
        Self {
            needle: value.map(|text| text.as_encoded_bytes().to_vec()),
            armed: false,
        }
    }

    // R2 bans the panicking macros in shipped code, and `tools/check-asserts.sh` holds that for every form of them. This
    // is code that exists only in a debug build, whose one job is to panic on the loop's thread when a test asks, so the
    // panic hook can be tested end to end in a pty: the script's named exemption (the marker on the line) allows it
    // inside an item that is `cfg(debug_assertions)`, and `#[expect]` is what clippy's `panic` lint asks for.
    #[expect(
        clippy::panic,
        reason = "the seam exists to make the chat panic on the loop's thread, for the panic hook's pty test"
    )]
    fn before(&mut self, bytes: &[u8]) {
        let Some(needle) = &self.needle else {
            return;
        };
        if self.armed {
            // Once: the seam is spent by the panic it makes.
            self.armed = false;
            panic!("{SEAM_VAR}: the write after the one that carried the text"); // check-asserts: debug seam — the panic hook's pty test
        }
        self.armed =
            !needle.is_empty() && bytes.windows(needle.len()).any(|window| window == needle);
    }
}

/// A message for the UI and the instant the input thread read it: the instant a key was typed, as far as the loop can
/// tell, however long the message waits for the loop.
#[derive(Debug)]
pub(crate) struct Stamped {
    /// The message.
    pub(crate) message: Msg,
    /// When the thread read it.
    pub(crate) at: Instant,
}

/// What the input thread sends: a message for the UI, or the error that ended the reading.
pub(crate) type Read = Result<Stamped, io::Error>;

/// What the loop wants of the input thread, which the thread answers at the top of each of its turns (its checkpoint).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    /// Read.
    Read,
    /// The loop asked the thread to stop reading, and the thread has not answered yet.
    Asked,
    /// The thread answered: it waits here, and reads nothing until it is resumed or stopped.
    Parked,
    /// End the thread.
    Stop,
}

/// What the thread does after its checkpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Checkpoint {
    /// Poll and read.
    Read,
    /// It was parked and is resumed: what it has parsed already is the editor's time's and is dropped, then it reads.
    Drain,
    /// End.
    Stop,
}

/// Whether the thread answered a request to park.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Parked {
    /// It is waiting at its checkpoint: it is not in a read and will not start one until it is resumed.
    Yes,
    /// It has ended (its reader failed or the loop's channel is gone): there is nothing to park.
    Ended,
}

/// The loop's word to the input thread and the thread's answer, under one lock so there is no gap between asking and
/// being answered where the thread could be reading: [`Gate::park_within`] answers only once the thread is at its checkpoint.
struct Gate {
    turn: Mutex<Turn>,
    changed: Condvar,
}

impl Gate {
    fn new() -> Self {
        Self {
            turn: Mutex::new(Turn::Read),
            changed: Condvar::new(),
        }
    }

    /// The word. A thread that panicked holding the lock left it consistent (nothing under it can panic), so a
    /// poisoned lock is taken as it is.
    fn lock(&self) -> MutexGuard<'_, Turn> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, turn: MutexGuard<'a, Turn>) -> MutexGuard<'a, Turn> {
        self.changed
            .wait(turn)
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The thread's checkpoint: a request to park is answered here and waited out; what is returned says what to do.
    fn checkpoint(&self) -> Checkpoint {
        let mut turn = self.lock();
        let mut was_parked = false;
        loop {
            match *turn {
                Turn::Read if was_parked => return Checkpoint::Drain,
                Turn::Read => return Checkpoint::Read,
                Turn::Stop => return Checkpoint::Stop,
                Turn::Asked => {
                    *turn = Turn::Parked;
                    was_parked = true;
                    self.changed.notify_all();
                }
                Turn::Parked => turn = self.wait(turn),
            }
        }
    }

    /// Asks the thread to stop reading and waits up to `wait` for its answer: `None` when it has not answered, which is
    /// a thread still inside its poll or blocked sending to a queue only the caller drains; ask again.
    fn park_within(&self, wait: Duration) -> Option<Parked> {
        let mut turn = self.lock();
        match *turn {
            Turn::Read => {
                *turn = Turn::Asked;
                self.changed.notify_all();
            }
            Turn::Parked => return Some(Parked::Yes),
            Turn::Asked => {}
            Turn::Stop => return Some(Parked::Ended),
        }
        let (turn, _) = self
            .changed
            .wait_timeout_while(turn, wait, |turn| *turn == Turn::Asked)
            .unwrap_or_else(PoisonError::into_inner);
        match *turn {
            Turn::Parked => Some(Parked::Yes),
            Turn::Stop => Some(Parked::Ended),
            Turn::Read | Turn::Asked => None,
        }
    }

    /// Lets a parked thread read again.
    fn resume(&self) {
        let mut turn = self.lock();
        if *turn == Turn::Parked {
            *turn = Turn::Read;
            self.changed.notify_all();
        }
    }

    /// Ends the thread, whether it reads or is parked, and wakes anyone waiting on it.
    fn stop(&self) {
        *self.lock() = Turn::Stop;
        self.changed.notify_all();
    }
}

/// The input thread: reads the terminal and sends what it read, until it is stopped or the reader is gone.
pub(crate) struct Input {
    gate: Arc<Gate>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    /// Starts reading into `sent`.
    pub(crate) fn start(sent: mpsc::Sender<Read>) -> Self {
        let gate = Arc::new(Gate::new());
        let own = Arc::clone(&gate);
        let thread = std::thread::spawn(move || {
            read(&own, &sent);
            // However the thread ended, a loop that asks it to park is answered.
            own.stop();
        });
        Self {
            gate,
            thread: Some(thread),
        }
    }

    /// Asks the thread to stop reading, for the editor's time, and waits up to `wait` for it to be waiting at its
    /// checkpoint: from then no key of the editor's is read by it. `None` is no answer yet. What it had read before is
    /// already sent.
    pub(crate) fn park_within(&self, wait: Duration) -> Option<Parked> {
        self.gate.park_within(wait)
    }

    /// Lets the parked thread read again. It first drops what its reader parsed before (the editor's time), then reads.
    pub(crate) fn resume(&self) {
        self.gate.resume();
    }

    /// Stops the thread and waits for it: at most one poll's wait.
    pub(crate) fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.gate.stop();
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

/// The thread's loop: checkpoint, poll, read, convert, send.
fn read(gate: &Gate, sent: &mpsc::Sender<Read>) {
    loop {
        match gate.checkpoint() {
            Checkpoint::Stop => return,
            Checkpoint::Drain => drain(),
            Checkpoint::Read => {}
        }
        let message = match event::poll(POLL) {
            Ok(false) => continue,
            Ok(true) => match event::read() {
                Ok(event) => convert(event).map(|message| {
                    Ok(Stamped {
                        message,
                        at: Instant::now(),
                    })
                }),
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

/// Reads and drops every event the reader has already parsed: what the person typed while the editor closed, and the
/// terminal's replies to it, are not the chat's. A reader that fails here fails again at the next read, which reports it.
fn drain() {
    while event::poll(Duration::ZERO).unwrap_or(false) {
        if event::read().is_err() {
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

/// The modifiers of a key the UI models: shift, control and alt.
const MODELLED: KeyModifiers = KeyModifiers::SHIFT
    .union(KeyModifiers::CONTROL)
    .union(KeyModifiers::ALT);

/// The modifiers a key carries, in the UI's words.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modified {
    /// Every modifier the key carries is one the UI names.
    Known(Mods),
    /// The key carries a modifier the UI has no name for (super, hyper, meta, or a bit crossterm names no better): the
    /// chord is none of the UI's, and a plain key is the one thing it is not (Cmd+J is not `j`).
    Unmodelled,
}

/// crossterm's modifiers in the UI's words: [`Modified::Known`] when every bit set is one of [`MODELLED`], else
/// [`Modified::Unmodelled`]. Decided over the bits, so a bit crossterm adds later is unmodelled until it is named
/// here. The lock keys are not modifiers: crossterm reports them in the event's state.
fn modified(modifiers: KeyModifiers) -> Modified {
    if modifiers.bits() & !MODELLED.bits() != 0 {
        return Modified::Unmodelled;
    }
    Modified::Known(Mods {
        shift: modifiers.contains(KeyModifiers::SHIFT),
        ctrl: modifiers.contains(KeyModifiers::CONTROL),
        alt: modifiers.contains(KeyModifiers::ALT),
    })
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
    match modified(modifiers) {
        Modified::Known(mods) => Some(Key { code, mods }),
        Modified::Unmodelled => None,
    }
}

#[cfg(test)]
mod tests;
