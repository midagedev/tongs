use std::time::Duration;

use bytes::Bytes;
use hyper::header::{ALLOW, CACHE_CONTROL, CONTENT_TYPE, HeaderValue, RETRY_AFTER};
use hyper::{Response, StatusCode};

use crate::answer::Answer;
use crate::api_error::{self, ApiError};
use crate::body::{ScriptedBody, Segment};
use crate::config::Page;
use crate::dialect::Dialect;
use crate::held::Progress;
use crate::request::ChatRequest;
use crate::script::{ErrorObject, RetryAfter};
use crate::state::Tap;
use crate::wire::{self, Meta};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Ending {
    Finish,
    Cut,
    Stall,
    StreamError(ErrorObject),
}

pub(crate) fn answer_response(
    request: &ChatRequest,
    meta: &Meta,
    answer: &Answer,
    ending: Ending,
    between_deltas: Duration,
    tap: Tap,
) -> Result<Response<ScriptedBody>, serde_json::Error> {
    let (body, content_type) = if request.stream {
        (
            stream_body(meta, answer, ending, request.include_usage, tap)?.paced(between_deltas),
            "text/event-stream",
        )
    } else {
        match ending {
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

pub(crate) fn error_response(
    error: &ApiError,
    dialect: Dialect,
    tap: Tap,
) -> Response<ScriptedBody> {
    let retry_after = match error.retry_after.map(RetryAfter::header).transpose() {
        Ok(value) => value,
        Err(source) => return error_response(&ApiError::bad_header(&source), dialect, tap),
    };
    json_response(
        error.status,
        error.body(dialect.param_field()),
        dialect,
        tap,
        |headers| {
            if let Some(allow) = error.allow {
                headers.insert(ALLOW, HeaderValue::from_static(allow));
            }
            if let Some(value) = retry_after {
                headers.insert(RETRY_AFTER, value);
            }
        },
    )
}

pub(crate) fn scripted_page(page: &Page, dialect: Dialect, tap: Tap) -> Response<ScriptedBody> {
    match page {
        Page::Body { content_type, body } => with_type(
            json_response(
                StatusCode::OK,
                Bytes::from(body.clone().into_bytes()),
                dialect,
                tap,
                |_| {},
            ),
            content_type,
        ),
        Page::Status { status, body } => with_type(
            json_response(
                *status,
                Bytes::from(body.clone().into_bytes()),
                dialect,
                tap,
                |_| {},
            ),
            "application/json",
        ),
        Page::Hold => with_type(
            Response::new(ScriptedBody::held_whole(&Bytes::from_static(b"{}"), tap)),
            dialect.json_content_type(),
        ),
        Page::Cut { body } => with_type(
            Response::new(ScriptedBody::cut_whole(&Bytes::from(body.clone()), tap)),
            dialect.json_content_type(),
        ),
    }
}

fn with_type(mut response: Response<ScriptedBody>, content_type: &str) -> Response<ScriptedBody> {
    if let Ok(value) = HeaderValue::from_str(content_type) {
        response.headers_mut().insert(CONTENT_TYPE, value);
    }
    response
}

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
