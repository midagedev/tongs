//! JSON-RPC 2.0 as MCP's stdio transport frames it: one message per line, no newline inside a message. The lines tongs
//! writes are built here byte by byte (the crate's one string rule, [`write_json_str`]) from typed values; the lines a
//! server writes are read into typed, borrowed views. Every method tongs sends or reads is a case of an enum here, so
//! nothing dispatches on a string past this file.

use std::borrow::Cow;
use std::fmt;
use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::wire::write_json_str;

/// The JSON-RPC version every message carries.
const JSONRPC: &str = "2.0";

/// JSON-RPC's code for a method the receiver does not have.
pub(super) const METHOD_NOT_FOUND: i64 = -32601;

/// How much of an unreadable line an error quotes.
// PIN(2026-12-10): design value; enough to recognise a banner or a log line, short enough for one terminal line.
const QUOTED_BYTES: usize = 80;

/// The longest id of a server's request that tongs echoes back: an answer carries the id byte for byte, and a longer one
/// ends the connection by name rather than fill the writer's queue with megabytes.
// PIN(2026-12-10): design value; an id is a number or a UUID-sized string (a UUID is 38 bytes with its quotes), and 256
// leaves room for an opaque token.
const MAX_PEER_ID: usize = 256;

/// The id of a request tongs sent: a whole number from 1, made only by [`IdSource`] (or read back from a reply), so an
/// id tongs never issued cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct RequestId(NonZeroU64);

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// The ids of one connection, issued in order from 1.
pub(super) struct IdSource(AtomicU64);

impl IdSource {
    pub(super) const fn new() -> Self {
        Self(AtomicU64::new(0))
    }

    /// The next id.
    pub(super) fn next(&self) -> RequestId {
        // 2^64 requests are never sent; the saturation only keeps the arithmetic total.
        RequestId(NonZeroU64::MIN.saturating_add(self.0.fetch_add(1, Ordering::Relaxed)))
    }
}

/// The id of a request the server sent, as the JSON it wrote, so the answer echoes it byte for byte. Built only by
/// [`new`](Self::new), which refuses an id too long to echo.
#[derive(Clone, Copy, Debug)]
pub(super) struct PeerId<'a>(&'a RawValue);

impl<'a> PeerId<'a> {
    /// `id` as the server wrote it, or what is wrong with it (the text follows the server's name in
    /// [`McpError::Protocol`](super::McpError)).
    fn new(id: &'a RawValue) -> Result<Self, String> {
        let len = id.get().len();
        if len > MAX_PEER_ID {
            return Err(format!(
                "sent a request whose id is {len} bytes, over the {MAX_PEER_ID} tongs echoes back"
            ));
        }
        Ok(Self(id))
    }
}

/// A request tongs sends. A new one is a compile error at every place that decides by method.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// `initialize`, the handshake.
    Initialize,
    /// `tools/list`, one page of the tool list.
    ToolsList,
    /// `tools/call`, one call of a tool.
    ToolsCall,
}

impl Method {
    /// The method's name on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Initialize => "initialize",
            Self::ToolsList => "tools/list",
            Self::ToolsCall => "tools/call",
        }
    }

    /// How a request of this method is withdrawn once its line is out: MCP forbids cancelling `initialize`.
    pub(super) const fn withdrawal(self) -> Withdrawal {
        match self {
            Self::Initialize => Withdrawal::Silent,
            Self::ToolsList | Self::ToolsCall => Withdrawal::Notify,
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the server is told when a sent request is given up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Withdrawal {
    /// `notifications/cancelled`.
    Notify,
    /// Nothing.
    Silent,
}

/// Why tongs gave a request up: the `reason` of its `notifications/cancelled`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum GiveUp {
    /// The caller's token fired.
    Cancelled,
    /// The call's deadline passed.
    TimedOut,
    /// The caller dropped the call.
    Dropped,
}

impl GiveUp {
    const fn reason(self) -> &'static str {
        match self {
            Self::Cancelled => "cancelled",
            Self::TimedOut => "timed out",
            Self::Dropped => "dropped",
        }
    }
}

/// A notification tongs sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Notice {
    /// `notifications/initialized`: the handshake is done.
    Initialized,
    /// `notifications/cancelled` for request `id`.
    Cancelled {
        /// The request.
        id: RequestId,
        /// Why.
        why: GiveUp,
    },
}

/// A request the server sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PeerRequest {
    /// `ping`, answered with an empty result.
    Ping,
    /// Anything else (sampling, elicitation, roots): client features tongs does not offer, answered "method not found".
    Unoffered,
}

/// A notification the server sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum PeerNotice {
    /// `notifications/tools/list_changed`: counted, never applied (the tool list is frozen at connect).
    ToolsListChanged,
    /// Any other notification (logging, progress): read and dropped.
    Other,
}

/// A JSON-RPC error a server answered with: the code, the message and the data as received.
#[derive(Debug, Deserialize)]
pub(super) struct RpcError {
    /// The code.
    pub(super) code: i64,
    /// The message.
    pub(super) message: String,
    /// Whatever the server added, as its JSON text; JSON-RPC leaves its shape to the server.
    #[serde(default)]
    pub(super) data: Option<Box<RawValue>>,
}

/// One message a server sent.
#[derive(Debug)]
pub(super) enum Incoming<'a> {
    /// The answer to a request tongs sent: its id, and the result's JSON or the error.
    Reply {
        /// The id, which tongs issued.
        id: RequestId,
        /// The result as its JSON text, or the error.
        outcome: Result<Box<RawValue>, RpcError>,
    },
    /// A request from the server.
    Request {
        /// The id as the server wrote it, echoed in the answer.
        id: PeerId<'a>,
        /// What it asks.
        request: PeerRequest,
    },
    /// A notification from the server.
    Notification(PeerNotice),
}

/// The fields of any JSON-RPC message, each as received.
#[derive(Deserialize)]
struct Envelope<'a> {
    #[serde(default, borrow)]
    jsonrpc: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    id: Option<&'a RawValue>,
    #[serde(default, borrow)]
    method: Option<Cow<'a, str>>,
    #[serde(default, borrow)]
    result: Option<&'a RawValue>,
    #[serde(default)]
    error: Option<RpcError>,
}

/// Reads one line a server wrote (without its newline) into the messages it holds: one, or a batch's several (MCP
/// 2025-03-26 lets a server send batches).
///
/// The `Err` is what was wrong, written to follow the server's name in [`McpError::Protocol`](super::McpError).
pub(super) fn parse(line: &str) -> Result<Vec<Incoming<'_>>, String> {
    if line.trim_start().starts_with('[') {
        let batch: Vec<&RawValue> = serde_json::from_str(line)
            .map_err(|error| format!("sent a batch that is not JSON ({error}): {}", quote(line)))?;
        if batch.is_empty() {
            return Err("sent an empty batch".to_owned());
        }
        return batch.into_iter().map(|one| message(one.get())).collect();
    }
    Ok(vec![message(line)?])
}

/// Reads and classifies one message by which of its fields are present.
fn message(text: &str) -> Result<Incoming<'_>, String> {
    let envelope: Envelope<'_> = serde_json::from_str(text).map_err(|_| {
        format!(
            "sent a line that is not a JSON-RPC message: {}",
            quote(text)
        )
    })?;
    if envelope.jsonrpc.as_deref() != Some(JSONRPC) {
        return Err(format!(
            "sent a message without \"jsonrpc\": \"2.0\": {}",
            quote(text)
        ));
    }
    let shapeless = || {
        format!(
            "sent a message that is neither a request, a notification nor a response: {}",
            quote(text)
        )
    };
    match (envelope.method, envelope.id) {
        (Some(method), Some(id)) => match (envelope.result, envelope.error) {
            (None, None) => Ok(Incoming::Request {
                id: PeerId::new(id)?,
                request: peer_request(&method),
            }),
            (Some(_), _) | (None, Some(_)) => Err(shapeless()),
        },
        (Some(method), None) => match (envelope.result, envelope.error) {
            (None, None) => Ok(Incoming::Notification(peer_notice(&method))),
            (Some(_), _) | (None, Some(_)) => Err(shapeless()),
        },
        (None, Some(id)) => match (envelope.result, envelope.error) {
            (Some(result), None) => Ok(Incoming::Reply {
                id: our_id(id)?,
                outcome: Ok(result.to_owned()),
            }),
            (None, Some(error)) => Ok(Incoming::Reply {
                id: our_id(id)?,
                outcome: Err(error),
            }),
            (Some(_), Some(_)) | (None, None) => Err(shapeless()),
        },
        (None, None) => match (envelope.result, envelope.error) {
            (None, Some(error)) => Err(format!(
                "answered a request it could not read ({}: {})",
                error.code, error.message
            )),
            (Some(_), _) | (None, None) => Err(shapeless()),
        },
    }
}

/// What a server's request asks, by its method.
fn peer_request(method: &str) -> PeerRequest {
    if method == "ping" {
        PeerRequest::Ping
    } else {
        PeerRequest::Unoffered
    }
}

/// What a server's notification says, by its method.
fn peer_notice(method: &str) -> PeerNotice {
    if method == "notifications/tools/list_changed" {
        PeerNotice::ToolsListChanged
    } else {
        PeerNotice::Other
    }
}

/// The id of a reply as tongs issued it: a whole number from 1. Any other id answers nothing tongs sent.
fn our_id(id: &RawValue) -> Result<RequestId, String> {
    serde_json::from_str(id.get()).map(RequestId).map_err(|_| {
        format!(
            "answered request id {}, which tongs never sent",
            quote(id.get())
        )
    })
}

/// The start of `text`, cut on a character boundary, as a quoted string.
fn quote(text: &str) -> String {
    let mut end = text.len().min(QUOTED_BYTES);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let shown = text.get(..end).unwrap_or_default();
    if end < text.len() {
        format!("{shown:?}…")
    } else {
        format!("{shown:?}")
    }
}

/// The line of a request: `{"jsonrpc":"2.0","id":<id>,"method":<method>,"params":<params>}` and its newline.
/// `params` is JSON without a newline.
pub(super) fn request(id: RequestId, method: Method, params: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64 + params.len());
    out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
    out.extend_from_slice(id.to_string().as_bytes());
    out.extend_from_slice(br#","method":"#);
    write_json_str(&mut out, method.as_str());
    out.extend_from_slice(br#","params":"#);
    out.extend_from_slice(params);
    out.extend_from_slice(b"}\n");
    out
}

/// The line of a notification.
pub(super) fn notification(notice: Notice) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    out.extend_from_slice(br#"{"jsonrpc":"2.0","method":"#);
    match notice {
        Notice::Initialized => write_json_str(&mut out, "notifications/initialized"),
        Notice::Cancelled { id, why } => {
            write_json_str(&mut out, "notifications/cancelled");
            out.extend_from_slice(br#","params":"#);
            out.extend_from_slice(&object(&[
                ("requestId", id.to_string().as_bytes()),
                ("reason", &string(why.reason())),
            ]));
        }
    }
    out.extend_from_slice(b"}\n");
    out
}

/// The answer to a server's request.
pub(super) fn answer(id: PeerId<'_>, request: PeerRequest) -> Vec<u8> {
    let mut out = Vec::with_capacity(96);
    out.extend_from_slice(br#"{"jsonrpc":"2.0","id":"#);
    out.extend_from_slice(id.0.get().as_bytes());
    match request {
        PeerRequest::Ping => out.extend_from_slice(br#","result":{}}"#),
        PeerRequest::Unoffered => {
            out.extend_from_slice(br#","error":{"code":"#);
            out.extend_from_slice(METHOD_NOT_FOUND.to_string().as_bytes());
            out.extend_from_slice(br#","message":"Method not found"}}"#);
        }
    }
    out.push(b'\n');
    out
}

/// A JSON object, `{"<key>":<value>,...}`, from values the caller already wrote: each is JSON without a newline.
pub(super) fn object(fields: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::with_capacity(64);
    out.push(b'{');
    for (at, (key, value)) in fields.iter().enumerate() {
        if at > 0 {
            out.push(b',');
        }
        write_json_str(&mut out, key);
        out.push(b':');
        out.extend_from_slice(value);
    }
    out.push(b'}');
    out
}

/// `text` as a JSON string.
pub(super) fn string(text: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len() + 2);
    write_json_str(&mut out, text);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u64) -> RequestId {
        RequestId(NonZeroU64::new(n).unwrap())
    }

    #[test]
    fn replies_requests_and_notifications_are_told_apart() {
        let reply = parse(r#"{"jsonrpc":"2.0","id":3,"result":{"ok":true}}"#).unwrap();
        assert!(
            matches!(&reply[..], [Incoming::Reply { id: got, outcome: Ok(result) }] if *got == id(3) && result.get() == r#"{"ok":true}"#),
            "a result answers id 3 with its JSON as sent: {reply:?}"
        );
        let refused =
            parse(r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32602,"message":"bad","data":{}}}"#)
                .unwrap();
        assert!(
            matches!(&refused[..], [Incoming::Reply { id: got, outcome: Err(RpcError { code: -32602, message, data: Some(data) }) }] if *got == id(4) && message == "bad" && data.get() == "{}"),
            "an error answers id 4 with its code, message and data: {refused:?}"
        );
        let asked =
            parse(r#"{"jsonrpc":"2.0","id":"s1","method":"sampling/createMessage","params":{}}"#)
                .unwrap();
        assert!(
            matches!(&asked[..], [Incoming::Request { id: PeerId(got), request: PeerRequest::Unoffered }] if got.get() == r#""s1""#),
            "a request keeps its id as written: {asked:?}"
        );
        let pinged = parse(r#"{"jsonrpc":"2.0","id":9,"method":"ping"}"#).unwrap();
        assert!(
            matches!(
                &pinged[..],
                [Incoming::Request {
                    request: PeerRequest::Ping,
                    ..
                }]
            ),
            "a ping is told apart: {pinged:?}"
        );
        let told =
            parse(r#"{"jsonrpc":"2.0","method":"notifications/tools/list_changed"}"#).unwrap();
        assert!(
            matches!(
                &told[..],
                [Incoming::Notification(PeerNotice::ToolsListChanged)]
            ),
            "a notification has no id: {told:?}"
        );
    }

    #[test]
    fn a_batch_is_read_as_its_messages_in_order() {
        let batch =
            parse(r#"[{"jsonrpc":"2.0","method":"a"},{"jsonrpc":"2.0","id":1,"result":{}}]"#)
                .unwrap();
        assert!(
            matches!(&batch[..], [Incoming::Notification(PeerNotice::Other), Incoming::Reply { id: got, .. }] if *got == id(1)),
            "both messages, in order: {batch:?}"
        );
        assert!(parse("[]").is_err(), "an empty batch is not a message");
    }

    #[test]
    fn what_is_not_json_rpc_is_named_with_its_start() {
        let banner = parse("Server running on stdio").unwrap_err();
        assert!(
            banner.contains("not a JSON-RPC message") && banner.contains("Server running"),
            "a banner line is quoted: {banner}"
        );
        let old = parse(r#"{"id":1,"result":{}}"#).unwrap_err();
        assert!(
            old.contains("jsonrpc"),
            "a message without the version is named: {old}"
        );
        for foreign in [
            r#"{"jsonrpc":"2.0","id":"x","result":{}}"#,
            r#"{"jsonrpc":"2.0","id":0,"result":{}}"#,
        ] {
            let error = parse(foreign).unwrap_err();
            assert!(
                error.contains("never sent"),
                "a reply to an id tongs cannot have issued is named: {error}"
            );
        }
        let both =
            parse(r#"{"jsonrpc":"2.0","id":1,"result":{},"error":{"code":1,"message":"m"}}"#)
                .unwrap_err();
        assert!(
            both.contains("neither"),
            "a reply with a result and an error is named: {both}"
        );
        let long = parse(&"é".repeat(100)).unwrap_err();
        assert!(
            long.ends_with("…"),
            "a long line is cut on a character boundary: {long}"
        );
    }

    #[test]
    fn a_request_id_is_echoed_up_to_its_bound_and_one_byte_more_is_a_protocol_error() {
        // The id's bytes count with their quotes: 254 characters make 256.
        let request = |id: &str| format!(r#"{{"jsonrpc":"2.0","id":"{id}","method":"ping"}}"#);
        let at_bound = request(&"i".repeat(MAX_PEER_ID - 2));
        assert!(
            matches!(
                &parse(&at_bound).unwrap()[..],
                [Incoming::Request { id: PeerId(got), .. }] if got.get().len() == MAX_PEER_ID
            ),
            "an id of exactly the bound is read and will be echoed"
        );
        let over = parse(&request(&"i".repeat(MAX_PEER_ID - 1))).unwrap_err();
        assert_eq!(
            over, "sent a request whose id is 257 bytes, over the 256 tongs echoes back",
            "one byte over names its size and the bound"
        );
        let megabytes = parse(&request(&"i".repeat(16 * 1024 * 1024))).unwrap_err();
        assert!(
            megabytes.len() < 128,
            "the error that names a megabyte id does not carry it: {} bytes",
            megabytes.len()
        );
    }

    #[test]
    fn the_lines_tongs_writes_are_one_line_each() {
        let ids = IdSource::new();
        let (first, second) = (ids.next(), ids.next());
        assert_eq!(
            (first, second),
            (id(1), id(2)),
            "ids are issued in order from 1"
        );
        let call = request(
            id(7),
            Method::ToolsCall,
            &object(&[("name", &string("say \"hi\"\n"))]),
        );
        assert_eq!(
            String::from_utf8(call).unwrap(),
            "{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{\"name\":\"say \\\"hi\\\"\\n\"}}\n",
            "a request is one line with its strings escaped"
        );
        assert_eq!(
            notification(Notice::Initialized),
            b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "a notification without params"
        );
        assert_eq!(
            String::from_utf8(notification(Notice::Cancelled {
                id: id(4),
                why: GiveUp::TimedOut
            }))
            .unwrap(),
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/cancelled\",\"params\":{\"requestId\":4,\"reason\":\"timed out\"}}\n",
            "a cancel names the request and why"
        );
        let peer: Box<RawValue> = serde_json::from_str(r#""s1""#).unwrap();
        assert_eq!(
            String::from_utf8(answer(PeerId(&peer), PeerRequest::Unoffered)).unwrap(),
            "{\"jsonrpc\":\"2.0\",\"id\":\"s1\",\"error\":{\"code\":-32601,\"message\":\"Method not found\"}}\n",
            "a client feature tongs lacks is method-not-found, the id echoed as written"
        );
        assert_eq!(
            String::from_utf8(answer(PeerId(&peer), PeerRequest::Ping)).unwrap(),
            "{\"jsonrpc\":\"2.0\",\"id\":\"s1\",\"result\":{}}\n",
            "a ping gets an empty result"
        );
    }
}
