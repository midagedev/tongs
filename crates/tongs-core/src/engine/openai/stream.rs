//! From response bytes to typed deltas: the SSE events of a chat stream read into an [`Answer`], the counts and the
//! error cases of design §4.1 "Reading the answer".
//!
//! Two layers. [`Machine`] has no I/O: it takes byte chunks, calls the sink, and says when the stream is over; every
//! byte-level case (a boundary inside an event, a cut, an error event) is tested on it directly. [`ChatStream`] is the
//! shell that reads chunks from a response body and feeds the machine.

use std::ops::ControlFlow;
use std::time::Duration;

use tokio::time::timeout;

use super::answer::{Answer, Call, Completion, Delta, Reused, Sink};
use super::chunk::{Choice, Chunk, DeltaBody, Text, Timings, ToolFragment, Usage};
use super::error::{OpenAiError, ServerError, chain, snippet, text_of};
use super::sse::{Event, OnEvent, SseDecoder, TooLong};
use super::transport::ResponseBody;
use super::units::Tokens;

/// Characters of an offending event quoted in a [`OpenAiError::Malformed`].
// PIN(2026-12-09): design value; enough to see which field is wrong in a chat chunk, short enough for one line.
const QUOTE_CHARS: usize = 120;

/// How long a finished stream waits for the body's closing bytes, so that its connection goes back to the pool.
// PIN(2026-12-09): design value; a server ends the body right after `[DONE]`, microseconds on a LAN. One that is slower
// costs the next request a new connection, never an error.
const DRAIN_GRACE: Duration = Duration::from_millis(100);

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
    /// The server's `index` of each call in `answer.calls`, in the same order.
    call_indices: Vec<u32>,
    usage: Option<Usage>,
    timings: Option<Timings>,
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
            Input::Chunk(chunk) => self.events(sink, Ending::Blank, |decoder, on_event| {
                decoder.feed(chunk, on_event)
            })?,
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
        Ok(Completion {
            answer: self.take_partial(),
            reused,
            completion,
            cache_refused,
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
        let position = self
            .call_indices
            .iter()
            .position(|known| *known == index)
            .map_or_else(|| self.open_call(index, id.zip(name), sink), Ok)?;
        let Some(call) = self.answer.calls.get_mut(position) else {
            return Ok(());
        };
        // Some servers repeat the id and the name on every fragment; a different one is another call.
        if id.is_some_and(|id| id != call.id) || name.is_some_and(|name| name != call.name) {
            return Err(Fault::Malformed(format!(
                "tool call {index} changed its id or name after it began"
            )));
        }
        if let Some(arguments) = piece(function.and_then(|function| function.arguments.as_ref())) {
            call.arguments.push_str(arguments);
            sink.delta(Delta::CallArgs {
                index,
                piece: arguments,
            });
        }
        Ok(())
    }

    /// Opens the call of a new index, which needs an id and a name from its first fragment. Returns its position.
    fn open_call<S: Sink + ?Sized>(
        &mut self,
        index: u32,
        header: Option<(&str, &str)>,
        sink: &mut S,
    ) -> Result<usize, Fault> {
        let Some((id, name)) = header else {
            return Err(Fault::Malformed(format!(
                "tool call {index} begins without an id and a name"
            )));
        };
        let position = self.answer.calls.len();
        self.call_indices.push(index);
        self.answer.calls.push(Call {
            id: id.to_owned(),
            name: name.to_owned(),
            arguments: String::new(),
        });
        sink.delta(Delta::CallStart { index, id, name });
        Ok(position)
    }
}

/// The text of a JSON string field, when it has any: an absent, `null` or empty one adds nothing.
fn piece<'t>(text: Option<&'t Text<'_>>) -> Option<&'t str> {
    text.map(|text| text.0.as_ref())
        .filter(|text| !text.is_empty())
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

/// An open answer: the body of a 200 response, read as a chat stream.
///
/// Dropping it closes the connection: a stream not read to its end is not returned to the pool, and the server sees the
/// client leave. A stream read to its end leaves the connection for the next request.
#[derive(Debug)]
pub struct ChatStream {
    body: ResponseBody,
    machine: Machine,
    /// The finished answer, held while the body's last bytes are read; a read cancelled there finds it on its next call.
    done: Option<Completion>,
    /// A result has been returned; reading again is an error.
    spent: bool,
}

impl ChatStream {
    /// A stream over `body`, whose first bytes may already be read.
    pub(crate) fn new(body: ResponseBody) -> Self {
        Self {
            body,
            machine: Machine::default(),
            done: None,
            spent: false,
        }
    }

    /// Reads the stream to its end, handing each piece of the answer to `sink` as it arrives.
    ///
    /// # Errors
    ///
    /// [`OpenAiError::StreamError`] for an `error` event (nothing is read after it), [`OpenAiError::StreamCut`] when the
    /// body ends or breaks before both a finish reason and `[DONE]`, and [`OpenAiError::Malformed`] for bytes that are
    /// not the protocol or a stream already read to its end. Each carries the answer that arrived.
    ///
    /// # Cancel safety
    ///
    /// Cancel safe. The awaits are the wait for the next chunk of the body and, after `[DONE]`, the short wait for the
    /// body's end (the finished answer is kept in the stream meanwhile). Every chunk is read in full and handed to the
    /// sink before the next wait, so a future dropped at either loses nothing and a later call carries on. The answer so
    /// far is [`ChatStream::partial`]. Dropping the stream closes the connection.
    pub async fn read<S: Sink + ?Sized>(
        &mut self,
        sink: &mut S,
    ) -> Result<Completion, OpenAiError> {
        if self.spent {
            return Err(OpenAiError::Malformed {
                what: "the stream was already read to its end".to_owned(),
                partial: Answer::default(),
            });
        }
        let result = self.drive(sink).await;
        self.spent = true;
        result
    }

    /// The read loop of [`ChatStream::read`].
    async fn drive<S: Sink + ?Sized>(&mut self, sink: &mut S) -> Result<Completion, OpenAiError> {
        while self.done.is_none() {
            let stepped = match self.body.chunk().await {
                Ok(Some(chunk)) => self.machine.step(Input::Chunk(&chunk), sink),
                Ok(None) => self.machine.step(Input::End, sink),
                Err(broken) => self.machine.step(Input::Broken(&chain(&broken)), sink),
            };
            match stepped {
                Ok(None) => {}
                Ok(Some(completion)) => self.done = Some(completion),
                Err(fault) => return Err(self.failed(fault)),
            }
        }
        self.drain().await;
        self.done.take().ok_or_else(|| OpenAiError::Malformed {
            what: "the stream was already read to its end".to_owned(),
            partial: Answer::default(),
        })
    }

    /// Reads what follows `[DONE]` (the body's closing bytes), so the connection returns to the pool.
    async fn drain(&mut self) {
        let body = &mut self.body;
        let ended = timeout(DRAIN_GRACE, async {
            while let Ok(Some(_)) = body.chunk().await {}
        })
        .await;
        // R4 reason: the answer is complete. A body that lingers or breaks after `[DONE]` costs the next request a new
        // connection, which is no reason to fail this one.
        ended.ok();
    }

    /// The error for a fault, carrying the answer that arrived.
    fn failed(&mut self, fault: Fault) -> OpenAiError {
        let partial = self.machine.take_partial();
        match fault {
            Fault::Server(error) => OpenAiError::StreamError { error, partial },
            Fault::Cut(why) => OpenAiError::StreamCut { partial, why },
            Fault::Malformed(what) => OpenAiError::Malformed { what, partial },
        }
    }

    /// The answer that arrived so far.
    #[must_use]
    pub fn partial(&self) -> &Answer {
        self.machine.partial()
    }

    /// The finished answer, when `[DONE]` has been read and the stream was still waiting for the body's closing bytes
    /// as its read was dropped: such an answer is whole, with its counts, and is the answer, not a partial one.
    pub(crate) fn take_finished(&mut self) -> Option<Completion> {
        self.done.take()
    }

    /// Ends the stream, closing the connection, and returns the answer that arrived.
    #[must_use]
    pub fn into_partial(mut self) -> Answer {
        self.machine.take_partial()
    }
}

#[cfg(test)]
mod tests;
