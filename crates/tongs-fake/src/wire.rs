//! The JSON the fake writes: a chat completion, its stream chunks and the error object. The answers are structs, so
//! field order is the wire order; the error object is a `json!` map with sorted keys. Both are deterministic (R23).

use bytes::Bytes;
use hyper::StatusCode;
use serde::Serialize;
use serde_json::json;

use crate::prefix::{Counts, Tokens};
use crate::script::ToolCallReply;

/// The `created` field of every answer: fixed, so recorded answers are byte-deterministic (R18: no clock here).
const CREATED: u64 = 0;

/// Characters of a text or an argument string sent in one stream event.
// PIN(2026-12-09): design value; small enough that a short reply spans several events, so a cut lands mid-answer.
const PIECE_CHARS: usize = 8;

/// An error answer: the status and the OpenAI-style `{"error": {...}}` body it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiError {
    pub(crate) status: StatusCode,
    kind: &'static str,
    code: Option<&'static str>,
    message: String,
    /// The `Allow` header of a 405.
    pub(crate) allow: Option<&'static str>,
}

impl ApiError {
    /// 400: the request is not a chat request.
    pub(crate) fn invalid_request(message: String) -> Self {
        Self::new(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            Some("invalid_request"),
            message,
        )
    }

    /// 404: no route at this path.
    pub(crate) fn not_found(path: &str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "invalid_request_error",
            Some("not_found"),
            format!("no route {path}"),
        )
    }

    /// 405: the route exists but not for this method.
    pub(crate) fn method_not_allowed(method: &str, allow: &'static str) -> Self {
        let message = format!("{method} is not allowed here, use {allow}");
        Self {
            allow: Some(allow),
            ..Self::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "invalid_request_error",
                Some("method_not_allowed"),
                message,
            )
        }
    }

    /// 500: a chat request arrived after the script's last reply.
    pub(crate) fn script_exhausted(answered: usize) -> Self {
        let message = format!("the script holds {answered} replies and all are used");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "tongs_fake_error",
            Some("script_exhausted"),
            message,
        )
    }

    /// 500: the fake could not write its own answer.
    pub(crate) fn internal(source: &serde_json::Error) -> Self {
        let message = format!("the fake could not serialise its answer: {source}");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "tongs_fake_error",
            Some("serialisation_failed"),
            message,
        )
    }

    /// The error a script asked for: this status and message, no code.
    pub(crate) fn scripted(status: StatusCode, message: String) -> Self {
        Self::new(status, "scripted_error", None, message)
    }

    fn new(
        status: StatusCode,
        kind: &'static str,
        code: Option<&'static str>,
        message: String,
    ) -> Self {
        Self {
            status,
            kind,
            code,
            message,
            allow: None,
        }
    }

    /// The JSON body of this error: OpenAI's `{"error": {"message", "type", "param", "code"}}`, keys in sorted order.
    pub(crate) fn body(&self) -> Bytes {
        let body = json!({
            "error": {
                "message": self.message,
                "type": self.kind,
                "param": null,
                "code": self.code,
            }
        });
        // `Value`'s `Display` cannot fail on a `String`, so unlike the typed answers this needs no error path.
        Bytes::from(body.to_string())
    }
}

/// What every answer of one request shares.
pub(crate) struct Meta {
    /// The completion id.
    pub(crate) id: String,
    /// The model name echoed from the request.
    pub(crate) model: String,
    /// The prompt's counts.
    pub(crate) counts: Counts,
    /// The tokens of the answer.
    pub(crate) completion: Tokens,
}

/// The finish reason of an answer: `tool_calls` when it holds calls, else `stop`.
fn finish_reason(calls: &[ToolCallReply]) -> &'static str {
    if calls.is_empty() {
        "stop"
    } else {
        "tool_calls"
    }
}

/// The tokens of an answer: its text and, for each call, its name and arguments.
pub(crate) fn completion_tokens(content: &str, calls: &[ToolCallReply]) -> Tokens {
    let calls = calls
        .iter()
        .map(|call| Tokens::of_render(&call.name) + Tokens::of_render(&call.arguments));
    Tokens::of_render(content) + calls.sum::<Tokens>()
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

impl Usage {
    fn of(meta: &Meta) -> Self {
        Self {
            prompt_tokens: meta.counts.prompt,
            completion_tokens: meta.completion,
            total_tokens: meta.counts.prompt + meta.completion,
            prompt_tokens_details: PromptDetails {
                cached_tokens: meta.counts.cached,
            },
        }
    }
}

// ---- the non-stream answer ----

#[derive(Serialize)]
struct Completion<'a> {
    id: &'a str,
    object: &'static str,
    created: u64,
    model: &'a str,
    choices: [Choice<'a>; 1],
    usage: Usage,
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
pub(crate) fn completion_json(
    meta: &Meta,
    content: &str,
    calls: &[ToolCallReply],
) -> Result<Bytes, serde_json::Error> {
    let tool_calls = calls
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
    let content = (!content.is_empty() || calls.is_empty()).then_some(content);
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
                tool_calls,
            },
            finish_reason: finish_reason(calls),
        }],
        usage: Usage::of(meta),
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
) -> Result<Bytes, serde_json::Error> {
    let chunk = Chunk {
        id: &meta.id,
        object: "chat.completion.chunk",
        created: CREATED,
        model: &meta.model,
        choices,
        usage,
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

/// `text` in pieces of [`PIECE_CHARS`] characters, split on character boundaries.
fn pieces(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    chars
        .chunks(PIECE_CHARS)
        .map(|piece| piece.iter().collect())
        .collect()
}

/// The events of an answer from its role chunk to its last delta: the text in pieces, then each call as a header delta
/// and argument pieces. A stream cut on purpose ends here.
pub(crate) fn stream_opening(
    meta: &Meta,
    content: &str,
    calls: &[ToolCallReply],
) -> Result<Vec<Bytes>, serde_json::Error> {
    let first = Delta {
        role: Some("assistant"),
        content: Some(""),
        ..Delta::default()
    };
    let mut events = vec![event(meta, choice(first, None), None)?];
    for piece in pieces(content) {
        events.push(event(
            meta,
            choice(
                Delta {
                    content: Some(&piece),
                    ..Delta::default()
                },
                None,
            ),
            None,
        )?);
    }
    for (index, call) in calls.iter().enumerate() {
        let header = ToolCallDelta {
            index,
            id: Some(&call.id),
            kind: Some("function"),
            function: FunctionDelta {
                name: Some(&call.name),
                arguments: "",
            },
        };
        events.push(event(
            meta,
            choice(
                Delta {
                    tool_calls: Some([header]),
                    ..Delta::default()
                },
                None,
            ),
            None,
        )?);
        for piece in pieces(&call.arguments) {
            let part = ToolCallDelta {
                index,
                id: None,
                kind: None,
                function: FunctionDelta {
                    name: None,
                    arguments: &piece,
                },
            };
            events.push(event(
                meta,
                choice(
                    Delta {
                        tool_calls: Some([part]),
                        ..Delta::default()
                    },
                    None,
                ),
                None,
            )?);
        }
    }
    Ok(events)
}

/// The events that end an answer: the finish chunk, the usage chunk when asked for, and `[DONE]`.
pub(crate) fn stream_closing(
    meta: &Meta,
    calls: &[ToolCallReply],
    include_usage: bool,
) -> Result<Vec<Bytes>, serde_json::Error> {
    let mut events = vec![event(
        meta,
        choice(Delta::default(), Some(finish_reason(calls))),
        None,
    )?];
    if include_usage {
        events.push(event(meta, Vec::new(), Some(Usage::of(meta)))?);
    }
    events.push(Bytes::from_static(b"data: [DONE]\n\n"));
    Ok(events)
}
