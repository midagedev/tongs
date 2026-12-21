#![cfg(test)]

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use tongs_core::clock::{Clock, FixedClock};
use tongs_core::engine::openai::{
    ConnectError, Endpoint, IdentityError, Loaded, OpenAi, OpenAiConfig, Timeouts, Transport,
    WindowRoute,
};
use tongs_core::engine::{
    CancellationToken, Delta, Engine, EngineError, EngineId, ModelName, ReleaseError, Released,
    RetryAfter, Sink,
};
use tongs_core::entry::{Entry, EntryBody, Folder, HeaderEntry, Origin, UserEntry, Why};
use tongs_core::ids::{CacheKey, Ids, SeqIds};
use tongs_core::outcome::Reused;
use tongs_core::projection::Projection;
use tongs_core::sight::{Declared, Route};
use tongs_core::units::{Millis, Tokens, UnixMillis};
use tongs_core::wire::{ChatRequest, RequestFields, WireProfile};
use tongs_fake::{
    Answer as Scripted, CountsMode, ErrorCode, ErrorObject, FakeServer, ModelsRoute, Page, Profile,
    PropsRoute, Reply, StatusCode, ToolCallReply, pages,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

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
async fn a_turn_sends_one_chat_request_and_connect_reads_the_routes_before_it() -> Res<()> {
    let fake = FakeServer::start([Reply::text("ok"), Reply::text("ok")]).await?;
    let engine = attach(&fake).await?;
    let paths = |fake: &FakeServer| {
        fake.requests()
            .into_iter()
            .map(|r| format!("{} {}", r.method, r.path))
            .collect::<Vec<_>>()
    };
    let mut first_round = paths(&fake)[..2].to_vec();
    first_round.sort();
    assert_eq!(
        first_round,
        ["GET /props", "GET /v1/models"],
        "the model list and /props are asked together, so either may arrive first"
    );
    let mut second_round = paths(&fake)[2..].to_vec();
    second_round.sort();
    assert_eq!(
        second_round,
        ["GET /api/ps", "GET /api/v1/models"],
        "then the two routes that may name the loaded window, each once and together"
    );
    turn(&engine, &request("s", "hi", "tongs-fake")?).await.1?;
    turn(&engine, &request("s", "hi", "tongs-fake")?).await.1?;
    assert_eq!(
        paths(&fake)[4..],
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
                retry_after: Some(Duration::from_secs(2).into()),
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
                && error.message == "slow down" && *after == RetryAfter::Delay(Millis::new(2000))),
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

const NO_LIST: [ModelsRoute; 2] = [ModelsRoute::Absent, ModelsRoute::Unreadable];

#[tokio::test]
async fn a_named_model_is_used_as_named_when_the_server_has_no_model_list_or_one_that_cannot_be_read()
-> Res<()> {
    for route in NO_LIST {
        let fake = FakeServer::builder(Profile::Hosted)
            .models_route(route)
            .replies([Reply::text("ok")])
            .start()
            .await?;
        let url = Endpoint::parse(&fake.url())?;
        let engine = OpenAi::connect(OpenAiConfig::new(url).model(ModelName::new("hosted-model")))
            .await
            .map_err(|error| format!("{route:?}: {error}"))?;
        assert_eq!(
            engine.id(),
            &EngineId {
                backend: "unknown".to_owned(),
                served_model: ModelName::new("hosted-model"),
                fingerprint: "unknown".to_owned(),
            },
            "{route:?}: identified by the model named, as a server without /props is"
        );
        let (seen, done) = turn(&engine, &request("s", "hi", "hosted-model")?).await;
        assert!(done.is_ok(), "{route:?}: the turn runs: {done:?}");
        assert_eq!(seen.text, "ok", "{route:?}");
        let asked: Vec<(String, String)> = fake
            .requests()
            .into_iter()
            .map(|r| (r.method, r.path))
            .collect();
        assert_eq!(
            asked
                .iter()
                .filter(|(_, path)| path == "/v1/models")
                .count(),
            1,
            "{route:?}: the list is asked for once, at connect: {asked:?}"
        );
        assert_eq!(chats(&fake).len(), 1, "{route:?}: and the turn is sent");
    }
    Ok(())
}

#[tokio::test]
async fn no_model_named_and_no_model_list_is_a_refusal_that_says_to_pass_the_model() -> Res<()> {
    for (route, name) in [
        (ModelsRoute::Absent, "http_404"),
        (ModelsRoute::Unreadable, "not_openai"),
    ] {
        let fake = FakeServer::builder(Profile::Hosted)
            .models_route(route)
            .start()
            .await?;
        let url = Endpoint::parse(&fake.url())?;
        let error = OpenAi::connect(OpenAiConfig::new(url))
            .await
            .err()
            .ok_or_else(|| format!("{route:?}: connect succeeded with no model to ask for"))?;
        let text = error.to_string();
        assert!(
            text.starts_with(&format!("{name}: ")),
            "{route:?}: the refusal keeps its name: {text}"
        );
        assert!(
            text.contains("--model NAME"),
            "{route:?}: the next step says to name the model, which is what a server with no list needs: {text}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_does_not_answer_is_refused_whether_or_not_a_model_is_named() -> Res<()> {
    let fake = FakeServer::start([]).await?;
    let url = Endpoint::parse(&fake.url())?;
    fake.shutdown().await?;
    let error = OpenAi::connect(OpenAiConfig::new(url).model(ModelName::new("m")))
        .await
        .err()
        .ok_or("connect succeeded against a server that is gone")?;
    assert!(
        matches!(error, ConnectError::Unreachable { .. }),
        "a missing list is no excuse for a missing server: {error:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_https_base_that_answers_in_plain_http_is_named_as_a_server_that_does_not_speak_tls()
-> Res<()> {
    let fake = FakeServer::start([]).await?;
    let https = fake.url().replacen("http://", "https://", 1);
    let url = Endpoint::parse(&https)?;
    let error = OpenAi::connect(OpenAiConfig::new(url).model(ModelName::new("m")))
        .await
        .err()
        .ok_or("connect succeeded over TLS against a server that speaks none")?;
    let text = error.to_string();
    assert!(
        matches!(error, ConnectError::Unreachable { .. }),
        "still unreachable, by its name: {text}"
    );
    assert!(
        text.contains("did not answer with TLS") && text.contains("scheme https"),
        "the detail says what the bytes were and what to look at, not rustls's own words: {text}"
    );
    assert!(
        !text.contains("InvalidContentType") && !text.contains("InvalidMessage"),
        "no raw rustls variant name reaches the person: {text}"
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

#[tokio::test]
async fn direct_constructor_skips_models_and_props_probes_and_completes_a_turn() -> Res<()> {
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("Direct answer.")])
        .start()
        .await?;
    let id = EngineId {
        backend: "unknown".to_owned(),
        served_model: ModelName::new("tongs-fake"),
        fingerprint: "known-fp".to_owned(),
    };
    let declared_vision = Declared {
        vision: true,
        route: Route::Props,
    };
    let engine = OpenAi::direct(OpenAiConfig::new(Endpoint::parse(&fake.url())?), id.clone())?
        .with_loaded_window(Loaded {
            tokens: Tokens::new(32_768),
            route: WindowRoute::Props,
        })
        .with_declared_vision(declared_vision);

    assert_eq!(engine.id(), &id, "direct engine keeps caller's EngineId");
    assert_eq!(
        engine.context_window(),
        Some(Tokens::new(32_768)),
        "with_loaded_window stores caller's context window"
    );
    assert_eq!(
        engine.declared_vision(),
        Some(declared_vision),
        "with_declared_vision exposes caller's declared vision"
    );
    assert!(
        fake.requests().is_empty(),
        "OpenAi::direct sends zero HTTP probes before the first completion: {:?}",
        fake.requests()
    );

    let (seen, done) = turn(&engine, &request("s", "hi", "tongs-fake")?).await;
    let completion = done?;
    assert_eq!(
        completion.answer.text, "Direct answer.",
        "direct engine completes chat turn"
    );
    assert_eq!(
        seen.text, "Direct answer.",
        "direct engine streams text deltas"
    );
    let paths: Vec<String> = fake.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(
        paths,
        vec!["/v1/chat/completions".to_owned()],
        "only /v1/chat/completions was ever requested (no /v1/models or /props)"
    );
    Ok(())
}

#[tokio::test]
async fn a_caller_outside_the_crate_reads_a_chat_stream_through_the_transport_alone() -> Res<()> {
    use tongs_core::engine::openai;

    struct Heard(String);

    impl openai::Sink for Heard {
        fn delta(&mut self, delta: openai::Delta<'_>) {
            if let openai::Delta::Text(text) = delta {
                self.0.push_str(text);
            }
        }
    }

    let fake = FakeServer::start([Reply::text("hello")]).await?;
    let endpoint = Endpoint::parse(&fake.url())?;
    let transport = Transport::new(&endpoint, None, Timeouts::default())?;
    let body = Bytes::from_static(
        br#"{"model":"m","stream":true,"messages":[{"role":"user","content":"hi"}]}"#,
    );
    let mut stream = transport.chat(body).await?;
    let mut heard = Heard(String::new());
    let completion = stream.read(&mut heard).await?;
    assert_eq!(heard.0, "hello");
    assert!(completion.answer.finish.is_some());
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_model_named_without_a_tag_is_the_latest_tag_of_ollamas_list_and_no_other_tag() -> Res<()>
{
    let cases = [
        ("gemma4", "gemma4:latest", Some(4_096)),
        ("gemma4:latest", "gemma4", Some(4_096)),
        ("gemma4", "gemma4:8b", None),
        ("gemma4:8b", "gemma4:latest", None),
        ("gemma4:8b", "gemma4:8b", Some(4_096)),
        ("org/gemma4", "org/gemma4:latest", Some(4_096)),
        (
            "registry:5000/gemma4",
            "registry:5000/gemma4:latest",
            Some(4_096),
        ),
    ];
    for (asked, listed, want) in cases {
        let fake = FakeServer::builder(Profile::Plain)
            .models_route(ModelsRoute::Absent)
            .page("/api/ps", Page::json(pages::ollama_ps(listed, Some(4_096))))
            .start()
            .await?;
        let config = OpenAiConfig::new(Endpoint::parse(&fake.url())?).model(ModelName::new(asked));
        let engine = OpenAi::connect(config).await?;
        assert_eq!(
            engine.loaded_window().map(|loaded| loaded.tokens.get()),
            want,
            "asked for {asked}, /api/ps lists {listed}"
        );
        fake.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_declares_cache_release_takes_a_release_of_the_key_and_its_answer_is_read()
-> Res<()> {
    let fake = FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .start()
        .await?;
    let engine = attach(&fake).await?;
    assert!(engine.releases_cache(), "cache_release 1 is declared");
    let key = CacheKey::from_bytes([0x5a; 16]);
    let released = engine.release_cache(key, Duration::from_secs(2)).await?;
    assert_eq!(
        released,
        Released {
            states: 2,
            slots: 1,
            host_bytes: 4096,
            slot_positions: 64,
            gave_back: None,
            pending: 0,
        }
    );
    let posted: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.path == "/cache/release")
        .collect();
    assert_eq!(posted.len(), 1, "one release, no retry");
    assert_eq!(posted[0].method, "POST");
    assert_eq!(
        posted[0].body,
        r#"{"cache_key":"5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a"}"#
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_declares_no_cache_release_is_sent_no_release_and_a_version_0_is_none()
-> Res<()> {
    for declared in [None, Some(0)] {
        let mut builder = FakeServer::builder(Profile::Bloomery).props(PropsRoute::Silent);
        if let Some(version) = declared {
            builder = builder.cache_release(version);
        }
        let fake = builder.start().await?;
        let engine = attach(&fake).await?;
        assert!(!engine.releases_cache(), "{declared:?}");
        let refused = engine
            .release_cache(CacheKey::from_bytes([1; 16]), Duration::from_secs(2))
            .await;
        assert_eq!(refused, Err(ReleaseError::NotOffered), "{declared:?}");
        assert!(
            fake.requests().iter().all(|r| r.path != "/cache/release"),
            "never probed: {declared:?}"
        );
        fake.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_release_the_server_holds_ends_at_its_bound_and_a_refusal_is_named_by_status() -> Res<()>
{
    let held = FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .release_answer(Page::hold())
        .start()
        .await?;
    let engine = attach(&held).await?;
    let started = std::time::Instant::now();
    let waited = engine
        .release_cache(CacheKey::from_bytes([2; 16]), Duration::from_millis(200))
        .await;
    assert!(
        matches!(waited, Err(ReleaseError::TimedOut { .. })),
        "{waited:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    held.shutdown().await?;

    let refused = FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .release_answer(Page::status(
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"cache_key"}}"#,
        ))
        .start()
        .await?;
    let engine = attach(&refused).await?;
    let answer = engine
        .release_cache(CacheKey::from_bytes([3; 16]), Duration::from_secs(2))
        .await;
    assert_eq!(answer, Err(ReleaseError::Status(400)));
    refused.shutdown().await?;

    let busy = FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .release_answer(Page::status(
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"error":{"message":"busy"}}"#,
        ))
        .start()
        .await?;
    let engine = attach(&busy).await?;
    let answer = engine
        .release_cache(CacheKey::from_bytes([4; 16]), Duration::from_secs(2))
        .await;
    assert_eq!(answer, Err(ReleaseError::Status(503)));
    let asked = busy
        .requests()
        .iter()
        .filter(|request| request.path == "/cache/release")
        .count();
    assert_eq!(asked, 1, "a 503 is not asked again");
    busy.shutdown().await?;
    Ok(())
}
