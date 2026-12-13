//! The wire client's words into the engine contract's (design §4.1): its answer, its counts, its deltas and each of its
//! errors, one to one. The two layers name the same things alike, so nothing is decided here: a value moves from one
//! type to its twin, and a match that has to name every variant of the source is how a new one cannot be forgotten.

use crate::engine::openai as wire;
use crate::engine::{
    Answer, Call, CallId, Completion, Delta, EngineError, ModelName, RetryAfter, ServerError, Sink,
    ToolName,
};
use crate::outcome::{Reused, Usage};
use crate::speed::{Micros, Pace, Prefill, Told};
use crate::units::{Millis, Tokens, UnixMillis};

/// A finished answer with its counts.
pub(super) fn completion(done: wire::Completion) -> Completion {
    let reused = match done.reused {
        wire::Reused::Reported { prompt, cached } => Reused::Reported {
            prompt: tokens(prompt),
            cached: tokens(cached),
        },
        wire::Reused::NotReported => Reused::NotReported,
    };
    Completion {
        answer: answer(done.answer),
        usage: Usage {
            reused,
            completion: done.completion.map(tokens),
        },
        cache_refused: done.cache_refused,
        told: told(done.timed),
        model: done.model.map(ModelName::new),
    }
}

/// What the server timed, as the speed types read it: a phase with no tokens, or neither a rate nor a time, is no
/// measurement and is absent.
fn told(timed: wire::Timed) -> Told {
    let pace = |figures: wire::Figures| {
        Pace::reported(
            figures.tokens.map(tokens),
            figures.micros.map(Micros::new),
            figures.milli_per_second,
        )
    };
    Told {
        prefill: pace(timed.prompt).map(Prefill),
        decode: pace(timed.predicted),
    }
}

/// An answer, or as much of one as arrived: the strings move, none is copied or rewritten (R24). `tongs doctor`'s
/// questions replay the answers they get through this one function, so they are the bytes a session's journal holds.
pub(crate) fn answer(arrived: wire::Answer) -> Answer {
    Answer {
        text: arrived.text,
        reasoning: arrived.reasoning,
        calls: arrived
            .calls
            .into_iter()
            .map(|call| Call {
                id: CallId::new(call.id),
                name: ToolName::new(call.name),
                arguments: call.arguments,
            })
            .collect(),
        finish: arrived.finish,
    }
}

fn tokens(count: wire::Tokens) -> Tokens {
    Tokens::new(count.get())
}

fn millis(span: wire::Millis) -> Millis {
    Millis::new(span.get())
}

/// A `Retry-After` in the form the server wrote it.
fn retry_hint(hint: wire::RetryAfter) -> RetryAfter {
    match hint {
        wire::RetryAfter::Delay(delay) => RetryAfter::Delay(millis(delay)),
        wire::RetryAfter::At(instant) => RetryAfter::At(UnixMillis::new(instant.get())),
    }
}

fn server_error(error: wire::ServerError) -> ServerError {
    ServerError {
        kind: error.kind,
        code: error.code,
        message: error.message,
    }
}

/// A wire failure as the engine contract's error. Every variant of [`wire::OpenAiError`] is named: there is no arm for
/// the rest, so a variant added to the wire layer fails the build here until it has its own.
///
/// `StreamCut`'s cause (`why`) is not carried: the contract's variant has no field for it.
pub(super) fn error(failure: wire::OpenAiError) -> EngineError {
    match failure {
        wire::OpenAiError::Connect { url, detail } => EngineError::Connect { url, detail },
        wire::OpenAiError::Http {
            status,
            error,
            retry_after,
        } => EngineError::Http {
            status,
            error: server_error(error),
            retry_after: retry_after.map(retry_hint),
        },
        wire::OpenAiError::StreamError { error, partial } => EngineError::StreamError {
            error: server_error(error),
            partial: Box::new(answer(partial)),
        },
        wire::OpenAiError::StreamCut { partial, why: _ } => EngineError::StreamCut {
            partial: Box::new(answer(partial)),
        },
        wire::OpenAiError::FirstTokenTimeout { waited } => EngineError::FirstTokenTimeout {
            waited: millis(waited),
        },
        wire::OpenAiError::Malformed { what, partial } => EngineError::Malformed {
            what,
            partial: Box::new(answer(partial)),
        },
    }
}

/// Hands the wire client's deltas to the contract's sink as they come.
pub(super) struct Relay<'a> {
    /// Where the deltas go.
    pub(super) sink: &'a mut (dyn Sink + Send),
}

impl wire::Sink for Relay<'_> {
    fn delta(&mut self, delta: wire::Delta<'_>) {
        self.sink.delta(match delta {
            wire::Delta::Text(text) => Delta::Text(text),
            wire::Delta::Reasoning(text) => Delta::Reasoning(text),
            wire::Delta::CallStart { index, id, name } => Delta::CallStart { index, id, name },
            wire::Delta::CallArgs { index, piece } => Delta::CallArgs { index, piece },
        });
    }

    fn heard(&mut self) {
        self.sink.heard();
    }
}

#[cfg(test)]
mod tests;
