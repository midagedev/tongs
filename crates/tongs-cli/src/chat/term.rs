mod hold;
mod probe;

#[cfg(debug_assertions)]
use std::ffi::OsString;
use std::io::{self, IsTerminal};
#[cfg(unix)]
use std::os::fd::AsFd;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crossterm::event::{self, Event as TermEvent, KeyCode as TermKey, KeyEventKind, KeyModifiers};
#[cfg(unix)]
use rustix::event::{PollFd, PollFlags, Timespec, poll};
#[cfg(unix)]
use rustix::io::ioctl_fionread;
use tokio::sync::{Notify, mpsc};
use tongs_tui::{Key, KeyCode, Keys, Mods, Msg};

use crate::config::KeyboardProbe;

#[cfg(test)]
pub(crate) use self::hold::given_back;
pub(crate) use self::hold::{Handover, Parting, is_given_back};
use self::hold::{Previous, Real, Shared};

// PIN(2026-12-09): design value; a person does not notice 50 ms at exit, and the thread wakes 20 times a second at
// most while idle.
const POLL: Duration = Duration::from_millis(50);

pub(crate) fn is_terminal() -> bool {
    io::stdin().is_terminal() && io::stdout().is_terminal()
}

#[cfg(unix)]
pub(crate) fn size() -> io::Result<(u16, u16)> {
    let size = rustix::termios::tcgetwinsize(io::stdout())?;
    Ok((size.ws_col, size.ws_row))
}

#[cfg(not(unix))]
pub(crate) fn size() -> io::Result<(u16, u16)> {
    crossterm::terminal::size()
}

#[must_use = "hand start-up typeahead to Input::start so keys typed while starting are never lost"]
pub(crate) struct Typeahead(Vec<Msg>);

pub(crate) struct Terminal {
    shared: Arc<Shared<Real>>,
    keys: Keys,
    previous: Option<Previous>,
    #[cfg(debug_assertions)]
    seam: Seam,
}

impl Terminal {
    pub(crate) fn take(probe: KeyboardProbe) -> io::Result<(Self, Typeahead)> {
        let mut typeahead = Vec::new();
        let (shared, keys) = Shared::take(Real, |tty| probe::ask(tty, probe, &mut typeahead))?;
        let shared = Arc::new(shared);
        let previous = Some(hold::install(&shared));
        Ok((
            Self {
                shared,
                keys,
                previous,
                #[cfg(debug_assertions)]
                seam: Seam::default(),
            },
            Typeahead(typeahead),
        ))
    }

    pub(crate) const fn keys(&self) -> Keys {
        self.keys
    }

    #[cfg(debug_assertions)]
    pub(crate) fn arm(&mut self, seam: Seam) {
        self.seam = seam;
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        #[cfg(debug_assertions)]
        self.seam.before(bytes);
        self.shared.write(bytes)
    }

    pub(crate) fn hand_over(&mut self, _stopped: Stopped, last: &[u8]) -> Result<(), Handover> {
        self.shared.hand_over(last)
    }

    pub(crate) fn take_back(&mut self, parting: Parting) -> io::Result<Back> {
        match self.shared.take_back(parting) {
            Ok(()) | Err(Handover::NotHandedOver | Handover::NotHeld | Handover::OnAltScreen) => {
                Ok(Back(()))
            }
            Err(Handover::Terminal(error)) => Err(error),
        }
    }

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
        // WHY: a drop has no one to report to; the bytes and the mode change are each tried, and a terminal
        // that cannot take them is gone already. After a give back (or a panic hook's) this writes nothing.
        self.leave(&[]).ok();
    }
}

#[cfg(debug_assertions)]
pub(crate) const SEAM_VAR: &str = "TONGS_DEBUG_PANIC_AFTER";

#[cfg(debug_assertions)]
#[derive(Default)]
pub(crate) struct Seam {
    needle: Option<Vec<u8>>,
    armed: bool,
}

#[cfg(debug_assertions)]
impl Seam {
    pub(crate) fn new(value: Option<OsString>) -> Self {
        Self {
            needle: value.map(|text| text.as_encoded_bytes().to_vec()),
            armed: false,
        }
    }

    #[expect(
        clippy::panic,
        reason = "the seam exists to make the chat panic on the loop's thread, for the panic hook's pty test"
    )]
    fn before(&mut self, bytes: &[u8]) {
        let Some(needle) = &self.needle else {
            return;
        };
        if self.armed {
            self.armed = false;
            panic!("{SEAM_VAR}: the write after the one that carried the text"); // check-asserts: debug seam — the panic hook's pty test
        }
        self.armed =
            !needle.is_empty() && bytes.windows(needle.len()).any(|window| window == needle);
    }
}

#[derive(Debug)]
pub(crate) struct Stamped {
    pub(crate) message: Msg,
    pub(crate) at: Instant,
}

#[derive(Debug)]
pub(crate) enum Read {
    Event(Stamped),
    Closed,
    Error(io::Error),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Turn {
    Read,
    Asked,
    Parked,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Checkpoint {
    Read,
    Stop,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stopped(());

#[derive(Debug)]
pub(crate) struct Back(());

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Parked {
    Yes(Stopped),
    Ended,
}

struct Gate {
    turn: Mutex<Turn>,
    changed: Condvar,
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

    fn lock(&self) -> MutexGuard<'_, Turn> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait<'a>(&self, turn: MutexGuard<'a, Turn>) -> MutexGuard<'a, Turn> {
        self.changed
            .wait(turn)
            .unwrap_or_else(PoisonError::into_inner)
    }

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

    fn ask(&self) {
        let mut turn = self.lock();
        if *turn == Turn::Read {
            *turn = Turn::Asked;
            self.changed.notify_all();
        }
    }

    fn answer_now(&self) -> Option<Parked> {
        match *self.lock() {
            Turn::Parked => Some(Parked::Yes(Stopped(()))),
            Turn::Stop => Some(Parked::Ended),
            Turn::Read | Turn::Asked => None,
        }
    }

    async fn answered(&self) -> Parked {
        loop {
            if let Some(answer) = self.answer_now() {
                return answer;
            }
            self.answer.notified().await;
        }
    }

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

    fn stop(&self) {
        *self.lock() = Turn::Stop;
        self.changed.notify_all();
        self.answer.notify_one();
    }
}

pub(crate) struct Input {
    gate: Arc<Gate>,
    thread: Option<JoinHandle<()>>,
}

impl Input {
    pub(crate) fn start(sent: mpsc::Sender<Read>, typeahead: Typeahead) -> Self {
        let gate = Arc::new(Gate::new());
        let own = Arc::clone(&gate);
        let thread = std::thread::spawn(move || {
            read(&own, &sent, typeahead.0);
            own.stop();
        });
        Self {
            gate,
            thread: Some(thread),
        }
    }

    pub(crate) fn ask(&self) {
        self.gate.ask();
    }

    pub(crate) async fn parked(&self) -> Parked {
        self.gate.answered().await
    }

    pub(crate) fn resume(&self, _back: Back) {
        self.gate.resume();
    }

    pub(crate) fn withdraw(&self) {
        self.gate.resume();
    }

    pub(crate) fn stop(mut self) {
        self.halt();
    }

    fn halt(&mut self) {
        self.gate.stop();
        self.thread.take();
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        self.halt();
    }
}

#[cfg(unix)]
fn fd_ended(fd: impl AsFd) -> bool {
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    let zero = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    match poll(&mut fds, Some(&zero)) {
        Ok(0) | Err(_) => false,
        Ok(_) => {
            let revents = fds[0].revents();
            if revents.contains(PollFlags::NVAL) {
                return true;
            }
            if revents.intersects(PollFlags::HUP | PollFlags::ERR) {
                // WHY: bytes written just before hangup may still be queued; once none are left (or FIONREAD fails
                // with EIO on a dead PTY) the input side is gone.
                return !revents.contains(PollFlags::IN)
                    || matches!(ioctl_fionread(&fd), Ok(0) | Err(_));
            }
            false
        }
    }
}

#[cfg(unix)]
pub(crate) fn input_ended() -> bool {
    fd_ended(io::stdin())
}

#[cfg(not(unix))]
pub(crate) const fn input_ended() -> bool {
    false
}

fn read(gate: &Gate, sent: &mpsc::Sender<Read>, typeahead: Vec<Msg>) {
    for message in typeahead {
        match gate.checkpoint(drain) {
            Checkpoint::Stop => return,
            Checkpoint::Read => {}
        }
        let stamped = Read::Event(Stamped {
            message,
            at: Instant::now(),
        });
        if sent.blocking_send(stamped).is_err() {
            return;
        }
    }
    loop {
        match gate.checkpoint(drain) {
            Checkpoint::Stop => return,
            Checkpoint::Read => {}
        }
        if input_ended() {
            // WHY: crossterm's Unix poll loop ignores POLLHUP/EOF and spins at 100% CPU; tell the loop once and stop.
            drop(sent.blocking_send(Read::Closed));
            return;
        }
        let message = match event::poll(POLL) {
            Ok(false) => continue,
            Ok(true) => match event::read() {
                Ok(event) => convert(event).map(|message| {
                    Read::Event(Stamped {
                        message,
                        at: Instant::now(),
                    })
                }),
                Err(error) => Some(Read::Error(error)),
            },
            Err(error) => Some(Read::Error(error)),
        };
        let failed = matches!(message, Some(Read::Error(_)));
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

fn drain() {
    while !input_ended() && event::poll(Duration::ZERO).unwrap_or(false) {
        if event::read().is_err() {
            return;
        }
    }
}

fn convert(event: TermEvent) -> Option<Msg> {
    match event {
        TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
            convert_key(key.code, key.modifiers).map(Msg::Key)
        }
        TermEvent::Paste(text) => Some(Msg::Paste { text }),
        TermEvent::Resize(cols, rows) => {
            let (cols, rows) = size().unwrap_or((cols, rows));
            Some(Msg::Resize { cols, rows })
        }
        TermEvent::FocusGained => Some(Msg::Focus { focused: true }),
        TermEvent::FocusLost => Some(Msg::Focus { focused: false }),
        TermEvent::Key(_) | TermEvent::Mouse(_) => None,
    }
}

const MODELLED: KeyModifiers = KeyModifiers::SHIFT
    .union(KeyModifiers::CONTROL)
    .union(KeyModifiers::ALT);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Modified {
    Known(Mods),
    Unmodelled,
}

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
