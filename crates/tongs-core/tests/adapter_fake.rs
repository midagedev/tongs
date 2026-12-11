#![cfg(test)]
//! The `OpenAi` adapter against `tongs-fake`, through the public API only: a turn's answer, deltas and counts in each
//! counting mode, every wire failure the fake can script and what each becomes, the request's own bytes on the wire,
//! the served model, and a cancel at a known point of a stream. The fake does not serve `/props`, so the engine's
//! backend and fingerprint are the baseline's here; the real servers' are in `src/engine/openai/tests/adapter.rs`.

use std::sync::Arc;
use std::time::Duration;

use tongs_core::clock::{Clock, FixedClock};
use tongs_core::engine::openai::{ConnectError, Endpoint, IdentityError, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Delta, Engine, EngineError, ModelName, Sink};
use tongs_core::entry::{Entry, EntryBody, Folder, HeaderEntry, Origin, UserEntry, Why};
use tongs_core::ids::{Ids, SeqIds};
use tongs_core::outcome::Reused;
use tongs_core::projection::Projection;
use tongs_core::units::{Tokens, UnixMillis};
use tongs_core::wire::{ChatRequest, RequestFields, WireProfile};
use tongs_fake::{
    Answer as Scripted, CountsMode, ErrorCode, ErrorObject, FakeServer, Profile, Reply, StatusCode,
    ToolCallReply,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A request of one user message under the system text `system`, for the model `model`.
fn request(system: &str, user: &str, model: &str) -> Res<ChatRequest> {
    let ids = SeqIds::new();
    let at = FixedClock::new(UnixMillis::new(1_765_000_000_000)).now();
    let header = Entry {
        id: ids.entry(),
        parent: None,
        at,
        body: EntryBody::Header(HeaderEntry {
            system: system.to_owned(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::Unrecorded,
        }),
    };
    let message = Entry {
        id: ids.entry(),
        parent: Some(header.id),
        at,
        body: EntryBody::User(UserEntry {
            text: user.to_owned(),
            origin: Origin::Typed,
            image: None,
        }),
    };
    let projection = Projection::new(vec![Arc::new(header), Arc::new(message)])?;
    Ok(projection.request(RequestFields::model(ModelName::new(model)))?)
}

/// What a sink saw: one line per delta, and the text; it fires `token` after `trip_after` deltas when it has one.
#[derive(Default)]
struct Seen {
    lines: Vec<String>,
    text: String,
    token: Option<CancellationToken>,
    trip_after: usize,
}

impl Sink for Seen {
    fn delta(&mut self, delta: Delta<'_>) {
        self.lines.push(match delta {
            Delta::Text(text) => {
                self.text.push_str(text);
                format!("text {text}")
            }
            Delta::Reasoning(text) => format!("reasoning {text}"),
            Delta::CallStart { index, id, name } => format!("call {index} {id} {name}"),
            Delta::CallArgs { index, piece } => format!("args {index} {piece}"),
        });
        if let Some(token) = &self.token
            && self.lines.len() >= self.trip_after
        {
            token.cancel();
        }
    }
}

async fn attach(fake: &FakeServer) -> Res<OpenAi> {
    Ok(OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&fake.url())?)).await?)
}

/// One turn on a fresh token and sink.
async fn turn(
    engine: &OpenAi,
    request: &ChatRequest,
) -> (Seen, Result<tongs_core::engine::Completion, EngineError>) {
    let mut seen = Seen::default();
    let done = engine
        .complete(request, &mut seen, &CancellationToken::new())
        .await;
    (seen, done)
}

/// The chat requests the fake recorded.
fn chats(fake: &FakeServer) -> Vec<tongs_fake::RecordedRequest> {
    fake.requests()
        .into_iter()
        .filter(|r| r.path == "/v1/chat/completions")
        .collect()
}

#[tokio::test]
async fn a_text_turn_streams_in_pieces_and_adds_up() -> Res<()> {
    let text = "The sky is blue because of Rayleigh scattering.";
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text(text)])
        .start()
        .await?;
    let engine = attach(&fake).await?;
    let (seen, done) = turn(
        &engine,
        &request("be brief", "why is the sky blue", "tongs-fake")?,
    )
    .await;
    let done = done?;
    assert_eq!(done.answer.text, text);
    assert_eq!(done.answer.finish.as_deref(), Some("stop"));
    assert!(
        seen.lines.len() > 3 && seen.lines.iter().all(|l| l.starts_with("text ")),
        "{:?}",
        seen.lines
    );
    assert_eq!(seen.text, text, "the deltas are the answer");
    Ok(())
}

#[tokio::test]
async fn reasoning_and_tool_calls_arrive_as_deltas_and_in_the_answer() -> Res<()> {
    let call = ToolCallReply::new("call_7", "read", "{\"path\": \"a.txt\"}");
    let answer = Scripted::text("Reading it.")
        .with_reasoning("I need the file.")
        .with_call(call);
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::Answer(answer)])
        .start()
        .await?;
    let engine = attach(&fake).await?;
    let (seen, done) = turn(&engine, &request("s", "read a.txt", "tongs-fake")?).await;
    let done = done?;
    assert_eq!(done.answer.reasoning, "I need the file.");
    assert_eq!(done.answer.text, "Reading it.");
    let [call] = done.answer.calls.as_slice() else {
        return Err(format!("{:?}", done.answer.calls).into());
    };
    assert_eq!(
        (
            call.id.as_str(),
            call.name.as_str(),
            call.arguments.as_str()
        ),
        ("call_7", "read", "{\"path\": \"a.txt\"}")
    );
    assert_eq!(done.answer.finish.as_deref(), Some("tool_calls"));
    let kinds = |prefix: &str| seen.lines.iter().filter(|l| l.starts_with(prefix)).count();
    assert!(
        kinds("reasoning ") > 0
            && kinds("text ") > 0
            && kinds("call 0 call_7 read") == 1
            && kinds("args 0 ") > 0,
        "{:?}",
        seen.lines
    );
    let order = |prefix: &str| seen.lines.iter().position(|l| l.starts_with(prefix));
    assert!(
        order("reasoning ") < order("text ") && order("text ") < order("call 0"),
        "reasoning, text, then the call"
    );
    Ok(())
}

#[tokio::test]
async fn the_counts_follow_what_the_server_reports_in_each_mode() -> Res<()> {
    for (mode, reports) in [
        (CountsMode::Usage, true),
        (CountsMode::UsageAndTimings, true),
        (CountsMode::TimingsOnly, true),
        (CountsMode::Unreported, false),
    ] {
        let fake = FakeServer::builder(Profile::Slot)
            .counts(mode)
            .replies([Reply::text("one"), Reply::text("two")])
            .start()
            .await?;
        let engine = attach(&fake).await?;
        let asked = request(
            "be brief",
            "a question long enough to have a prompt to count",
            "tongs-fake",
        )?;
        let first = turn(&engine, &asked).await.1?;
        let second = turn(&engine, &asked).await.1?;
        let recorded = chats(&fake);
        assert_eq!(recorded.len(), 2, "{mode:?}");
        for (done, served) in [(&first, &recorded[0]), (&second, &recorded[1])] {
            if reports {
                let (Some(prompt), Some(cached)) = (served.prompt_tokens, served.cached_tokens)
                else {
                    return Err(format!("{mode:?}: the fake counted nothing").into());
                };
                assert_eq!(
                    done.usage.reused,
                    Reused::Reported {
                        prompt: Tokens::new(u64::try_from(prompt.get())?),
                        cached: Tokens::new(u64::try_from(cached.get())?),
                    },
                    "{mode:?}: the adapter reports what the fake counted"
                );
            } else {
                assert_eq!(done.usage.reused, Reused::NotReported, "{mode:?}");
            }
        }
        if reports {
            let Reused::Reported { cached, .. } = second.usage.reused else {
                return Err("no report".into());
            };
            assert!(
                cached.get() > 0,
                "{mode:?}: the exact repeat reuses the slot, so the count is not vacuous"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn the_body_on_the_wire_is_the_requests_own_bytes() -> Res<()> {
    let fake = FakeServer::start([Reply::text("ok")]).await?;
    let engine = attach(&fake).await?;
    let asked = request("be \"brief\"\n", "naïve \\ é 😀", "tongs-fake")?;
    turn(&engine, &asked).await.1?;
    let sent = chats(&fake).pop().ok_or("no chat request")?;
    assert_eq!(
        sent.body.as_bytes(),
        asked.body().as_slice(),
        "byte for byte"
    );
    assert!(
        sent.body
            .contains("\"stream_options\":{\"include_usage\":true}"),
        "{}",
        sent.body
    );
    Ok(())
}

#[tokio::test]
async fn a_turn_sends_one_chat_request_and_connect_two_reads_before_it() -> Res<()> {
    let fake = FakeServer::start([Reply::text("ok"), Reply::text("ok")]).await?;
    let engine = attach(&fake).await?;
    let paths = |fake: &FakeServer| {
        fake.requests()
            .into_iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(&fake), ["GET /v1/models", "GET /props"]);
    turn(&engine, &request("s", "hi", "tongs-fake")?).await.1?;
    turn(&engine, &request("s", "hi", "tongs-fake")?).await.1?;
    assert_eq!(
        paths(&fake)[2..],
        ["POST /v1/chat/completions", "POST /v1/chat/completions"]
    );
    Ok(())
}

#[tokio::test]
async fn every_failure_the_fake_scripts_becomes_its_engine_error() -> Res<()> {
    let fake = FakeServer::builder(Profile::Slot)
        .replies([
            Reply::Error {
                status: StatusCode::TOO_MANY_REQUESTS,
                error: ErrorObject::new("rate_limit_exceeded", "slow down")
                    .with_code(ErrorCode::Text("rate".to_owned())),
                retry_after: Some(Duration::from_secs(2)),
            },
            Reply::error(StatusCode::BAD_REQUEST, "no good"),
            Reply::cut(Scripted::text("Half of an answer that never finishes.")),
            Reply::stream_error(
                Scripted::text("Some text."),
                ErrorObject::new("server_error", "boom"),
            ),
        ])
        .start()
        .await?;
    let engine = attach(&fake).await?;
    let asked = request("s", "hi", "tongs-fake")?;

    let (_, rate) = turn(&engine, &asked).await;
    assert!(
        matches!(&rate, Err(EngineError::Http { status: 429, error, retry_after: Some(after) })
            if error.kind.as_deref() == Some("rate_limit_exceeded") && error.code.as_deref() == Some("rate")
                && error.message == "slow down" && after.get() == 2000),
        "{rate:?}"
    );
    let (_, bad) = turn(&engine, &asked).await;
    assert!(
        matches!(&bad, Err(EngineError::Http { status: 400, error, retry_after: None })
            if error.kind.as_deref() == Some("scripted_error") && error.message == "no good"),
        "{bad:?}"
    );
    let (seen, cut) = turn(&engine, &asked).await;
    let Err(EngineError::StreamCut { partial }) = &cut else {
        return Err(format!("expected StreamCut: {cut:?}").into());
    };
    assert_eq!(
        partial.text, seen.text,
        "the partial is what the sink was handed"
    );
    assert!(!partial.text.is_empty(), "something arrived before the cut");
    assert!(
        "Half of an answer that never finishes.".starts_with(&partial.text),
        "and a prefix of the scripted answer"
    );
    let (seen, failed) = turn(&engine, &asked).await;
    let Err(EngineError::StreamError { error, partial }) = &failed else {
        return Err(format!("expected StreamError: {failed:?}").into());
    };
    assert_eq!(
        (error.kind.as_deref(), error.message.as_str()),
        (Some("server_error"), "boom")
    );
    assert_eq!(partial.text, "Some text.");
    assert_eq!(seen.text, "Some text.");
    Ok(())
}

#[tokio::test]
async fn a_server_that_is_gone_is_a_connect_error_with_the_url() -> Res<()> {
    let fake = FakeServer::start([Reply::text("ok")]).await?;
    let engine = attach(&fake).await?;
    let url = fake.url();
    fake.shutdown().await?;
    let (_, gone) = turn(&engine, &request("s", "hi", "tongs-fake")?).await;
    assert!(
        matches!(&gone, Err(EngineError::Connect { url: at, .. }) if at.starts_with(&url)),
        "{gone:?}"
    );
    Ok(())
}

#[tokio::test]
async fn the_served_model_is_the_one_listed_or_the_one_named() -> Res<()> {
    let fake = FakeServer::builder(Profile::Slot)
        .models(["alpha", "beta"])
        .start()
        .await?;
    let url = Endpoint::parse(&fake.url())?;

    let error = OpenAi::connect(OpenAiConfig::new(url.clone()))
        .await
        .err()
        .ok_or("connect succeeded")?;
    assert!(
        matches!(&error, ConnectError::Identity(IdentityError::Ambiguous { served }) if served == &["alpha", "beta"]),
        "{error:?}"
    );
    assert_eq!(
        error.to_string(),
        "model_ambiguous: the server serves alpha, beta and does not say which to use — pick one (tongs run --model NAME)"
    );

    let engine =
        OpenAi::connect(OpenAiConfig::new(url.clone()).model(ModelName::new("beta"))).await?;
    assert_eq!(engine.id().served_model.as_str(), "beta");

    let error = OpenAi::connect(OpenAiConfig::new(url).model(ModelName::new("gamma")))
        .await
        .err()
        .ok_or("connect succeeded")?;
    assert!(
        matches!(&error, ConnectError::Identity(IdentityError::NotServed { asked, .. }) if asked == "gamma"),
        "{error:?}"
    );

    let single = FakeServer::start([]).await?;
    let engine = attach(&single).await?;
    assert_eq!(
        engine.id().served_model.as_str(),
        "tongs-fake",
        "the one listed model"
    );
    Ok(())
}

#[tokio::test]
async fn a_token_fired_in_the_sink_stops_a_stalled_stream_and_returns_what_arrived() -> Res<()> {
    let long = "abcdefghijklmnopqrstuvwxyz0123456789";
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::stall(Scripted::text(long))])
        .start()
        .await?;
    let engine = attach(&fake).await?;
    let token = CancellationToken::new();
    let mut seen = Seen {
        token: Some(token.clone()),
        trip_after: 2,
        ..Seen::default()
    };
    let result = engine
        .complete(&request("s", "go", "tongs-fake")?, &mut seen, &token)
        .await;
    let Err(EngineError::Cancelled { partial }) = result else {
        return Err(format!("expected Cancelled: {result:?}").into());
    };
    assert!(seen.lines.len() >= 2, "{:?}", seen.lines);
    assert_eq!(
        partial.text, seen.text,
        "the partial is what the sink was handed"
    );
    assert!(
        long.starts_with(&partial.text),
        "and a prefix of the scripted answer: {:?}",
        partial.text
    );
    Ok(())
}
