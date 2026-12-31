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

// PIN(2026-12-09): design value; enough to see which field is wrong in a chat chunk, short enough for one line.
const QUOTE_CHARS: usize = 120;

const DONE: &[u8] = b"[DONE]";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Fault {
    Server(ServerError),
    Cut(String),
    Malformed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Flow {
    More,
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ending {
    Blank,
    EndOfBody,
}

#[derive(Debug, Default)]
pub(crate) struct Machine {
    decoder: SseDecoder,
    receiver: Receiver,
}

#[derive(Debug, Default)]
struct Receiver {
    answer: Answer,
    call_indices: Vec<u32>,
    usage: Option<Usage>,
    timings: Option<Timings>,
    model: Option<String>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Input<'a> {
    Chunk(&'a [u8]),
    End,
    Broken(&'a str),
}

impl Machine {
    pub(crate) fn step<S: Sink + ?Sized>(
        &mut self,
        input: Input<'_>,
        sink: &mut S,
    ) -> Result<Option<Completion>, Fault> {
        let flow = match input {
            Input::Chunk(chunk) => {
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

    pub(crate) fn partial(&self) -> &Answer {
        &self.receiver.answer
    }

    pub(crate) fn take_partial(&mut self) -> Answer {
        std::mem::take(&mut self.receiver.answer)
    }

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
        if self.model.is_none()
            && let Some(model) = chunk.model.filter(|model| !model.0.is_empty())
        {
            self.model = Some(model.0.into_owned());
        }
        if let Some(choice) = chunk.choice {
            self.choice(choice, sink)?;
        }
        if chunk.usage.is_some() {
            self.usage = chunk.usage;
        }
        if chunk.timings.is_some() {
            self.timings = chunk.timings;
        }
        Ok(Flow::More)
    }

    fn choice<S: Sink + ?Sized>(&mut self, choice: Choice<'_>, sink: &mut S) -> Result<(), Fault> {
        if let Some(delta) = choice.delta {
            self.delta(delta, sink)?;
        }
        if let Some(reason) = choice.finish_reason {
            self.answer.finish = Some(reason.0.into_owned());
        }
        Ok(())
    }

    fn delta<S: Sink + ?Sized>(&mut self, delta: DeltaBody<'_>, sink: &mut S) -> Result<(), Fault> {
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
        let known = self
            .call_indices
            .iter()
            .zip(self.answer.calls.iter_mut())
            .find_map(|(known, call)| (*known == index).then_some(call));
        match known {
            Some(call) => {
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

fn piece<'t>(text: Option<&'t Text<'_>>) -> Option<&'t str> {
    text.map(|text| text.0.as_ref())
        .filter(|text| !text.is_empty())
}

// PIN(2026-12-12): design value: the largest whole number a `f64` holds without rounding.
const MAX_FIGURE: f64 = 9_007_199_254_740_992.0;

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is checked finite and within [0, 2^53] on the line before the cast, so it is a whole count"
)]
fn whole(value: Option<f64>, scale: f64) -> Option<u64> {
    let scaled = (value? * scale).round();
    (scaled.is_finite() && (0.0..=MAX_FIGURE).contains(&scaled)).then_some(scaled as u64)
}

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
        (None, _) => {
            usage
                .and_then(|usage| usage.prompt_tokens)
                .map_or(Reused::NotReported, |prompt| Reused::PromptOnly {
                    prompt: Tokens::new(prompt),
                })
        }
    };
    let completion = usage
        .and_then(|usage| usage.completion_tokens)
        .or_else(|| timings.and_then(|timings| timings.predicted_n))
        .map(Tokens::new);
    Ok((reused, completion))
}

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

fn prompt_rate(timings: &Timings) -> Option<Tokens> {
    let own = timings.prompt_per_second.0.filter(|rate| *rate > 0.0);
    let derived = || {
        let read = timings.prompt_n.filter(|read| *read > 0)?;
        let millis = timings.prompt_ms.0.filter(|millis| *millis > 0.0)?;
        Some(per_second(read, millis))
    };
    whole_tokens(own.or_else(derived)?)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a count of tokens is far below 2^52, so the float holds it exactly"
)]
fn per_second(read: u64, millis: f64) -> f64 {
    read as f64 * 1_000.0 / millis
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the rate is finite, positive and below 1e15 where it is cast"
)]
fn whole_tokens(rate: f64) -> Option<Tokens> {
    (rate.is_finite() && rate > 0.0 && rate < 1.0e15).then(|| Tokens::new(rate.floor() as u64))
}

#[derive(Debug)]
enum Phase {
    Reading(Machine),
    Finished(Completion),
    Spent,
}

impl Phase {
    fn partial(&self) -> Option<&Answer> {
        match self {
            Self::Reading(machine) => Some(machine.partial()),
            Self::Finished(done) => Some(&done.answer),
            Self::Spent => None,
        }
    }

    fn held(self) -> Option<Cancelled> {
        match self {
            Self::Reading(mut machine) => Some(Cancelled::Partial(machine.take_partial())),
            Self::Finished(done) => Some(Cancelled::Whole(Box::new(done))),
            Self::Spent => None,
        }
    }
}

#[derive(Debug)]
pub(crate) enum Cancelled {
    Whole(Box<Completion>),
    Partial(Answer),
}

impl Fault {
    fn into_error(self, partial: Answer) -> OpenAiError {
        match self {
            Self::Server(error) => OpenAiError::StreamError { error, partial },
            Self::Cut(why) => OpenAiError::StreamCut { partial, why },
            Self::Malformed(what) => OpenAiError::Malformed { what, partial },
        }
    }
}

pub(crate) fn already_read() -> OpenAiError {
    OpenAiError::Malformed {
        what: "the stream was already read to its end".to_owned(),
        partial: Answer::default(),
    }
}

#[derive(Debug)]
pub struct ChatStream {
    body: ResponseBody,
    phase: Phase,
    drain: Duration,
}

impl ChatStream {
    pub(crate) fn new(body: ResponseBody, drain: Duration) -> Self {
        Self {
            body,
            phase: Phase::Reading(Machine::default()),
            drain,
        }
    }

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
                    // WHY: the answer is complete: a body that lingers or breaks after `[DONE]` costs the next request
                    // a new connection and fails nothing, so how it ended is not read here.
                    ended_within(body_end(&mut self.body), self.drain).await;
                    let whole = moved_out(done);
                    self.phase = Phase::Spent;
                    return Ok(whole);
                }
                Phase::Spent => return Err(already_read()),
            }
        }
    }

    #[must_use]
    pub fn partial(&self) -> Option<&Answer> {
        self.phase.partial()
    }

    pub(crate) fn cancelled(self) -> Option<Cancelled> {
        self.phase.held()
    }

    #[must_use]
    pub fn into_partial(self) -> Option<Answer> {
        self.cancelled().map(|held| match held {
            Cancelled::Whole(done) => done.answer,
            Cancelled::Partial(answer) => answer,
        })
    }
}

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

async fn body_end(body: &mut ResponseBody) {
    while let Ok(Some(_)) = body.chunk().await {}
}

async fn ended_within(end: impl Future<Output = ()>, grace: Duration) -> bool {
    timeout(grace, end).await.is_ok()
}

#[cfg(test)]
mod tests;
