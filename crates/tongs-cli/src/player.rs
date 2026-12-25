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

#[derive(Debug)]
pub(crate) enum PlayError {
    Run {
        at: Place,
        error: RunError,
    },
    Output(io::Error),
    Lagged {
        dropped: u64,
    },
    CancelNotReached {
        at: ScriptLine,
        after: u32,
        seen: u32,
    },
    Task(JoinError),
    RunVanished {
        at: Place,
    },
    Incomplete(Incomplete),
}

struct Tally {
    after: Option<NonZeroU32>,
    seen: u32,
    fired: bool,
}

impl Tally {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lines {
    Stdout,
    Stderr,
}

pub(crate) struct Printer<'a> {
    pub(crate) out: &'a mut dyn Write,
    pub(crate) err: &'a mut dyn Write,
    pub(crate) show: bool,
    pub(crate) events: bool,
    lines: Lines,
    written: u32,
    mid_line: bool,
    stdout: Stdout,
}

impl<'a> Printer<'a> {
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
                cache_break,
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
                if !self.events
                    && let Some(cache_break) = cache_break
                {
                    writeln!(self.err, "{}", printed::inert(&cache_break.line(verdict)))
                        .and_then(|()| self.err.flush())
                        .map_err(PlayError::Output)?;
                }
            }
            Event::Lagged { dropped } => return Err(PlayError::Lagged { dropped: *dropped }),
            Event::RunStarted { .. }
            | Event::Noted { .. }
            | Event::Checked { .. }
            | Event::Hooked { .. }
            | Event::Received { .. }
            | Event::InboxRefused { .. }
            | Event::Posted { .. }
            | Event::TurnStarted { .. }
            | Event::BudgetLifted { .. }
            | Event::Waiting { .. }
            | Event::FirstToken { .. }
            | Event::CallStart { .. }
            | Event::CallArgs { .. }
            | Event::Slip { .. }
            | Event::RunEnded { .. }
            | Event::RunFailed { .. }
            | Event::JournalRepaired { .. }
            | Event::CallPlanned { .. }
            | Event::ApprovalRequested { .. }
            | Event::ApprovalDecided { .. }
            | Event::CallStarted { .. }
            | Event::CallFinished { .. }
            | Event::RepeatBlocked { .. }
            | Event::Branched { .. }
            | Event::HeadSwitched { .. }
            | Event::SummaryAgain { .. }
            | Event::Compacted { .. }
            | Event::CompactionStopped { .. }
            | Event::ImagesLetGo { .. }
            | Event::ContextCounted { .. }
            | Event::ContextOverflow { .. } => {}
        }
        Ok(())
    }
}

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
