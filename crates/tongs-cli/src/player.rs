//! Plays a parsed script on a session: each run is spawned beside a reader of the session's events, which writes the
//! outcome lines (and, when asked, the text and the event log) as the events come and fires the token of a run whose
//! script said `cancel N`.
//!
//! ```text
//!   script run ──▶ Session::prompt / resume_run (JoinSet task) ──▶ events ──▶ Printer ──▶ stdout / stderr
//!                         ▲                                                      │
//!                         └──────────── CancellationToken, after N deltas ───────┘
//! ```
//!
//! The run is a task beside the reader so the reader can fire the token while the run waits on the network, and both
//! share the runtime's one thread: a write to a full pipe blocks the run too. That is the backpressure (a consumer that
//! cannot keep up slows the run and loses nothing). The events are a bounded ring (design §12); a reader that falls
//! behind anyway reads [`Event::Lagged`], which ends the script by name: a line it dropped would be a turn the output
//! lacks.
//!
//! A script's runs are played to their ends and their outcome lines are the result. The one run of a prompt
//! (`tongs run -p`) is also checked for a whole answer ([`Incomplete`]), because its answer is what a caller saves.

mod whole;

use std::io::{self, Write};
use std::num::NonZeroU32;

use tokio::select;
use tokio::task::{JoinError, JoinSet};
use tongs_core::engine::CancellationToken;
use tongs_core::events::{Event, EventStream, Wait};
use tongs_core::run::{RunEnd, RunError, Session, UserInput};

pub(crate) use self::whole::Incomplete;
use crate::printed::{self, Stdout};
use crate::script::{Input, Place, Run, Script, ScriptLine};
use crate::{eventlog, lines};

/// Why a script stopped before its last run ended.
#[derive(Debug)]
pub(crate) enum PlayError {
    /// A run failed; `at` is where it came from.
    Run { at: Place, error: RunError },
    /// An output stream cannot be written.
    Output(io::Error),
    /// The reader fell behind and events were dropped.
    Lagged { dropped: u64 },
    /// A `cancel` whose count the answer never reached: the run ended first. Only a script line has a `cancel`, so this
    /// names the line.
    CancelNotReached {
        at: ScriptLine,
        after: u32,
        seen: u32,
    },
    /// The run's task panicked or was aborted.
    Task(JoinError),
    /// The run's task was not there to join.
    RunVanished { at: Place },
    /// The run of a prompt ended, and what it ended with is not a whole answer.
    Incomplete(Incomplete),
}

/// Counts the deltas of one run toward its `cancel N`.
struct Tally {
    after: Option<NonZeroU32>,
    seen: u32,
    fired: bool,
}

impl Tally {
    /// A text or reasoning delta arrived: fires `cancel` at the count, once.
    fn delta(&mut self, cancel: &CancellationToken) {
        self.seen = self.seen.saturating_add(1);
        if let Some(after) = self.after
            && self.seen >= after.get()
            && !self.fired
        {
            self.fired = true;
            cancel.cancel();
        }
    }
}

/// Which stream the outcome lines are written to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lines {
    /// Standard output: what a script's output is, one line a model turn.
    Stdout,
    /// Standard error: what a prompt's output is, so that standard output holds the answer alone.
    Stderr,
}

/// Where the output goes and what of it.
pub(crate) struct Printer<'a> {
    /// Standard output: the text with `show`, and the outcome lines when `lines` is [`Lines::Stdout`].
    pub(crate) out: &'a mut dyn Write,
    /// Standard error: the event log, with `events`, and the outcome lines when `lines` is [`Lines::Stderr`]. Each line of
    /// the log is written out for a terminal, on every stream ([`printed::stderr_json_line`]).
    pub(crate) err: &'a mut dyn Write,
    /// Whether the answer's text is written to `out` as it streams.
    pub(crate) show: bool,
    /// Whether every event is written to `err` as a JSON line.
    pub(crate) events: bool,
    /// The stream of the outcome lines.
    lines: Lines,
    /// The outcome lines written so far.
    written: u32,
    /// Whether the text written last did not end in a line end.
    mid_line: bool,
    /// Where `out` goes: on a terminal the model's text is written out for the screen.
    stdout: Stdout,
}

impl<'a> Printer<'a> {
    /// A printer for these streams that has written nothing.
    pub(crate) fn new(
        out: &'a mut dyn Write,
        err: &'a mut dyn Write,
        show: bool,
        events: bool,
        lines: Lines,
        stdout: Stdout,
    ) -> Self {
        Self {
            out,
            err,
            show,
            events,
            lines,
            written: 0,
            mid_line: false,
            stdout,
        }
    }

    /// Writes `line` and a line end to the event log, when it is on.
    pub(crate) fn log(&mut self, line: &str) -> Result<(), PlayError> {
        if self.events {
            writeln!(self.err, "{}", printed::stderr_json_line(line)).map_err(PlayError::Output)?;
        }
        Ok(())
    }

    fn event(
        &mut self,
        event: &Event,
        tally: &mut Tally,
        cancel: &CancellationToken,
    ) -> Result<(), PlayError> {
        if self.events {
            writeln!(
                self.err,
                "{}",
                printed::stderr_json_line(&eventlog::line(event))
            )
            .map_err(PlayError::Output)?;
        }
        match event {
            // The attempt that just failed had streamed part of the answer, and what is printed cannot be taken back: the
            // retried answer starts on a line of its own, and the `retry` event (`--events`) says where it began.
            Event::Waiting {
                wait: Wait::Retry { cause, .. },
                ..
            } if cause.discards() && self.mid_line => {
                writeln!(self.out).map_err(PlayError::Output)?;
                self.mid_line = false;
            }
            Event::TextDelta { text } => {
                tally.delta(cancel);
                if self.show {
                    self.mid_line = !text.ends_with('\n');
                    write!(self.out, "{}", self.stdout.text(text))
                        .and_then(|()| self.out.flush())
                        .map_err(PlayError::Output)?;
                }
            }
            Event::ThoughtDelta { .. } => tally.delta(cancel),
            Event::TurnEnded {
                usage,
                reread,
                verdict,
                end,
                ..
            } => {
                if self.mid_line {
                    writeln!(self.out).map_err(PlayError::Output)?;
                    self.mid_line = false;
                }
                self.written += 1;
                let line = lines::outcome(self.written, usage, *reread, verdict, end);
                let stream = match self.lines {
                    Lines::Stdout => &mut *self.out,
                    Lines::Stderr => &mut *self.err,
                };
                writeln!(stream, "{line}")
                    .and_then(|()| stream.flush())
                    .map_err(PlayError::Output)?;
            }
            Event::Lagged { dropped } => return Err(PlayError::Lagged { dropped: *dropped }),
            Event::RunStarted { .. }
            // A note is context the model reads; `tongs run -p` and `--script` write none, and `--events` shows one.
            | Event::Noted { .. }
            // `tongs run -p` and `--script` register no tools, so nothing is changed and no page is checked.
            | Event::Checked { .. }
            | Event::Hooked { .. }
            | Event::Received { .. }
            | Event::InboxRefused { .. }
            | Event::Posted { .. }
            | Event::TurnStarted { .. }
            | Event::Waiting { .. }
            | Event::FirstToken { .. }
            | Event::CallStart { .. }
            | Event::CallArgs { .. }
            | Event::Slip { .. }
            | Event::RunEnded { .. }
            | Event::RunFailed { .. }
            | Event::JournalRepaired { .. }
            // The line is one a model turn (design §11.2), so a call's own events print nothing; `--events` has
            // them (above). `tongs run -p` and `--script` register no tools, so none comes here; `tongs run PROMPT` has its own
            // output (`headless`).
            | Event::CallPlanned { .. }
            | Event::ApprovalRequested { .. }
            | Event::ApprovalDecided { .. }
            | Event::CallStarted { .. }
            | Event::CallFinished { .. }
            | Event::RepeatBlocked { .. }
            // Heads move between runs, and `tongs run` has no step that branches or switches; `--events` has them.
            | Event::Branched { .. }
            | Event::HeadSwitched { .. }
            // A compaction is the chat's `/compact`: `tongs run` never starts one, so none comes.
            | Event::SummaryAgain { .. }
            | Event::Compacted { .. }
            // A script's runs set no upkeep, so none compacts its own tool loop.
            | Event::CompactionStopped { .. } => {}
        }
        Ok(())
    }
}

/// Starts the run of a script line on `tasks`.
fn spawn(
    tasks: &mut JoinSet<Result<RunEnd, RunError>>,
    session: &Session,
    run: &Run,
    cancel: &CancellationToken,
) {
    let (session, cancel) = (session.clone(), cancel.clone());
    let fut: std::pin::Pin<Box<dyn Future<Output = Result<RunEnd, RunError>> + Send + 'static>> =
        match &run.input {
            Input::User(text) => {
                let input = UserInput::typed(text.clone());
                Box::pin(async move { session.prompt(input, cancel).await })
            }
            Input::Resume => Box::pin(async move { session.resume_run(cancel).await }),
        };
    tasks.spawn(fut);
}

/// One run, with its events read as it goes.
async fn play_run(
    session: &Session,
    events: &mut EventStream,
    run: &Run,
    printer: &mut Printer<'_>,
) -> Result<(), PlayError> {
    let cancel = CancellationToken::new();
    let mut tally = Tally {
        after: run.at.cancel_after(),
        seen: 0,
        fired: false,
    };
    let mut tasks = JoinSet::new();
    spawn(&mut tasks, session, run, &cancel);
    let mut open = true;
    let joined = loop {
        select! {
            biased;
            event = events.next(), if open => match event {
                Some(event) => printer.event(&event, &mut tally, &cancel)?,
                None => open = false,
            },
            joined = tasks.join_next() => break joined,
        }
    };
    // The run is over: what it sent before returning is still in the ring.
    while let Some(event) = events.try_next() {
        printer.event(&event, &mut tally, &cancel)?;
    }
    let end = joined
        .ok_or_else(|| PlayError::RunVanished { at: run.at.clone() })?
        .map_err(PlayError::Task)?
        .map_err(|error| PlayError::Run {
            at: run.at.clone(),
            error,
        })?;
    match &run.at {
        Place::Line(line) => match line.cancel_after {
            Some(after) if !tally.fired => Err(PlayError::CancelNotReached {
                at: ScriptLine::clone(line),
                after: after.get(),
                seen: tally.seen,
            }),
            Some(_) | None => Ok(()),
        },
        Place::Prompt => Incomplete::of_end(&end).map_err(PlayError::Incomplete),
    }
}

/// Plays every run of `script` on `session`, in order, stopping at the first that fails.
///
/// # Errors
///
/// The [`PlayError`] of the first run that fails, or of the first output that cannot be written.
pub(crate) async fn play(
    session: &Session,
    script: &Script,
    printer: &mut Printer<'_>,
) -> Result<(), PlayError> {
    let mut events = session.events();
    for run in &script.runs {
        play_run(session, &mut events, run, printer).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
