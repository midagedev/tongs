//! Whether the run of a one-shot prompt (`tongs run -p`) gave a whole answer. The answer's text goes to stdout as it
//! streams, so a caller that saves it (`> answer.txt`) and reads the exit code needs the code to say whether what it
//! saved is the model's whole answer: only a turn the model ended by itself (finish reason `stop`), with text, is.
//!
//! A script's runs are not checked: a script measures, and its outcome lines, whatever they end with, are its result.

use std::fmt;

use tongs_core::engine::{Answer, FINISH_STOP};
use tongs_core::entry::{Entry, EntryBody, Reask};
use tongs_core::run::{Limits, RunEnd, Stop};

use crate::exit::Exit;

/// Why the run of a prompt ended without a whole answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Incomplete {
    /// The run stopped before the model ended its turn: [`Stop::Length`] is an answer the length limit cut, the others
    /// a limit of the run or its token.
    Stopped(Stop),
    /// The model ended its turn with a finish reason that is not `stop` (`content_filter`, a server's own word), or
    /// with none.
    Finish(Option<String>),
    /// The model ended its turn with `stop`, no text and no call ([`Answer::held_nothing`]), and the run did not ask
    /// again: it had no turn left, or the request was the retry of an unreadable call.
    Empty,
    /// The model ended its turn with nothing twice: the run asked once more after a note, and the answer to that was
    /// empty too.
    EmptyTwice,
    /// The run ended its turn with no answer of the model to read; the run's own record says there is one, so this is
    /// a defect in tongs.
    NoAnswer,
    /// `--output-schema`: the final answer did not conform to the schema, even after one bounded repair turn.
    SchemaMismatch(String),
}

impl Incomplete {
    /// The check of a finished run: `Ok` for a whole answer.
    ///
    /// # Errors
    ///
    /// The [`Incomplete`] that says why what the run ended with is not a whole answer.
    pub(crate) fn of_end(end: &RunEnd) -> Result<(), Self> {
        let whole = Self::of(end.stop, answer_of(&end.last));
        if let Err(Self::Empty) = whole
            && let EntryBody::Empty(empty) = &end.last.body
            && empty.reask == Reask::Twice
        {
            return Err(Self::EmptyTwice);
        }
        whole
    }

    /// The check of a run that stopped as `stop` says, with `answer` its last entry's answer, when that entry has one.
    pub(crate) fn of(stop: Stop, answer: Option<&Answer>) -> Result<(), Self> {
        match (stop, answer) {
            (Stop::EndTurn, Some(answer)) => match answer.finish.as_deref() {
                _ if answer.held_nothing() => Err(Self::Empty),
                Some(FINISH_STOP) => Ok(()),
                finish => Err(Self::Finish(finish.map(str::to_owned))),
            },
            (Stop::EndTurn, None) => Err(Self::NoAnswer),
            (
                Stop::Length
                | Stop::TurnLimit
                | Stop::SlipLimit
                | Stop::RepeatLimit
                | Stop::Cancelled
                // A run compacts between its rounds and goes on, so no run `tongs run` plays ends so; were it to, it is no
                // answer.
                | Stop::Compacted,
                _,
            ) => Err(Self::Stopped(stop)),
        }
    }

    /// The name a script can match on.
    pub(crate) const fn name(&self) -> &'static str {
        match self {
            Self::Stopped(_) | Self::Finish(_) | Self::Empty | Self::EmptyTwice => {
                "incomplete_answer"
            }
            Self::SchemaMismatch(_) => "schema_mismatch",
            Self::NoAnswer => "internal",
        }
    }

    /// The exit code: an answer that is not whole is its own code; a run with no answer to read is a defect.
    pub(crate) const fn exit(&self) -> Exit {
        match self {
            Self::Stopped(_)
            | Self::Finish(_)
            | Self::Empty
            | Self::EmptyTwice
            | Self::SchemaMismatch(_) => Exit::Incomplete,
            Self::NoAnswer => Exit::Internal,
        }
    }
}

/// The answer an entry holds, when it is the model's answer to a turn.
fn answer_of(entry: &Entry) -> Option<&Answer> {
    match &entry.body {
        EntryBody::Assistant(assistant) => Some(&assistant.answer),
        EntryBody::Empty(empty) => Some(&empty.answer),
        EntryBody::Header(_)
        | EntryBody::User(_)
        | EntryBody::Command(_)
        | EntryBody::Note(_)
        | EntryBody::Hook(_)
        | EntryBody::Cut(_)
        | EntryBody::Tool(_)
        | EntryBody::Partial(_)
        | EntryBody::Refused(_)
        | EntryBody::Head(_)
        | EntryBody::Started(_)
        | EntryBody::Fact(_)
        | EntryBody::Engine(_)
        | EntryBody::Inbox(_)
        | EntryBody::Todo(_)
        | EntryBody::HookEffect(_)
        | EntryBody::Policy(_) => None,
    }
}

impl fmt::Display for Incomplete {
    /// `<name>: <what> — <next step>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: ", self.name())?;
        match self {
            Self::Stopped(Stop::Length) => f.write_str(
                "the answer was cut by the length limit (finish reason `length`), and what arrived is on stdout — ask for a shorter answer, or raise the server's limit on new tokens",
            ),
            Self::Stopped(Stop::TurnLimit) => write!(
                f,
                "the run stopped at `turn_limit`, the bound on its turns (`--max-turns`, {} unless given), before the model ended its turn, and the session is saved up to there — raise --max-turns, or `tongs run -c PROMPT` goes on from it",
                Limits::default().turns
            ),
            Self::Stopped(Stop::SlipLimit) => write!(
                f,
                "the run stopped at `slip_limit` ({} turns in a row with no usable tool call) before the model ended its turn, and the session is saved up to there — `tongs run -c PROMPT` (or `--session ID`) goes on from it",
                Limits::default().slips
            ),
            Self::Stopped(Stop::RepeatLimit) => f.write_str(
                "the run stopped at `repeat_limit` (the model repeated a tool call whose result it already had) before the model ended its turn, and the session is saved up to there — `tongs run -c PROMPT` (or `--session ID`) goes on from it",
            ),
            Self::Stopped(stop @ (Stop::EndTurn | Stop::Cancelled | Stop::Compacted)) => write!(
                f,
                "the run stopped at `{}` before the model ended its turn, and what arrived is on stdout — run the prompt again",
                stop.name()
            ),
            Self::Finish(Some(finish)) => write!(
                f,
                "the model ended its turn with the finish reason `{finish}`, not `{FINISH_STOP}`, and what arrived is on stdout — read the server's log for why, or ask again"
            ),
            Self::Finish(None) => f.write_str(
                "the model ended its turn with no finish reason, and what arrived is on stdout — read the server's log for why, or ask again",
            ),
            Self::Empty => f.write_str(
                "the model ended its turn with no text — ask again, or check the model and the server's chat template",
            ),
            Self::EmptyTwice => f.write_str(
                "the model ended its turn with no text twice: tongs asked it once more and the second answer was empty too — ask again, or check the model and the server's chat template",
            ),
            Self::NoAnswer => f.write_str(
                "the run ended with no answer of the model to read — this is a defect in tongs; report it",
            ),
            Self::SchemaMismatch(detail) => write!(
                f,
                "{detail} — adjust the prompt or schema passed to --output-schema and run again"
            ),
        }
    }
}

impl std::error::Error for Incomplete {}

#[cfg(test)]
mod tests;
