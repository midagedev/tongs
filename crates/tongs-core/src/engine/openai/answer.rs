//! What a streamed answer is made of: the deltas a sink sees, the answer they add up to, and the counts that come with
//! it. Names and shapes follow design §4.1 so the adapter's mapping onto the engine contract is mechanical.

use super::units::Tokens;

/// One piece of an answer, as the stream hands it over; the strings borrow from the decoder and live until the next
/// call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delta<'a> {
    /// A piece of the answer's text (`content`).
    Text(&'a str),
    /// A piece of the model's reasoning (`reasoning_content`, or `reasoning`).
    Reasoning(&'a str),
    /// A tool call begins: its position in the answer, its id and its name. Its arguments follow as
    /// [`Delta::CallArgs`].
    CallStart {
        /// The call's position among the answer's calls, as the server numbered it.
        index: u32,
        /// The call id the client answers with in its `tool` message.
        id: &'a str,
        /// The tool's name.
        name: &'a str,
    },
    /// A piece of a call's argument string; the pieces of one call, joined, are the arguments as the model wrote them.
    CallArgs {
        /// The call this piece belongs to.
        index: u32,
        /// The piece.
        piece: &'a str,
    },
}

/// Where the deltas of an answer go as they arrive.
///
/// An implementation never blocks: it runs inside the stream's read loop, and a slow sink is a stalled stream.
pub trait Sink {
    /// One piece of the answer.
    fn delta(&mut self, delta: Delta<'_>);

    /// Bytes of the body arrived, whatever they hold: a piece of the answer, an empty delta, a usage chunk, an SSE comment
    /// or a keep-alive line. Called once for each read of the body, before the pieces in it reach [`Sink::delta`]; a
    /// client that watches for a silent connection reads it as the connection speaking. Nothing by default.
    fn heard(&mut self) {}
}

/// One tool call, as the server sent it: the arguments are a string and stay one (R24).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Call {
    /// The call id.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The arguments as received, pieces joined.
    pub arguments: String,
}

/// An answer, or as much of one as arrived.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Answer {
    /// The text, pieces joined.
    pub text: String,
    /// The reasoning, pieces joined.
    pub reasoning: String,
    /// The calls, in the order the server began them.
    pub calls: Vec<Call>,
    /// The `finish_reason` as received; `None` until the stream sent one.
    pub finish: Option<String>,
}

/// What the server said about reuse of the prompt (design §4.1, "Reading the answer").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reused {
    /// The prompt's size and how much of it the server did not read again.
    Reported {
        /// The whole prompt.
        prompt: Tokens,
        /// The part of it served from the server's cache.
        cached: Tokens,
    },
    /// The server reported no counts, or not both of the two.
    NotReported,
}

/// Which counts the server sent with an answer, each as it sent it: what `tongs doctor` shows of a server's reporting.
/// A part the server did not send is `None`, never zero.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// `usage.prompt_tokens`.
    pub usage_prompt: Option<Tokens>,
    /// `usage.completion_tokens`.
    pub usage_completion: Option<Tokens>,
    /// `usage.prompt_tokens_details.cached_tokens`.
    pub usage_cached: Option<Tokens>,
    /// The `timings` object, when the server sent one.
    pub timings: Option<TimingsReport>,
}

/// What a `timings` object held of the prompt.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TimingsReport {
    /// `prompt_n`: the tokens the server read again.
    pub prompt_read: Option<Tokens>,
    /// `cache_n`: the tokens it did not read again.
    pub cache: Option<Tokens>,
    /// How many prompt tokens the server read in a second: its `prompt_per_second`, else `prompt_n` over `prompt_ms`,
    /// in whole tokens (rounded down); `None` when neither was sent or the time was zero.
    pub prompt_rate: Option<Tokens>,
}

/// A finished answer with what the server reported beside it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// The answer.
    pub answer: Answer,
    /// The prompt's reuse.
    pub reused: Reused,
    /// The tokens the model wrote: `usage.completion_tokens`, else `timings.predicted_n`.
    pub completion: Option<Tokens>,
    /// bloomery's `timings.cache_refused`, as sent: a string as it is, any other value as its JSON text.
    pub cache_refused: Option<String>,
    /// What the server's `timings` said of its own speed.
    pub timed: Timed,
    /// Which counts came, as they came.
    pub report: Report,
    /// The `model` of the stream's chunks, as sent: what the server says answered, when it says.
    pub model: Option<String>,
}

/// What the server's `timings` said of its own speed, one [`Figures`] for the prompt it computed and one for the tokens
/// it wrote. Nothing in it is checked against the other counts: the adapter decides what a figure is worth.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timed {
    /// The prompt tokens the server computed (`prompt_n`), not the ones it reused.
    pub prompt: Figures,
    /// The tokens the model wrote (`predicted_n`).
    pub predicted: Figures,
}

/// One phase of a request as the server timed it: its tokens, its time and its rate. Every part is absent when the server did not send it, or sent a
/// value that is not a number.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Figures {
    /// The tokens the phase covered.
    pub tokens: Option<Tokens>,
    /// The time it took, in whole microseconds (`*_ms` carries three decimals).
    pub micros: Option<u64>,
    /// The server's own rate, in thousandths of a token a second (`*_per_second`).
    pub milli_per_second: Option<u64>,
}
