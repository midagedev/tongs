//! The client against a raw socket server: what the fake cannot show.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout};

use super::super::{Bearer, Endpoint, OpenAiError, Retry, Timeouts, Transport};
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
    // The fake records no client disconnect, so the drop is proven on a raw socket: the server reads to the client's
    // end of the connection.
    let (left_tx, left_rx) = tokio::sync::oneshot::channel();
    let left_tx = Arc::new(Mutex::new(Some(left_tx)));
    let server = RawServer::start(move |_, mut conn| {
        let left_tx = Arc::clone(&left_tx);
        async move {
            if conn.request().await.ok().flatten().is_none() {
                return;
            }
            // Two pieces, then nothing: an answer the client reads the start of and then abandons.
            if conn.start_stream().await.is_err()
                || conn.chunk(&event("one ")).await.is_err()
                || conn.chunk(&event("two ")).await.is_err()
            {
                return;
            }
            let left = conn.client_left_within(Duration::from_secs(5)).await;
            if let Some(tx) = left_tx.lock().ok().and_then(|mut slot| slot.take()) {
                // The test is waiting; if it has stopped, nobody needs the answer.
                tx.send(left).ok();
            }
        }
    })
    .await?;
    let mut stream = transport(&server.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    let held = timeout(Duration::from_millis(200), stream.read(&mut sink)).await;
    assert!(
        held.is_err(),
        "the server went quiet, so the read is still waiting"
    );
    assert_eq!(stream.partial().text, "one two ", "the two pieces are in");
    drop(stream);
    assert!(
        left_rx.await?,
        "the server saw the client leave once the stream was dropped"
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
        stream.partial().text,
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
