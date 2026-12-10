//! The client against a raw socket server: what the fake cannot show. (A client leaving a stalled stream is now seen by
//! the fake's record, `client_left_at`, and its test uses the fake.)

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};
use tongs_fake::{FakeServer, Reply};

use super::super::stream::Cancelled;
use super::super::{Bearer, ChatStream, Endpoint, OpenAiError, Retry, Timeouts, Transport};
use super::raw::{Conn, RawServer};
use super::support::{GENEROUS, Recorder, Res, ask, transport, transport_with};

/// One streamed event with this content, as the body of a chunk.
fn event(content: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{{\"content\":\"{content}\"}}}}]}}\n\n")
}

const FINISH: &str =
    "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

/// Serves one complete streamed answer of `pieces` and keeps the connection open. The body's closing chunk follows
/// `[DONE]` after `closing_delay`; `None` leaves the body open for good.
async fn answer_after(
    conn: &mut Conn,
    pieces: &[&str],
    closing_delay: Option<Duration>,
) -> std::io::Result<()> {
    conn.start_stream().await?;
    for piece in pieces {
        conn.chunk(&event(piece)).await?;
    }
    conn.chunk(FINISH).await?;
    let Some(delay) = closing_delay else {
        return Ok(());
    };
    sleep(delay).await;
    conn.end_chunks().await
}

/// A whole answer whose body closes at once.
async fn answer(conn: &mut Conn, pieces: &[&str]) -> std::io::Result<()> {
    answer_after(conn, pieces, Some(Duration::ZERO)).await
}

#[tokio::test]
async fn dropping_the_stream_closes_the_connection() -> Res<()> {
    // A stalled reply sends its piece and keeps the body open, so the fake sees the client leave and records when.
    let server = FakeServer::start([Reply::stall("one two ")]).await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    let held = timeout(Duration::from_millis(200), stream.read(&mut sink)).await;
    assert!(
        held.is_err(),
        "the server went quiet, so the read is still waiting"
    );
    assert_eq!(
        stream.partial().expect("the stream is still reading").text,
        "one two ",
        "the piece is in"
    );
    drop(stream);
    let left = timeout(Duration::from_secs(5), async {
        loop {
            if let Some(left) = server
                .requests()
                .first()
                .and_then(|entry| entry.client_left_at)
            {
                return left;
            }
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(
        left.is_ok(),
        "the fake saw the client leave once the stream was dropped"
    );
    Ok(())
}

#[tokio::test]
async fn dropping_the_call_before_the_head_closes_the_connection_too() -> Res<()> {
    let (left_tx, left_rx) = tokio::sync::oneshot::channel();
    let left_tx = Arc::new(Mutex::new(Some(left_tx)));
    let server = RawServer::start(move |_, mut conn| {
        let left_tx = Arc::clone(&left_tx);
        async move {
            if conn.request().await.ok().flatten().is_none() {
                return;
            }
            let left = conn.client_left_within(Duration::from_secs(5)).await;
            if let Some(tx) = left_tx.lock().ok().and_then(|mut slot| slot.take()) {
                tx.send(left).ok();
            }
        }
    })
    .await?;
    let client = transport(&server.url())?;
    let call = timeout(Duration::from_millis(200), client.chat(ask("hi"))).await;
    assert!(
        call.is_err(),
        "the server answered nothing, so the call is still waiting"
    );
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
            // The first half ends in the middle of an event: a cancel there must not lose or repeat a byte of it.
            let half = event("alpha beta ");
            let (head, tail) = half.split_at(half.len() - 9);
            let sent = async {
                conn.start_stream().await?;
                conn.chunk(&event("first ")).await?;
                conn.chunk(head).await?;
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
    let first = timeout(Duration::from_millis(250), stream.read(&mut sink)).await;
    assert!(
        first.is_err(),
        "the read is waiting for the rest of the event"
    );
    assert_eq!(
        stream.partial().expect("the stream is still reading").text,
        "first ",
        "only the whole events before the split are in"
    );
    release.notify_one();
    let done = stream.read(&mut sink).await?;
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

#[tokio::test]
async fn a_second_request_reuses_the_connection_the_first_finished_on() -> Res<()> {
    let (opened, _) = connections_for(3, Some(Duration::ZERO)).await?;
    assert_eq!(opened, 1, "three turns, one connection: the pool keeps it");
    Ok(())
}

/// Serves `turns` requests with `closing_delay` between `[DONE]` and the body's end, and returns the number of
/// connections the client opened for them and how long the last read took.
async fn connections_for(turns: usize, closing_delay: Option<Duration>) -> Res<(usize, Duration)> {
    let accepted = Arc::new(Mutex::new(0_usize));
    let count = Arc::clone(&accepted);
    let server = RawServer::start(move |_, mut conn| {
        let count = Arc::clone(&count);
        async move {
            if let Ok(mut n) = count.lock() {
                *n += 1;
            }
            while let Ok(Some(_)) = conn.request().await {
                if answer_after(&mut conn, &["ok"], closing_delay)
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    })
    .await?;
    let client = transport(&server.url())?;
    let mut last = Duration::ZERO;
    for turn in 0..turns {
        let mut stream = client.chat(ask("hi")).await?;
        let started = std::time::Instant::now();
        let done = stream.read(&mut Recorder::default()).await?;
        last = started.elapsed();
        assert_eq!(done.answer.text, "ok", "turn {turn}");
    }
    let opened = *accepted.lock().map_err(|_| "poisoned")?;
    Ok((opened, last))
}

#[tokio::test]
async fn a_body_that_closes_a_little_after_done_still_returns_its_connection() -> Res<()> {
    // Real servers end the body right after [DONE], but not always in the same TCP segment: stopping at [DONE] would
    // drop the connection on the turns where the closing bytes come later.
    let (opened, _) = connections_for(3, Some(Duration::from_millis(25))).await?;
    assert_eq!(
        opened, 1,
        "the closing chunk came 25 ms late and the pool still kept the connection"
    );
    Ok(())
}

#[tokio::test]
async fn a_body_that_never_closes_after_done_does_not_hold_the_read() -> Res<()> {
    let (opened, last) = connections_for(2, None).await?;
    assert_eq!(
        opened, 2,
        "a body left open is not reusable: the next turn opens a connection"
    );
    assert!(
        last < Duration::from_secs(2),
        "and the read still ended, after the short grace: {last:?}"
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
    let timeouts = Timeouts {
        connect: GENEROUS,
        first_byte: GENEROUS,
    };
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
        Timeouts {
            connect: GENEROUS,
            first_byte: Duration::from_millis(150),
        },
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

/// A server that serves one whole answer, `one two`, and keeps its body open after `[DONE]` until the client leaves.
async fn whole_answer_then_open_body() -> Res<RawServer> {
    Ok(RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_none() {
            return;
        }
        if answer_after(&mut conn, &["one ", "two"], None)
            .await
            .is_ok()
        {
            conn.client_left_within(GENEROUS).await;
        }
    })
    .await?)
}

/// Reads `stream` in short reads, each dropped while it waits, until `sink` has recorded `last`: how long the
/// server takes to send does not decide what a test sees.
async fn read_until_seen(stream: &mut ChatStream, sink: &mut Recorder, last: &str) {
    let seen = timeout(GENEROUS, async {
        while !sink.0.iter().any(|delta| delta == last) {
            let read = timeout(Duration::from_millis(20), stream.read(sink)).await;
            assert!(
                read.is_err(),
                "the body stays open, so no read comes back before it is dropped"
            );
        }
    })
    .await;
    assert!(seen.is_ok(), "the server's {last:?} arrives");
}

/// Reads `stream` until the read is dropped: after `[DONE]` it waits for the body's end, which does not come. The
/// last read is shorter than the stream's own wait for that end, so it is dropped inside the wait.
async fn read_until_dropped_in_the_wait(stream: &mut ChatStream, sink: &mut Recorder) {
    read_until_seen(stream, sink, "text two").await;
    let waited = timeout(Duration::from_millis(50), stream.read(sink)).await;
    assert!(
        waited.is_err(),
        "the body stays open after [DONE], so the read is still waiting for its end"
    );
}

#[tokio::test]
async fn a_read_dropped_after_done_leaves_the_whole_answer_in_the_stream_for_the_next_read()
-> Res<()> {
    let server = whole_answer_then_open_body().await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    read_until_dropped_in_the_wait(&mut stream, &mut sink).await;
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
    let server = whole_answer_then_open_body().await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    read_until_dropped_in_the_wait(&mut stream, &mut sink).await;
    let held = stream.cancelled();
    assert!(
        matches!(&held, Some(Cancelled::Whole(done)) if done.answer.text == "one two"),
        "[DONE] had come, so the answer is whole, with its counts: {held:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_spent_stream_holds_no_answer() -> Res<()> {
    let server = whole_answer_then_open_body().await?;
    let mut sink = Recorder::default();
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    timeout(GENEROUS, stream.read(&mut sink)).await??;
    assert_eq!(
        stream.into_partial(),
        None,
        "the answer went out with the result; the stream fabricates no empty one"
    );
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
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
    read_until_seen(&mut stream, &mut sink, "text one ").await;
    let waited = timeout(Duration::from_millis(100), stream.read(&mut sink)).await;
    assert!(waited.is_err(), "the server went quiet before [DONE]");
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
    let server = whole_answer_then_open_body().await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    read_until_dropped_in_the_wait(&mut stream, &mut Recorder::default()).await;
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
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let started = std::time::Instant::now();
    let done = timeout(GENEROUS, stream.read(&mut Recorder::default())).await??;
    assert_eq!(done.answer.text, "ok");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the end of the body was the end: {:?}",
        started.elapsed()
    );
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
