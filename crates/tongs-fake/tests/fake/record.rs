//! The record: the answer's bytes and the two instants the overhead budget reads (design §12, §15.1).

use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tongs_fake::{ErrorObject, Reply, StatusCode};

use crate::support::{IO_LIMIT, Res, call, chat, request, start, streaming, user};

fn recorded_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[tokio::test]
async fn the_record_holds_the_answer_bytes_the_client_received() -> Res<()> {
    let server = start([
        Reply::text("a streamed answer"),
        Reply::text("a plain answer"),
        Reply::cut("an answer cut in half"),
        Reply::stream_error("partial", ErrorObject::new("server_error", "boom")),
        Reply::error(StatusCode::SERVICE_UNAVAILABLE, "busy"),
    ])
    .await?;
    let addr = server.addr();
    let received = [
        chat(addr, &streaming(&[user("one")], true)).await?,
        chat(addr, &request(&[user("two")])).await?,
        chat(addr, &request(&[user("three")])).await?,
        chat(addr, &streaming(&[user("four")], true)).await?,
        chat(addr, &request(&[user("five")])).await?,
        call(addr, "GET", "/v1/models", "").await?,
    ];

    let recorded = server.requests();
    assert_eq!(recorded.len(), received.len(), "every request is recorded");
    for (index, (entry, raw)) in recorded.iter().zip(&received).enumerate() {
        assert_eq!(
            recorded_text(&entry.answer),
            raw.body,
            "request {index} ({} {}): the record holds the body bytes the client read, without HTTP's framing",
            entry.method,
            entry.path
        );
        assert!(
            entry.answer_last_byte_at.is_some(),
            "request {index}: a request that was answered has its last byte stamped"
        );
    }
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn the_gap_between_one_answer_and_the_next_request_is_the_clients_time() -> Res<()> {
    let server = start([Reply::text("one"), Reply::text("two")]).await?;
    let addr = server.addr();
    chat(addr, &streaming(&[user("hi")], true)).await?;
    // The client thinks for a while between its requests; the gap must contain that and nothing of the fake's work.
    let thinking = Duration::from_millis(80);
    sleep(thinking).await;
    chat(addr, &streaming(&[user("hi again")], true)).await?;

    let recorded = server.requests();
    let [first, second] = recorded.as_slice() else {
        return Err(format!("two requests expected, got {}", recorded.len()).into());
    };
    let sent = first
        .answer_last_byte_at
        .ok_or("the first answer has no last byte")?;
    assert!(
        sent >= first.first_byte_at,
        "an answer's last byte is after its request's first byte"
    );
    let gap = second
        .gap_since(first)
        .ok_or("the gap between the two requests is not defined")?;
    assert!(
        gap >= thinking,
        "the gap is at least the client's own pause: {gap:?} < {thinking:?}"
    );
    assert!(
        gap < thinking + Duration::from_secs(5),
        "and it is not the whole test: {gap:?}"
    );
    assert_eq!(
        Some(gap),
        second.first_byte_at.checked_duration_since(sent),
        "the gap runs from the answer's last byte to the next request's first byte, not to its own last byte"
    );
    assert_eq!(
        first.gap_since(second),
        None,
        "the first request came before the second's answer, so there is no gap since it"
    );
    Ok(server.shutdown().await?)
}

/// The first byte is stamped as the request head is read, before the body: a client that sends its head, waits and then
/// sends the body is stamped at the head. A stamp taken after the body is read would put the fake's own work, and the
/// wait, inside the gap.
#[tokio::test]
async fn the_first_byte_is_stamped_at_the_head_not_when_the_body_is_done() -> Res<()> {
    let server = start([Reply::text("ok")]).await?;
    let body = request(&[user("hi")]).to_string();
    let head = format!(
        "POST /v1/chat/completions HTTP/1.1\r\nHost: fake\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    let mut stream = TcpStream::connect(server.addr()).await?;
    let before_head = Instant::now();
    stream.write_all(head.as_bytes()).await?;
    sleep(Duration::from_millis(150)).await;
    let before_body = Instant::now();
    stream.write_all(body.as_bytes()).await?;
    let mut answer = Vec::new();
    timeout(IO_LIMIT, stream.read_to_end(&mut answer)).await??;

    let recorded = server.requests();
    let [only] = recorded.as_slice() else {
        return Err(format!("one request expected, got {}", recorded.len()).into());
    };
    assert!(
        only.first_byte_at >= before_head && only.first_byte_at < before_body,
        "the stamp is between the head and the body, 150 ms apart: {:?} after the head, {:?} before the body",
        only.first_byte_at.duration_since(before_head),
        before_body.saturating_duration_since(only.first_byte_at),
    );
    Ok(server.shutdown().await?)
}
