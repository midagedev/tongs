//! The error answers: an HTTP refusal and the JSON error object, written in the shape of the dialect that serves it.

use bytes::Bytes;
use hyper::StatusCode;
use hyper::header::InvalidHeaderValue;
use serde::Serialize;

use crate::dialect::ParamField;
use crate::script::{ErrorCode, ErrorObject, RetryAfter};

/// An error answer: the status and the `{"error": {...}}` body it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ApiError {
    pub(crate) status: StatusCode,
    error: ErrorObject,
    /// The `Allow` header of a 405.
    pub(crate) allow: Option<&'static str>,
    /// The `Retry-After` header of a scripted refusal.
    pub(crate) retry_after: Option<RetryAfter>,
}

impl ApiError {
    /// 400: the request is not a chat request. `param` names the request field at fault, where there is one: the
    /// captured bloomery error has it (`40-bad-messages`), the captured `llama-server` one never does.
    pub(crate) fn invalid_request(message: String, param: Option<&str>) -> Self {
        let error = ErrorObject::new("invalid_request_error", message)
            .with_code(ErrorCode::Number(StatusCode::BAD_REQUEST.as_u16()));
        Self::scripted(
            StatusCode::BAD_REQUEST,
            match param {
                Some(param) => error.with_param(param),
                None => error,
            },
            None,
        )
    }

    /// 500: the server threw while it read the request. `llama-server` answers an image part it has no projector for so
    /// [m: build 12774, 2026-12-11]: type `server_error`, code 500.
    pub(crate) fn server_error(message: &str) -> Self {
        Self::named(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            ErrorCode::Number(StatusCode::INTERNAL_SERVER_ERROR.as_u16()),
            message.to_owned(),
        )
    }

    /// 404: no route at this path.
    pub(crate) fn not_found(path: &str) -> Self {
        Self::named(
            StatusCode::NOT_FOUND,
            "not_found_error",
            ErrorCode::Number(StatusCode::NOT_FOUND.as_u16()),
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
                ErrorCode::Number(StatusCode::METHOD_NOT_ALLOWED.as_u16()),
                message,
            )
        }
    }

    /// 500: a chat request arrived after the script's last reply. Its type and code name the fake, so a test can tell it
    /// from a scripted failure.
    pub(crate) fn script_exhausted(answered: usize) -> Self {
        let message = format!("the script holds {answered} replies and all are used");
        Self::named(
            StatusCode::INTERNAL_SERVER_ERROR,
            "tongs_fake_error",
            ErrorCode::Text("script_exhausted".to_owned()),
            message,
        )
    }

    /// 500: the fake could not write its own answer.
    pub(crate) fn internal(source: &serde_json::Error) -> Self {
        let message = format!("the fake could not serialise its answer: {source}");
        Self::named(
            StatusCode::INTERNAL_SERVER_ERROR,
            "tongs_fake_error",
            ErrorCode::Text("serialisation_failed".to_owned()),
            message,
        )
    }

    /// 500: a scripted header is not a value a header holds.
    pub(crate) fn bad_header(source: &InvalidHeaderValue) -> Self {
        let message = format!("the fake could not write a scripted header: {source}");
        Self::named(
            StatusCode::INTERNAL_SERVER_ERROR,
            "tongs_fake_error",
            ErrorCode::Text("bad_header".to_owned()),
            message,
        )
    }

    /// The error a script asked for.
    pub(crate) fn scripted(
        status: StatusCode,
        error: ErrorObject,
        retry_after: Option<RetryAfter>,
    ) -> Self {
        Self {
            status,
            error,
            allow: None,
            retry_after,
        }
    }

    fn named(status: StatusCode, kind: &str, code: ErrorCode, message: String) -> Self {
        Self::scripted(
            status,
            ErrorObject::new(kind, message).with_code(code),
            None,
        )
    }

    /// The JSON body of this error.
    pub(crate) fn body(&self, param: ParamField) -> Bytes {
        error_json(&self.error, param)
    }
}

/// `{"error": {"code", "message", "type"}}` and `param` last where the dialect writes one: bloomery's key order
/// (`tests/shapes/bloomery/40-bad-messages`), which `llama-server` shares less the `param`.
#[derive(Serialize)]
struct ErrorBody<'a> {
    error: ErrorFields<'a>,
}

#[derive(Serialize)]
struct ErrorFields<'a> {
    code: Option<Code<'a>>,
    message: &'a str,
    #[serde(rename = "type")]
    kind: &'a str,
    #[serde(skip_serializing_if = "Param::is_absent")]
    param: Param<'a>,
}

/// The `code` of an error: a number or a string.
#[derive(Serialize)]
#[serde(untagged)]
enum Code<'a> {
    Number(u16),
    Text(&'a str),
}

/// The `param` of an error: left out, written as `null`, or the field at fault.
enum Param<'a> {
    Absent,
    Null,
    Field(&'a str),
}

impl Param<'_> {
    fn is_absent(&self) -> bool {
        matches!(self, Param::Absent)
    }
}

impl Serialize for Param<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Param::Absent | Param::Null => serializer.serialize_none(),
            Param::Field(field) => serializer.serialize_str(field),
        }
    }
}

fn error_json(error: &ErrorObject, param: ParamField) -> Bytes {
    let code = error.code().map(|code| match code {
        ErrorCode::Text(text) => Code::Text(text),
        ErrorCode::Number(number) => Code::Number(*number),
    });
    let param = match (param, error.param()) {
        (ParamField::Never, _) | (ParamField::WhenNamed, None) => Param::Absent,
        (ParamField::WhenNamed | ParamField::Always, Some(field)) => Param::Field(field),
        (ParamField::Always, None) => Param::Null,
    };
    let body = ErrorBody {
        error: ErrorFields {
            code,
            message: error.message(),
            kind: error.kind(),
            param,
        },
    };
    // A struct of strings and numbers serialises; if it ever cannot, an empty object is a body that fails a client's
    // parse loudly and is no plausible answer.
    serde_json::to_vec(&body).map_or_else(|_| Bytes::from_static(b"{}"), Bytes::from)
}

/// The event that ends a stream that failed after it began.
pub(crate) fn error_event(error: &ErrorObject, param: ParamField) -> Bytes {
    let mut event = b"data: ".to_vec();
    event.extend_from_slice(&error_json(error, param));
    event.extend_from_slice(b"\n\n");
    Bytes::from(event)
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    fn body_of(error: &ErrorObject, param: ParamField) -> Value {
        serde_json::from_slice(&error_json(error, param)).unwrap_or(Value::Null)
    }

    #[test]
    fn param_is_written_as_the_dialect_writes_it() {
        let named = ErrorObject::new("invalid_request_error", "bad")
            .with_code(ErrorCode::Number(400))
            .with_param("messages");
        let unnamed =
            ErrorObject::new("invalid_request_error", "bad").with_code(ErrorCode::Number(400));
        let param =
            |shape, error: &ErrorObject| body_of(error, shape).pointer("/error/param").cloned();
        assert_eq!(
            param(ParamField::Always, &named),
            Some(json!("messages")),
            "OpenAI's shape names the field"
        );
        assert_eq!(
            param(ParamField::Always, &unnamed),
            Some(Value::Null),
            "and has a null param when no field is at fault"
        );
        assert_eq!(
            param(ParamField::WhenNamed, &named),
            Some(json!("messages")),
            "bloomery names the field at fault (40-bad-messages)"
        );
        assert_eq!(
            param(ParamField::WhenNamed, &unnamed),
            None,
            "and writes no param for an error that names no field (41-bad-json)"
        );
        assert_eq!(
            param(ParamField::Never, &named),
            None,
            "llama-server never writes one"
        );
    }

    #[test]
    fn a_refusal_the_fake_makes_carries_the_status_as_a_number_code() {
        let refusal = ApiError::invalid_request("no".to_owned(), Some("messages"));
        let body: Value =
            serde_json::from_slice(&refusal.body(ParamField::WhenNamed)).unwrap_or(Value::Null);
        assert_eq!(
            body,
            json!({"error": {"code": 400, "message": "no", "param": "messages", "type": "invalid_request_error"}}),
            "the captured shape of 40-bad-messages: a numeric code, a type, the field"
        );
    }

    #[test]
    fn the_refusal_of_images_llama_server_makes_is_its_measured_body_byte_for_byte() {
        let refusal = ApiError::server_error(
            "image input is not supported - hint: if this is unexpected, you may need to provide the mmproj",
        );
        assert_eq!(
            refusal.status,
            StatusCode::INTERNAL_SERVER_ERROR,
            "llama-server answers a text-only model's image with 500, not 400"
        );
        // Captured 2026-12-11 from llama-server 1.1.0 (build 12774, commit 171527522) on a text-only model.
        let measured = r#"{"error":{"code":500,"message":"image input is not supported - hint: if this is unexpected, you may need to provide the mmproj","type":"server_error"}}"#;
        assert_eq!(
            String::from_utf8_lossy(&refusal.body(ParamField::Never)),
            measured,
            "the body the real server sent: a number code, the type server_error, no param"
        );
    }
}
