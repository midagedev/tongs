//! A raw HTTP/1.1 client on a socket, so the bytes a real client would see are the bytes the tests read, and the small
//! helpers the tests share.
//!
//! Token numbers in the tests follow the rule in the crate docs: one token per four bytes of a unit's canonical render,
//! rounded up. A test writes the render of a unit it expects by hand, with keys sorted, and costs it with [`cost`]; it
//! never asks the fake for the number it checks the fake against.

use std::error::Error;
use std::net::SocketAddr;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tongs_fake::{FakeBuilder, FakeServer, Profile, Reply};

pub(crate) type Res<T> = Result<T, Box<dyn Error>>;

/// A guard so a hung socket fails a test instead of hanging it.
// PIN(2026-12-09): design value, a test guard that is never reached by a passing run.
pub(crate) const IO_LIMIT: Duration = Duration::from_secs(10);

/// What came back on the socket.
pub(crate) struct Raw {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    /// The body, with chunked framing removed.
    pub(crate) body: String,
    /// Whether the body ended the way HTTP says it does: the closing chunk, or all `Content-Length` bytes.
    pub(crate) complete: bool,
}

impl Raw {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn json(&self) -> Res<Value> {
        Ok(serde_json::from_str(&self.body)?)
    }

    /// The `data:` payloads of a server-sent event stream, in order.
    pub(crate) fn events(&self) -> Res<Vec<&str>> {
        events_of(&self.body)
    }

    /// The events that are JSON chunks, in order: every event but `[DONE]`.
    pub(crate) fn chunks(&self) -> Res<Vec<Value>> {
        self.events()?
            .into_iter()
            .filter(|event| *event != "[DONE]")
            .map(|event| Ok(serde_json::from_str(event)?))
            .collect()
    }
}

fn events_of(body: &str) -> Res<Vec<&str>> {
    body.split("\n\n")
        .filter(|event| !event.is_empty())
        .map(|event| {
            event
                .strip_prefix("data: ")
                .ok_or_else(|| format!("not a data event: {event:?}").into())
        })
        .collect()
}

/// Whether the server may keep the connection after the answer.
#[derive(Clone, Copy)]
pub(crate) enum Connection {
    /// `Connection: close`: the answer ends at the end of the connection.
    Close,
    /// HTTP/1.1's default.
    KeepAlive,
}

/// The head of a request with a body of `length` bytes: the one place a test writes a request line and its headers.
pub(crate) fn request_head(
    method: &str,
    path: &str,
    length: usize,
    connection: Connection,
) -> String {
    let connection = match connection {
        Connection::Close => "Connection: close\r\n",
        Connection::KeepAlive => "",
    };
    format!(
        "{method} {path} HTTP/1.1\r\nHost: fake\r\n{connection}Content-Type: application/json\r\n\
         Content-Length: {length}\r\n\r\n"
    )
}

/// A whole request: its head and then `body`.
pub(crate) fn request_text(method: &str, path: &str, body: &str, connection: Connection) -> String {
    format!(
        "{}{body}",
        request_head(method, path, body.len(), connection)
    )
}

/// Sends `method path` with `body` on a fresh connection and reads the answer to the end of the connection.
pub(crate) async fn call(addr: SocketAddr, method: &str, path: &str, body: &str) -> Res<Raw> {
    let mut stream = TcpStream::connect(addr).await?;
    stream
        .write_all(request_text(method, path, body, Connection::Close).as_bytes())
        .await?;
    let mut bytes = Vec::new();
    timeout(IO_LIMIT, stream.read_to_end(&mut bytes)).await??;
    parse(&bytes)
}

pub(crate) async fn chat(addr: SocketAddr, body: &Value) -> Res<Raw> {
    call(addr, "POST", "/v1/chat/completions", &body.to_string()).await
}

/// An answer split into its status, its headers in order and the bytes after the head.
type Split<'a> = (u16, Vec<(String, String)>, &'a [u8]);

fn split_head(bytes: &[u8]) -> Res<Split<'_>> {
    let end = bytes
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or("the answer has no end of headers")?;
    let (head, rest) = bytes
        .split_at_checked(end + 4)
        .ok_or("the head is longer than the answer")?;
    let head = String::from_utf8_lossy(head);
    let mut lines = head.lines();
    let status_line = lines.next().ok_or("the answer is empty")?;
    let status = status_line
        .split_whitespace()
        .nth(1)
        .ok_or("no status in the status line")?
        .parse()?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    Ok((status, headers, rest))
}

fn parse(bytes: &[u8]) -> Res<Raw> {
    let (status, headers, rest) = split_head(bytes)?;
    let find = |name: &str| {
        headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.clone())
    };
    let (body, complete) =
        if find("transfer-encoding").is_some_and(|value| value.contains("chunked")) {
            decode_chunked(rest)
        } else if let Some(length) = find("content-length") {
            (rest.to_vec(), rest.len() == length.parse::<usize>()?)
        } else {
            (rest.to_vec(), true)
        };
    Ok(Raw {
        status,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
        complete,
    })
}

/// Removes chunked framing. The flag is true only when the closing zero-length chunk is there.
fn decode_chunked(mut rest: &[u8]) -> (Vec<u8>, bool) {
    let mut out = Vec::new();
    loop {
        let Some(line_end) = rest.windows(2).position(|window| window == b"\r\n") else {
            return (out, false);
        };
        let Some((line, after)) = rest.split_at_checked(line_end + 2) else {
            return (out, false);
        };
        let size = std::str::from_utf8(line)
            .ok()
            .and_then(|line| usize::from_str_radix(line.trim(), 16).ok());
        let Some(size) = size else {
            return (out, false);
        };
        if size == 0 {
            return (out, true);
        }
        let Some((data, tail)) = after.split_at_checked(size + 2) else {
            return (out, false);
        };
        out.extend_from_slice(data.get(..size).unwrap_or_default());
        rest = tail;
    }
}

/// A connection kept open while a stream is read as far as a test wants, and then dropped.
pub(crate) struct Live {
    stream: TcpStream,
    bytes: Vec<u8>,
}

impl Live {
    /// Sends a chat request and keeps the connection.
    pub(crate) async fn open(addr: SocketAddr, body: &Value) -> Res<Self> {
        let mut stream = TcpStream::connect(addr).await?;
        let text = request_text(
            "POST",
            "/v1/chat/completions",
            &body.to_string(),
            Connection::Close,
        );
        stream.write_all(text.as_bytes()).await?;
        Ok(Self {
            stream,
            bytes: Vec::new(),
        })
    }

    /// Reads until `count` complete events of the stream have arrived, and returns them. The server may have sent
    /// more; what has not been read stays unread.
    pub(crate) async fn events(&mut self, count: usize) -> Res<Vec<String>> {
        timeout(IO_LIMIT, async {
            loop {
                let events = self.complete_events()?;
                if events.len() >= count {
                    return Ok(events.into_iter().take(count).collect());
                }
                let mut buffer = [0_u8; 4096];
                let read = self.stream.read(&mut buffer).await?;
                if read == 0 {
                    return Err(format!(
                        "the connection ended after {} of {count} events",
                        events.len()
                    )
                    .into());
                }
                self.bytes
                    .extend_from_slice(buffer.get(..read).unwrap_or_default());
            }
        })
        .await?
    }

    /// Whether the server sends nothing more within `wait`: true for silence, false for a byte or a closed connection.
    pub(crate) async fn silent_for(&mut self, wait: Duration) -> Res<bool> {
        let mut buffer = [0_u8; 4096];
        match timeout(wait, self.stream.read(&mut buffer)).await {
            Err(_elapsed) => Ok(true),
            Ok(read) => {
                let read = read?;
                self.bytes
                    .extend_from_slice(buffer.get(..read).unwrap_or_default());
                Ok(false)
            }
        }
    }

    fn complete_events(&self) -> Res<Vec<String>> {
        let Ok((_, _, rest)) = split_head(&self.bytes) else {
            return Ok(Vec::new());
        };
        let (body, _) = decode_chunked(rest);
        let body = String::from_utf8_lossy(&body).into_owned();
        // Only an event that ends in its blank line is complete.
        let complete_len = body.rfind("\n\n").map_or(0, |at| at + 2);
        let complete = body.get(..complete_len).unwrap_or_default();
        Ok(events_of(complete)?
            .into_iter()
            .map(str::to_owned)
            .collect())
    }
}

// ---- small helpers ----

pub(crate) fn field<'a>(value: &'a Value, pointer: &str) -> Res<&'a Value> {
    value
        .pointer(pointer)
        .ok_or_else(|| format!("no {pointer} in {value}").into())
}

pub(crate) fn text<'a>(value: &'a Value, pointer: &str) -> Res<&'a str> {
    field(value, pointer)?
        .as_str()
        .ok_or_else(|| format!("{pointer} is not a string in {value}").into())
}

pub(crate) fn count(value: &Value, pointer: &str) -> Res<usize> {
    let number = field(value, pointer)?
        .as_u64()
        .ok_or_else(|| format!("{pointer} is not a count in {value}"))?;
    Ok(usize::try_from(number)?)
}

/// The `(prompt_tokens, cached_tokens)` an answer reports in `usage`.
pub(crate) fn usage(answer: &Value) -> Res<(usize, usize)> {
    Ok((
        count(answer, "/usage/prompt_tokens")?,
        count(answer, "/usage/prompt_tokens_details/cached_tokens")?,
    ))
}

/// The tokens of a unit whose canonical render is `render`: one per four bytes, rounded up. The render is written by
/// hand in the test, keys sorted.
pub(crate) fn cost(render: &str) -> usize {
    render.len().div_ceil(4)
}

/// The canonical render of a message with a string content, written by hand: keys in order, no spaces.
pub(crate) fn unit(role: &str, content: &str) -> String {
    format!(r#"{{"content":"{content}","role":"{role}"}}"#)
}

pub(crate) fn user(content: &str) -> Value {
    json!({"role": "user", "content": content})
}

pub(crate) fn assistant(content: &str) -> Value {
    json!({"role": "assistant", "content": content})
}

pub(crate) fn system(content: &str) -> Value {
    json!({"role": "system", "content": content})
}

pub(crate) fn request(messages: &[Value]) -> Value {
    json!({"model": "m1", "messages": messages})
}

pub(crate) fn streaming(messages: &[Value], include_usage: bool) -> Value {
    json!({"model": "m1", "messages": messages, "stream": true, "stream_options": {"include_usage": include_usage}})
}

/// A bloomery-profile server with this script: one held sequence that re-reads 1 token of an exact repeat and caches
/// an answer sent back whole, which are the numbers the hand-costed tests below are written around. The profile's own
/// numbers are pinned in `reuse.rs` (`each_profile_counts_as_the_engine_it_imitates`).
pub(crate) async fn start(replies: impl IntoIterator<Item = Reply>) -> Res<FakeServer> {
    start_as(Profile::Bloomery, |builder| builder, replies).await
}

/// A server of this profile with this script.
pub(crate) async fn start_as(
    profile: Profile,
    tune: impl FnOnce(FakeBuilder) -> FakeBuilder,
    replies: impl IntoIterator<Item = Reply>,
) -> Res<FakeServer> {
    Ok(tune(FakeServer::builder(profile))
        .replies(replies)
        .start()
        .await?)
}

/// Sends each of `lists` as a non-stream chat request in order and returns `(prompt, cached)` of each answer.
pub(crate) async fn usages(server: &FakeServer, lists: &[Vec<Value>]) -> Res<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    for messages in lists {
        let answer = chat(server.addr(), &request(messages)).await?;
        assert_eq!(
            answer.status, 200,
            "the scripted reply must be served: {}",
            answer.body
        );
        out.push(usage(&answer.json()?)?);
    }
    Ok(out)
}

/// The assistant message a client sends back for a streamed answer, built by hand from the stream's own bytes: the
/// `content` the stream carried (`""` for calls with no text, as both captured servers answer a non-stream call), the
/// `reasoning_content` only when there is any, each call with its `id`, `type` and `function`. It uses none of the
/// fake's code. A client that writes `null` for calls with no text (design §3.4) is the case of
/// `a_null_content_and_an_empty_one_are_the_same_unit`.
pub(crate) fn echoed(chunks: &[Value]) -> Res<Value> {
    let mut content = String::new();
    let mut reasoning = String::new();
    let mut calls: Vec<(String, String, String)> = Vec::new();
    for chunk in chunks {
        let Some(delta) = chunk.pointer("/choices/0/delta") else {
            continue;
        };
        if let Some(piece) = delta.get("content").and_then(Value::as_str) {
            content.push_str(piece);
        }
        if let Some(piece) = delta.get("reasoning_content").and_then(Value::as_str) {
            reasoning.push_str(piece);
        }
        if let Some(call) = delta.pointer("/tool_calls/0") {
            let index = count(call, "/index")?;
            if let Some(id) = call.get("id").and_then(Value::as_str) {
                let name = text(call, "/function/name")?;
                calls.push((id.to_owned(), name.to_owned(), String::new()));
            }
            let piece = text(call, "/function/arguments")?;
            calls
                .get_mut(index)
                .ok_or("an argument piece for a call with no header")?
                .2
                .push_str(piece);
        }
    }
    let mut message = serde_json::Map::new();
    message.insert("role".to_owned(), json!("assistant"));
    message.insert("content".to_owned(), json!(content));
    if !reasoning.is_empty() {
        message.insert("reasoning_content".to_owned(), json!(reasoning));
    }
    if !calls.is_empty() {
        let calls: Vec<Value> = calls
            .into_iter()
            .map(|(id, name, arguments)| {
                json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments}})
            })
            .collect();
        message.insert("tool_calls".to_owned(), Value::Array(calls));
    }
    Ok(Value::Object(message))
}
