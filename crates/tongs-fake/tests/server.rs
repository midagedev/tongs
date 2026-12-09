//! The fake server driven by a raw HTTP/1.1 client on a socket, so the bytes a real client would see are the bytes the
//! tests read: chat completions (streamed and not), the four kinds of scripted reply, and the prefix model.
//!
//! Token numbers follow the rule in the crate docs: one token per four bytes of a unit's canonical render, rounded up.

use std::error::Error;
use std::net::SocketAddr;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tongs_fake::{FakeServer, RecordedRequest, Reply, StatusCode, Tokens, ToolCallReply};

type Res<T> = Result<T, Box<dyn Error>>;

/// A guard so a hung socket fails a test instead of hanging it.
// PIN(2026-12-09): design value, a test guard that is never reached by a passing run.
const IO_LIMIT: Duration = Duration::from_secs(10);

// ---- a raw HTTP/1.1 client ----

/// What came back on the socket.
struct Raw {
    status: u16,
    headers: Vec<(String, String)>,
    /// The body, with chunked framing removed.
    body: String,
    /// Whether the body ended the way HTTP says it does: the closing chunk, or all `Content-Length` bytes.
    complete: bool,
}

impl Raw {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn json(&self) -> Res<Value> {
        Ok(serde_json::from_str(&self.body)?)
    }

    /// The `data:` payloads of a server-sent event stream, in order.
    fn events(&self) -> Res<Vec<&str>> {
        let events = self.body.split("\n\n").filter(|event| !event.is_empty());
        events
            .map(|event| {
                event
                    .strip_prefix("data: ")
                    .ok_or_else(|| format!("not a data event: {event:?}").into())
            })
            .collect()
    }
}

/// Sends `method path` with `body` on a fresh connection and reads the answer to the end of the connection.
async fn call(addr: SocketAddr, method: &str, path: &str, body: &str) -> Res<Raw> {
    let request = format!(
        "{method} {path} HTTP/1.1\r\nHost: fake\r\nConnection: close\r\n\
         Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let mut stream = TcpStream::connect(addr).await?;
    stream.write_all(request.as_bytes()).await?;
    let mut bytes = Vec::new();
    timeout(IO_LIMIT, stream.read_to_end(&mut bytes)).await??;
    parse(&bytes)
}

async fn chat(addr: SocketAddr, body: &Value) -> Res<Raw> {
    call(addr, "POST", "/v1/chat/completions", &body.to_string()).await
}

fn parse(bytes: &[u8]) -> Res<Raw> {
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
    let headers: Vec<(String, String)> = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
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

// ---- small helpers ----

fn field<'a>(value: &'a Value, pointer: &str) -> Res<&'a Value> {
    value
        .pointer(pointer)
        .ok_or_else(|| format!("no {pointer} in {value}").into())
}

fn text<'a>(value: &'a Value, pointer: &str) -> Res<&'a str> {
    field(value, pointer)?
        .as_str()
        .ok_or_else(|| format!("{pointer} is not a string in {value}").into())
}

fn count(value: &Value, pointer: &str) -> Res<usize> {
    let number = field(value, pointer)?
        .as_u64()
        .ok_or_else(|| format!("{pointer} is not a count in {value}"))?;
    Ok(usize::try_from(number)?)
}

/// The `(prompt_tokens, cached_tokens)` a non-stream answer reports.
fn usage(answer: &Value) -> Res<(usize, usize)> {
    Ok((
        count(answer, "/usage/prompt_tokens")?,
        count(answer, "/usage/prompt_tokens_details/cached_tokens")?,
    ))
}

fn user(content: &str) -> Value {
    json!({"role": "user", "content": content})
}

fn assistant(content: &str) -> Value {
    json!({"role": "assistant", "content": content})
}

fn request(messages: &[Value]) -> Value {
    json!({"model": "m1", "messages": messages})
}

fn streaming(messages: &[Value], include_usage: bool) -> Value {
    json!({"model": "m1", "messages": messages, "stream": true, "stream_options": {"include_usage": include_usage}})
}

async fn start(replies: impl IntoIterator<Item = Reply>) -> Res<FakeServer> {
    Ok(FakeServer::start(replies).await?)
}

/// Sends each of `lists` as a non-stream chat request in order and returns `(prompt, cached)` of each answer.
async fn usages(server: &FakeServer, lists: &[Vec<Value>]) -> Res<Vec<(usize, usize)>> {
    let mut out = Vec::new();
    for messages in lists {
        let answer = chat(server.addr(), &request(messages)).await?;
        assert_eq!(
            answer.status, 200,
            "the scripted text reply must be served: {}",
            answer.body
        );
        out.push(usage(&answer.json()?)?);
    }
    Ok(out)
}

// ---- chat completions ----

#[tokio::test]
async fn a_text_reply_is_a_chat_completion_with_usage() -> Res<()> {
    let server = start([Reply::text("hello there")]).await?;
    let sent = request(&[user("hi")]).to_string();
    let answer = call(server.addr(), "POST", "/v1/chat/completions", &sent).await?;

    assert_eq!(answer.status, 200, "a scripted text reply is a 200");
    assert_eq!(
        answer.header("content-type"),
        Some("application/json"),
        "a non-stream answer is JSON"
    );
    assert!(
        answer.complete,
        "a whole answer ends the way HTTP says it does"
    );
    let body = answer.json()?;
    assert_eq!(
        text(&body, "/object")?,
        "chat.completion",
        "the object kind is OpenAI's"
    );
    assert_eq!(
        text(&body, "/model")?,
        "m1",
        "the answer echoes the requested model"
    );
    assert_eq!(
        text(&body, "/choices/0/message/role")?,
        "assistant",
        "the answer is an assistant message"
    );
    assert_eq!(
        text(&body, "/choices/0/message/content")?,
        "hello there",
        "the scripted text is the content"
    );
    assert_eq!(
        text(&body, "/choices/0/finish_reason")?,
        "stop",
        "a text answer finishes with stop"
    );
    // Derived: the user message renders as {"content":"hi","role":"user"}, 30 bytes, ceil(30/4) = 8 tokens; the answer
    // "hello there" is 11 bytes, 3 tokens; nothing is held yet.
    assert_eq!(
        usage(&body)?,
        (8, 0),
        "prompt_tokens follows the one-token-per-four-bytes rule and nothing is cached"
    );
    assert_eq!(
        count(&body, "/usage/completion_tokens")?,
        3,
        "completion_tokens counts the answer by the same rule"
    );
    assert_eq!(
        count(&body, "/usage/total_tokens")?,
        11,
        "total_tokens is prompt plus completion"
    );

    let recorded = server.requests();
    let expected = RecordedRequest {
        method: "POST".to_owned(),
        path: "/v1/chat/completions".to_owned(),
        body: sent,
        status: StatusCode::OK,
        prompt_tokens: Some(Tokens::new(8)),
        cached_tokens: Some(Tokens::new(0)),
    };
    assert_eq!(
        recorded,
        vec![expected],
        "the request is recorded as sent, with the counts it was answered with"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_stream_is_events_that_end_in_done_with_usage_only_when_asked_for() -> Res<()> {
    let server = start([
        Reply::text("hello there, friend"),
        Reply::text("hello again"),
    ])
    .await?;
    let asked = chat(server.addr(), &streaming(&[user("hi")], true)).await?;

    assert_eq!(asked.status, 200, "a scripted text reply is a 200");
    assert_eq!(
        asked.header("content-type"),
        Some("text/event-stream"),
        "a stream is server-sent events"
    );
    assert!(
        asked.complete,
        "a finished stream ends with HTTP's closing chunk"
    );
    let events = asked.events()?;
    assert_eq!(
        events.last(),
        Some(&"[DONE]"),
        "a finished stream ends with the [DONE] event"
    );
    let chunks: Vec<Value> = events
        .iter()
        .take(events.len() - 1)
        .map(|event| serde_json::from_str(event))
        .collect::<Result<_, _>>()?;
    let first = chunks.first().ok_or("no chunk")?;
    assert_eq!(
        text(first, "/choices/0/delta/role")?,
        "assistant",
        "the first chunk carries the role"
    );
    let mut content = String::new();
    for chunk in &chunks {
        if let Some(piece) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            content.push_str(piece);
        }
    }
    assert_eq!(
        content, "hello there, friend",
        "the content deltas add up to the scripted text"
    );
    assert!(
        chunks.len() >= 5,
        "19 characters in pieces of 8 plus role, finish and usage is at least five chunks, got {}",
        chunks.len()
    );
    let finish = chunks.iter().rev().nth(1).ok_or("no finish chunk")?;
    assert_eq!(
        text(finish, "/choices/0/finish_reason")?,
        "stop",
        "the chunk before the usage chunk finishes the answer"
    );
    let last = chunks.last().ok_or("no usage chunk")?;
    assert_eq!(
        field(last, "/choices")?,
        &json!([]),
        "the usage chunk has no choices, as OpenAI's has none"
    );
    assert_eq!(
        usage(last)?,
        (8, 0),
        "the stream reports the same counts a non-stream answer does"
    );

    let quiet = chat(server.addr(), &streaming(&[user("hi")], false)).await?;
    assert!(
        !quiet.body.contains("\"usage\""),
        "a stream not asked for usage carries none: {}",
        quiet.body
    );
    assert!(
        quiet.complete,
        "a finished stream ends with HTTP's closing chunk"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_tool_call_keeps_its_argument_string_whole_in_both_forms() -> Res<()> {
    let arguments = r#"{"command": "ls  -la", "n":1.0}"#;
    let call = ToolCallReply::new("call_1", "shell", arguments);
    let server = start([Reply::tool_call(call.clone()), Reply::tool_call(call)]).await?;

    let plain = chat(server.addr(), &request(&[user("list")]))
        .await?
        .json()?;
    assert_eq!(
        field(&plain, "/choices/0/message/content")?,
        &Value::Null,
        "calls without text have a null content"
    );
    assert_eq!(
        text(&plain, "/choices/0/message/tool_calls/0/id")?,
        "call_1",
        "the call keeps its id"
    );
    assert_eq!(
        text(&plain, "/choices/0/message/tool_calls/0/function/name")?,
        "shell",
        "the call keeps its tool name"
    );
    assert_eq!(
        text(&plain, "/choices/0/message/tool_calls/0/function/arguments")?,
        arguments,
        "arguments stay the server's string"
    );
    assert_eq!(
        text(&plain, "/choices/0/finish_reason")?,
        "tool_calls",
        "an answer with calls finishes with tool_calls"
    );

    let streamed = chat(server.addr(), &streaming(&[user("list")], false)).await?;
    let events = streamed.events()?;
    let mut joined = String::new();
    let mut header_seen = false;
    for event in events.iter().filter(|event| **event != "[DONE]") {
        let chunk: Value = serde_json::from_str(event)?;
        if let Some(name) = chunk.pointer("/choices/0/delta/tool_calls/0/function/name") {
            assert_eq!(name, "shell", "the call's header delta names the tool");
            assert_eq!(
                text(&chunk, "/choices/0/delta/tool_calls/0/id")?,
                "call_1",
                "the header delta carries the id"
            );
            header_seen = true;
        }
        if let Some(piece) = chunk
            .pointer("/choices/0/delta/tool_calls/0/function/arguments")
            .and_then(Value::as_str)
        {
            joined.push_str(piece);
        }
    }
    assert!(header_seen, "the stream carries the call's header delta");
    assert_eq!(
        joined, arguments,
        "the argument deltas add up to the scripted string, byte for byte"
    );
    assert!(
        events
            .iter()
            .any(|event| event.contains("\"finish_reason\":\"tool_calls\"")),
        "the stream finishes with tool_calls"
    );
    Ok(server.shutdown().await?)
}

// ---- the prefix model ----

#[tokio::test]
async fn cached_tokens_grow_when_a_request_extends_the_last() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let system = json!({"role": "system", "content": "You keep notes."});
    let first = vec![system.clone(), user("one")];
    let second = vec![system.clone(), user("one"), assistant("a"), user("two")];
    let third = vec![
        system,
        user("one"),
        assistant("a"),
        user("two"),
        assistant("b"),
        user("three"),
    ];
    let seen = usages(&server, &[first, second, third]).await?;

    let [
        (prompt_1, cached_1),
        (prompt_2, cached_2),
        (prompt_3, cached_3),
    ] = seen[..]
    else {
        return Err("three answers expected".into());
    };
    assert_eq!(cached_1, 0, "the first request of a series holds nothing");
    assert_eq!(
        cached_2, prompt_1,
        "a request extending the last holds exactly the last request's prompt: the floor of design 4.3"
    );
    assert_eq!(
        cached_3, prompt_2,
        "the third extends the second and holds the second's whole prompt"
    );
    assert!(
        cached_1 < cached_2 && cached_2 < cached_3,
        "the cached count grows as the series grows: {cached_1} {cached_2} {cached_3}"
    );
    assert!(
        prompt_1 < prompt_2 && prompt_2 < prompt_3,
        "each request is longer than the last"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn cached_tokens_drop_when_the_first_message_changes_and_the_longest_earlier_prefix_wins()
-> Res<()> {
    let server = start([
        Reply::text("a"),
        Reply::text("b"),
        Reply::text("c"),
        Reply::text("d"),
    ])
    .await?;
    let tail = [user("one"), assistant("a"), user("two")];
    let with = |system: &str, rest: &[Value]| -> Vec<Value> {
        let mut list = vec![json!({"role": "system", "content": system})];
        list.extend_from_slice(rest);
        list
    };
    let r1 = with("old system", &tail[..1]);
    let r2 = with("old system", &tail);
    let r3 = with("new system", &tail);
    let mut longer = tail.to_vec();
    longer.extend([assistant("b"), user("three")]);
    let r4 = with("old system", &longer);
    let seen = usages(&server, &[r1, r2, r3, r4]).await?;

    let [(prompt_1, _), (_, cached_2), (_, cached_3), (_, cached_4)] = seen[..] else {
        return Err("four answers expected".into());
    };
    assert_eq!(cached_2, prompt_1, "the second request extends the first");
    assert_eq!(
        cached_3, 0,
        "the same tail under another first message holds nothing: the prefix starts at message one"
    );
    assert!(
        cached_4 > cached_2,
        "the fourth extends the second, whose prefix is longer than the first's: {cached_4} vs {cached_2}"
    );
    let prompt_2 = seen
        .get(1)
        .map(|(prompt, _)| *prompt)
        .ok_or("no second answer")?;
    assert_eq!(
        cached_4, prompt_2,
        "the longest common prefix over all earlier requests is the second request's whole prompt, not the third's"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_changed_tool_list_is_a_changed_header_and_holds_nothing() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let tool = |name: &str| json!([{"type": "function", "function": {"name": name, "parameters": {"type": "object"}}}]);
    let with_tools = |tools: Value, messages: &[Value]| json!({"model": "m1", "messages": messages, "tools": tools});
    let one = [user("one")];
    let two = [user("one"), assistant("a"), user("two")];
    let mut answers = Vec::new();
    for body in [
        with_tools(tool("read"), &one),
        with_tools(tool("read"), &two),
        with_tools(tool("write"), &two),
    ] {
        answers.push(usage(&chat(server.addr(), &body).await?.json()?)?);
    }

    let [(prompt_1, cached_1), (_, cached_2), (_, cached_3)] = answers[..] else {
        return Err("three answers expected".into());
    };
    assert_eq!(cached_1, 0, "the first request holds nothing");
    assert_eq!(
        cached_2, prompt_1,
        "the same tools and an extended list hold the first prompt, tools included"
    );
    assert_eq!(
        cached_3, 0,
        "other tool specs change the header, which a template writes first, so no prefix is shared"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn key_order_and_whitespace_do_not_change_a_prefix() -> Res<()> {
    let server = start([Reply::text("a"), Reply::text("b")]).await?;
    let first = call(
        server.addr(),
        "POST",
        "/v1/chat/completions",
        r#"{"model":"m1","messages":[{"role":"user","content":"hi"}]}"#,
    )
    .await?;
    let second_body = r#"{ "messages" : [ {"content": "hi", "role": "user"},
        {"role":"assistant", "content":"a"} ], "model":"m1" }"#;
    let second = call(server.addr(), "POST", "/v1/chat/completions", second_body).await?;

    let (prompt_1, _) = usage(&first.json()?)?;
    let (_, cached_2) = usage(&second.json()?)?;
    assert_eq!(
        cached_2, prompt_1,
        "a message written with other key order and spacing is the same message: the render is canonical"
    );
    Ok(server.shutdown().await?)
}

// ---- scripted failures ----

#[tokio::test]
async fn a_cut_stream_ends_without_done_and_without_the_closing_chunk() -> Res<()> {
    let server = start([Reply::cut("an answer that never finishes")]).await?;
    let answer = chat(server.addr(), &streaming(&[user("hi")], true)).await?;

    assert_eq!(
        answer.status, 200,
        "a cut stream starts as a 200: the cut comes after the first byte"
    );
    let events = answer.events()?;
    assert!(
        events.len() >= 2,
        "the stream sends its first events before it is cut, got {events:?}"
    );
    assert!(
        !answer.body.contains("[DONE]"),
        "a cut stream must not end with [DONE]: {}",
        answer.body
    );
    assert!(
        !answer.body.contains("finish_reason\":\"stop"),
        "a cut stream sends no finish chunk: {}",
        answer.body
    );
    assert!(
        !answer.body.contains("\"usage\""),
        "a cut stream sends no usage: {}",
        answer.body
    );
    assert!(
        !answer.complete,
        "the connection is dropped without HTTP's closing chunk, so the client sees a cut body"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_cut_request_is_remembered_so_a_resend_hits_the_prefix() -> Res<()> {
    let server = start([Reply::cut("partial answer"), Reply::text("whole answer")]).await?;
    let sent = streaming(&[user("hi")], true);
    let cut = chat(server.addr(), &sent).await?;
    assert!(!cut.complete, "the first answer is cut");
    let resend = chat(server.addr(), &request(&[user("hi")])).await?.json()?;

    let recorded = server.requests();
    let prompt = recorded
        .first()
        .and_then(|first| first.prompt_tokens)
        .ok_or("the cut request has no counts")?;
    assert_eq!(
        usage(&resend)?,
        (prompt.get(), prompt.get()),
        "the server read the prompt before the cut, so the resend finds all of it held"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_cut_non_stream_body_is_shorter_than_its_content_length() -> Res<()> {
    let server = start([Reply::cut("an answer that never finishes")]).await?;
    let answer = chat(server.addr(), &request(&[user("hi")])).await?;

    let declared: usize = answer
        .header("content-length")
        .ok_or("no content-length")?
        .parse()?;
    assert!(
        answer.body.len() < declared,
        "the body is cut under its declared length: {} of {declared}",
        answer.body.len()
    );
    assert!(!answer.complete, "a cut body is not complete");
    assert!(
        answer.json().is_err(),
        "half of a JSON body is not JSON: {}",
        answer.body
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_scripted_error_is_returned_as_scripted_and_is_not_remembered() -> Res<()> {
    let server = start([
        Reply::error(StatusCode::SERVICE_UNAVAILABLE, "overloaded"),
        Reply::text("ok"),
    ])
    .await?;
    let failed = chat(server.addr(), &request(&[user("hi")])).await?;

    assert_eq!(
        failed.status, 503,
        "the scripted status is the answer's status"
    );
    let body = failed.json()?;
    assert_eq!(
        text(&body, "/error/message")?,
        "overloaded",
        "the error object carries the scripted message"
    );
    assert!(failed.complete, "an error answer is a whole HTTP response");

    let retry = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    assert_eq!(
        usage(&retry)?.1,
        0,
        "a request the server failed before reading holds nothing: a resend finds no prefix"
    );
    let recorded = server.requests();
    let statuses: Vec<StatusCode> = recorded.iter().map(|entry| entry.status).collect();
    assert_eq!(
        statuses,
        [StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK],
        "both requests are recorded with their statuses"
    );
    assert_eq!(
        recorded.first().map(|entry| entry.prompt_tokens),
        Some(None),
        "the failed request reports no counts"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_request_past_the_script_is_a_named_500_not_an_invented_reply() -> Res<()> {
    let server = start([]).await?;
    let answer = chat(server.addr(), &request(&[user("hi")])).await?;

    assert_eq!(
        answer.status, 500,
        "an unscripted request is a server error"
    );
    assert_eq!(
        text(&answer.json()?, "/error/code")?,
        "script_exhausted",
        "the error names the cause so a test can tell it from a scripted 5xx"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn other_routes_and_bad_bodies_are_named_refusals_that_use_no_reply() -> Res<()> {
    let server = start([Reply::text("first reply")]).await?;
    let addr = server.addr();

    let wrong_method = call(addr, "GET", "/v1/chat/completions", "").await?;
    assert_eq!(wrong_method.status, 405, "the route takes POST only");
    assert_eq!(
        wrong_method.header("allow"),
        Some("POST"),
        "a 405 names the method that is allowed"
    );
    let wrong_path = call(addr, "POST", "/v1/models", "{}").await?;
    assert_eq!(wrong_path.status, 404, "the fake serves one route");
    assert_eq!(
        text(&wrong_path.json()?, "/error/code")?,
        "not_found",
        "a 404 is named"
    );
    let not_json = call(addr, "POST", "/v1/chat/completions", "not json").await?;
    assert_eq!(not_json.status, 400, "a body that is not JSON is refused");
    assert_eq!(
        text(&not_json.json()?, "/error/code")?,
        "invalid_request",
        "a 400 is named"
    );
    let no_messages = chat(addr, &json!({"model": "m1", "messages": []})).await?;
    assert_eq!(no_messages.status, 400, "an empty message list is refused");
    let no_role = chat(addr, &json!({"messages": [{"content": "hi"}]})).await?;
    assert_eq!(no_role.status, 400, "a message without a role is refused");

    let used = chat(addr, &request(&[user("hi")])).await?;
    assert_eq!(
        text(&used.json()?, "/choices/0/message/content")?,
        "first reply",
        "none of the refusals used up the scripted reply"
    );
    assert_eq!(text(&used.json()?, "/model")?, "m1", "the model is echoed");
    let statuses: Vec<u16> = server
        .requests()
        .iter()
        .map(|entry| entry.status.as_u16())
        .collect();
    assert_eq!(
        statuses,
        [405, 404, 400, 400, 400, 200],
        "every request is recorded, refused or not, in order"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn the_model_name_defaults_when_the_request_has_none() -> Res<()> {
    let server = start([Reply::text("ok")]).await?;
    let answer = chat(server.addr(), &json!({"messages": [user("hi")]}))
        .await?
        .json()?;
    assert_eq!(
        text(&answer, "/model")?,
        "tongs-fake",
        "a request without a model gets the fake's own name"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn dropping_the_server_closes_the_listener_too() -> Res<()> {
    let server = start([]).await?;
    let addr = server.addr();
    drop(server);
    // The serving task sees the dropped stop signal on its next turn; connect until the listener is gone.
    timeout(IO_LIMIT, async {
        while TcpStream::connect(addr).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await?;
    Ok(())
}

#[tokio::test]
async fn shutdown_closes_the_listener() -> Res<()> {
    let server = start([]).await?;
    let addr = server.addr();
    assert!(
        server.url().starts_with("http://127.0.0.1:"),
        "the base URL is the loopback address: {}",
        server.url()
    );
    server.shutdown().await?;
    assert!(
        TcpStream::connect(addr).await.is_err(),
        "nothing listens on {addr} after shutdown"
    );
    Ok(())
}
