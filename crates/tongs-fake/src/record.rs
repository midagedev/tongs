//! What the fake saw of one request and how it answered.

use std::time::{Duration, Instant};

use hyper::StatusCode;

use crate::units::Tokens;

/// What the fake saw of one request and how it answered.
///
/// Every request is recorded, whatever its path or answer: a chat request, `GET /v1/models`, a refused route. The two
/// instants are `std::time::Instant`s on the real clock, so a test that pauses tokio's clock still reads them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedRequest {
    /// The HTTP method.
    pub method: String,
    /// The request path, without the query.
    pub path: String,
    /// The body as received. A body that is not UTF-8 is recorded with replacement characters (it is answered 400).
    pub body: String,
    /// The HTTP status of the answer (a cut reply records the 200 it started with).
    pub status: StatusCode,
    /// The prompt's tokens as the server processed it; `None` when no prompt was read (an error before the prompt, or
    /// a route that is not a chat request). This is what the fake counted, whether or not the answer reported it.
    pub prompt_tokens: Option<Tokens>,
    /// The prompt's tokens the server did not read again; `None` exactly when `prompt_tokens` is.
    pub cached_tokens: Option<Tokens>,
    /// The bytes of the answer's body the fake handed to the connection, in order and without HTTP's framing: the
    /// server-sent events of a stream as far as they were sent, or the JSON body (half of it for a cut one). Empty
    /// while nothing is sent.
    pub answer: Vec<u8>,
    /// When the request reached the fake: taken as the connection hands the request over, before its body is read or
    /// parsed, so the fake's own work on this request is not in it. It follows the request's first byte by the time
    /// the server needs to read the request line and headers, microseconds on loopback.
    pub first_byte_at: Instant,
    /// When the fake handed the answer's last byte to the connection, which writes it out microseconds later; `None`
    /// while nothing is sent. A stream the client left is stamped at its last frame.
    pub answer_last_byte_at: Option<Instant>,
}

impl RecordedRequest {
    /// The time from `previous`'s last answer byte to this request's first byte: with a client that does nothing in
    /// between but its own work, the client's time between two requests. `None` when `previous` sent no byte, or this
    /// request came first.
    ///
    /// Requests of every route are recorded, so `previous` is the request just before this one in
    /// [`FakeServer::requests`](crate::FakeServer::requests) when a client sends nothing but chat requests.
    #[must_use]
    pub fn gap_since(&self, previous: &Self) -> Option<Duration> {
        let sent = previous.answer_last_byte_at?;
        self.first_byte_at.checked_duration_since(sent)
    }
}
