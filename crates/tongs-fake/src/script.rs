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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Pacing {
    pub(crate) first_byte: Duration,
    pub(crate) between_deltas: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paced {
    reply: Box<Reply>,
    pacing: Pacing,
}

impl Paced {
    pub(crate) fn into_parts(self) -> (Reply, Pacing) {
        (*self.reply, self.pacing)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Paced(Paced),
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

    #[must_use]
    pub fn after(self, first_byte: Duration) -> Self {
        self.repaced(|pacing| pacing.first_byte = first_byte)
    }

    #[must_use]
    pub fn paced(self, between_deltas: Duration) -> Self {
        self.repaced(|pacing| pacing.between_deltas = between_deltas)
    }

    fn repaced(self, change: impl FnOnce(&mut Pacing)) -> Self {
        let (reply, mut pacing) = match self {
            Self::Paced(paced) => paced.into_parts(),
            unpaced @ (Self::Answer(_)
            | Self::Cut(_)
            | Self::Stall(_)
            | Self::StreamError { .. }
            | Self::EchoImages
            | Self::Error { .. }) => (unpaced, Pacing::default()),
        };
        change(&mut pacing);
        Self::Paced(Paced {
            reply: Box::new(reply),
            pacing,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reply_paced_twice_keeps_both_delays_around_the_one_reply() {
        let thinking = Duration::from_millis(300);
        let gap = Duration::from_millis(20);
        let reply = Reply::text("hi").after(thinking).paced(gap);
        let Reply::Paced(paced) = reply.clone() else {
            panic!("a paced reply is the Paced variant, got {reply:?}");
        };
        assert_eq!(
            paced.into_parts(),
            (
                Reply::text("hi"),
                Pacing {
                    first_byte: thinking,
                    between_deltas: gap
                }
            ),
            "the second call changes the pacing of the same reply and does not wrap it again"
        );
        assert_eq!(
            Reply::text("hi").paced(gap).after(thinking),
            reply,
            "the order of the two calls does not matter"
        );
        assert_eq!(
            reply.after(Duration::ZERO),
            Reply::text("hi").paced(gap),
            "a later call replaces the earlier delay of its kind"
        );
    }
}
