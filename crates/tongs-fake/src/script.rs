use std::time::Duration;

use hyper::StatusCode;
use hyper::header::{HeaderValue, InvalidHeaderValue};

use crate::answer::{Answer, ToolCallReply};
use crate::http_date;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ErrorCode {
    Text(String),
    Number(u16),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryAfter {
    Seconds(Duration),
    Date(Duration),
}

impl From<Duration> for RetryAfter {
    fn from(delay: Duration) -> Self {
        Self::Seconds(delay)
    }
}

impl RetryAfter {
    pub(crate) fn header(self) -> Result<HeaderValue, InvalidHeaderValue> {
        match self {
            Self::Seconds(after) => Ok(HeaderValue::from(
                after
                    .as_secs()
                    .saturating_add(u64::from(after.subsec_nanos() > 0)),
            )),
            Self::Date(at) => HeaderValue::from_str(&http_date::preferred(at.as_secs())),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorObject {
    kind: String,
    message: String,
    code: Option<ErrorCode>,
    param: Option<String>,
    numbers: Vec<(&'static str, u64)>,
}

impl ErrorObject {
    #[must_use]
    pub fn new(kind: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            message: message.into(),
            code: None,
            param: None,
            numbers: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_number(mut self, field: &'static str, value: u64) -> Self {
        self.numbers.push((field, value));
        self
    }

    pub(crate) fn numbers(&self) -> &[(&'static str, u64)] {
        &self.numbers
    }

    #[must_use]
    pub fn with_code(mut self, code: ErrorCode) -> Self {
        self.code = Some(code);
        self
    }

    #[must_use]
    pub fn with_param(mut self, param: impl Into<String>) -> Self {
        self.param = Some(param.into());
        self
    }

    pub(crate) fn kind(&self) -> &str {
        &self.kind
    }

    pub(crate) fn message(&self) -> &str {
        &self.message
    }

    pub(crate) fn code(&self) -> Option<&ErrorCode> {
        self.code.as_ref()
    }

    pub(crate) fn param(&self) -> Option<&str> {
        self.param.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Answer(Answer),
    Cut(Answer),
    Stall(Answer),
    StreamError {
        answer: Answer,
        error: ErrorObject,
    },
    EchoImages,
    Error {
        status: StatusCode,
        error: ErrorObject,
        retry_after: Option<RetryAfter>,
    },
}

impl Reply {
    #[must_use]
    pub fn text(content: impl Into<String>) -> Self {
        Self::Answer(Answer::text(content))
    }

    #[must_use]
    pub fn tool_call(call: ToolCallReply) -> Self {
        Self::Answer(Answer::tool_call(call))
    }

    #[must_use]
    pub fn cut(answer: impl Into<Answer>) -> Self {
        Self::Cut(answer.into())
    }

    #[must_use]
    pub fn stall(answer: impl Into<Answer>) -> Self {
        Self::Stall(answer.into())
    }

    #[must_use]
    pub fn stream_error(answer: impl Into<Answer>, error: ErrorObject) -> Self {
        Self::StreamError {
            answer: answer.into(),
            error,
        }
    }

    #[must_use]
    pub fn error(status: StatusCode, message: impl Into<String>) -> Self {
        Self::Error {
            status,
            error: ErrorObject::new("scripted_error", message),
            retry_after: None,
        }
    }
}
