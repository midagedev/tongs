//! The scripted failures: a cut stream, an error in the stream, HTTP errors, a stall, and the refusals the fake makes
//! itself.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tongs_fake::{
    Answer, ErrorCode, ErrorObject, FakeError, FakeServer, Grid, Profile, Reply, RetryAfter,
    ReuseModel, StatusCode, Tokens,
};

use crate::support::{
    Connection, IO_LIMIT, Res, assistant, call, chat, cost, field, request, request_text, start,
    streaming, text, unit, usage, user,
};

// ---- a cut ----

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

/// RE-PIN(2026-12-09): the first fake counted a resend as holding all of the prompt (8 of 8). Design §4.3 step 3: an
/// exact repeat re-reads its last token (`LiveAppend`, slack 1: min(8, 8 - 1) = 7), so the resend is (8, 7).
#[tokio::test]
async fn a_cut_request_is_remembered_so_a_resend_holds_its_prompt() -> Res<()> {
    let server = start([Reply::cut("partial answer"), Reply::text("whole answer")]).await?;
    let cut = chat(server.addr(), &streaming(&[user("hi")], true)).await?;
    assert!(!cut.complete, "the first answer is cut");
    let resend = chat(server.addr(), &request(&[user("hi")])).await?.json()?;

    assert_eq!(
        usage(&resend)?,
        (8, 7),
        "the server read the prompt before the cut, so a slot holds it and re-reads its last token"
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

// ---- an error in the stream ----

/// Design §4.1: bloomery sends an `error` event in place of the rest, and no `[DONE]`. The body ends cleanly, unlike a
/// cut, so a client can tell an engine error from a dropped connection.
#[tokio::test]
async fn a_stream_error_is_an_error_event_then_a_clean_end_with_no_done() -> Res<()> {
    let error = ErrorObject::new("server_error", "tool-call markup: unreadable")
        .with_code(ErrorCode::Number(500));
    let server = start([
        Reply::stream_error("partial text", error),
        Reply::text("next"),
    ])
    .await?;
    let answer = chat(server.addr(), &streaming(&[user("hi")], true)).await?;

    assert_eq!(answer.status, 200, "the stream began, so the status is 200");
    assert!(
        answer.complete,
        "the body ends with HTTP's closing chunk: an error event is a clean end, a cut is not"
    );
    assert!(
        !answer.body.contains("[DONE]"),
        "an error ends the stream in place of [DONE]: {}",
        answer.body
    );
    assert!(
        !answer.body.contains("finish_reason\":\"stop") && !answer.body.contains("\"usage\""),
        "no finish chunk and no usage follow an error: {}",
        answer.body
    );
    // RE-PIN(2026-12-09): the first fake wrote `"param":null` in every error. Neither captured server does: bloomery
    // writes a `param` only for a request field at fault (`tests/shapes/bloomery/40-bad-messages` has one,
    // `41-bad-json` none) and `llama-server` never, so the error is `{code, message, type}` in bloomery's key order.
    assert!(
        answer.body.ends_with(
            "data: {\"error\":{\"code\":500,\"message\":\"tool-call markup: unreadable\",\"type\":\"server_error\"}}\n\n"
        ),
        "the body ends with the error as a plain `data:` event, as bloomery's SSE writer sends it (design §4.1): {:?}",
        answer.body
    );
    let events = answer.events()?;
    let last = events.last().ok_or("no events")?;
    let error: Value = serde_json::from_str(last)?;
    assert_eq!(
        text(&error, "/error/type")?,
        "server_error",
        "the last event is the error object, with its type"
    );
    assert_eq!(
        text(&error, "/error/message")?,
        "tool-call markup: unreadable",
        "and its message"
    );
    assert_eq!(
        field(&error, "/error/code")?,
        &json!(500),
        "a numeric code stays a JSON number, as bloomery sends the status"
    );
    let mut sent = String::new();
    for chunk in answer.chunks()? {
        if let Some(piece) = chunk
            .pointer("/choices/0/delta/content")
            .and_then(Value::as_str)
        {
            sent.push_str(piece);
        }
    }
    assert_eq!(
        sent, "partial text",
        "the pieces before the error were sent"
    );

    // The deltas sent are what the server holds.
    let held = cost(&unit("user", "hi")) + cost(&unit("assistant", "partial text"));
    let next = chat(
        server.addr(),
        &request(&[user("hi"), assistant("partial text"), user("more")]),
    )
    .await?
    .json()?;
    assert_eq!(
        usage(&next)?.1,
        held,
        "the prompt and the pieces sent before the error are held"
    );
    Ok(server.shutdown().await?)
}

/// A request that does not stream has no events to put an error in: a server answers it with a status. The prompt was
/// read, so it is counted and held, but no piece of the answer was sent.
#[tokio::test]
async fn a_stream_error_for_a_request_that_does_not_stream_is_a_500_with_the_error() -> Res<()> {
    let error = ErrorObject::new("server_error", "boom");
    let server = start([Reply::stream_error("partial", error), Reply::text("next")]).await?;
    let answer = chat(server.addr(), &request(&[user("hi")])).await?;

    assert_eq!(answer.status, 500, "a failed non-stream request is a 500");
    assert_eq!(
        text(&answer.json()?, "/error/message")?,
        "boom",
        "the body is the error object"
    );
    let repeat = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    assert_eq!(
        usage(&repeat)?,
        (8, 7),
        "the prompt was read and is held, with no answer to hold beside it"
    );
    Ok(server.shutdown().await?)
}

/// A stalled reply to a request that does not stream sends the head, with its `Content-Length`, and no body.
#[tokio::test]
async fn a_stalled_reply_to_a_request_that_does_not_stream_sends_the_head_and_no_body() -> Res<()> {
    let server = start([Reply::stall(Answer::text("never sent"))]).await?;
    let mut stream = TcpStream::connect(server.addr()).await?;
    let sent = request_text(
        "POST",
        "/v1/chat/completions",
        &request(&[user("hi")]).to_string(),
        Connection::KeepAlive,
    );
    stream.write_all(sent.as_bytes()).await?;
    let mut bytes = vec![0_u8; 4096];
    let read = timeout(IO_LIMIT, stream.read(&mut bytes)).await??;
    let answer = String::from_utf8_lossy(bytes.get(..read).unwrap_or_default()).into_owned();
    assert!(
        answer.starts_with("HTTP/1.1 200"),
        "the head of a 200 arrives: {answer:?}"
    );
    assert!(
        answer.to_ascii_lowercase().contains("content-length:"),
        "the head promises a body: {answer:?}"
    );
    assert!(
        answer.ends_with("\r\n\r\n"),
        "and nothing follows the head: {answer:?}"
    );
    let more = timeout(Duration::from_millis(200), stream.read(&mut bytes)).await;
    assert!(
        more.is_err(),
        "the body never comes and the connection stays open: {more:?}"
    );
    Ok(())
}

// ---- HTTP errors ----

#[tokio::test]
async fn an_http_error_carries_its_type_code_message_and_retry_after() -> Res<()> {
    let rate_limited = Reply::Error {
        status: StatusCode::TOO_MANY_REQUESTS,
        error: ErrorObject::new("rate_limit_error", "slow down")
            .with_code(ErrorCode::Text("rate_limit_exceeded".to_owned())),
        retry_after: Some(Duration::from_millis(1500).into()),
    };
    let unavailable = Reply::Error {
        status: StatusCode::SERVICE_UNAVAILABLE,
        error: ErrorObject::new("unavailable_error", "cache busy")
            .with_code(ErrorCode::Number(503)),
        retry_after: Some(Duration::from_secs(3).into()),
    };
    let server = start([
        rate_limited,
        unavailable,
        Reply::error(StatusCode::BAD_GATEWAY, "upstream"),
    ])
    .await?;

    let first = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(first.status, 429, "the scripted status");
    assert_eq!(
        first.header("retry-after"),
        Some("2"),
        "Retry-After is whole seconds, rounded up: 1.5 s is 2"
    );
    let body = first.json()?;
    assert_eq!(text(&body, "/error/type")?, "rate_limit_error", "the type");
    assert_eq!(
        field(&body, "/error/code")?,
        &json!("rate_limit_exceeded"),
        "a string code stays a string"
    );
    assert_eq!(text(&body, "/error/message")?, "slow down", "the message");

    let second = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(second.status, 503, "the second status");
    assert_eq!(
        second.header("retry-after"),
        Some("3"),
        "whole seconds stay as they are"
    );
    assert_eq!(
        field(&second.json()?, "/error/code")?,
        &json!(503),
        "a numeric code is a JSON number"
    );

    let third = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(third.status, 502, "the shorthand's status");
    assert_eq!(
        third.header("retry-after"),
        None,
        "the shorthand sends no Retry-After"
    );
    let body = third.json()?;
    assert_eq!(
        text(&body, "/error/type")?,
        "scripted_error",
        "the shorthand's type names the script"
    );
    assert_eq!(
        field(&body, "/error/code")?,
        &Value::Null,
        "and it has a null code until the script sets one"
    );
    assert!(third.complete, "an error answer is a whole HTTP response");
    Ok(server.shutdown().await?)
}

/// A `Retry-After` given as an instant is the HTTP-date in the preferred form, the one a server writes for it (RFC 9110,
/// section 5.6.7): the same bytes a client's reader has to read back.
#[tokio::test]
async fn a_retry_after_given_as_an_instant_is_the_preferred_http_date() -> Res<()> {
    let at = |seconds: u64| Reply::Error {
        status: StatusCode::TOO_MANY_REQUESTS,
        error: ErrorObject::new("rate_limit_error", "wait"),
        retry_after: Some(RetryAfter::Date(Duration::new(seconds, 999_000_000))),
    };
    let server = start([at(784_111_777), at(0), at(1_796_774_407)]).await?;
    for (want, what) in [
        ("Sun, 06 Nov 1994 08:49:37 GMT", "the RFC's own example"),
        ("Thu, 01 Jan 1970 00:00:00 GMT", "the epoch"),
        ("Wed, 09 Dec 2026 00:00:07 GMT", "a date of this decade"),
    ] {
        let answer = chat(server.addr(), &request(&[user("hi")])).await?;
        assert_eq!(answer.status, 429, "{what}");
        assert_eq!(
            answer.header("retry-after"),
            Some(want),
            "{what}: whole seconds, the fraction cut"
        );
    }
    Ok(server.shutdown().await?)
}

/// A `Retry-After` past what a header holds is a long wait and not an overflow in the connection's task (where a panic
/// would be swallowed and the client would see a dropped connection).
#[tokio::test]
async fn an_absurd_retry_after_is_saturated_not_an_overflow() -> Res<()> {
    let server = start([Reply::Error {
        status: StatusCode::TOO_MANY_REQUESTS,
        error: ErrorObject::new("rate_limit_error", "wait"),
        retry_after: Some(Duration::MAX.into()),
    }])
    .await?;
    let answer = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(
        (answer.status, answer.header("retry-after")),
        (429, Some("18446744073709551615")),
        "the largest whole seconds a header holds, and the answer arrived"
    );
    Ok(server.shutdown().await?)
}

#[tokio::test]
async fn a_scripted_error_is_recorded_without_counts_and_changes_nothing_held() -> Res<()> {
    let server = start([
        Reply::error(StatusCode::SERVICE_UNAVAILABLE, "overloaded"),
        Reply::text("a"),
        Reply::error(StatusCode::SERVICE_UNAVAILABLE, "overloaded"),
        Reply::text("b"),
    ])
    .await?;
    let failed = chat(server.addr(), &request(&[user("hi")])).await?;
    assert_eq!(
        failed.status, 503,
        "the scripted status is the answer's status"
    );

    let first = chat(server.addr(), &request(&[user("hi")])).await?.json()?;
    assert_eq!(
        usage(&first)?.1,
        0,
        "a request the server failed before reading holds nothing: a resend finds no prefix"
    );
    // An error between two requests leaves the held sequence as it was.
    let refused = chat(
        server.addr(),
        &request(&[user("hi"), assistant("a"), user("more")]),
    )
    .await?;
    assert_eq!(refused.status, 503, "the second scripted error");
    let held = chat(
        server.addr(),
        &request(&[user("hi"), assistant("a"), user("more")]),
    )
    .await?
    .json()?;
    assert_eq!(
        usage(&held)?.1,
        cost(&unit("user", "hi")) + cost(&unit("assistant", "a")),
        "the error in between did not take the slot: the first request's prompt and answer are still held"
    );

    let recorded = server.requests();
    let statuses: Vec<StatusCode> = recorded.iter().map(|entry| entry.status).collect();
    assert_eq!(
        statuses,
        [
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::OK,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::OK
        ],
        "every request is recorded with its status"
    );
    assert_eq!(
        recorded.first().map(|entry| entry.prompt_tokens),
        Some(None),
        "a failed request reports no counts"
    );
    Ok(server.shutdown().await?)
}

// ---- what the fake refuses itself ----

#[tokio::test]
async fn a_request_past_the_script_is_a_named_500_not_an_invented_reply() -> Res<()> {
    let server = start([]).await?;
    let answer = chat(server.addr(), &request(&[user("hi")])).await?;

    assert_eq!(
        answer.status, 500,
        "an unscripted request is a server error"
    );
    assert_eq!(
        field(&answer.json()?, "/error/code")?,
        &json!("script_exhausted"),
        "the error names the cause so a test can tell it from a scripted 5xx"
    );
    Ok(server.shutdown().await?)
}

/// RE-PIN(2026-12-09): the first fake served one route, so its 404 case was `POST /v1/models`. Design §15.1 serves
/// `GET /v1/models`: that path is a 405 now (see `the_model_list_names_the_configured_models_and_uses_no_reply`), and
/// the 404 case is a path the fake does not serve at all.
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
    let wrong_path = call(addr, "POST", "/v1/nope", "{}").await?;
    assert_eq!(wrong_path.status, 404, "the fake serves two routes");
    // RE-PIN(2026-12-09): the codes were the strings `not_found` and `invalid_request`. Both captured servers send the
    // HTTP status as a number (`tests/shapes/*/40-bad-messages.body`: `"code":400`), and these refusals follow them.
    assert_eq!(
        field(&wrong_path.json()?, "/error/code")?,
        &json!(404),
        "a 404 carries its status as the code"
    );
    assert_eq!(
        text(&wrong_path.json()?, "/error/type")?,
        "not_found_error",
        "and its type names it"
    );
    let not_json = call(addr, "POST", "/v1/chat/completions", "not json").await?;
    assert_eq!(not_json.status, 400, "a body that is not JSON is refused");
    assert_eq!(
        field(&not_json.json()?, "/error/code")?,
        &json!(400),
        "a 400 carries its status as the code"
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
async fn a_reuse_model_the_fake_cannot_run_is_refused_at_start_by_name() -> Res<()> {
    for model in [
        ReuseModel::Checkpoints {
            grid: Grid::Doubling {
                first: Tokens::new(0),
            },
        },
        ReuseModel::Granular {
            min: Tokens::new(8),
            step: Tokens::new(0),
        },
    ] {
        let refused = FakeServer::builder(Profile::Slot)
            .reuse(model)
            .start()
            .await;
        let Err(error) = refused else {
            return Err(format!("{model:?} started").into());
        };
        assert!(
            matches!(&error, FakeError::InvalidReuse { reuse, .. } if *reuse == model),
            "{model:?}: the error names the model: {error:?}"
        );
        let shown = error.to_string();
        assert!(
            shown.starts_with("invalid_reuse:") && shown.contains("— give the builder"),
            "the message is <name>: <what> — <next step>: {shown}"
        );
    }
    Ok(())
}

/// Whether the server ended `stream`: a read that finds the end of the connection or a reset, within the guard. A
/// connection this test holds is the evidence, so no other test's server on a reused port can change the outcome.
async fn ended_by_the_server(stream: &mut TcpStream) -> Res<bool> {
    let mut byte = [0_u8; 1];
    Ok(match timeout(IO_LIMIT, stream.read(&mut byte)).await? {
        Ok(0) | Err(_) => true,
        Ok(_) => false,
    })
}

/// RE-PIN(2026-12-09): this probed the port with `connect` after the drop, which another test's server can answer when
/// the system hands it the same port. The test holds a connection instead: stopping the server ends it.
#[tokio::test]
async fn dropping_the_server_ends_its_connections() -> Res<()> {
    let server = start([]).await?;
    let mut held = TcpStream::connect(server.addr()).await?;
    drop(server);
    assert!(
        ended_by_the_server(&mut held).await?,
        "a connection open when the server is dropped is ended"
    );
    Ok(())
}

#[tokio::test]
async fn shutdown_ends_its_connections_and_reports_a_clean_stop() -> Res<()> {
    let server = start([]).await?;
    assert!(
        server.url().starts_with("http://127.0.0.1:"),
        "the base URL is the loopback address: {}",
        server.url()
    );
    let mut held = TcpStream::connect(server.addr()).await?;
    server.shutdown().await?;
    assert!(
        ended_by_the_server(&mut held).await?,
        "a connection open at shutdown is ended"
    );
    Ok(())
}
