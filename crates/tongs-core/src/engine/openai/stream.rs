//! From response bytes to typed deltas: the SSE events of a chat stream read into an [`Answer`], the counts and the
//! error cases of design §4.1 "Reading the answer".
//!
//! Two layers. [`Machine`] has no I/O: it takes byte chunks, calls the sink, and says when the stream is over; every
//! byte-level case (a boundary inside an event, a cut, an error event) is tested on it directly. [`ChatStream`] is the
//! shell that reads chunks from a response body and feeds the machine. Its [`Phase`] says which of three things holds:
//! the machine is still reading, the answer is whole and the body's closing bytes are awaited, or a result has gone out.
//! Only the first phase owns a machine, so a machine that has said it is over cannot be fed again.

use std::ops::ControlFlow;
use std::time::Duration;

use tokio::time::timeout;

use super::answer::{
    Answer, Call, Completion, Delta, Figures, Report, Reused, Sink, Timed, TimingsReport,
};
use super::chunk::{Choice, Chunk, DeltaBody, Text, Timings, ToolFragment, Usage};
use super::error::{OpenAiError, ServerError, chain, snippet, text_of};
use super::sse::{Event, OnEvent, SseDecoder, TooLong};
use super::transport::ResponseBody;
use super::units::Tokens;

/// Characters of an offending event quoted in a [`OpenAiError::Malformed`].
// PIN(2026-12-09): design value; enough to see which field is wrong in a chat chunk, short enough for one line.
const QUOTE_CHARS: usize = 120;

/// The payload that ends a stream.
const DONE: &[u8] = b"[DONE]";

/// How the stream failed, before it is given the answer so far.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    /// An `error` event.
    Server(ServerError),
    /// The body ended, or broke, before both a finish reason and `[DONE]` arrived.
    Cut(String),
    /// Bytes that are not the protocol.
    Malformed(String),
}

/// What an event or a chunk of bytes did to the stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    /// More is expected.
    More,
    /// `[DONE]` arrived after a finish reason: the answer is complete.
    Done,
}

/// How an event came to be dispatched, which decides what an event that does not parse means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// A blank line closed it: the server meant it to be whole, so bytes that do not parse are not the protocol.
    Blank,
    /// The end of the body closed it: bytes that do not parse are an event cut in half.
    EndOfBody,
}

/// The stream's state without its I/O.
#[derive(Debug, Default)]
pub(crate) struct Machine {
    decoder: SseDecoder,
    receiver: Receiver,
}

/// What the events add up to: the answer, the position of each call, and the last counts seen.
#[derive(Debug, Default)]
struct Receiver {
    answer: Answer,
    /// The server's `index` of each call in `answer.calls`, in the same order: [`Receiver::open_call`] adds to both and
    /// nothing else does, and every read of the two goes through a `zip`, so a call has its index or is not read.
    call_indices: Vec<u32>,
    usage: Option<Usage>,
    timings: Option<Timings>,
    /// The `model` of the first chunk that names one: what the server says it answered with.
    model: Option<String>,
}

/// What the read loop hands the machine next.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Input<'a> {
    /// The next bytes of the body.
    Chunk(&'a [u8]),
    /// The body ended cleanly.
    End,
    /// The body broke: a reset, or a chunked body that never closed. The text is the cause.
    Broken(&'a str),
}

impl Machine {
    /// Takes the next input, handing each delta in it to `sink`. Returns the finished answer once `[DONE]` has followed
    /// a finish reason, `None` while more is expected.
    ///
    /// # Errors
    ///
    /// The [`Fault`] an event raised, [`Fault::Malformed`] for a line longer than the decoder allows, and
    /// [`Fault::Cut`] when the body ended or broke before both a finish reason and `[DONE]`. After a result other than
    /// `Ok(None)` the machine must not be fed again.
    pub(crate) fn step<S: Sink + ?Sized>(
        &mut self,
        input: Input<'_>,
        sink: &mut S,
    ) -> Result<Option<Completion>, Fault> {
        let flow = match input {
            Input::Chunk(chunk) => {
                // The one place a read of the body is told to the sink: before its events, which may be nothing but a
                // comment, an empty delta or a usage chunk, and still say the connection is alive.
                sink.heard();
                self.events(sink, Ending::Blank, |decoder, on_event| {
                    decoder.feed(chunk, on_event)
                })?
            }
            Input::End => match self.events(sink, Ending::EndOfBody, SseDecoder::finish)? {
                Flow::Done => Flow::Done,
                Flow::More if self.receiver.answer.finish.is_some() => {
                    return Err(Fault::Cut(
                        "the body ended after the finish reason but before [DONE]".to_owned(),
                    ));
                }
                Flow::More => {
                    return Err(Fault::Cut(
                        "the body ended with neither a finish reason nor [DONE]".to_owned(),
                    ));
                }
            },
            Input::Broken(cause) => {
                return Err(Fault::Cut(format!(
                    "the connection broke mid-stream: {cause}"
                )));
            }
        };
        match flow {
            Flow::More => Ok(None),
            Flow::Done => self.completion().map(Some),
        }
    }

    /// Runs the decoder over `run`'s input and reads each event it yields.
    fn events<S: Sink + ?Sized>(
        &mut self,
        sink: &mut S,
        ending: Ending,
        run: impl FnOnce(&mut SseDecoder, &mut OnEvent<'_>) -> Result<(), TooLong>,
    ) -> Result<Flow, Fault> {
        let Self { decoder, receiver } = self;
        let mut outcome = Ok(Flow::More);
        run(
            decoder,
            &mut |event| match receiver.event(event, ending, sink) {
                Ok(Flow::More) => ControlFlow::Continue(()),
                other => {
                    outcome = other;
                    ControlFlow::Break(())
                }
            },
        )
        .map_err(|too_long| Fault::Malformed(too_long.to_string()))?;
        outcome
    }

    /// The answer so far.
    pub(crate) fn partial(&self) -> &Answer {
        &self.receiver.answer
    }

    /// Moves the answer out, leaving an empty one.
    pub(crate) fn take_partial(&mut self) -> Answer {
        std::mem::take(&mut self.receiver.answer)
    }

    /// The finished answer with its counts.
    fn completion(&mut self) -> Result<Completion, Fault> {
        let (reused, completion) =
            counts(self.receiver.usage.as_ref(), self.receiver.timings.as_ref())?;
        let cache_refused = self
            .receiver
            .timings
            .as_ref()
            .and_then(|timings| timings.cache_refused.as_ref())
            .filter(|value| !value.is_null())
            .map(text_of);
        let timed = self
            .receiver
            .timings
            .as_ref()
            .map(timed)
            .unwrap_or_default();
        let report = report_of(self.receiver.usage.as_ref(), self.receiver.timings.as_ref());
        Ok(Completion {
            answer: self.take_partial(),
            reused,
            completion,
            cache_refused,
            timed,
            report,
            model: self.receiver.model.take(),
        })
    }
}

impl Receiver {
    /// One event: `[DONE]`, an `error` object, or a chunk.
    fn event<S: Sink + ?Sized>(
        &mut self,
        event: Event<'_>,
        ending: Ending,
        sink: &mut S,
    ) -> Result<Flow, Fault> {
        if event.data.trim_ascii() == DONE {
            return if self.answer.finish.is_some() {
                Ok(Flow::Done)
            } else {
                Err(Fault::Cut(
                    "[DONE] arrived before a finish reason".to_owned(),
                ))
            };
        }
        let chunk: Chunk<'_> = match serde_json::from_slice(event.data) {
            Ok(chunk) => chunk,
            Err(source) => {
                return Err(match ending {
                    Ending::EndOfBody => {
                        Fault::Cut(format!("the body ended inside an event ({source})"))
                    }
                    Ending::Blank => Fault::Malformed(format!(
                        "an event is not a chat chunk ({source}): {}",
                        snippet(event.data, QUOTE_CHARS)
                    )),
                });
            }
        };
        if let Some(error) = chunk.error.as_ref().filter(|error| !error.is_null()) {
            return Err(Fault::Server(ServerError::of_value(error)));
        }
        // The first name a chunk gives is the answer's: a server sends the same one on every chunk.
        if self.model.is_none()
            && let Some(model) = chunk.model.filter(|model| !model.0.is_empty())
        {
            self.model = Some(model.0.into_owned());
        }
        if let Some(choice) = chunk.choice {
            self.choice(choice, sink)?;
        }
        // A `null` usage on a chunk leaves the one before it; the last chunk that has counts has the final ones.
        if chunk.usage.is_some() {
            self.usage = chunk.usage;
        }
        if chunk.timings.is_some() {
            self.timings = chunk.timings;
        }
        Ok(Flow::More)
    }

    /// The first choice of a chunk: its delta, then its finish reason.
    fn choice<S: Sink + ?Sized>(&mut self, choice: Choice<'_>, sink: &mut S) -> Result<(), Fault> {
        if let Some(delta) = choice.delta {
            self.delta(delta, sink)?;
        }
        if let Some(reason) = choice.finish_reason {
            self.answer.finish = Some(reason.0.into_owned());
        }
        Ok(())
    }

    /// One delta: reasoning, text, then call fragments, each empty piece skipped.
    fn delta<S: Sink + ?Sized>(&mut self, delta: DeltaBody<'_>, sink: &mut S) -> Result<(), Fault> {
        // Both spellings in one delta would be one piece said twice: the design's own name wins when it has text.
        let reasoning = [delta.reasoning_content.as_ref(), delta.reasoning.as_ref()]
            .into_iter()
            .find_map(piece);
        if let Some(piece) = reasoning {
            self.answer.reasoning.push_str(piece);
            sink.delta(Delta::Reasoning(piece));
        }
        if let Some(piece) = piece(delta.content.as_ref()) {
            self.answer.text.push_str(piece);
            sink.delta(Delta::Text(piece));
        }
        for fragment in delta.tool_calls.unwrap_or_default() {
            self.fragment(&fragment, sink)?;
        }
        Ok(())
    }

    /// One call fragment: the first of an index opens the call, every one adds its arguments piece.
    fn fragment<S: Sink + ?Sized>(
        &mut self,
        fragment: &ToolFragment<'_>,
        sink: &mut S,
    ) -> Result<(), Fault> {
        let Some(index) = fragment.index else {
            return Err(Fault::Malformed(
                "a tool call fragment has no index".to_owned(),
            ));
        };
        let id = piece(fragment.id.as_ref());
        let function = fragment.function.as_ref();
        let name = piece(function.and_then(|function| function.name.as_ref()));
        let arguments = piece(function.and_then(|function| function.arguments.as_ref()));
        // The call's index and the call are read together, so a call is found with its own index or not at all.
        let known = self
            .call_indices
            .iter()
            .zip(self.answer.calls.iter_mut())
            .find_map(|(known, call)| (*known == index).then_some(call));
        match known {
            Some(call) => {
                // Some servers repeat the id and the name on every fragment; a different one is another call.
                if id.is_some_and(|id| id != call.id) || name.is_some_and(|name| name != call.name)
                {
                    return Err(Fault::Malformed(format!(
                        "tool call {index} changed its id or name after it began"
                    )));
                }
                if let Some(arguments) = arguments {
                    call.arguments.push_str(arguments);
                    sink.delta(Delta::CallArgs {
                        index,
                        piece: arguments,
                    });
                }
                Ok(())
            }
            None => self.open_call(index, id.zip(name), arguments, sink),
        }
    }

    /// Opens the call of a new index, which needs an id and a name from its first fragment, and adds the arguments piece
    /// that fragment carries.
    fn open_call<S: Sink + ?Sized>(
        &mut self,
        index: u32,
        header: Option<(&str, &str)>,
        arguments: Option<&str>,
        sink: &mut S,
    ) -> Result<(), Fault> {
        let Some((id, name)) = header else {
            return Err(Fault::Malformed(format!(
                "tool call {index} begins without an id and a name"
            )));
        };
        self.call_indices.push(index);
        self.answer.calls.push(Call {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: arguments.unwrap_or_default().to_owned(),
        });
        sink.delta(Delta::CallStart { index, id, name });
        if let Some(piece) = arguments {
            sink.delta(Delta::CallArgs { index, piece });
        }
        Ok(())
    }
}

/// The text of a JSON string field, when it has any: an absent, `null` or empty one adds nothing.
fn piece<'t>(text: Option<&'t Text<'_>>) -> Option<&'t str> {
    text.map(|text| text.0.as_ref())
        .filter(|text| !text.is_empty())
}

/// The largest figure a timing is read as: 2^53, so a `f64` held it exactly. A server that sends more sent a corrupt
/// figure, and it is no measurement.
// PIN(2026-12-12): design value: the largest whole number a `f64` holds without rounding.
const MAX_FIGURE: f64 = 9_007_199_254_740_992.0;

/// `value` times `scale` as a whole number, rounded to the nearest; `None` for a figure that is not a finite number
/// from zero up to [`MAX_FIGURE`].
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is checked finite and within [0, 2^53] on the line before the cast, so it is a whole count"
)]
fn whole(value: Option<f64>, scale: f64) -> Option<u64> {
    let scaled = (value? * scale).round();
    (scaled.is_finite() && (0.0..=MAX_FIGURE).contains(&scaled)).then_some(scaled as u64)
}

/// What `timings` says of the server's speed, in whole units.
fn timed(timings: &Timings) -> Timed {
    Timed {
        prompt: Figures {
            tokens: timings.prompt_n.map(Tokens::new),
            micros: whole(timings.prompt_ms.0, 1_000.0),
            milli_per_second: whole(timings.prompt_per_second.0, 1_000.0),
        },
        predicted: Figures {
            tokens: timings.predicted_n.map(Tokens::new),
            micros: whole(timings.predicted_ms.0, 1_000.0),
            milli_per_second: whole(timings.predicted_per_second.0, 1_000.0),
        },
    }
}

/// The reuse and the completion tokens: `usage` when it has both counts, else `timings` when it has both, else none
/// (design §4.1). A server that reports only `prompt_tokens` has not said what it cached, so that is no report.
fn counts(
    usage: Option<&Usage>,
    timings: Option<&Timings>,
) -> Result<(Reused, Option<Tokens>), Fault> {
    let from_usage = usage.and_then(|usage| {
        let cached = usage.prompt_tokens_details.as_ref()?.cached_tokens?;
        Some((usage.prompt_tokens?, cached))
    });
    let reused = match (from_usage, timings) {
        (Some((prompt, cached)), _) => Reused::Reported {
            prompt: Tokens::new(prompt),
            cached: Tokens::new(cached),
        },
        (
            None,
            Some(Timings {
                prompt_n: Some(read),
                cache_n: Some(cached),
                ..
            }),
        ) => {
            let cached = Tokens::new(*cached);
            let prompt = Tokens::new(*read).checked_add(cached).ok_or_else(|| {
                Fault::Malformed(format!(
                    "timings.prompt_n {read} + cache_n {cached} do not fit a count"
                ))
            })?;
            Reused::Reported { prompt, cached }
        }
        (None, _) => Reused::NotReported,
    };
    let completion = usage
        .and_then(|usage| usage.completion_tokens)
        .or_else(|| timings.and_then(|timings| timings.predicted_n))
        .map(Tokens::new);
    Ok((reused, completion))
}

/// Which counts the server sent: each part as sent, none made up from another (a rate is the server's own, or the one the
/// read tokens and the read time give).
fn report_of(usage: Option<&Usage>, timings: Option<&Timings>) -> Report {
    let tokens = |count: Option<u64>| count.map(Tokens::new);
    Report {
        usage_prompt: usage.and_then(|usage| tokens(usage.prompt_tokens)),
        usage_completion: usage.and_then(|usage| tokens(usage.completion_tokens)),
        usage_cached: usage
            .and_then(|usage| usage.prompt_tokens_details.as_ref())
            .and_then(|details| tokens(details.cached_tokens)),
        timings: timings.map(|timings| TimingsReport {
            prompt_read: tokens(timings.prompt_n),
            cache: tokens(timings.cache_n),
            prompt_rate: prompt_rate(timings),
        }),
    }
}

/// Whole prompt tokens a second from a `timings`: its own `prompt_per_second` when positive, else `prompt_n` over
/// `prompt_ms` when both are positive. A rate is a float on the wire and a count here, rounded down.
fn prompt_rate(timings: &Timings) -> Option<Tokens> {
    let own = timings.prompt_per_second.0.filter(|rate| *rate > 0.0);
    let derived = || {
        let read = timings.prompt_n.filter(|read| *read > 0)?;
        let millis = timings.prompt_ms.0.filter(|millis| *millis > 0.0)?;
        Some(per_second(read, millis))
    };
    whole_tokens(own.or_else(derived)?)
}

/// `read` tokens in `millis` milliseconds, as tokens a second.
#[expect(
    clippy::cast_precision_loss,
    reason = "a count of tokens is far below 2^52, so the float holds it exactly"
)]
fn per_second(read: u64, millis: f64) -> f64 {
    read as f64 * 1_000.0 / millis
}

/// A rate as a whole count, rounded down; `None` for one that is not finite, not positive or past what a count holds
/// (R4: a rate that cannot be a count is no rate).
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the rate is finite, positive and below 1e15 where it is cast"
)]
fn whole_tokens(rate: f64) -> Option<Tokens> {
    (rate.is_finite() && rate > 0.0 && rate < 1.0e15).then(|| Tokens::new(rate.floor() as u64))
}

/// Where a [`ChatStream`] stands. Each phase owns what exists in it, and the machine is in the one phase that may feed it.
///
/// ```text
/// Reading --[DONE] after a finish reason--> Finished --the body's closing bytes read, or the grace over--> Spent
///    |
///    +--a fault (an `error` event, a cut, bytes that are not the protocol)------------------------------> Spent
/// ```
#[derive(Debug)]
enum Phase {
    /// `[DONE]` has not arrived. The machine holds the answer so far.
    Reading(Machine),
    /// `[DONE]` has arrived and the answer is whole; the body's closing bytes are still to be read. A read dropped here
    /// finds the answer on its next call, and [`ChatStream::cancelled`] takes it whole.
    Finished(Completion),
    /// A result has been handed out, the answer with it: nothing is left to read or to give.
    Spent,
}

impl Phase {
    /// The answer that has arrived and is still the stream's: the machine's so far, or the whole one of a finished read.
    fn partial(&self) -> Option<&Answer> {
        match self {
            Self::Reading(machine) => Some(machine.partial()),
            Self::Finished(done) => Some(&done.answer),
            Self::Spent => None,
        }
    }

    /// What the phase holds, moved out: the whole answer of a finished read, the answer so far of one still reading;
    /// `None` once a result has been handed out, which has it.
    fn held(self) -> Option<Cancelled> {
        match self {
            Self::Reading(mut machine) => Some(Cancelled::Partial(machine.take_partial())),
            Self::Finished(done) => Some(Cancelled::Whole(Box::new(done))),
            Self::Spent => None,
        }
    }
}

/// What a stream holds when its read was cancelled.
#[derive(Debug)]
pub(crate) enum Cancelled {
    /// `[DONE]` had been read and the stream was waiting for the body's closing bytes: the answer is whole, with its
    /// counts, and is the answer, not a partial one. Boxed: a finished answer carries what the server reported beside it,
    /// and the other case is only an answer.
    Whole(Box<Completion>),
    /// `[DONE]` had not come: the answer that arrived before the cancel.
    Partial(Answer),
}

impl Fault {
    /// The error this fault is, carrying the answer that arrived.
    fn into_error(self, partial: Answer) -> OpenAiError {
        match self {
            Self::Server(error) => OpenAiError::StreamError { error, partial },
            Self::Cut(why) => OpenAiError::StreamCut { partial, why },
            Self::Malformed(what) => OpenAiError::Malformed { what, partial },
        }
    }
}

/// The refusal of a read on a stream that has handed its result out.
pub(crate) fn already_read() -> OpenAiError {
    OpenAiError::Malformed {
        what: "the stream was already read to its end".to_owned(),
        partial: Answer::default(),
    }
}

/// An open answer: the body of a 200 response, read as a chat stream.
///
/// Dropping it closes the connection: a stream not read to its end is not returned to the pool, and the server sees the
/// client leave. A stream read to its end leaves the connection for the next request.
///
/// A stream is read once: the call that hands out its result, the answer or the error, leaves it spent, and a read after
/// that is refused by name.
#[derive(Debug)]
pub struct ChatStream {
    body: ResponseBody,
    phase: Phase,
    /// How long a finished stream waits for the body's closing bytes ([`Timeouts::drain`](super::Timeouts::drain)).
    drain: Duration,
}

impl ChatStream {
    /// A stream over `body`, whose first bytes may already be read, that waits `drain` for the body's end once the
    /// answer is whole.
    pub(crate) fn new(body: ResponseBody, drain: Duration) -> Self {
        Self {
            body,
            phase: Phase::Reading(Machine::default()),
            drain,
        }
    }

    /// Reads the stream to its end, handing each piece of the answer to `sink` as it arrives.
    ///
    /// # Errors
    ///
    /// [`OpenAiError::StreamError`] for an `error` event (nothing is read after it), [`OpenAiError::StreamCut`] when the
    /// body ends or breaks before both a finish reason and `[DONE]`, and [`OpenAiError::Malformed`] for bytes that are
    /// not the protocol or a stream whose result has been handed out already. Each carries the answer that arrived.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe. The awaits are the wait for the next chunk of the body and, after `[DONE]`, the short wait for the
    /// body's end (the finished answer is kept in the stream meanwhile). Each await borrows the stream's phase in place
    /// and every change of phase follows it without another wait, so a future dropped at either loses nothing: every
    /// chunk read is in full and handed to the sink before the next wait, and a later call carries on. The answer so far
    /// is [`ChatStream::partial`]. Dropping the stream closes the connection.
    pub async fn read<S: Sink + ?Sized>(
        &mut self,
        sink: &mut S,
    ) -> Result<Completion, OpenAiError> {
        loop {
            match &mut self.phase {
                Phase::Reading(machine) => {
                    let stepped = match self.body.chunk().await {
                        Ok(Some(chunk)) => machine.step(Input::Chunk(&chunk), sink),
                        Ok(None) => machine.step(Input::End, sink),
                        Err(broken) => machine.step(Input::Broken(&chain(&broken)), sink),
                    };
                    match stepped {
                        Ok(None) => {}
                        Ok(Some(done)) => self.phase = Phase::Finished(done),
                        Err(fault) => {
                            let partial = machine.take_partial();
                            self.phase = Phase::Spent;
                            return Err(fault.into_error(partial));
                        }
                    }
                }
                Phase::Finished(done) => {
                    // R4 reason: the answer is complete. A body that lingers or breaks after `[DONE]` costs the next
                    // request a new connection, which is no reason to fail this one, so whether it ended in time is
                    // not looked at here (the drain's own tests read it).
                    ended_within(body_end(&mut self.body), self.drain).await;
                    // The answer is whole whatever the body did after `[DONE]`.
                    let whole = moved_out(done);
                    self.phase = Phase::Spent;
                    return Ok(whole);
                }
                Phase::Spent => return Err(already_read()),
            }
        }
    }

    /// The answer that arrived so far: what the machine holds while the stream reads, the whole answer once `[DONE]` has
    /// come, and nothing once a result has been handed out (the result has it).
    #[must_use]
    pub fn partial(&self) -> Option<&Answer> {
        self.phase.partial()
    }

    /// Ends a stream whose read was cancelled (or never began), closing the connection, and returns what it holds:
    /// [`Cancelled::Whole`] when `[DONE]` had been read as the read was dropped, else [`Cancelled::Partial`]; `None`
    /// once a result has been handed out, which has it, as for [`ChatStream::partial`]. A read that hands its result
    /// out spends the stream with no wait between, so a cancelled read never leaves it spent.
    pub(crate) fn cancelled(self) -> Option<Cancelled> {
        self.phase.held()
    }

    /// Ends the stream, closing the connection, and returns the answer that arrived: the whole one when `[DONE]` had
    /// come; `None` once a result has been handed out, which has it, as for [`ChatStream::partial`].
    #[must_use]
    pub fn into_partial(self) -> Option<Answer> {
        self.cancelled().map(|held| match held {
            Cancelled::Whole(done) => done.answer,
            Cancelled::Partial(answer) => answer,
        })
    }
}

/// The finished answer, moved out of the phase it sits in. A read cannot hold it by value across its wait for the
/// body's end, since a dropped read would lose it, so it stays in the phase until the wait is over and is taken in place;
/// the caller makes the phase [`Phase::Spent`] before anything else can look at it.
fn moved_out(done: &mut Completion) -> Completion {
    let Completion {
        answer,
        reused,
        completion,
        cache_refused,
        timed,
        report,
        model,
    } = done;
    Completion {
        answer: std::mem::take(answer),
        reused: *reused,
        completion: *completion,
        cache_refused: cache_refused.take(),
        timed: *timed,
        report: *report,
        model: model.take(),
    }
}

/// Reads what follows `[DONE]` until the body is over: its closing bytes, or the cut that ends it. The product's `end`
/// for [`ended_within`].
async fn body_end(body: &mut ResponseBody) {
    while let Ok(Some(_)) = body.chunk().await {}
}

/// Waits for `end` for at most `grace` and says whether it came in time, so a connection whose body ends right after
/// `[DONE]` returns to the pool. `end` is a seam: the product passes [`body_end`] and a test passes a future that ends
/// when it says, so what the wait is worth is checked on the clock a test can pause, with no socket.
async fn ended_within(end: impl Future<Output = ()>, grace: Duration) -> bool {
    timeout(grace, end).await.is_ok()
}

#[cfg(test)]
mod tests;
