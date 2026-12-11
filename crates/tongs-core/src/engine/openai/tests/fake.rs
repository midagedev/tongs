//! The client against `tongs-fake`: what an engine sends, answered by the engine's stand-in.

use std::time::Duration;

use tongs_fake::{
    Answer, CountsMode, DeadPort, ErrorCode, ErrorObject, FakeServer, Profile, Reply, StatusCode,
    ToolCallReply,
};

use super::super::{Delta, Millis, OpenAiError, Retry, RetryAfter, Reused, Tokens, Transport};
use super::super::{Sink, Timeouts};
use super::support::{GENEROUS, Recorder, Res, ask, chat_body, transport, transport_with};

const TEXT: &str = "The sky is blue because of Rayleigh scattering.";

/// Reads a stream to its end, with the deltas it produced.
async fn read_all(
    transport: &Transport,
    body: bytes::Bytes,
) -> Res<(Recorder, Result<super::super::Completion, OpenAiError>)> {
    let mut stream = transport.chat(body).await?;
    let mut recorder = Recorder::default();
    let end = stream.read(&mut recorder).await;
    Ok((recorder, end))
}

#[tokio::test]
async fn a_text_answer_arrives_in_pieces_and_adds_up() -> Res<()> {
    let fake = FakeServer::start([Reply::text(TEXT)]).await?;
    let (deltas, end) = read_all(&transport(&fake.url())?, ask("why is the sky blue")).await?;
    let done = end?;
    assert_eq!(done.answer.text, TEXT, "the text, joined");
    assert_eq!(
        done.answer.finish.as_deref(),
        Some("stop"),
        "the finish reason"
    );
    assert!(
        deltas.0.len() > 3 && deltas.0.iter().all(|line| line.starts_with("text ")),
        "the text arrives in several text deltas: {:?}",
        deltas.0
    );
    let joined: String = deltas
        .0
        .iter()
        .filter_map(|line| line.strip_prefix("text "))
        .collect();
    assert_eq!(joined, TEXT, "the deltas are the answer");
    Ok(())
}

#[tokio::test]
async fn reasoning_and_text_arrive_apart() -> Res<()> {
    let fake = FakeServer::start([Reply::Answer(
        Answer::text("It is 4.").with_reasoning("Two and two make four, so say so."),
    )])
    .await?;
    let (deltas, end) = read_all(&transport(&fake.url())?, ask("2+2")).await?;
    let done = end?;
    assert_eq!(
        done.answer.reasoning, "Two and two make four, so say so.",
        "the reasoning"
    );
    assert_eq!(done.answer.text, "It is 4.", "the text");
    let first_text = deltas.0.iter().position(|line| line.starts_with("text "));
    let last_reasoning = deltas
        .0
        .iter()
        .rposition(|line| line.starts_with("reasoning "));
    assert!(
        matches!((last_reasoning, first_text), (Some(r), Some(t)) if r < t),
        "reasoning comes first, then the text: {:?}",
        deltas.0
    );
    Ok(())
}

#[tokio::test]
async fn tool_calls_split_across_events_are_assembled_by_index() -> Res<()> {
    let first = ToolCallReply::new(
        "call_1",
        "read_file",
        r#"{"path":"/a/long/path/to/some/file.txt","lines":[1,2,3]}"#,
    );
    let second = ToolCallReply::new("call_2", "write_file", r#"{"path":"/b","content":"hello"}"#);
    let fake = FakeServer::start([Reply::Answer(
        Answer::default()
            .with_call(first.clone())
            .with_call(second.clone()),
    )])
    .await?;
    let (deltas, end) = read_all(&transport(&fake.url())?, ask("do it")).await?;
    let done = end?;
    assert_eq!(
        done.answer.finish.as_deref(),
        Some("tool_calls"),
        "the finish reason"
    );
    let seen: Vec<(String, String, String)> = done
        .answer
        .calls
        .iter()
        .map(|call| (call.id.clone(), call.name.clone(), call.arguments.clone()))
        .collect();
    assert_eq!(
        seen,
        [
            (first.id, first.name, first.arguments),
            (second.id, second.name, second.arguments)
        ],
        "both calls, their arguments as one string each, byte for byte"
    );
    let pieces = deltas
        .0
        .iter()
        .filter(|line| line.starts_with("args 0 "))
        .count();
    assert!(
        pieces > 3,
        "the first call's arguments came in {pieces} pieces, not one"
    );
    Ok(())
}

#[tokio::test]
async fn a_cut_stream_is_a_stream_cut_that_keeps_what_arrived() -> Res<()> {
    let fake = FakeServer::start([Reply::cut(TEXT)]).await?;
    let (_, end) = read_all(&transport(&fake.url())?, ask("cut me")).await?;
    let error = end.expect_err("the stream is cut");
    let OpenAiError::StreamCut { partial, why } = &error else {
        panic!("a cut is a StreamCut, got {error:?}");
    };
    assert!(
        !partial.text.is_empty() && TEXT.starts_with(&partial.text),
        "a prefix of the text arrived: {:?}",
        partial.text
    );
    assert!(
        why.contains("broke") || why.contains("ended"),
        "the reason says what happened: {why}"
    );
    assert_eq!(error.retryable(), Retry::Resumable, "a cut can be resumed");
    Ok(())
}

#[tokio::test]
async fn an_error_event_is_its_own_error_with_its_partial_answer() -> Res<()> {
    let fake = FakeServer::start([Reply::stream_error(
        TEXT,
        ErrorObject::new("server_error", "the engine fell over").with_code(ErrorCode::Number(500)),
    )])
    .await?;
    let (_, end) = read_all(&transport(&fake.url())?, ask("fail me")).await?;
    let error = end.expect_err("the stream fails");
    let OpenAiError::StreamError {
        error: server,
        partial,
    } = &error
    else {
        panic!("an error event is a StreamError, got {error:?}");
    };
    assert_eq!(server.kind.as_deref(), Some("server_error"), "the type");
    assert_eq!(
        server.code.as_deref(),
        Some("500"),
        "the numeric code, as text"
    );
    assert_eq!(server.message, "the engine fell over", "the message");
    assert_eq!(
        partial.text, TEXT,
        "everything before the error event arrived"
    );
    assert_eq!(
        error.retryable(),
        Retry::Resumable,
        "an error after the stream began is resumable"
    );
    Ok(())
}

#[tokio::test]
async fn a_503_with_retry_after_is_transient_with_the_delay() -> Res<()> {
    let fake = FakeServer::start([Reply::Error {
        status: StatusCode::SERVICE_UNAVAILABLE,
        error: ErrorObject::new("unavailable_error", "model is loading")
            .with_code(ErrorCode::Number(503)),
        retry_after: Some(Duration::from_secs(2).into()),
    }])
    .await?;
    let error = transport(&fake.url())?
        .chat(ask("hi"))
        .await
        .expect_err("the server refuses");
    let OpenAiError::Http {
        status,
        error: server,
        retry_after,
    } = &error
    else {
        panic!("a refusal before the stream is Http, got {error:?}");
    };
    assert_eq!(*status, 503, "the status");
    assert_eq!(
        server.kind.as_deref(),
        Some("unavailable_error"),
        "the type"
    );
    assert_eq!(server.message, "model is loading", "the message");
    assert_eq!(
        *retry_after,
        Some(RetryAfter::Delay(Millis::new(2000))),
        "the delay in milliseconds"
    );
    assert_eq!(
        error.retryable(),
        Retry::Transient {
            retry_after: Some(RetryAfter::Delay(Millis::new(2000)))
        },
        "a 503 is transient and carries the delay"
    );
    Ok(())
}

#[tokio::test]
async fn other_statuses_get_their_own_class() -> Res<()> {
    let refusal = |status: StatusCode, kind: &str| Reply::Error {
        status,
        error: ErrorObject::new(kind, "no"),
        retry_after: None,
    };
    let fake = FakeServer::start([
        refusal(StatusCode::BAD_REQUEST, "exceed_context_size_error"),
        refusal(StatusCode::UNAUTHORIZED, "invalid_request_error"),
        refusal(StatusCode::BAD_GATEWAY, "bad_gateway"),
    ])
    .await?;
    let client = transport(&fake.url())?;
    let mut classes = Vec::new();
    for _ in 0..3 {
        classes.push(
            client
                .chat(ask("hi"))
                .await
                .expect_err("each is refused")
                .retryable(),
        );
    }
    assert_eq!(
        classes,
        [
            Retry::ContextFull,
            Retry::Final,
            Retry::Transient { retry_after: None }
        ],
        "400 context size, 401, 502"
    );
    Ok(())
}

/// The counts the fake says it computed for request `index` of the record.
fn computed(fake: &FakeServer, index: usize) -> (Tokens, Tokens) {
    let record = &fake.requests()[index];
    let prompt = record.prompt_tokens.expect("a prompt was read");
    let cached = record.cached_tokens.expect("a prompt was read");
    (
        Tokens::new(prompt.get() as u64),
        Tokens::new(cached.get() as u64),
    )
}

/// Two turns, the second extending the first with its answer, against a server in `mode`: what the client read of each.
async fn two_turns(mode: CountsMode, include_usage: bool) -> Res<(Reused, Reused, FakeServer)> {
    let question =
        "Tell me something about the weather in the mountains in winter, please, at some length.";
    let fake = FakeServer::builder(Profile::Slot)
        .counts(mode)
        .replies([Reply::text("Cold."), Reply::text("Colder.")])
        .start()
        .await?;
    let client = transport(&fake.url())?;
    let first = chat_body(&[("user", question)], true, include_usage);
    let (_, end) = read_all(&client, first).await?;
    let first = end?.reused;
    let second = chat_body(
        &[
            ("user", question),
            ("assistant", "Cold."),
            ("user", "and then?"),
        ],
        true,
        include_usage,
    );
    let (_, end) = read_all(&client, second).await?;
    Ok((first, end?.reused, fake))
}

#[tokio::test]
async fn the_counts_the_client_reads_are_the_counts_the_server_computed() -> Res<()> {
    for (mode, include_usage, name) in [
        (CountsMode::Usage, true, "usage on request"),
        (
            CountsMode::UsageAndTimings,
            false,
            "usage and timings, no include_usage",
        ),
        (
            CountsMode::UsageAndTimings,
            true,
            "usage and timings, include_usage",
        ),
        (CountsMode::TimingsOnly, false, "timings only"),
    ] {
        let (first, second, fake) = two_turns(mode, include_usage).await?;
        let (prompt1, cached1) = computed(&fake, 0);
        let (prompt2, cached2) = computed(&fake, 1);
        assert_eq!(
            first,
            Reused::Reported {
                prompt: prompt1,
                cached: cached1
            },
            "{name}: turn 1"
        );
        assert_eq!(
            second,
            Reused::Reported {
                prompt: prompt2,
                cached: cached2
            },
            "{name}: turn 2"
        );
        assert!(
            cached2.get() > 0,
            "{name}: turn 2 reuses something, so the nonzero path ran"
        );
        assert!(
            prompt2.get() > prompt1.get(),
            "{name}: and the second prompt is longer"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_reports_no_counts_gives_none_not_zero() -> Res<()> {
    for (mode, include_usage, name) in [
        (CountsMode::Unreported, true, "unreported"),
        (
            CountsMode::Usage,
            false,
            "usage only on request, not asked for",
        ),
    ] {
        let (first, second, _) = two_turns(mode, include_usage).await?;
        assert_eq!(
            (first, second),
            (Reused::NotReported, Reused::NotReported),
            "{name}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn completion_tokens_are_read_from_usage_and_from_timings() -> Res<()> {
    for (mode, name) in [
        (CountsMode::Usage, "usage"),
        (CountsMode::TimingsOnly, "timings"),
    ] {
        let fake = FakeServer::builder(Profile::Slot)
            .counts(mode)
            .replies([Reply::text(TEXT)])
            .start()
            .await?;
        let (_, end) = read_all(
            &transport(&fake.url())?,
            chat_body(&[("user", "q")], true, true),
        )
        .await?;
        let completion = end?.completion;
        assert!(
            completion.is_some_and(|tokens| tokens.get() > 0),
            "{name}: the count of generated tokens: {completion:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_body_goes_out_byte_for_byte() -> Res<()> {
    let fake = FakeServer::start([Reply::text("ok")]).await?;
    // Keys out of order, odd spacing, a unicode escape: a client that parsed and re-wrote this would change it.
    let body = r#"{ "stream" :true,"messages":[{"content":"héllo  \"x\"","role":"user"}],  "model":"m" ,"extra":{"z":1,"a":2}}"#;
    let (_, end) = read_all(
        &transport(&fake.url())?,
        bytes::Bytes::from_static(body.as_bytes()),
    )
    .await?;
    end?;
    let requests = fake.requests();
    assert_eq!(requests.len(), 1, "one request");
    assert_eq!(requests[0].method, "POST", "the method");
    assert_eq!(requests[0].path, "/v1/chat/completions", "the route");
    assert_eq!(
        requests[0].body, body,
        "the body the fake received is the one handed over"
    );
    Ok(())
}

#[tokio::test]
async fn the_model_list_is_the_ids_in_the_servers_order() -> Res<()> {
    let one = FakeServer::start([]).await?;
    let ids = transport(&one.url())?.models().await?;
    assert_eq!(ids.len(), 1, "the fake lists one model by default: {ids:?}");

    let many = FakeServer::builder(Profile::Slot)
        .models(["alpha", "beta", "gamma"])
        .start()
        .await?;
    assert_eq!(
        transport(&many.url())?.models().await?,
        ["alpha", "beta", "gamma"],
        "all three, in order"
    );
    let requests = many.requests();
    assert_eq!(
        (requests[0].method.as_str(), requests[0].path.as_str()),
        ("GET", "/v1/models"),
        "the route"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_goes_quiet_before_the_body_times_out_on_the_first_byte() -> Res<()> {
    // A request that does not stream gets the head and no body from a stall: the answer's first byte never comes.
    let fake = FakeServer::start([Reply::stall("never")]).await?;
    let client = transport_with(
        &fake.url(),
        Timeouts::default()
            .with_connect(GENEROUS)
            .with_first_byte(Duration::from_millis(200)),
    )?;
    let started = std::time::Instant::now();
    let error = client
        .chat(chat_body(&[("user", "hi")], false, false))
        .await
        .expect_err("no byte comes");
    let waited = started.elapsed();
    let OpenAiError::FirstTokenTimeout { waited: said } = &error else {
        panic!("the first-byte limit ran out: {error:?}");
    };
    assert!(
        waited >= Duration::from_millis(200),
        "it waited the whole limit, not less: {waited:?}"
    );
    assert!(
        waited < Duration::from_secs(5),
        "and then gave up: {waited:?}"
    );
    assert!(
        said.get() >= 200,
        "the error says how long it waited: {said}"
    );
    assert_eq!(
        error.retryable(),
        Retry::Final,
        "the caller's budget decides a retry, not this layer"
    );
    Ok(())
}

#[tokio::test]
async fn a_stream_that_stalls_after_its_pieces_can_be_dropped_and_keeps_what_arrived() -> Res<()> {
    let fake = FakeServer::start([Reply::stall(TEXT)]).await?;
    let mut stream = transport(&fake.url())?.chat(ask("stall")).await?;
    let mut recorder = Recorder::default();
    let waited = tokio::time::timeout(Duration::from_millis(300), stream.read(&mut recorder)).await;
    assert!(
        waited.is_err(),
        "the server went silent, so the read has not ended"
    );
    assert_eq!(
        stream
            .partial()
            .expect("a stream still reading has an answer so far")
            .text,
        TEXT,
        "every piece sent before the silence is in the partial answer"
    );
    assert_eq!(
        stream
            .into_partial()
            .expect("a stream still reading has an answer so far")
            .text,
        TEXT,
        "and the stream hands it over when it is dropped"
    );
    Ok(())
}

#[tokio::test]
async fn nothing_listening_is_a_connect_error() -> Res<()> {
    // Held until the end of the test: a port nobody listens on that no other test can take.
    let dead = DeadPort::bind()?;
    let error = transport(&dead.url())?
        .chat(ask("hi"))
        .await
        .expect_err("nothing answers");
    let OpenAiError::Connect { url, detail } = &error else {
        panic!("no connection is Connect, got {error:?}");
    };
    assert!(
        url.ends_with("/v1/chat/completions"),
        "it names the URL: {url}"
    );
    assert!(!detail.is_empty(), "and the cause");
    assert_eq!(
        error.retryable(),
        Retry::Transient { retry_after: None },
        "design §6.3: a connect failure is transient"
    );
    Ok(())
}

#[tokio::test]
async fn a_stream_read_to_its_end_cannot_be_read_again() -> Res<()> {
    let fake = FakeServer::start([Reply::text("ok")]).await?;
    let mut stream = transport(&fake.url())?.chat(ask("hi")).await?;
    let mut sink = Recorder::default();
    stream.read(&mut sink).await?;
    let again = stream.read(&mut sink).await.expect_err("it is spent");
    assert!(
        matches!(again, OpenAiError::Malformed { .. }),
        "a second read is refused by name: {again:?}"
    );
    Ok(())
}

/// A sink that stops caring: a stream may be read into one that ignores every delta.
struct Ignore;

impl Sink for Ignore {
    fn delta(&mut self, _delta: Delta<'_>) {}
}

#[tokio::test]
async fn the_sink_may_be_a_trait_object() -> Res<()> {
    let fake = FakeServer::start([Reply::text("ok")]).await?;
    let mut stream = transport(&fake.url())?.chat(ask("hi")).await?;
    let sink: &mut dyn Sink = &mut Ignore;
    assert_eq!(
        stream.read(sink).await?.answer.text,
        "ok",
        "a `&mut dyn Sink` reads a stream too"
    );
    Ok(())
}

#[tokio::test]
async fn a_clone_with_its_own_first_byte_limit_shares_the_pool_and_leaves_the_original_alone()
-> Res<()> {
    // Design 6.3 sets the limit per request: a clone carries this call's, the transport the default.
    let fake = FakeServer::start([Reply::stall("never"), Reply::text("ok")]).await?;
    let base = transport(&fake.url())?;
    let quick = base.with_first_byte(Duration::from_millis(150));
    let started = std::time::Instant::now();
    let error = quick
        .chat(chat_body(&[("user", "hi")], false, false))
        .await
        .expect_err("no byte comes");
    assert!(
        matches!(error, OpenAiError::FirstTokenTimeout { .. }),
        "the clone's limit ran out: {error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "after its own limit, not the original's: {:?}",
        started.elapsed()
    );
    let (_, end) = read_all(&base, ask("again")).await?;
    assert_eq!(
        end?.answer.text, "ok",
        "the original, with its generous limit, still answers"
    );
    Ok(())
}
