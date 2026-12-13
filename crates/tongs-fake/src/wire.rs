//! The JSON the fake writes for a chat request: a completion and its stream chunks, in the shape of the dialect that
//! serves them. The answers are structs, so field order is the wire order; the message of a completion is the one
//! [`Answer::message`] writes, embedded. Both are deterministic (R23).

use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;

use crate::answer::{Answer, Piece};
use crate::config::{CountsMode, DEFAULT_MODEL, Spoken};
use crate::dialect::{Dialect, Emptiness, N_CTX, TimingsKeys};
use crate::held::Measured;
use crate::units::Tokens;

/// The `created` field of every answer and listed model: fixed, so recorded answers are byte-deterministic (R18: no
/// clock here).
// PIN(2026-12-09): design value; the fake keeps no clock, so every answer is stamped with the epoch.
pub(crate) const CREATED: u64 = 0;

/// What the fake writes for a duration it did not spend: it does no work, so its `timings` hold zero milliseconds and
/// a zero rate. A client reads the counts, never these.
// PIN(2026-12-09): design value; the fake takes no time to prefill or to decode.
const NO_TIME: f64 = 0.0;

/// What every answer of one request shares.
pub(crate) struct Meta {
    /// The completion id.
    pub(crate) id: String,
    /// The model name echoed from the request.
    pub(crate) model: String,
    /// The prompt's counts.
    pub(crate) measured: Measured,
    /// The tokens of the answer.
    pub(crate) completion: Tokens,
    /// Which counts reach the client.
    pub(crate) counts: CountsMode,
    /// The shape the answer is written in.
    pub(crate) dialect: Dialect,
    /// The times its `timings` claim.
    pub(crate) spoken: Spoken,
    /// The prompt rate to report in `timings`, in tokens a second, where the dialect carries rates.
    pub(crate) prompt_rate: Option<u64>,
}

/// A count as a `f64`, for the rate it makes with a time.
#[expect(
    clippy::cast_precision_loss,
    reason = "a token count of a fake answer is far below 2^53, so it is exact"
)]
fn exact(tokens: Tokens) -> f64 {
    tokens.get() as f64
}

/// `tokens` over `ms` milliseconds as tokens a second, and as milliseconds a token; zero for a time of zero.
fn rate(tokens: Tokens, ms: u32) -> (f64, f64) {
    if ms == 0 || tokens.get() == 0 {
        return (NO_TIME, NO_TIME);
    }
    let count = exact(tokens);
    let ms = f64::from(ms);
    (count * 1000.0 / ms, ms / count)
}

impl Meta {
    /// The model name of an answer whose request named none.
    pub(crate) fn model_or_default(model: Option<&str>) -> String {
        model.unwrap_or(DEFAULT_MODEL).to_owned()
    }

    fn usage(&self) -> Option<Usage> {
        self.counts.has_usage().then(|| Usage {
            prompt_tokens: self.measured.prompt,
            completion_tokens: self.completion,
            total_tokens: self.measured.prompt + self.completion,
            prompt_tokens_details: self
                .counts
                .has_usage_cached(self.measured.cached)
                .then_some(PromptDetails {
                    cached_tokens: self.measured.cached,
                }),
        })
    }

    /// `prompt_n` is what the server read again, so the prompt is `prompt_n + cache_n` (design §4.1). The keys are the
    /// dialect's: the three counts, `llama-server`'s nine, or bloomery's twelve.
    fn timings(&self) -> Option<Timings> {
        self.counts.has_timings().then(|| {
            let (rates, bloomery) = match self.dialect.timings_keys() {
                TimingsKeys::Counts => (false, false),
                TimingsKeys::Llama => (true, false),
                TimingsKeys::Bloomery => (true, true),
            };
            let time = |wanted: bool| wanted.then_some(NO_TIME);
            let prompt_n = self.measured.prompt.saturating_sub(self.measured.cached);
            // The times the test scripted, where the dialect has the keys: with the rates they make, or alone.
            let (prompt_ms, predicted_ms, with_rates) = match self.spoken {
                Spoken::Nothing => (None, None, false),
                Spoken::Rates {
                    prompt_ms,
                    predicted_ms,
                } => (Some(prompt_ms), Some(predicted_ms), true),
                Spoken::Times {
                    prompt_ms,
                    predicted_ms,
                } => (Some(prompt_ms), Some(predicted_ms), false),
            };
            let said = |tokens: Tokens, ms: Option<u32>| {
                let (per_second, per_token) = ms.map_or((NO_TIME, NO_TIME), |ms| rate(tokens, ms));
                (
                    ms.map_or(NO_TIME, f64::from),
                    (rates && (with_rates || ms.is_none())).then_some(per_token),
                    (rates && (with_rates || ms.is_none())).then_some(per_second),
                )
            };
            let (prompt_time, prompt_per_token, prompt_rate) = said(prompt_n, prompt_ms);
            // A prompt rate a test set stands for the times it did not script.
            let (prompt_time, prompt_per_token, prompt_rate) = match self.prompt_rate {
                Some(rate) if rates && matches!(self.spoken, Spoken::Nothing) => {
                    prompt_times(prompt_n, rate)
                }
                Some(_) | None => (prompt_time, prompt_per_token, prompt_rate),
            };
            let (predicted_time, predicted_per_token, predicted_rate) =
                said(self.completion, predicted_ms);
            Timings {
                prompt_n,
                prompt_ms: rates.then_some(prompt_time),
                prompt_per_token_ms: prompt_per_token,
                prompt_per_second: prompt_rate,
                predicted_n: self.completion,
                predicted_ms: rates.then_some(predicted_time),
                predicted_per_token_ms: predicted_per_token,
                predicted_per_second: predicted_rate,
                n_ctx: bloomery.then_some(Tokens::new(N_CTX)),
                // The last token sampled is not in the cache: the position after the prompt and the answer, less one.
                n_past: bloomery.then(|| {
                    (self.measured.prompt + self.completion).saturating_sub(Tokens::new(1))
                }),
                cache_n: self.measured.cached,
                cache_ms: time(bloomery),
            }
        })
    }
}

/// The prompt's time in ms, per token in ms and per second, for `read` tokens at `rate` tokens a second.
#[expect(
    clippy::cast_precision_loss,
    reason = "token counts and rates in a test are far below 2^52"
)]
fn prompt_times(read: Tokens, rate: u64) -> (f64, Option<f64>, Option<f64>) {
    let rate = rate as f64;
    let read = read.get() as f64;
    (read * 1_000.0 / rate, Some(1_000.0 / rate), Some(rate))
}

#[derive(Serialize, Clone, Copy)]
struct Usage {
    prompt_tokens: Tokens,
    completion_tokens: Tokens,
    total_tokens: Tokens,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_tokens_details: Option<PromptDetails>,
}

#[derive(Serialize, Clone, Copy)]
struct PromptDetails {
    cached_tokens: Tokens,
}

/// `timings`: `llama-server`'s keys are the nine from `prompt_n` to `predicted_per_second`, bloomery adds `n_ctx`,
/// `n_past` and `cache_ms`; an OpenAI-shaped server has only the three counts. A key a dialect lacks is not written.
#[derive(Serialize, Clone, Copy)]
struct Timings {
    prompt_n: Tokens,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_per_token_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    prompt_per_second: Option<f64>,
    predicted_n: Tokens,
    #[serde(skip_serializing_if = "Option::is_none")]
    predicted_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    predicted_per_token_ms: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    predicted_per_second: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    n_ctx: Option<Tokens>,
    #[serde(skip_serializing_if = "Option::is_none")]
    n_past: Option<Tokens>,
    cache_n: Tokens,
    #[serde(skip_serializing_if = "Option::is_none")]
    cache_ms: Option<f64>,
}

// ---- the non-stream answer ----

#[derive(Serialize)]
struct Completion<'a> {
    id: &'a str,
    object: &'static str,
    created: u64,
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_fingerprint: Option<&'static str>,
    choices: [Choice; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timings: Option<Timings>,
}

#[derive(Serialize)]
struct Choice {
    index: u32,
    message: Value,
    finish_reason: &'static str,
}

/// The JSON of a non-stream answer. `content` of an answer that is calls with no text is the dialect's: `""` on both
/// captured servers, `null` on OpenAI's wire.
pub(crate) fn completion_json(meta: &Meta, answer: &Answer) -> Result<Bytes, serde_json::Error> {
    let completion = Completion {
        id: &meta.id,
        object: "chat.completion",
        created: CREATED,
        model: &meta.model,
        system_fingerprint: meta.dialect.fingerprint(),
        choices: [Choice {
            index: 0,
            message: answer.message(meta.dialect.call_only_content()),
            finish_reason: answer.finish_reason(),
        }],
        usage: meta.usage(),
        timings: meta.timings(),
    };
    serde_json::to_vec(&completion).map(Bytes::from)
}

// ---- the stream ----

#[derive(Serialize)]
struct Chunk<'a> {
    id: &'a str,
    object: &'static str,
    created: u64,
    model: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    system_fingerprint: Option<&'static str>,
    choices: Vec<ChunkChoice<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timings: Option<Timings>,
}

#[derive(Serialize)]
struct ChunkChoice<'a> {
    index: u32,
    delta: Delta<'a>,
    finish_reason: Option<&'static str>,
}

#[derive(Serialize, Default)]
struct Delta<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    role: Option<&'static str>,
    /// Absent, or present and `null` (the role chunk of the captured servers), or text.
    #[serde(skip_serializing_if = "Content::is_absent")]
    content: Content<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<[ToolCallDelta<'a>; 1]>,
}

/// A delta's `content`: left out, written as `null`, or text.
#[derive(Default, Clone, Copy)]
enum Content<'a> {
    #[default]
    Absent,
    Null,
    Text(&'a str),
}

impl Content<'_> {
    fn is_absent(&self) -> bool {
        matches!(self, Content::Absent)
    }
}

impl Serialize for Content<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Content::Absent | Content::Null => serializer.serialize_none(),
            Content::Text(text) => serializer.serialize_str(text),
        }
    }
}

#[derive(Serialize)]
struct ToolCallDelta<'a> {
    index: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    function: FunctionDelta<'a>,
}

#[derive(Serialize)]
struct FunctionDelta<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<&'a str>,
    arguments: &'a str,
}

/// One server-sent event: `data: <json>` and a blank line.
fn event(
    meta: &Meta,
    choices: Vec<ChunkChoice<'_>>,
    usage: Option<Usage>,
    timings: Option<Timings>,
) -> Result<Bytes, serde_json::Error> {
    let chunk = Chunk {
        id: &meta.id,
        object: "chat.completion.chunk",
        created: CREATED,
        model: &meta.model,
        system_fingerprint: meta.dialect.fingerprint(),
        choices,
        usage,
        timings,
    };
    let json = serde_json::to_string(&chunk)?;
    Ok(Bytes::from(format!("data: {json}\n\n")))
}

fn choice<'a>(delta: Delta<'a>, finish_reason: Option<&'static str>) -> Vec<ChunkChoice<'a>> {
    vec![ChunkChoice {
        index: 0,
        delta,
        finish_reason,
    }]
}

/// The first event of a stream: the role, with the dialect's content (`null` on both captured servers).
pub(crate) fn stream_role(meta: &Meta) -> Result<Bytes, serde_json::Error> {
    let content = match meta.dialect.role_chunk_content() {
        Emptiness::Null => Content::Null,
        Emptiness::EmptyString => Content::Text(""),
    };
    let first = Delta {
        role: Some("assistant"),
        content,
        ..Delta::default()
    };
    event(meta, choice(first, None), None, None)
}

/// The event of one delta of the answer.
pub(crate) fn stream_piece(meta: &Meta, piece: &Piece) -> Result<Bytes, serde_json::Error> {
    let delta = match piece {
        Piece::Reasoning(text) => Delta {
            reasoning_content: Some(text),
            ..Delta::default()
        },
        Piece::Text(text) => Delta {
            content: Content::Text(text),
            ..Delta::default()
        },
        Piece::CallStart {
            index,
            id,
            name,
            arguments,
        } => call_delta(ToolCallDelta {
            index: *index,
            id: Some(id),
            kind: Some("function"),
            function: FunctionDelta {
                name: Some(name),
                arguments,
            },
        }),
        Piece::CallArgs { index, piece } => call_delta(ToolCallDelta {
            index: *index,
            id: None,
            kind: None,
            function: FunctionDelta {
                name: None,
                arguments: piece,
            },
        }),
    };
    event(meta, choice(delta, None), None, None)
}

fn call_delta(call: ToolCallDelta<'_>) -> Delta<'_> {
    Delta {
        tool_calls: Some([call]),
        ..Delta::default()
    }
}

/// The finish chunk, which carries `timings` when no usage chunk follows it.
pub(crate) fn stream_finish(
    meta: &Meta,
    answer: &Answer,
    usage_chunk: bool,
) -> Result<Bytes, serde_json::Error> {
    let timings = if usage_chunk { None } else { meta.timings() };
    event(
        meta,
        choice(Delta::default(), Some(answer.finish_reason())),
        None,
        timings,
    )
}

/// The chunk with no choices that carries `usage` (and `timings` when the server sends them), after the finish chunk.
pub(crate) fn stream_usage(meta: &Meta) -> Result<Bytes, serde_json::Error> {
    event(meta, Vec::new(), meta.usage(), meta.timings())
}

/// `[DONE]`.
pub(crate) fn stream_done() -> Bytes {
    Bytes::from_static(b"data: [DONE]\n\n")
}
