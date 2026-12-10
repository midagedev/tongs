//! The client against a raw socket server: what the fake cannot show, and the departures a test must wait for as events
//! (a server that sees the client leave says so down a channel).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

use super::super::stream::Cancelled;
use super::super::{
    Bearer, ChatStream, Completion, Delta, Endpoint, OpenAiError, Retry, Sink, Timeouts, Transport,
};
use super::raw::{Conn, RawServer};
use super::support::{GENEROUS, Recorder, Res, ask, transport, transport_draining, transport_with};

/// One streamed event with this content, as the body of a chunk.
fn event(content: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\n")
}

const FINISH: &str =
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

/// Serves one complete streamed answer of `pieces` and leaves the body open. The events and `[DONE]` are one HTTP
/// chunk,
/// written at once, so a client reads them whole: the read that delivers the last piece has `[DONE]` too.
async fn answer_open(conn: &mut Conn, pieces: &[&str]) -> std::io::Result<()> {
    conn.start_stream().await?;
    let mut whole = String::new();
    for piece in pieces {
        whole.push_str(&event(piece));
    }
    whole.push_str(FINISH);
    conn.chunk(&whole).await
}

/// A whole answer whose body closes at once.
async fn answer(conn: &mut Conn, pieces: &[&str]) -> std::io::Result<()> {
    conn.start_stream().await?;
    for piece in pieces {
        conn.chunk(&event(piece)).await?;
    }
    conn.chunk(FINISH).await?;
    conn.end_chunks().await
}

/// A sink that records like [`Recorder`] and says, once, when the text it has been given is `said`: the test waits for
/// that and for nothing else, so how long the server takes to send does not decide what a test sees.
struct Watching<'a> {
    record: &'a mut Recorder,
    said: &'a str,
    heard: &'a Notify,
}

impl Sink for Watching<'_> {
    fn delta(&mut self, delta: Delta<'_>) {
        self.record.delta(delta);
        let text: String = self
            .record
            .0
            .iter()
            .filter_map(|line| line.strip_prefix("text "))
            .collect();
        if text == self.said {
            self.heard.notify_one();
        }
    }
}

/// Reads `stream` until `sink` has been given the text `said`, and drops the read at that point. The read is dropped
/// while it waits for what comes next, which is the next chunk or, when the chunk that held the last piece held
/// `[DONE]`, the body's end: a read that came back before then is a failure. Every piece of one HTTP chunk is read by
/// the poll that reads the chunk, so what a chunk holds after the last piece of `said` is in the stream when this
/// returns.
async fn read_until_said(stream: &mut ChatStream, sink: &mut Recorder, said: &str) {
    let heard = Notify::new();
    let mut watching = Watching {
        record: sink,
        said,
        heard: &heard,
    };
    tokio::select! {
        biased;
        read = stream.read(&mut watching) => {
            panic!("the body stays open, so no read comes back before it is dropped: {read:?}")
        }
        () = heard.notified() => {}
    }
}

/// Reads `stream` to its end. When `sink` has been given the text `said`, with the read still waiting for what comes
/// next, `release` is notified, and the read goes on: what the server does after the client has read `said` is its
/// own order of events, not a delay.
async fn read_released_when_said(
    stream: &mut ChatStream,
    sink: &mut Recorder,
    said: &str,
    release: &Notify,
) -> Res<Completion> {
    let heard = Notify::new();
    let mut watching = Watching {
        record: sink,
        said,
        heard: &heard,
    };
    let read = stream.read(&mut watching);
    tokio::pin!(read);
    tokio::select! {
        biased;
        done = &mut read => {
            panic!("the server holds the body's end back, so no read comes back before the release: {done:?}")
        }
        () = heard.notified() => {}
    }
    release.notify_one();
    Ok(timeout(GENEROUS, read).await??)
}

#[tokio::test]
async fn dropping_the_stream_closes_the_connection() -> Res<()> {
    // A server that sends its piece and keeps the body open sees the client leave, and says so down a channel the test
    // awaits: the departure is an event the test waits for, not a record it polls.
    let (left_tx, left_rx) = tokio::sync::oneshot::channel();
    let left_tx = Arc::new(Mutex::new(Some(left_tx)));
    let server = RawServer::start(move |_, mut conn| {
        let left_tx = Arc::clone(&left_tx);
        async move {
            if conn.request().await.ok().flatten().is_none() {
                return;
            }
            let sent = async {
                conn.start_stream().await?;
                conn.chunk(&event("one two ")).await
            };
            if sent.await.is_err() {
                return;
            }
            let left = conn.client_left_within(GENEROUS).await;
            if let Some(tx) = left_tx.lock().ok().and_then(|mut slot| slot.take()) {
                tx.send(left).ok();
            }
        }
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    // The server went quiet after its piece, so the read is still waiting when the sink has the piece.
    read_until_said(&mut stream, &mut sink, "one two ").await;
    assert_eq!(
        stream.partial().expect("the stream is still reading").text,
        "one two ",
        "the piece is in"
    );
    drop(stream);
    let left = timeout(GENEROUS, left_rx)
        .await
        .map_err(|_| "the server never reported")??;
    assert!(
        left,
        "the server saw the client leave once the stream was dropped"
    );
    Ok(())
}

#[tokio::test]
async fn dropping_the_call_before_the_head_closes_the_connection_too() -> Res<()> {
    let (left_tx, left_rx) = tokio::sync::oneshot::channel();
    let left_tx = Arc::new(Mutex::new(Some(left_tx)));
    let requested = Arc::new(Notify::new());
    let asked = Arc::clone(&requested);
    let server = RawServer::start(move |_, mut conn| {
        let left_tx = Arc::clone(&left_tx);
        let asked = Arc::clone(&asked);
        async move {
            if conn.request().await.ok().flatten().is_none() {
                return;
            }
            asked.notify_one();
            let left = conn.client_left_within(GENEROUS).await;
            if let Some(tx) = left_tx.lock().ok().and_then(|mut slot| slot.take()) {
                tx.send(left).ok();
            }
        }
    })
    .await?;
    let client = transport(&server.url())?;
    // The call is dropped once the server has the request and has answered nothing: the server says when it has it.
    tokio::select! {
        biased;
        call = client.chat(ask("hi")) => {
            panic!("the server answers nothing, so the call is still waiting: {:?}", call.map(|_| ()))
        }
        () = requested.notified() => {}
    }
    assert!(
        left_rx.await?,
        "the server saw the client leave once the call was dropped"
    );
    Ok(())
}

#[tokio::test]
async fn a_read_dropped_mid_wait_loses_nothing_and_a_later_read_carries_on() -> Res<()> {
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    let server = RawServer::start(move |_, mut conn| {
        let gate = Arc::clone(&gate);
        async move {
            if conn.request().await.ok().flatten().is_none() {
                return;
            }
            // The first half ends in the middle of an event: a cancel there must not lose or repeat a byte of it. It is
            // one HTTP chunk, so the read that takes the whole events in it also takes the cut one and then waits.
            let half = event("alpha beta ");
            let (head, tail) = half.split_at(half.len() - 9);
            let sent = async {
                conn.start_stream().await?;
                conn.chunk(&format!("{}{head}", event("first "))).await?;
                gate.notified().await;
                conn.chunk(tail).await?;
                conn.chunk(&event("last")).await?;
                conn.chunk(FINISH).await?;
                conn.end_chunks().await
            };
            // A failed write means the client is gone; there is nothing to report to.
            sent.await.ok();
        }
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    // The read is dropped while it waits for the rest of the event: the sink has `first ` and the server holds the
    // rest.
    read_until_said(&mut stream, &mut sink, "first ").await;
    assert_eq!(
        stream.partial().expect("the stream is still reading").text,
        "first ",
        "only the whole events before the split are in"
    );
    release.notify_one();
    let done = timeout(GENEROUS, stream.read(&mut sink)).await??;
    assert_eq!(
        done.answer.text, "first alpha beta last",
        "the second read finishes the same answer"
    );
    assert_eq!(
        sink.0,
        ["text first ", "text alpha beta ", "text last"],
        "no delta lost or repeated across the cancelled read"
    );
    Ok(())
}

#[tokio::test]
async fn an_event_split_across_tcp_writes_is_read_whole() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_none() {
            return;
        }
        let whole = format!("{}{}", event("in the middle"), FINISH);
        let sent = async {
            conn.start_stream().await?;
            // One byte-range per HTTP chunk and a pause between, so each lands in its own read: an event in many parts.
            for part in whole.as_bytes().chunks(11) {
                conn.chunk(std::str::from_utf8(part).unwrap_or_default())
                    .await?;
                sleep(Duration::from_millis(2)).await;
            }
            conn.end_chunks().await
        };
        sent.await.ok();
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    let done = stream.read(&mut sink).await?;
    assert_eq!(done.answer.text, "in the middle", "the event is whole");
    assert_eq!(sink.0, ["text in the middle"], "and handed over once");
    Ok(())
}

/// What a server does after `[DONE]`.
#[derive(Clone, Copy)]
enum Closing {
    /// Ends the body at once.
    AtOnce,
    /// Ends the body when the test releases it, which it does once the client has read `[DONE]`: the body's closing
    /// bytes come after the client has the answer, with no delay for the wait to outlast.
    OnRelease,
    /// Leaves the body open for good.
    Never,
}

/// Serves `turns` requests, each answered `ok` and then closed as `closing` says, to a client whose finished streams
/// wait `drain` for the body's end, and returns the number of connections the client opened for them.
async fn connections_for(turns: usize, closing: Closing, drain: Duration) -> Res<usize> {
    let accepted = Arc::new(Mutex::new(0_usize));
    let count = Arc::clone(&accepted);
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    let server = RawServer::start(move |_, mut conn| {
        let count = Arc::clone(&count);
        let gate = Arc::clone(&gate);
        async move {
            if let Ok(mut n) = count.lock() {
                *n += 1;
            }
            while let Ok(Some(_)) = conn.request().await {
                let sent = async {
                    answer_open(&mut conn, &["ok"]).await?;
                    match closing {
                        Closing::AtOnce => conn.end_chunks().await,
                        Closing::OnRelease => {
                            gate.notified().await;
                            conn.end_chunks().await
                        }
                        Closing::Never => Ok(()),
                    }
                };
                if sent.await.is_err() {
                    return;
                }
            }
        }
    })
    .await?;
    let client = transport_draining(&server.url(), drain)?;
    for turn in 0..turns {
        let mut stream = client.chat(ask("hi")).await?;
        let mut sink = Recorder::default();
        let done = match closing {
            Closing::OnRelease => {
                read_released_when_said(&mut stream, &mut sink, "ok", &release).await?
            }
            Closing::AtOnce | Closing::Never => timeout(GENEROUS, stream.read(&mut sink)).await??,
        };
        assert_eq!(done.answer.text, "ok", "turn {turn}");
    }
    let opened = *accepted.lock().map_err(|_| "poisoned")?;
    Ok(opened)
}

#[tokio::test]
async fn a_second_request_reuses_the_connection_the_first_finished_on() -> Res<()> {
    let opened = connections_for(3, Closing::AtOnce, GENEROUS).await?;
    assert_eq!(opened, 1, "three turns, one connection: the pool keeps it");
    Ok(())
}

#[tokio::test]
async fn a_body_that_closes_after_done_still_returns_its_connection() -> Res<()> {
    // Real servers end the body right after [DONE], but not always in the same TCP segment: stopping at [DONE] would
    // drop the connection on the turns where the closing bytes come later. Here they come after the client has read
    // `[DONE]` and been told so, and the wait for them is as long as the test is: only the body's end can end it.
    let opened = connections_for(3, Closing::OnRelease, GENEROUS).await?;
    assert_eq!(
        opened, 1,
        "the closing chunk came after the client had [DONE] and the pool still kept the connection"
    );
    Ok(())
}

#[tokio::test]
async fn a_body_that_never_closes_after_done_does_not_hold_the_read() -> Res<()> {
    // The wait is a timer here, and its length decides nothing: the body never ends, so the wait is over when it runs
    // out, at 20 ms or at 20 s. A wait with no limit would hold the read until the guard in `connections_for`.
    let opened = connections_for(2, Closing::Never, Duration::from_millis(20)).await?;
    assert_eq!(
        opened, 2,
        "a body left open is not reusable: the next turn opens a connection"
    );
    Ok(())
}

#[tokio::test]
async fn the_headers_are_the_ones_the_contract_names() -> Res<()> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = Arc::clone(&seen);
    let server = RawServer::start(move |_, mut conn| {
        let log = Arc::clone(&log);
        async move {
            while let Ok(Some(request)) = conn.request().await {
                if let Ok(mut all) = log.lock() {
                    all.push(request.clone());
                }
                let reply = if request.request_line().starts_with("GET") {
                    conn.respond(
                        "200 OK",
                        &["content-type: application/json"],
                        br#"{"object":"list","data":[{"id":"m1"}]}"#,
                    )
                    .await
                } else {
                    answer(&mut conn, &["ok"]).await
                };
                if reply.is_err() {
                    return;
                }
            }
        }
    })
    .await?;
    let endpoint = Endpoint::parse(&format!("{}/proxy/", server.url()))?;
    let timeouts = Timeouts::default()
        .with_connect(GENEROUS)
        .with_first_byte(GENEROUS);
    let with_token = Transport::new(&endpoint, Some(Bearer::new("sk-test-token")?), timeouts)?;
    let body = Bytes::from_static(br#"{"stream":true,"messages":[{"role":"user","content":"x"}]}"#);
    with_token
        .chat(body.clone())
        .await?
        .read(&mut Recorder::default())
        .await?;
    assert_eq!(with_token.models().await?, ["m1"], "the model list");
    let without = Transport::new(&endpoint, None, timeouts)?;
    without
        .chat(body.clone())
        .await?
        .read(&mut Recorder::default())
        .await?;

    let requests = seen.lock().map_err(|_| "poisoned")?.clone();
    assert_eq!(requests.len(), 3, "three requests");
    let [chat, models, bare] = &requests[..] else {
        return Err("three requests".into());
    };
    assert_eq!(
        chat.request_line(),
        "POST /proxy/v1/chat/completions HTTP/1.1",
        "the path prefix comes before the route"
    );
    assert_eq!(
        models.request_line(),
        "GET /proxy/v1/models HTTP/1.1",
        "the model list route"
    );
    assert_eq!(
        chat.header("authorization").as_deref(),
        Some("Bearer sk-test-token"),
        "the token is a bearer"
    );
    assert_eq!(
        models.header("authorization").as_deref(),
        Some("Bearer sk-test-token"),
        "on every route"
    );
    assert_eq!(
        bare.header("authorization"),
        None,
        "no token given, no Authorization header, whatever the environment holds"
    );
    assert_eq!(
        chat.header("content-type").as_deref(),
        Some("application/json"),
        "the body's type"
    );
    assert_eq!(
        chat.header("accept").as_deref(),
        Some("text/event-stream"),
        "a stream is asked for as one"
    );
    assert_eq!(
        models.header("accept").as_deref(),
        Some("application/json"),
        "the list as JSON"
    );
    assert!(
        chat.header("user-agent")
            .is_some_and(|agent| agent.starts_with("tongs/")),
        "a user agent that names the client and nothing of the user: {:?}",
        chat.header("user-agent")
    );
    assert_eq!(
        chat.header("content-length"),
        Some(body.len().to_string()),
        "the length of the bytes handed over"
    );
    assert_eq!(chat.body, body.as_ref(), "and the bytes themselves");
    Ok(())
}

#[tokio::test]
async fn an_html_error_page_is_an_http_error_with_its_start_as_the_message() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_some() {
            let page = b"<html><body><h1>502 Bad Gateway</h1></body></html>";
            // A failed write means the client is gone.
            conn.respond("502 Bad Gateway", &["content-type: text/html"], page)
                .await
                .ok();
        }
    })
    .await?;
    let error = transport(&server.url())?
        .chat(ask("hi"))
        .await
        .expect_err("a 502");
    let OpenAiError::Http {
        status,
        error: server_error,
        retry_after,
    } = &error
    else {
        panic!("a 502 is Http, got {error:?}");
    };
    assert_eq!(*status, 502, "the status");
    assert!(
        server_error.message.contains("502 Bad Gateway"),
        "the page's start: {}",
        server_error.message
    );
    assert_eq!(*retry_after, None, "no Retry-After");
    assert_eq!(
        error.retryable(),
        Retry::Transient { retry_after: None },
        "a 502 is transient"
    );
    Ok(())
}

#[tokio::test]
async fn a_200_that_is_not_an_event_stream_is_malformed_not_a_cut() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_some() {
            let body = br#"{"choices":[{"message":{"content":"whole"}}]}"#;
            conn.respond("200 OK", &["content-type: application/json"], body)
                .await
                .ok();
        }
    })
    .await?;
    let error = transport(&server.url())?
        .chat(ask("hi"))
        .await
        .expect_err("not a stream");
    let OpenAiError::Malformed { what, .. } = &error else {
        panic!("a JSON body is Malformed, got {error:?}");
    };
    assert!(
        what.contains("text/event-stream") && what.contains("did not stream"),
        "it says what was expected: {what}"
    );
    assert_eq!(
        error.retryable(),
        Retry::Final,
        "asking again gets the same"
    );
    Ok(())
}

#[tokio::test]
async fn a_redirect_is_an_error_and_is_not_followed() -> Res<()> {
    let hits = Arc::new(Mutex::new(0_usize));
    let count = Arc::clone(&hits);
    let server = RawServer::start(move |_, mut conn| {
        let count = Arc::clone(&count);
        async move {
            while let Ok(Some(_)) = conn.request().await {
                if let Ok(mut n) = count.lock() {
                    *n += 1;
                }
                if conn
                    .respond(
                        "307 Temporary Redirect",
                        &["location: http://elsewhere.invalid/v1/chat/completions"],
                        b"",
                    )
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    })
    .await?;
    let error = transport(&server.url())?
        .chat(ask("hi"))
        .await
        .expect_err("a 307");
    assert!(
        matches!(&error, OpenAiError::Http { status: 307, .. }),
        "a 307 is Http: {error:?}"
    );
    assert_eq!(
        *hits.lock().map_err(|_| "poisoned")?,
        1,
        "and the POST is not sent again anywhere"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_accepts_and_says_nothing_times_out_on_the_first_byte() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        conn.request().await.ok();
        // Held open and silent until the test ends.
        sleep(GENEROUS).await;
    })
    .await?;
    let client = transport_with(
        &server.url(),
        Timeouts::default()
            .with_connect(GENEROUS)
            .with_first_byte(Duration::from_millis(150)),
    )?;
    let error = client.chat(ask("hi")).await.expect_err("no answer");
    assert!(
        matches!(error, OpenAiError::FirstTokenTimeout { .. }),
        "the limit ran out: {error:?}"
    );
    let listed = client
        .models()
        .await
        .expect_err("no answer to the model list either");
    assert!(
        matches!(listed, OpenAiError::FirstTokenTimeout { .. }),
        "the same limit bounds the model list: {listed:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_connection_closed_before_any_answer_is_a_connect_error() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        conn.request().await.ok();
        conn.hang_up().await;
    })
    .await?;
    let error = transport(&server.url())?
        .chat(ask("hi"))
        .await
        .expect_err("hung up on");
    assert!(
        matches!(error, OpenAiError::Connect { .. }),
        "no response at all is Connect: {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_body_that_breaks_after_its_first_byte_is_a_cut_with_the_cause() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_none() {
            return;
        }
        let sent = async {
            conn.start_stream().await?;
            conn.chunk(&event("partial ")).await?;
            Ok::<(), std::io::Error>(())
        };
        sent.await.ok();
        conn.hang_up().await;
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let error = stream
        .read(&mut Recorder::default())
        .await
        .expect_err("the body breaks");
    let OpenAiError::StreamCut { partial, why } = &error else {
        panic!("a broken body is a StreamCut, got {error:?}");
    };
    assert_eq!(partial.text, "partial ", "what arrived is kept");
    assert!(
        why.starts_with("the connection broke mid-stream"),
        "it says what happened: {why}"
    );
    Ok(())
}

#[tokio::test]
async fn the_model_list_refuses_what_is_not_a_list() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        while let Ok(Some(_)) = conn.request().await {
            if conn
                .respond(
                    "200 OK",
                    &["content-type: application/json"],
                    b"<html>not a list</html>",
                )
                .await
                .is_err()
            {
                return;
            }
        }
    })
    .await?;
    let error = transport(&server.url())?
        .models()
        .await
        .expect_err("not a list");
    assert!(
        matches!(&error, OpenAiError::Malformed { what, .. } if what.contains("not a model list")),
        "{error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_body_that_ends_before_its_first_byte_is_a_cut_not_a_hang() -> Res<()> {
    // Chunked with its closing chunk first, and `Content-Length: 0`: the two ways a 200 body is empty.
    for chunked in [true, false] {
        let server = RawServer::start(move |_, mut conn| async move {
            if conn.request().await.ok().flatten().is_none() {
                return;
            }
            let sent = async {
                if chunked {
                    conn.start_stream().await?;
                    conn.end_chunks().await
                } else {
                    conn.respond("200 OK", &["content-type: text/event-stream"], b"")
                        .await
                }
            };
            // A failed write means the client is gone; there is nothing to report to.
            sent.await.ok();
        })
        .await?;
        let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
        let error = timeout(
            Duration::from_secs(2),
            stream.read(&mut Recorder::default()),
        )
        .await?
        .expect_err("nothing was said");
        assert!(
            matches!(&error, OpenAiError::StreamCut { partial, .. } if partial.text.is_empty()),
            "chunked {chunked}: an empty body is a cut with nothing in it: {error:?}"
        );
    }
    Ok(())
}

/// A server that serves one whole answer, `one two`, in one HTTP chunk with `[DONE]`, holds the body's end back until
/// the
/// returned `Notify` is notified, and then serves the connection's next request the same way. A client that has read
/// the answer is in its wait for the body's end, whatever time it took to get there.
async fn whole_answer_then_gated_body() -> Res<(RawServer, Arc<Notify>)> {
    let release = Arc::new(Notify::new());
    let gate = Arc::clone(&release);
    let server = RawServer::start(move |_, mut conn| {
        let gate = Arc::clone(&gate);
        async move {
            // A body that ends returns its connection to the client's pool, so a next request may come on this one.
            while let Ok(Some(_)) = conn.request().await {
                let sent = async {
                    answer_open(&mut conn, &["one ", "two"]).await?;
                    gate.notified().await;
                    conn.end_chunks().await
                };
                if sent.await.is_err() {
                    return;
                }
            }
        }
    })
    .await?;
    Ok((server, release))
}

#[tokio::test]
async fn a_read_dropped_after_done_leaves_the_whole_answer_in_the_stream_for_the_next_read()
-> Res<()> {
    let (server, release) = whole_answer_then_gated_body().await?;
    // The wait for the body's end is as long as the test: the read is dropped in it, not by it.
    let mut stream = transport_draining(&server.url(), GENEROUS)?
        .chat(ask("hi"))
        .await?;
    let mut sink = Recorder::default();
    read_until_said(&mut stream, &mut sink, "one two").await;
    let held = stream
        .partial()
        .expect("a stream that has not handed its result out has an answer");
    assert_eq!(
        held.text, "one two",
        "the answer is whole, not what the machine held"
    );
    assert_eq!(
        held.finish.as_deref(),
        Some("stop"),
        "with its finish reason"
    );
    release.notify_one();
    let done = timeout(GENEROUS, stream.read(&mut sink)).await??;
    assert_eq!(
        done.answer.text, "one two",
        "the next read gives that answer"
    );
    assert_eq!(
        sink.0,
        ["text one ", "text two"],
        "no delta lost or repeated across the dropped read"
    );
    assert!(
        stream.partial().is_none(),
        "the answer went out with the result: the stream holds none"
    );
    let again = timeout(Duration::from_secs(2), stream.read(&mut sink))
        .await
        .expect("a spent stream refuses at once; it does not wait on the body again")
        .expect_err("it is spent");
    assert!(
        matches!(&again, OpenAiError::Malformed { what, partial }
            if what.contains("already read") && partial.text.is_empty()),
        "a read after the answer went out is refused by name: {again:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_finished_answer_is_taken_whole_from_a_stream_whose_read_was_cancelled() -> Res<()> {
    let (server, _release) = whole_answer_then_gated_body().await?;
    let mut stream = transport_draining(&server.url(), GENEROUS)?
        .chat(ask("hi"))
        .await?;
    let mut sink = Recorder::default();
    read_until_said(&mut stream, &mut sink, "one two").await;
    let held = stream.cancelled();
    assert!(
        matches!(&held, Some(Cancelled::Whole(done)) if done.answer.text == "one two"),
        "[DONE] had come, so the answer is whole, with its counts: {held:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_spent_stream_holds_no_answer() -> Res<()> {
    // Each connection's body ends when released, which is before the read: a permit left by `notify_one` is taken by
    // the
    // server task when it gets to its gate, and a read cannot end before then.
    let (server, release) = whole_answer_then_gated_body().await?;
    let client = transport_draining(&server.url(), GENEROUS)?;
    let mut sink = Recorder::default();
    release.notify_one();
    let mut stream = client.chat(ask("hi")).await?;
    timeout(GENEROUS, stream.read(&mut sink)).await??;
    assert_eq!(
        stream.into_partial(),
        None,
        "the answer went out with the result; the stream fabricates no empty one"
    );
    release.notify_one();
    let mut stream = client.chat(ask("hi")).await?;
    timeout(GENEROUS, stream.read(&mut sink)).await??;
    assert!(
        stream.cancelled().is_none(),
        "nor a whole or partial one to a cancel"
    );
    Ok(())
}

#[tokio::test]
async fn a_stream_still_reading_hands_over_what_arrived_when_its_read_was_cancelled() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_none() {
            return;
        }
        let sent = async {
            conn.start_stream().await?;
            conn.chunk(&event("one ")).await
        };
        if sent.await.is_ok() {
            conn.client_left_within(GENEROUS).await;
        }
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    // The server went quiet before [DONE], so the read is still waiting when the sink has the piece.
    read_until_said(&mut stream, &mut sink, "one ").await;
    assert_eq!(
        stream.partial().expect("the stream is still reading").text,
        "one ",
        "what arrived is still the stream's"
    );
    let held = stream.cancelled();
    assert!(
        matches!(&held, Some(Cancelled::Partial(answer)) if answer.text == "one "),
        "no [DONE] has come, so the answer is partial: {held:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_stream_waiting_for_the_bodys_end_hands_over_its_whole_answer_when_dropped_into_a_partial()
-> Res<()> {
    let (server, _release) = whole_answer_then_gated_body().await?;
    let mut stream = transport_draining(&server.url(), GENEROUS)?
        .chat(ask("hi"))
        .await?;
    read_until_said(&mut stream, &mut Recorder::default(), "one two").await;
    let answer = stream
        .into_partial()
        .expect("a stream that has not handed its result out has an answer");
    assert_eq!(
        (answer.text.as_str(), answer.finish.as_deref()),
        ("one two", Some("stop")),
        "the answer had arrived whole, and into_partial gives all of it"
    );
    Ok(())
}

#[tokio::test]
async fn a_stream_that_failed_is_spent() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_none() {
            return;
        }
        let sent = async {
            conn.start_stream().await?;
            conn.chunk(&event("partial ")).await?;
            // A body that ends with neither a finish reason nor [DONE]: a cut.
            conn.end_chunks().await
        };
        if sent.await.is_ok() {
            conn.client_left_within(GENEROUS).await;
        }
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    let cut = stream.read(&mut sink).await.expect_err("the body is cut");
    assert!(
        matches!(&cut, OpenAiError::StreamCut { partial, .. } if partial.text == "partial "),
        "the cut keeps what arrived: {cut:?}"
    );
    assert!(
        stream.partial().is_none(),
        "the error took the answer: the stream holds none"
    );
    let again = stream.read(&mut sink).await.expect_err("it is spent");
    assert!(
        matches!(&again, OpenAiError::Malformed { what, partial }
            if what.contains("already read") && partial.text.is_empty()),
        "a read after a failure is refused by name, not read on: {again:?}"
    );
    assert_eq!(
        sink.0,
        ["text partial "],
        "and the refused read fed the sink nothing"
    );
    Ok(())
}

#[tokio::test]
async fn a_done_without_its_line_end_and_then_the_end_of_the_body_still_ends_the_stream() -> Res<()>
{
    // The decoder hands `[DONE]` out only when the body ends, so the stream finishes on the body's end and the wait
    // for the body's end that follows finds it over.
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_none() {
            return;
        }
        let sent = async {
            conn.start_stream().await?;
            conn.chunk(&event("ok")).await?;
            conn.chunk(
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]",
            )
            .await?;
            conn.end_chunks().await
        };
        if sent.await.is_ok() {
            conn.client_left_within(GENEROUS).await;
        }
    })
    .await?;
    // The wait for the body's end has no limit here (`Duration::MAX` sets no timer), so the read comes back only
    // because the body ended: it did not run out a wait.
    let mut stream = transport_draining(&server.url(), Duration::MAX)?
        .chat(ask("hi"))
        .await?;
    let done = timeout(GENEROUS, stream.read(&mut Recorder::default())).await??;
    assert_eq!(done.answer.text, "ok", "the end of the body was the end");
    Ok(())
}

#[tokio::test]
async fn the_cache_refusal_of_the_last_chunk_reaches_the_caller_with_the_answer() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_none() {
            return;
        }
        let sent = async {
            conn.start_stream().await?;
            conn.chunk(&event("ok")).await?;
            conn.chunk(concat!(
                "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],",
                "\"timings\":{\"cache_refused\":\"no room\"}}\n\ndata: [DONE]\n\n"
            ))
            .await?;
            conn.end_chunks().await
        };
        if sent.await.is_ok() {
            conn.client_left_within(GENEROUS).await;
        }
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let done = stream.read(&mut Recorder::default()).await?;
    assert_eq!(done.answer.text, "ok");
    assert_eq!(
        done.cache_refused.as_deref(),
        Some("no room"),
        "what the server said about its cache is not lost on the way out of the stream"
    );
    Ok(())
}

#[tokio::test]
async fn the_drain_of_the_timeouts_is_the_wait_a_finished_stream_makes() -> Res<()> {
    // The wiring, which the paused-clock tests of `stream.rs` cannot see: that `Timeouts::drain` reaches the stream.
    // A body left open after [DONE] ends the wait only by its limit, so the read lasts the drain. The bound is a floor
    // and nothing more: a timer never fires early, and a loaded machine only lengthens the read, so the assertion
    // cannot go red under load. A transport that sent a shorter drain (the old 100 ms, or none) reads in less.
    const DRAIN: Duration = Duration::from_millis(300);
    let server = RawServer::start(|_, mut conn| async move {
        while let Ok(Some(_)) = conn.request().await {
            if answer_open(&mut conn, &["ok"]).await.is_err() {
                return;
            }
        }
    })
    .await?;
    let mut stream = transport_draining(&server.url(), DRAIN)?
        .chat(ask("hi"))
        .await?;
    let started = Instant::now();
    let done = timeout(GENEROUS, stream.read(&mut Recorder::default())).await??;
    let waited = started.elapsed();
    assert_eq!(done.answer.text, "ok", "the answer is whole");
    assert!(
        waited >= DRAIN,
        "the read made the wait Timeouts::drain names ({DRAIN:?}), not a shorter one: it lasted {waited:?}"
    );
    Ok(())
}
