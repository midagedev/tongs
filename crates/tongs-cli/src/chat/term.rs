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
//!   It polls with a short timeout so it can be told to stop.
//! - **A terminal lent to the editor**, in this order. Out: the input thread is asked to park ([`Input::ask`]) and
//!   answers at its next checkpoint, where it first reads and drops everything the terminal had delivered and its reader
//!   had parsed, so it is never inside a read when the editor starts and what was typed up to then is dropped, by the
//!   order of the steps and not by when a key was typed; then the terminal is handed over ([`Terminal::hand_over`]): the
//!   modes are undone in the order a give back has them and raw mode is off, and the cooked attributes are kept. Back:
//!   the terminal is taken back first ([`Terminal::take_back`]): the attributes kept are set, a terminal an editor that
//!   was killed may have left in any mode is scrubbed, raw mode is on, what the terminal received meanwhile is thrown
//!   away, and the modes are set again once, in the order `take` has them; the input thread is resumed last
//!   ([`Input::resume`]), so every byte it reads from then on is the chat's, the terminal's answers to the modes
//!   included. The order is held by types: [`Terminal::hand_over`] asks for the proof [`Stopped`] that only the thread's
//!   answer makes, and [`Input::resume`] asks for the proof [`Back`] that only [`Terminal::take_back`] makes.

mod hold;

#[cfg(debug_assertions)]
use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode as TermKey, KeyEventKind, KeyModifiers};
use tokio::sync::{Notify, mpsc};
use tongs_tui::{Key, KeyCode, Keys, Mods, Msg};

#[cfg(test)]
pub(crate) use self::hold::given_back;
pub(crate) use self::hold::{Handover, Parting, is_given_back};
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
    pub(crate) fn hand_over(&mut self, _stopped: Stopped, last: &[u8]) -> Result<(), Handover> {
        self.shared.hand_over(last)
    }

    /// Takes the terminal back from the editor, which parted from it as `parting`: the attributes kept set (and the
    /// terminal scrubbed after an abrupt parting), raw mode on, the unread input thrown away, the modes set again.
    ///
    /// # Errors
    ///
    /// The terminal's own error, after which the terminal is given back. A terminal that was not handed over (the
    /// hand-over was refused) or is not held any more is the chat's already, and there is nothing to take back.
    pub(crate) fn take_back(&mut self, parting: Parting) -> io::Result<Back> {
        match self.shared.take_back(parting) {
            Ok(()) | Err(Handover::NotHandedOver | Handover::NotHeld | Handover::OnAltScreen) => {
                Ok(Back(()))
            }
            Err(Handover::Terminal(error)) => Err(error),
        }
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
    /// End.
    Stop,
}

/// The proof that the input thread is parked: made only when it answers a request to park, and asked for by
/// [`Terminal::hand_over`], so the terminal is never handed over while the thread may be reading it. It is spent by
/// the hand-over (it is neither `Copy` nor `Clone`): a proof kept from an earlier park says nothing of this one.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stopped(());

/// The proof that the terminal is the chat's again: made only by [`Terminal::take_back`], and asked for by
/// [`Input::resume`], so the thread never reads before the terminal is taken back.
#[derive(Debug)]
pub(crate) struct Back(());

/// Whether the thread answered a request to park.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Parked {
    /// It is waiting at its checkpoint: it is not in a read and will not start one until it is resumed. The proof is
    /// what the terminal's hand-over asks for.
    Yes(Stopped),
    /// It has ended (its reader failed or the loop's channel is gone): there is nothing to park.
    Ended,
}

/// The loop's word to the input thread and the thread's answer, under one lock so there is no gap between asking and
/// being answered where the thread could be reading: the thread answers only at its checkpoint ([`Gate::checkpoint`]),
/// and the loop is told by [`Gate::answered`] without waiting on it, so it goes on taking signals and messages while a
/// thread blocked inside a read (a sequence cut in two) has not answered.
struct Gate {
    turn: Mutex<Turn>,
    changed: Condvar,
    /// Kept for the loop: the thread parked or ended.
    answer: Notify,
}

impl Gate {
    fn new() -> Self {
        Self {
            turn: Mutex::new(Turn::Read),
            changed: Condvar::new(),
            answer: Notify::new(),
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

    /// The thread's checkpoint. A request to park is answered here: `drop_parsed` runs first (not under the lock: it reads
    /// the terminal), so that what the terminal had delivered up to the answer is dropped; then the answer is given and
    /// the request waited out. What is returned says what to do.
    fn checkpoint(&self, drop_parsed: impl Fn()) -> Checkpoint {
        loop {
            let turn = self.lock();
            match *turn {
                Turn::Read => return Checkpoint::Read,
                Turn::Stop => return Checkpoint::Stop,
                Turn::Asked => {
                    drop(turn);
                    drop_parsed();
                    let mut turn = self.lock();
                    // The loop may have withdrawn the request while the thread dropped what it had parsed.
                    if *turn == Turn::Asked {
                        *turn = Turn::Parked;
                        self.changed.notify_all();
                        self.answer.notify_one();
                    }
                    while *turn == Turn::Parked {
                        turn = self.wait(turn);
                    }
                }
                Turn::Parked => {
                    let _turn = self.wait(turn);
                }
            }
        }
    }

    /// Asks the thread to stop reading. It does not wait: [`Gate::answered`] is the answer.
    fn ask(&self) {
        let mut turn = self.lock();
        if *turn == Turn::Read {
            *turn = Turn::Asked;
            self.changed.notify_all();
        }
    }

    /// The thread's answer to the request, once it has given one.
    fn answer_now(&self) -> Option<Parked> {
        match *self.lock() {
            Turn::Parked => Some(Parked::Yes(Stopped(()))),
            Turn::Stop => Some(Parked::Ended),
            Turn::Read | Turn::Asked => None,
        }
    }

    /// Waits for the thread's answer to the request. Cancel safe: nothing is lost by dropping it, and a thread that
    /// answered before it is awaited is answered at once.
    async fn answered(&self) -> Parked {
        loop {
            if let Some(answer) = self.answer_now() {
                return answer;
            }
            self.answer.notified().await;
        }
    }

    /// Lets a thread that is parked, or has been asked to park and has not answered, read again.
    fn resume(&self) {
        let mut turn = self.lock();
        match *turn {
            Turn::Parked | Turn::Asked => {
                *turn = Turn::Read;
                self.changed.notify_all();
            }
            Turn::Read | Turn::Stop => {}
        }
    }

    /// Ends the thread, whether it reads or is parked, and wakes anyone waiting on it.
    fn stop(&self) {
        *self.lock() = Turn::Stop;
        self.changed.notify_all();
        self.answer.notify_one();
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
            // However the thread ended, a loop that waits for it to park is answered.
            own.stop();
        });
        Self {
            gate,
            thread: Some(thread),
        }
    }

    /// Asks the thread to stop reading, for the editor's time. It answers at its next checkpoint ([`Input::parked`]);
    /// what it read before is already sent.
    pub(crate) fn ask(&self) {
        self.gate.ask();
    }

    /// Waits for the thread's answer to [`Input::ask`]: [`Parked::Yes`] when it is at its checkpoint, having dropped
    /// everything the terminal had delivered; from then no key of the editor's is read by it. A thread blocked inside
    /// a read has not answered: this waits, and the loop that awaits it keeps serving everything else.
    pub(crate) async fn parked(&self) -> Parked {
        self.gate.answered().await
    }

    /// Lets the thread read again, the terminal being the chat's again ([`Terminal::take_back`]). What the terminal
    /// delivers from now is the chat's.
    pub(crate) fn resume(&self, _back: Back) {
        self.gate.resume();
    }

    /// Withdraws a request to park that was never acted on: the terminal was not handed over, so the thread, parked or
    /// not yet, reads again.
    pub(crate) fn withdraw(&self) {
        self.gate.resume();
    }

    /// Stops the thread. It is not waited for: it ends at its next checkpoint, one poll away, unless it is blocked
    /// inside the reader on half of an escape sequence the terminal cut in two (crossterm reads on until the sequence is
    /// whole), and then it ends with the next byte or with the process. A wait for that thread would keep a chat that a
    /// signal ended from ending.
    pub(crate) fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.gate.stop();
        // The handle is let go, not joined: the thread only reads and sends, and a panic in it has nothing to hand back.
        self.thread.take();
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
        match gate.checkpoint(drain) {
            Checkpoint::Stop => return,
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

/// Reads and drops every event the reader has parsed already or the terminal has delivered: what the person typed after
/// the key that asked for the editor, and the terminal's replies, are not the chat's. A reader that fails here fails
/// again at the next read, which reports it.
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
    // A terminal without the kitty protocol sends Shift-Tab as its own key, `BackTab`, and one that has it as Tab with
    // Shift held: the UI knows one form, Tab with Shift, and the former's Shift is held whether its bit came or not.
    let shifted = code == TermKey::BackTab;
    let code = match code {
        TermKey::Char(c) => KeyCode::Char(c),
        TermKey::Enter => KeyCode::Enter,
        TermKey::Tab | TermKey::BackTab => KeyCode::Tab,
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
        Modified::Known(mods) => Some(Key {
            code,
            mods: Mods {
                shift: mods.shift || shifted,
                ..mods
            },
        }),
        Modified::Unmodelled => None,
    }
}

#[cfg(test)]
mod tests;
