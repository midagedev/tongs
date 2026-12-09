//! What a scripted reply delivers and how that becomes an HTTP response.

use hyper::header::{CACHE_CONTROL, CONTENT_TYPE, HeaderValue};
use hyper::{Response, StatusCode};

use crate::body::ScriptedBody;
use crate::prefix::Counts;
use crate::request::ChatRequest;
use crate::script::{Reply, ToolCallReply};
use crate::wire::{self, ApiError, Meta};

/// The model name of an answer whose request named none.
const DEFAULT_MODEL: &str = "tongs-fake";

/// How an answer ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ending {
    /// The answer is sent whole.
    Complete,
    /// The answer is cut off after its first bytes.
    Cut,
}

/// The content of an answer that is not an error: its text, its calls and how it ends.
#[derive(Debug)]
pub(crate) struct Delivery {
    content: String,
    calls: Vec<ToolCallReply>,
    ending: Ending,
}

impl Delivery {
    /// What `reply` delivers. A scripted error delivers nothing: it comes back as the error to answer with.
    pub(crate) fn of(reply: Reply) -> Result<Self, ApiError> {
        match reply {
            Reply::Text(content) => Ok(Self::new(content, Vec::new(), Ending::Complete)),
            Reply::ToolCalls { content, calls } => Ok(Self::new(content, calls, Ending::Complete)),
            Reply::Cut(content) => Ok(Self::new(content, Vec::new(), Ending::Cut)),
            Reply::Error { status, message } => Err(ApiError::scripted(status, message)),
        }
    }

    fn new(content: String, calls: Vec<ToolCallReply>, ending: Ending) -> Self {
        Self {
            content,
            calls,
            ending,
        }
    }

    /// The 200 response for `request`: a JSON body or a server-sent event stream, whole or cut, reporting `counts`.
    pub(crate) fn response(
        &self,
        request: &ChatRequest,
        id: String,
        counts: Counts,
    ) -> Result<Response<ScriptedBody>, serde_json::Error> {
        let model = request.model.as_deref().unwrap_or(DEFAULT_MODEL).to_owned();
        let completion = wire::completion_tokens(&self.content, &self.calls);
        let meta = Meta {
            id,
            model,
            counts,
            completion,
        };
        let (body, content_type) = if request.stream {
            (
                self.stream_body(&meta, request.stream_options.include_usage)?,
                "text/event-stream",
            )
        } else {
            (self.json_body(&meta)?, "application/json")
        };
        let mut response = Response::new(body);
        *response.status_mut() = StatusCode::OK;
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        if request.stream {
            response
                .headers_mut()
                .insert(CACHE_CONTROL, HeaderValue::from_static("no-cache"));
        }
        Ok(response)
    }

    fn stream_body(
        &self,
        meta: &Meta,
        include_usage: bool,
    ) -> Result<ScriptedBody, serde_json::Error> {
        let mut events = wire::stream_opening(meta, &self.content, &self.calls)?;
        match self.ending {
            Ending::Cut => Ok(ScriptedBody::chunked_then_abort(events)),
            Ending::Complete => {
                events.extend(wire::stream_closing(meta, &self.calls, include_usage)?);
                Ok(ScriptedBody::chunked(events))
            }
        }
    }

    fn json_body(&self, meta: &Meta) -> Result<ScriptedBody, serde_json::Error> {
        let json = wire::completion_json(meta, &self.content, &self.calls)?;
        Ok(match self.ending {
            Ending::Cut => ScriptedBody::cut_whole(&json),
            Ending::Complete => ScriptedBody::whole(json),
        })
    }
}
