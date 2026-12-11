//! The scripted replies a test hands the fake server.

use std::time::Duration;

use hyper::StatusCode;
use hyper::header::{HeaderValue, InvalidHeaderValue};

use crate::answer::{Answer, ToolCallReply};
use crate::http_date;

/// How an error names its `code`: a string (OpenAI's `"rate_limit_exceeded"`) or a number (bloomery sends the HTTP
/// status, `503`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCode {
    /// A JSON string.
    Text(String),
    /// A JSON number.
    Number(u16),
}

/// The `Retry-After` header a scripted refusal carries, in either of the two forms a server sends (RFC 9110, section
/// 10.2.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAfter {
    /// A delay, written in whole seconds, rounded up: a delay with a fraction is not one a header can say.
    Seconds(Duration),
    /// An instant, given as the time since the Unix epoch and written as an HTTP-date in the preferred form (`Sun, 06 Nov
    /// 1994 08:49:37 GMT`). A date has whole seconds: a fraction is cut.
    Date(Duration),
}

impl From<Duration> for RetryAfter {
    /// A delay.
    fn from(delay: Duration) -> Self {
        Self::Seconds(delay)
    }
}

impl RetryAfter {
    /// The header's value.
    ///
    /// # Errors
    ///
    /// [`InvalidHeaderValue`] when the text is not one a header holds (neither form writes such text; the case is a type's
    /// to name, not a panic).
    pub(crate) fn header(self) -> Result<HeaderValue, InvalidHeaderValue> {
        match self {
            // Whole seconds, rounded up. Saturating, so an absurd `Retry-After` is a long wait and not an overflow.
            Self::Seconds(after) => Ok(HeaderValue::from(
                after
                    .as_secs()
                    .saturating_add(u64::from(after.subsec_nanos() > 0)),
            )),
            Self::Date(at) => HeaderValue::from_str(&http_date::preferred(at.as_secs())),
        }
    }
}

/// The `error` object of an answer that failed, as an engine writes it: `{"error": {"message", "type", "code"}}` and
/// `param` where the engine's dialect writes one (design §15.1; the profile decides, see [`Profile`](crate::Profile)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorObject {
    kind: String,
    message: String,
    code: Option<ErrorCode>,
    param: Option<String>,
}

impl ErrorObject {
    /// An error of this `type` and `message`, with `code` null until [`ErrorObject::with_code`] sets one and no `param`
    /// until [`ErrorObject::with_param`] names one.
    #[must_use]
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
            code: None,
            param: None,
        }
    }

    /// This error with its `code` set.
    #[must_use]
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    /// This error naming `param` as the request field at fault. A dialect that writes no `param` leaves it out.
    #[must_use]
    pub fn with_param(mut self, param: impl Into<String>) -> Self {
        self.param = Some(param.into());
        self
    }

    /// The error's `type`.
    pub(crate) fn kind(&self) -> &str {
        &self.kind
    }

    /// The error's `message`.
    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    /// The error's `code`, when it has one.
    pub(crate) fn code(&self) -> Option<&ErrorCode> {
        self.code.as_ref()
    }

    /// The request field at fault, when the error names one.
    pub(crate) fn param(&self) -> Option<&str> {
        self.param.as_deref()
    }
}

/// One scripted answer to one chat request.
///
/// Every reply that carries an [`Answer`] streams it in pieces and then ends the way the variant says; a request that
/// does not stream gets the same answer as one JSON body (see each variant for what that means). The prompt is read,
/// counted and held for every variant but [`Reply::Error`]; the held answer is the pieces sent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    /// The answer, then the finish chunk, the usage chunk when asked for, and `[DONE]`.
    Answer(Answer),
    /// The answer's pieces, then the connection is dropped: no finish chunk, no usage, no `[DONE]`, no closing chunk of
    /// the HTTP body. A non-stream request gets its JSON body cut in half under its full `Content-Length`.
    Cut(Answer),
    /// The answer's pieces, then silence: the connection stays open and nothing more is sent until the client leaves.
    /// It gives a client a stream to cancel or drop at a known point: after exactly these pieces. A non-stream request
    /// gets the head and no body.
    Stall(Answer),
    /// The answer's pieces, then an `error` event in place of the rest, and the body ends cleanly with no `[DONE]`
    /// (bloomery's shape for a failure after the stream began). A non-stream request gets a 500 with the error.
    StreamError {
        /// The pieces sent before the error.
        answer: Answer,
        /// The error event's object.
        error: ErrorObject,
    },
    /// A finished text answer that says what the fake decoded of the request's images: the line `images: <n>`, then one
    /// line for each image in the order the request carried them, `<media> <bytes> bytes sha256 <hex>`, the length and the
    /// SHA-256 of the bytes the fake's own base64 decoder read. A test compares them with the file the client read. A
    /// request with no image is answered `images: 0`.
    EchoImages,
    /// An HTTP error before any stream. The prompt is not read: nothing is counted or held.
    Error {
        /// The HTTP status.
        status: StatusCode,
        /// The body's `error` object.
        error: ErrorObject,
        /// The `Retry-After` header.
        retry_after: Option<RetryAfter>,
    },
}

impl Reply {
    /// A finished text answer.
    #[must_use]
    pub fn text(content: impl Into<String>) -> Self {
        Self::Answer(Answer::text(content))
    }

    /// A finished answer of a single tool call with no text.
    #[must_use]
    pub fn tool_call(call: ToolCallReply) -> Self {
        Self::Answer(Answer::tool_call(call))
    }

    /// An answer cut off after its pieces ([`Reply::Cut`]).
    #[must_use]
    pub fn cut(answer: impl Into<Answer>) -> Self {
        Self::Cut(answer.into())
    }

    /// An answer that goes silent after its pieces ([`Reply::Stall`]).
    #[must_use]
    pub fn stall(answer: impl Into<Answer>) -> Self {
        Self::Stall(answer.into())
    }

    /// An answer that ends in an error event ([`Reply::StreamError`]).
    #[must_use]
    pub fn stream_error(answer: impl Into<Answer>, error: ErrorObject) -> Self {
        Self::StreamError {
            answer: answer.into(),
            error,
        }
    }

    /// An HTTP error with this status and message, type `scripted_error`, a null code and no `Retry-After`. For the rest,
    /// build [`Reply::Error`] with an [`ErrorObject`].
    #[must_use]
    pub fn error(status: StatusCode, message: impl Into<String>) -> Self {
        Self::Error {
            status,
            error: ErrorObject::new("scripted_error", message),
            retry_after: None,
        }
    }
}
