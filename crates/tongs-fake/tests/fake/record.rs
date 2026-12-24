use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tongs_fake::{
    Answer, CountsMode, ErrorObject, FakeBuilder, FakeServer, Profile, RecordedRequest, Reply,
    ReuseModel, StatusCode, Tokens, ToolCallReply,
};

use crate::support::{
    Connection, IO_LIMIT, Live, Res, call, chat, request, request_head, start, start_as, streaming,
    text, user,
};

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

#[tokio::test]
async fn the_first_byte_is_stamped_at_the_head_not_when_the_body_is_done() -> Res<()> {
    let server = start([Reply::text("ok")]).await?;
    let body = request(&[user("hi")]).to_string();
    let head = request_head(
        "POST",
        "/v1/chat/completions",
        body.len(),
        Connection::Close,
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

async fn until<T>(server: &FakeServer, look: impl Fn(&RecordedRequest) -> Option<T>) -> Res<T> {
    timeout(IO_LIMIT, async {
        loop {
            if let Some(found) = server.requests().first().and_then(&look) {
                return found;
            }
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .map_err(|_| "the record never showed it".into())
}

#[tokio::test]
async fn a_client_that_leaves_a_stalled_stream_is_stamped_with_the_deltas_it_got() -> Res<()> {
    let server = start([Reply::stall("0123456789abcdefghij")]).await?;
    let mut live = Live::open(server.addr(), &streaming(&[user("hi")], true)).await?;
    live.events(4).await?;
    let recorded = server.requests();
    let [before] = recorded.as_slice() else {
        return Err(format!("one request expected, got {}", recorded.len()).into());
    };
    assert_eq!(
        (before.deltas_sent, before.client_left_at),
        (3, None),
        "the client is still there: three deltas are sent and nobody has left"
    );

    drop(live);
    let left = until(&server, |entry| entry.client_left_at).await?;
    let after = server.requests();
    let last_byte = after.first().and_then(|entry| entry.answer_last_byte_at);
    assert!(
        last_byte.is_some_and(|sent| left >= sent),
        "the client left after the last byte the fake sent: {left:?} vs {last_byte:?}"
    );
    assert_eq!(
        after.first().map(|entry| entry.deltas_sent),
        Some(3),
        "leaving sends nothing more"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn an_answer_read_to_its_end_and_a_cut_one_are_not_a_client_leaving() -> Res<()> {
    let server = start([
        Reply::text("a whole answer"),
        Reply::text("a whole answer, not streamed"),
        Reply::cut("a cut answer that never finishes"),
    ])
    .await?;
    chat(server.addr(), &streaming(&[user("one")], true)).await?;
    chat(server.addr(), &request(&[user("two")])).await?;
    chat(server.addr(), &streaming(&[user("three")], true)).await?;
    let recorded = server.requests();
    assert_eq!(
        recorded
            .iter()
            .map(|entry| (entry.deltas_sent, entry.client_left_at.is_some()))
            .collect::<Vec<_>>(),
        [(2, false), (0, false), (4, false)],
        "a stream says its deltas (14 characters are pieces of 8 and 6; the 32 of the cut answer are four of 8), a body \
         that is not a stream says none, and no one left"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn the_deltas_sent_follow_where_the_dialect_puts_the_first_arguments() -> Res<()> {
    let arguments = r#"{"path":"/a/b/c","n":1}"#;
    for (profile, deltas, header) in [
        (Profile::Bloomery, 4, ""),
        (Profile::Slot, 3, r#"{"path":""#),
    ] {
        let server = start_as(
            profile,
            |builder| builder,
            [Reply::tool_call(ToolCallReply::new(
                "c1", "read", arguments,
            ))],
        )
        .await?;
        let answer = chat(server.addr(), &streaming(&[user("hi")], false)).await?;
        let header_delta = answer
            .chunks()?
            .into_iter()
            .find(|chunk| chunk.pointer("/choices/0/delta/tool_calls/0/id").is_some())
            .ok_or("no call header")?;
        assert_eq!(
            text(
                &header_delta,
                "/choices/0/delta/tool_calls/0/function/arguments"
            )?,
            header.chars().take(8).collect::<String>(),
            "{profile:?}: the header delta carries the first piece only where the dialect says"
        );
        assert_eq!(
            server.requests().first().map(|entry| entry.deltas_sent),
            Some(deltas),
            "{profile:?}: the header, and the pieces of the arguments that are not in it"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_server_built_from_a_profile_and_a_script_records_nothing_before_a_client_posts()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .replies([
            Reply::Answer(
                Answer::text("It is blue.").with_reasoning("The sky scatters blue light."),
            ),
            Reply::stall("A second answer that nobody reads to the end"),
        ])
        .start()
        .await?;
    assert!(server.url().starts_with("http://127.0.0.1:"));
    assert!(server.requests().is_empty());
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_without_texts_counts_a_request_as_ever_and_keeps_neither_its_body_nor_the_answer()
-> Res<()> {
    let tunes: [fn(FakeBuilder) -> FakeBuilder; 2] =
        [|builder| builder, FakeBuilder::without_texts];
    let mut kept = Vec::new();
    for tune in tunes {
        let server = start_as(Profile::Slot, tune, [Reply::text("0123456701234567")]).await?;
        let answer = chat(server.addr(), &streaming(&[user("hi")], true)).await?;
        let recorded = server.requests();
        let [only] = recorded.as_slice() else {
            return Err(format!("one request expected, got {}", recorded.len()).into());
        };
        assert!(
            only.answer_last_byte_at.is_some(),
            "the end is still stamped"
        );
        kept.push((
            answer.body,
            only.prompt_tokens,
            only.deltas_sent,
            only.body.is_empty(),
            only.answer.is_empty(),
        ));
        server.shutdown().await?;
    }
    let [with, without] = kept.as_slice() else {
        return Err("two servers were asked".into());
    };
    assert_eq!(
        (&with.0, with.1, with.2),
        (&without.0, without.1, without.2),
        "the answer and the counts do not depend on what is kept"
    );
    assert_eq!(
        ((with.3, with.4), (without.3, without.4)),
        ((false, false), (true, true)),
        "both texts are kept by default and neither without"
    );
    Ok(())
}
