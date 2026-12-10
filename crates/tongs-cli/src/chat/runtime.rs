//! The chat's loop: the one place with the terminal, the clock and the run's task. It waits on whichever comes first
//! (a signal, a key, a core event, the approver's question, the run's end, a frame or tick falling due), hands it to
//! the [`Controller`], carries out the actions it returns and draws at most one frame a turn of the loop.
//!
//! ```text
//!   input thread ──Msg──▶┐                         ┌─▶ Session::prompt / resume_run (JoinSet task, its token)
//!   session events ─────▶│                         ├─▶ Session::branch / switch (JoinSet task)
//!   approver's asks ────▶├─▶ Controller ─actions──▶┼─▶ Session::tree + prices (JoinSet blocking task)
//!   tasks' ends ────────▶│     (no I/O)            ├─▶ the saved sessions read, one opened (JoinSet task)
//!   signals, timers ────▶┘                         └─▶ bytes ─▶ Terminal (one write a frame)
//! ```
//!
//! A session opened from the list takes the open one's place: the loop reads its events from then on, and the one it
//! left is dropped with its lock (nothing of it is out: the list opens only then).
//!
//! The run is a task beside the loop on the runtime's one thread: the loop reads its events as they come and fires
//! its token, and nothing the loop does waits on the network. Every event the run sent before its future returned is
//! read before its end is handled, so the last row is on screen before the turn is called over. A run that has not
//! ended [`QUIT_GRACE`] after its token fired is dropped by its own task ([`with_grace`]), so its end is the run's and
//! no other task's, and nothing else the loop sees moves that grace. A move out when the chat is quit gets the same
//! grace from the quit. The loop's task set ([`Tasks`]) has no way to abort a task: each ends by itself.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::select;
use tokio::sync::mpsc;
use tokio::time::sleep;
use tongs_core::engine::{CancellationToken, EngineId};
use tongs_core::events::EventStream;
use tongs_core::ids::SessionId;
use tongs_core::journal::JournalError;
use tongs_core::run::{Harness, RunEnd, RunError, Session, SessionError, UserInput};
use tongs_core::store::{DirStore, Store as _};
use tongs_core::workfolder::WorkFolder;
use tongs_tui::{Config, Mono};

use self::tasks::Tasks;
use super::ChatError;
use super::approver::Ask;
use super::controller::{Action, Controller, Finish, Opening};
use super::listing::{Listing, listing};
use super::map::Now;
use super::restore::{self, Replay};
use super::term::{Input, Read, Terminal};
use super::tree::{Moved, Refreshed, elsewhere, one_state, refreshed};
use crate::exit::Exit;

/// How long a run whose token fired (a stop, a quit) may take to end before its future is dropped (the journal is
/// repaired at the next open, design §6.2).
// PIN(2026-12-09): design value: a running command's group gets the executor's 2 s grace before its kill, and the
// cancel's `partial` entry is one synced write; 5 s covers both with room.
const QUIT_GRACE: Duration = Duration::from_secs(5);

/// How many terminal messages may wait for the loop: the input thread blocks when the loop falls this far behind.
// PIN(2026-12-09): design value; a paste is one message, so 256 is seconds of the fastest typing.
const INPUT_QUEUE: usize = 256;

/// The chat's two clocks: the UI's, counted from `base` at the loop's start, and the wall clock.
struct Clock {
    start: Instant,
    base: Mono,
}

impl Clock {
    fn now(&self) -> Now {
        let elapsed = u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX);
        Now {
            mono: Mono(self.base.0.saturating_add(elapsed)),
            unix: unix_now(),
        }
    }
}

/// Milliseconds since the epoch by the wall clock.
fn unix_now() -> u64 {
    // R4 reason: a wall clock before the epoch is a broken machine; its waits are then stamped as at the epoch.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The saved sessions: what lists them and opens one.
#[derive(Clone)]
pub(crate) struct Saved {
    /// The harness the chat's sessions are opened through.
    pub(crate) harness: Harness,
    /// The journals' store.
    pub(crate) store: Arc<DirStore>,
    /// The chat's engine, which the list's prices are against.
    pub(crate) engine: EngineId,
    /// The folders a reopened session's tools are granted.
    pub(crate) work: WorkFolder,
}

impl Saved {
    /// Every saved session but `current`, each read once, as the list shows them; `sent` as [`listing`] takes it.
    ///
    /// # Errors
    ///
    /// [`SessionError::Journal`] when the store cannot list its sessions or the engine's facts cannot be read; a
    /// journal that cannot be read is counted, not an error.
    async fn list(
        &self,
        current: SessionId,
        sent: Option<SessionId>,
    ) -> Result<Listing, SessionError> {
        let facts = self.harness.facts(&self.engine).await?;
        let ids = self.store.list().await.map_err(JournalError::from)?;
        let mut read = Vec::with_capacity(ids.len());
        for id in ids.into_iter().filter(|id| *id != current) {
            read.push((id, self.harness.view_session(&id).await));
        }
        Ok(listing(read, sent, &self.engine, &facts, unix_now()))
    }
}

/// Opens session `id` with `work`'s folders granted, and the transcript it replays: the same for `--session` and for a
/// session chosen in the list.
///
/// # Errors
///
/// What [`Harness::open_session_with`] refuses: [`SessionError::Locked`] while another client has it open, its
/// journal's errors.
pub(crate) async fn open(
    harness: &Harness,
    id: SessionId,
    work: WorkFolder,
) -> Result<(Session, Replay), SessionError> {
    let session = harness.open_session_with(&id, work).await?;
    let replay = restore::replay(session.tree()?.tree());
    Ok((session, replay))
}

/// What the loop runs on.
pub(crate) struct Live {
    /// The session the prompts run in.
    pub(crate) session: Session,
    /// The approver's questions.
    pub(crate) asks: mpsc::Receiver<Ask>,
    /// The UI's size, theme, colours and motion.
    pub(crate) config: Config,
    /// What the chat opens with.
    pub(crate) opening: Opening,
    /// The saved sessions, for the list.
    pub(crate) saved: Saved,
}

/// A task's end.
enum Done {
    /// A run's.
    Run(Finish<Result<RunEnd, RunError>>),
    /// A move's: it returned, or was dropped at the end of its grace after a quit.
    Move(Finish<Result<(), SessionError>>),
    /// A refresh's.
    Refresh(Result<Refreshed, SessionError>),
    /// The list's read.
    Listed(Result<Listing, SessionError>),
    /// An opening's: the session and its transcript.
    Opened(Result<(Session, Replay), SessionError>),
}

/// Reads the tree and its prices, and what the screen gets from them (a blocking task: prices walk the journal);
/// without `held`, every floor is gone. The two reads are one state of the journal or the read is refused busy
/// ([`one_state`]): a run that starts between them, or starts and ends, is one named outcome, as a run met by either
/// read is.
fn refresh(
    session: &Session,
    moved: Option<&Moved>,
    card: bool,
    held: bool,
) -> Result<Refreshed, SessionError> {
    let view = session.tree()?;
    let mut prices = session.prices()?;
    one_state(&view, &session.tree()?)?;
    if !held {
        for (_, price) in &mut prices {
            *price = elsewhere(*price);
        }
    }
    Ok(refreshed(&view, &prices, moved, card))
}

/// The signals that end the chat, each with its exit.
#[cfg(unix)]
struct Signals {
    interrupt: tokio::signal::unix::Signal,
    terminate: tokio::signal::unix::Signal,
    hangup: tokio::signal::unix::Signal,
}

#[cfg(unix)]
impl Signals {
    fn new() -> Result<Self, ChatError> {
        use tokio::signal::unix::{SignalKind, signal};
        let listen = |kind| signal(kind).map_err(ChatError::Signals);
        Ok(Self {
            interrupt: listen(SignalKind::interrupt())?,
            terminate: listen(SignalKind::terminate())?,
            hangup: listen(SignalKind::hangup())?,
        })
    }

    /// The exit of the next signal. Cancel safe: a signal that arrives while this is not awaited is kept for the next.
    async fn next(&mut self) -> Exit {
        select! {
            _ = self.interrupt.recv() => Exit::Interrupted,
            _ = self.terminate.recv() => Exit::Terminated,
            _ = self.hangup.recv() => Exit::HungUp,
        }
    }
}

/// The signal that ends the chat where there are no Unix signals: Ctrl-C (or Ctrl-Break) at the console.
#[cfg(not(unix))]
struct Signals;

#[cfg(not(unix))]
impl Signals {
    #[expect(
        clippy::unnecessary_wraps,
        reason = "the same signature as the Unix listener, which can fail"
    )]
    fn new() -> Result<Self, ChatError> {
        Ok(Self)
    }

    async fn next(&mut self) -> Exit {
        match tokio::signal::ctrl_c().await {
            Ok(()) => Exit::Interrupted,
            // No console to listen on: no signal will ever come.
            Err(_) => std::future::pending().await,
        }
    }
}

/// The run or the move `work`: its result, or [`Finish::Dropped`] once `given_up` resolves first ([`given_up`]: its
/// grace after its token fired is over). When both are ready at once the work's end wins: what it returned is kept.
///
/// # Cancel safety
///
/// Dropped, the work's future is dropped with it, as at the end of its grace: the next open repairs the journal.
async fn graced<T>(work: impl Future<Output = T>, given_up: impl Future<Output = ()>) -> Finish<T> {
    select! {
        biased;
        result = work => Finish::Returned(result),
        () = given_up => Finish::Dropped,
    }
}

/// Resolves once `fired` has (the run's token fired) and then the grace `grace` builds at that moment has: the grace
/// is built only after the fire, so it starts there and nothing else the loop sees moves it.
async fn given_up<F: Future<Output = ()>>(
    fired: impl Future<Output = ()>,
    grace: impl FnOnce() -> F,
) {
    fired.await;
    grace().await;
}

/// The run or the move `work` whose token is `fired`, given [`QUIT_GRACE`] once the token fires (a run's stop or
/// quit, a move's quit).
async fn with_grace<T>(work: impl Future<Output = T>, fired: CancellationToken) -> Finish<T> {
    graced(
        work,
        given_up(fired.cancelled_owned(), || sleep(QUIT_GRACE)),
    )
    .await
}

/// Whether the approver can still ask.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Asks {
    /// Its sender is alive.
    Open,
    /// Every sender is gone: no question will come.
    Closed,
}

/// Reads every event already in the ring into the controller.
fn drain(events: &mut EventStream, controller: &mut Controller, clock: &Clock) {
    while let Some(event) = events.try_next() {
        controller.core(&event, clock.now());
    }
}

/// Runs the chat until it is quit or a signal ends it; the terminal is given back on every way out. Returns the
/// session open at the end (one chosen in the list may have taken the first's place) and how the chat ended.
///
/// # Errors
///
/// [`ChatError::Terminal`] when the terminal cannot be taken, written or given back; [`ChatError::Input`] when it
/// cannot be read; [`ChatError::Signals`]; [`ChatError::Task`] when a run's task failed inside.
///
/// # Cancel safety
///
/// Not meant to be dropped: `main` blocks on it. Dropped, the terminal and the input thread are given back by their
/// guards and a run's future is dropped with its task set (the journal is repaired at the next open).
pub(crate) async fn run(live: Live) -> (SessionId, Result<Exit, ChatError>) {
    let Live {
        mut session,
        mut asks,
        config,
        opening,
        saved,
    } = live;
    let exit = chat(&mut session, &mut asks, config, opening, &saved).await;
    (session.id(), exit)
}

/// The loop of [`run`], on `session` until one chosen in the list takes its place.
async fn chat(
    session: &mut Session,
    asks: &mut mpsc::Receiver<Ask>,
    config: Config,
    opening: Opening,
    saved: &Saved,
) -> Result<Exit, ChatError> {
    let clock = Clock {
        start: Instant::now(),
        base: Mono(0),
    };
    let mut controller = Controller::new(config);
    controller.open(opening);
    let mut signals = Signals::new()?;
    let mut events = session.events();
    let mut terminal = Terminal::take().map_err(ChatError::Terminal)?;
    let (sent, mut keys) = mpsc::channel::<Read>(INPUT_QUEUE);
    let input = Input::start(sent);
    let mut tasks = Tasks::new();
    let mut asking = Asks::Open;
    let ended = loop {
        // First in the pass, so what the controller asked before the first wake (the tree's first read, and with it a
        // reopened session's card) does not wait for a key.
        if let Err(error) = act(&mut controller, &mut terminal, &mut tasks, session, saved) {
            break Err(error);
        }
        let now = clock.now();
        controller.clock(now.mono);
        if let Some(bytes) = controller.frame(now.mono)
            && let Err(error) = terminal.write(&bytes)
        {
            break Err(ChatError::Terminal(error));
        }
        if let Some(exit) = controller.ending() {
            break Ok(exit);
        }
        let wait = controller.wait(now.mono).map(Duration::from_millis);
        select! {
            biased;
            exit = signals.next() => controller.signal(exit),
            read = keys.recv() => match read {
                Some(Ok(message)) => controller.input(message),
                Some(Err(error)) => break Err(ChatError::Input(error)),
                None => break Err(ChatError::Input(std::io::Error::other("the input thread ended"))),
            },
            event = events.next() => {
                if let Some(event) = event {
                    controller.core(&event, now);
                    drain(&mut events, &mut controller, &clock);
                }
            },
            ask = asks.recv(), if asking == Asks::Open => match ask {
                Some(ask) => controller.ask(ask),
                None => asking = Asks::Closed,
            },
            joined = tasks.join_next(), if !tasks.is_empty() => {
                // The core sends a move's `Branched` or `HeadSwitched` before the move returns, so this drain hands it
                // to the controller before `move_done` reads it.
                drain(&mut events, &mut controller, &clock);
                match joined {
                    Some(Ok(Done::Run(finish))) => controller.run_done(finish),
                    Some(Ok(Done::Move(Finish::Returned(result)))) => controller.move_done(result),
                    Some(Ok(Done::Move(Finish::Dropped))) => controller.move_dropped(),
                    Some(Ok(Done::Refresh(result))) => controller.refreshed(result),
                    Some(Ok(Done::Listed(result))) => controller.listed(result),
                    Some(Ok(Done::Opened(result))) => controller.opened(result.map(|(opened, replay)| {
                        *session = opened;
                        events = session.events();
                        (session.id(), replay)
                    })),
                    // Nothing aborts a task while the loop runs: a join error is a task that failed inside.
                    Some(Err(error)) => break Err(ChatError::Task(error)),
                    None => {}
                }
            },
            () = sleep(wait.unwrap_or_default()), if wait.is_some() => {},
        }
    };
    let last = controller.finish();
    let given = terminal.give_back(&last).map_err(ChatError::Terminal);
    // Closed first, so the input thread is never left blocked on a full queue while it is joined.
    keys.close();
    input.stop();
    let exit = ended?;
    given?;
    Ok(exit)
}

/// Carries out the controller's actions.
fn act(
    controller: &mut Controller,
    terminal: &mut Terminal,
    tasks: &mut Tasks,
    session: &Session,
    saved: &Saved,
) -> Result<(), ChatError> {
    for action in controller.actions() {
        let session = session.clone();
        match action {
            Action::Prompt { text, cancel } => {
                tasks.spawn(async move {
                    let run = session.prompt(UserInput::typed(text), cancel.clone());
                    Done::Run(with_grace(run, cancel).await)
                });
            }
            Action::Resume { cancel } => {
                tasks.spawn(async move {
                    let run = session.resume_run(cancel.clone());
                    Done::Run(with_grace(run, cancel).await)
                });
            }
            Action::Branch { at, name, leave } => {
                tasks.spawn(async move {
                    Done::Move(with_grace(session.branch(at, name), leave).await)
                });
            }
            Action::Switch { head, leave } => {
                tasks.spawn(
                    async move { Done::Move(with_grace(session.switch(&head), leave).await) },
                );
            }
            Action::Refresh { moved, card, held } => {
                tasks.spawn_blocking(move || {
                    Done::Refresh(refresh(&session, moved.as_ref(), card, held))
                });
            }
            Action::List { current, sent } => {
                let saved = saved.clone();
                tasks.spawn(async move { Done::Listed(saved.list(current, sent).await) });
            }
            Action::Open { session: id } => {
                let saved = saved.clone();
                tasks.spawn(async move {
                    Done::Opened(open(&saved.harness, id, saved.work.clone()).await)
                });
            }
            Action::Bytes(bytes) => terminal.write(&bytes).map_err(ChatError::Terminal)?,
        }
    }
    Ok(())
}

mod tasks;
#[cfg(test)]
mod tests;
