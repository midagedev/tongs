//! The scripted replies a test hands the fake server.

use hyper::StatusCode;

/// One tool call the model "made", exactly as a server returns it: the arguments are a string and stay one (R24).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallReply {
    /// The call id the client answers with in its `tool` message.
    pub id: String,
    /// The tool's name.
    pub name: String,
    /// The arguments as the server returns them: a JSON text the client must not rewrite.
    pub arguments: String,
}

impl ToolCallReply {
    /// A call with this id, tool name and argument text.
    #[must_use]
    pub fn new(
        id: impl Into<String>,
        name: impl Into<String>,
        arguments: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            arguments: arguments.into(),
        }
    }
}

/// One scripted answer to one chat request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// An assistant text answer; `finish_reason` is `stop`.
    Text(String),
    /// Tool calls, with the text the assistant wrote before them (possibly empty); `finish_reason` is `tool_calls`.
    ToolCalls {
        /// The text before the calls; when empty and calls follow, the answer's `content` is `null`.
        content: String,
        /// The calls, in order.
        calls: Vec<ToolCallReply>,
    },
    /// A text answer cut off after its first bytes: a stream sends its chunks and then the connection is dropped (no
    /// finish chunk, no usage, no `[DONE]`, no closing chunk of the HTTP body); a non-stream answer is its JSON body
    /// cut in half under its full `Content-Length`.
    Cut(String),
    /// An HTTP error: this status and an OpenAI-style `{"error": {...}}` body carrying the message.
    Error {
        /// The HTTP status.
        status: StatusCode,
        /// The error's `message`.
        message: String,
    },
}

impl Reply {
    /// A text answer.
    #[must_use]
    pub fn text(content: impl Into<String>) -> Self {
        Self::Text(content.into())
    }

    /// A single tool call with no text before it.
    #[must_use]
    pub fn tool_call(call: ToolCallReply) -> Self {
        Self::ToolCalls {
            content: String::new(),
            calls: vec![call],
        }
    }

    /// A text answer cut off after its first bytes.
    #[must_use]
    pub fn cut(content: impl Into<String>) -> Self {
        Self::Cut(content.into())
    }

    /// An HTTP error answer.
    #[must_use]
    pub fn error(status: StatusCode, message: impl Into<String>) -> Self {
        Self::Error {
            status,
            message: message.into(),
        }
    }
}
