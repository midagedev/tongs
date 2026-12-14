use bytes::Bytes;
use serde::Serialize;
use serde_json::Value;

use crate::answer::{Answer, Piece};
use crate::config::{CountsMode, DEFAULT_MODEL, Spoken};
use crate::dialect::{Dialect, Emptiness, N_CTX, TimingsKeys};
use crate::held::Measured;
use crate::units::Tokens;

// PIN(2026-12-09): design value; the fake keeps no clock, so every answer is stamped with the epoch.
pub(crate) const CREATED: u64 = 0;

// PIN(2026-12-09): design value; the fake takes no time to prefill or to decode.
const NO_TIME: f64 = 0.0;

pub(crate) struct Meta {
    pub(crate) id: String,
    pub(crate) model: String,
    pub(crate) measured: Measured,
    pub(crate) completion: Tokens,
    pub(crate) counts: CountsMode,
    pub(crate) dialect: Dialect,
    pub(crate) spoken: Spoken,
    pub(crate) prompt_rate: Option<u64>,
}

#[expect(
    clippy::cast_precision_loss,
    reason = "a token count of a fake answer is far below 2^53, so it is exact"
)]
fn exact(tokens: Tokens) -> f64 {
    tokens.get() as f64
}

fn rate(tokens: Tokens, ms: u32) -> (f64, f64) {
    if ms == 0 || tokens.get() == 0 {
        return (NO_TIME, NO_TIME);
    }
    let count = exact(tokens);
    let ms = f64::from(ms);
    (count * 1000.0 / ms, ms / count)
}

impl Meta {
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

    fn timings(&self) -> Option<Timings> {
        self.counts.has_timings().then(|| {
            let (rates, bloomery) = match self.dialect.timings_keys() {
                TimingsKeys::Counts => (false, false),
                TimingsKeys::Llama => (true, false),
                TimingsKeys::Bloomery => (true, true),
            };
            let time = |wanted: bool| wanted.then_some(NO_TIME);
            let prompt_n = self.measured.prompt.saturating_sub(self.measured.cached);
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
                n_past: bloomery.then(|| {
                    (self.measured.prompt + self.completion).saturating_sub(Tokens::new(1))
                }),
                cache_n: self.measured.cached,
                cache_ms: time(bloomery),
            }
        })
    }
}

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
    #[serde(skip_serializing_if = "Content::is_absent")]
    content: Content<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<[ToolCallDelta<'a>; 1]>,
}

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

pub(crate) fn stream_usage(meta: &Meta) -> Result<Bytes, serde_json::Error> {
    event(meta, Vec::new(), meta.usage(), meta.timings())
}

pub(crate) fn stream_done() -> Bytes {
    Bytes::from_static(b"data: [DONE]\n\n")
}
