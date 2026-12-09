//! What a scripted reply delivers and how that becomes an HTTP response.

use bytes::Bytes;
use hyper::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use hyper::{Response, StatusCode};

use crate::answer::Answer;
use crate::api_error::{self, ApiError};
use crate::body::{ScriptedBody, Segment};
use crate::dialect::Dialect;
use crate::held::Progress;
use crate::request::ChatRequest;
use crate::script::ErrorObject;
use crate::state::Tap;
use crate::wire::{self, Meta};

/// How an answer ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ending {
    /// The answer is sent whole, with its finish chunk and `[DONE]`.
    Finish,
    /// The answer's pieces are sent and then the connection is dropped.
    Cut,
    /// The answer's pieces are sent and then nothing more.
    Stall,
    /// The answer's pieces are sent and then an `error` event ends the body.
    StreamError(ErrorObject),
}

/// The 200 response for `request`: a JSON body or a server-sent event stream, ending as `ending` says.
pub(crate) fn answer_response(
    request: &ChatRequest,
    meta: &Meta,
    answer: &Answer,
    ending: Ending,
    tap: Tap,
) -> Result<Response<ScriptedBody>, serde_json::Error> {
    let (body, content_type) = if request.stream {
        (
            stream_body(meta, answer, ending, request.include_usage, tap)?,
            "text/event-stream",
        )
    } else {
        match ending {
            // A server fails a request that is not a stream with a status, not an event.
            Ending::StreamError(error) => {
                let error = ApiError::scripted(StatusCode::INTERNAL_SERVER_ERROR, error, None);
                return Ok(error_response(&error, meta.dialect, tap));
            }
            Ending::Finish | Ending::Cut | Ending::Stall => (
                json_body(meta, answer, &ending, tap)?,
                meta.dialect.json_content_type(),
            ),
        }
    };
    let mut response = Response::new(body);
    *response.status_mut() = StatusCode::OK;
    response
        .headers_mut()
        .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
    if request.stream
        && let Some(control) = meta.dialect.stream_cache_control()
    {
        response
            .headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static(control));
    }
    Ok(response)
}

fn stream_body(
    meta: &Meta,
    answer: &Answer,
    ending: Ending,
    include_usage: bool,
    tap: Tap,
) -> Result<ScriptedBody, serde_json::Error> {
    let mut frames = vec![Segment::new(wire::stream_role(meta)?, Progress::Nothing)];
    for piece in answer.pieces(meta.dialect.first_call_delta()) {
        frames.push(Segment::new(
            wire::stream_piece(meta, &piece)?,
            Progress::Delta,
        ));
    }
    Ok(match ending {
        Ending::Cut => ScriptedBody::chunked_then_abort(frames, tap),
        Ending::Stall => ScriptedBody::chunked_then_hold(frames, tap),
        Ending::StreamError(error) => {
            frames.push(Segment::new(
                api_error::error_event(&error, meta.dialect.param_field()),
                Progress::Nothing,
            ));
            ScriptedBody::chunked(frames, tap)
        }
        Ending::Finish => {
            // `usage` rides in a chunk of its own, when the request asked for it; `timings` ride in the last chunk.
            let usage_chunk = meta.counts.has_usage() && include_usage;
            frames.push(Segment::new(
                wire::stream_finish(meta, answer, usage_chunk)?,
                Progress::Finished,
            ));
            if usage_chunk {
                frames.push(Segment::new(wire::stream_usage(meta)?, Progress::Nothing));
            }
            frames.push(Segment::new(wire::stream_done(), Progress::Nothing));
            ScriptedBody::chunked(frames, tap)
        }
    })
}

fn json_body(
    meta: &Meta,
    answer: &Answer,
    ending: &Ending,
    tap: Tap,
) -> Result<ScriptedBody, serde_json::Error> {
    let json = wire::completion_json(meta, answer)?;
    Ok(match ending {
        Ending::Cut => ScriptedBody::cut_whole(&json, tap),
        Ending::Stall => ScriptedBody::held_whole(&json, tap),
        Ending::Finish | Ending::StreamError(_) => {
            ScriptedBody::whole(json, Progress::Finished, tap)
        }
    })
}

/// The response of an error: its status, its JSON body in `dialect`'s shape, and the headers a refusal carries.
pub(crate) fn error_response(
    error: &ApiError,
    dialect: Dialect,
    tap: Tap,
) -> Response<ScriptedBody> {
    json_response(
        error.status,
        error.body(dialect.param_field()),
        dialect,
        tap,
        |headers| {
            if let Some(allow) = error.allow {
                headers.insert(ALLOW, HeaderValue::from_static(allow));
            }
            if let Some(after) = error.retry_after {
                // Whole seconds, rounded up: a server that says 0 would invite an immediate retry. Saturating, so an
                // absurd `Retry-After` is a long wait and not an overflow.
                let seconds = after
                    .as_secs()
                    .saturating_add(u64::from(after.subsec_nanos() > 0));
                headers.insert(RETRY_AFTER, HeaderValue::from(seconds));
            }
        },
    )
}

/// A 200 response with a JSON body that nothing about the answer rides on: `GET /v1/models`, `GET /health`.
pub(crate) fn json_ok(body: Bytes, dialect: Dialect, tap: Tap) -> Response<ScriptedBody> {
    json_response(StatusCode::OK, body, dialect, tap, |_| {})
}

fn json_response(
    status: StatusCode,
    body: Bytes,
    dialect: Dialect,
    tap: Tap,
    headers: impl FnOnce(&mut hyper::HeaderMap),
) -> Response<ScriptedBody> {
    let mut response = Response::new(ScriptedBody::whole(body, Progress::Nothing, tap));
    *response.status_mut() = status;
    response.headers_mut().insert(
        CONTENT_TYPE,
        HeaderValue::from_static(dialect.json_content_type()),
    );
    headers(response.headers_mut());
    response
}
