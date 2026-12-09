//! The JSON the fake writes: a chat completion, its stream chunks, the model list and the error object. The answers are
//! structs, so field order is the wire order; the error object and the model list are `json!` maps with sorted keys.
//! Both are deterministic (R23).

use std::time::Duration;

use bytes::Bytes;
use hyper::StatusCode;
use serde::Serialize;
use serde_json::{Value, json};

use crate::answer::{Answer, Piece};
use crate::config::{CountsMode, DEFAULT_MODEL};
use crate::held::Measured;
use crate::script::{ErrorCode, ErrorObject};
use crate::units::Tokens;

/// The `created` field of every answer: fixed, so recorded answers are byte-deterministic (R18: no clock here).
const CREATED: u64 = 0;

/// The `owned_by` of a listed model.
const OWNER: &str = "tongs-fake";

/// An error answer: the status and the OpenAI-style `{"error": {...}}` body it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiError {
    pub(crate) status: StatusCode,
    error: ErrorObject,
    /// The `Allow` header of a 405.
    pub(crate) allow: Option<&'static str>,
    /// The `Retry-After` header of a scripted refusal.
    pub(crate) retry_after: Option<Duration>,
}

impl ApiError {
    /// 400: the request is not a chat request.
    pub(crate) fn invalid_request(message: String) -> Self {
        Self::named(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "invalid_request",
            message,
        )
    }

    /// 404: no route at this path.
    pub(crate) fn not_found(path: &str) -> Self {
        Self::named(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            "not_found",
            format!("no route {path}"),
        )
    }

    /// 405: the route exists but not for this method.
    pub(crate) fn method_not_allowed(method: &str, allow: &'static str) -> Self {
        let message = format!("{method} is not allowed here, use {allow}");
        Self {
            allow: Some(allow),
            ..Self::named(
                StatusCode::METHOD_NOT_ALLOWED,
                "invalid_request_error",
                "method_not_allowed",
                message,
            )
        }
    }

    /// 500: a chat request arrived after the script's last reply.
    pub(crate) fn script_exhausted(answered: usize) -> Self {
        let message = format!("the script holds {answered} replies and all are used");
        Self::named(
            StatusCode::INTERNAL_SERVER_ERROR,
            "tongs_fake_error",
            "script_exhausted",
            message,
        )
    }

    /// 500: the fake could not write its own answer.
    pub(crate) fn internal(source: &serde_json::Error) -> Self {
        let message = format!("the fake could not serialise its answer: {source}");
        Self::named(
            StatusCode::INTERNAL_SERVER_ERROR,
            "tongs_fake_error",
            "serialisation_failed",
            message,
        )
    }

    /// The error a script asked for.
    pub(crate) fn scripted(
        status: StatusCode,
        error: ErrorObject,
        retry_after: Option<Duration>,
    ) -> Self {
        Self {
            status,
            error,
            allow: None,
            retry_after,
        }
    }

    fn named(status: StatusCode, kind: &str, code: &str, message: String) -> Self {
        Self::scripted(
            status,
            ErrorObject::new(kind, message).with_code(ErrorCode::Text(code.to_owned())),
            None,
        )
    }

    /// The JSON body of this error.
    pub(crate) fn body(&self) -> Bytes {
        error_json(&self.error)
    }
}

/// `{"error": {"code", "message", "param", "type"}}` with keys in sorted order.
fn error_json(error: &ErrorObject) -> Bytes {
    let code = match error.code() {
        Some(ErrorCode::Text(text)) => json!(text),
        Some(ErrorCode::Number(number)) => json!(number),
        None => Value::Null,
    };
    let body = json!({
        "error": {
            "code": code,
            "message": error.message(),
            "param": null,
            "type": error.kind(),
        }
    });
    // `Value`'s `Display` cannot fail on a `String`, so unlike the typed answers this needs no error path.
    Bytes::from(body.to_string())
}

/// The event that ends a stream that failed after it began.
pub(crate) fn error_event(error: &ErrorObject) -> Bytes {
    let mut event = b"data: ".to_vec();
    event.extend_from_slice(&error_json(error));
    event.extend_from_slice(b"\n\n");
    Bytes::from(event)
}

/// The body of `GET /v1/models`: the models the server lists.
pub(crate) fn models_json(models: &[String]) -> Bytes {
    let data: Vec<Value> = models
        .iter()
        .map(|id| json!({"created": CREATED, "id": id, "object": "model", "owned_by": OWNER}))
        .collect();
    Bytes::from(json!({"data": data, "object": "list"}).to_string())
}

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
            prompt_tokens_details: PromptDetails {
                cached_tokens: self.measured.cached,
            },
        })
    }

    /// `prompt_n` is what the server read again, so the prompt is `prompt_n + cache_n` (design §4.1).
    fn timings(&self) -> Option<Timings> {
        self.counts.has_timings().then(|| Timings {
            prompt_n: self.measured.prompt.saturating_sub(self.measured.cached),
            predicted_n: self.completion,
            cache_n: self.measured.cached,
        })
    }
}

#[derive(Serialize, Clone, Copy)]
struct Usage {
    prompt_tokens: Tokens,
    completion_tokens: Tokens,
    total_tokens: Tokens,
    prompt_tokens_details: PromptDetails,
}

#[derive(Serialize, Clone, Copy)]
struct PromptDetails {
    cached_tokens: Tokens,
}

#[derive(Serialize, Clone, Copy)]
#[expect(
    clippy::struct_field_names,
    reason = "the field names are llama.cpp's own timings keys"
)]
struct Timings {
    prompt_n: Tokens,
    predicted_n: Tokens,
    cache_n: Tokens,
}

// ---- the non-stream answer ----

#[derive(Serialize)]
struct Completion<'a> {
    id: &'a str,
    object: &'static str,
    created: u64,
    model: &'a str,
    choices: [Choice<'a>; 1],
    #[serde(skip_serializing_if = "Option::is_none")]
    usage: Option<Usage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timings: Option<Timings>,
}

#[derive(Serialize)]
struct Choice<'a> {
    index: u32,
    message: Message<'a>,
    finish_reason: &'static str,
}

#[derive(Serialize)]
struct Message<'a> {
    role: &'static str,
    content: Option<&'a str>,
    #[serde(skip_serializing_if = "str::is_empty")]
    reasoning_content: &'a str,
    #[serde(skip_serializing_if = "<[_]>::is_empty")]
    tool_calls: Vec<ToolCallOut<'a>>,
}

#[derive(Serialize)]
struct ToolCallOut<'a> {
    id: &'a str,
    #[serde(rename = "type")]
    kind: &'static str,
    function: FunctionOut<'a>,
}

#[derive(Serialize)]
struct FunctionOut<'a> {
    name: &'a str,
    arguments: &'a str,
}

/// The JSON of a non-stream answer. `content` is `null` when the answer is calls with no text.
pub(crate) fn completion_json(meta: &Meta, answer: &Answer) -> Result<Bytes, serde_json::Error> {
    let tool_calls = answer
        .calls()
        .iter()
        .map(|call| ToolCallOut {
            id: &call.id,
            kind: "function",
            function: FunctionOut {
                name: &call.name,
                arguments: &call.arguments,
            },
        })
        .collect();
    // OpenAI sends `null`, not an empty string, for an answer that is calls with no text.
    let content =
        (!answer.content().is_empty() || answer.calls().is_empty()).then_some(answer.content());
    let completion = Completion {
        id: &meta.id,
        object: "chat.completion",
        created: CREATED,
        model: &meta.model,
        choices: [Choice {
            index: 0,
            message: Message {
                role: "assistant",
                content,
                reasoning_content: answer.reasoning(),
                tool_calls,
            },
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
    #[serde(skip_serializing_if = "Option::is_none")]
    content: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reasoning_content: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_calls: Option<[ToolCallDelta<'a>; 1]>,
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

/// The first event of a stream: the role, with an empty content.
pub(crate) fn stream_role(meta: &Meta) -> Result<Bytes, serde_json::Error> {
    let first = Delta {
        role: Some("assistant"),
        content: Some(""),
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
            content: Some(text),
            ..Delta::default()
        },
        Piece::CallStart { index, id, name } => call_delta(ToolCallDelta {
            index: *index,
            id: Some(id),
            kind: Some("function"),
            function: FunctionDelta {
                name: Some(name),
                arguments: "",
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
