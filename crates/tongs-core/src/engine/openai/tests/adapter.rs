use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::timeout;

use super::super::{
    Bearer, ConnectError, Endpoint, LoadProgress, Loading, Millis, OpenAi, OpenAiConfig,
    RetryAfter, ServerState, Timeouts, Wait,
};
use super::raw::{Conn, RawServer, Request};
use super::shapes::read;
use super::support::GENEROUS;
use crate::clock::FixedClock;
use crate::engine::{
    CancellationToken, CountRefusal, Counted, Delta, Engine, EngineError, ModelName, Sink,
};
use crate::outcome::Reused;
use crate::run::FixedTimer;
use crate::units::{Tokens, UnixMillis};
use crate::wire::{ChatRequest, RequestFields, UserPart, WireHeader, WireMessage, WireVersion};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

// PIN(2026-12-09): a test guard; the client leaves in milliseconds.
const LEAVE: Duration = Duration::from_secs(5);

// PIN(2026-12-09): a test guard; long enough for the request to arrive on loopback.
const PATIENCE: Duration = Duration::from_millis(250);

fn chat_request(model: &str) -> ChatRequest {
    ChatRequest::new(
        WireVersion::CURRENT,
        WireHeader::new(None, None),
        vec![
            WireMessage::system("be brief"),
            WireMessage::user(&[UserPart::Text("hello")]),
        ],
        RequestFields::model(ModelName::new(model)),
    )
}

#[derive(Clone, Copy, Debug)]
enum Chat {
    Whole,
    WholeThenOpen,
    Silent,
    Stall,
}

#[derive(Clone)]
struct Routes {
    models_status: &'static str,
    models: Vec<u8>,
    models_retry_after: Option<&'static str>,
    props: Option<(&'static str, Vec<u8>)>,
    counts: bool,
}

impl Routes {
    fn of(set: &str) -> Res<Self> {
        Ok(Self {
            models_status: "200 OK",
            models: read(set, "02-models.body")?,
            models_retry_after: None,
            props: Some(("200 OK", read(set, "03-props.body")?)),
            counts: false,
        })
    }

    fn plain(model: &str) -> Self {
        let models = format!(r#"{{"object":"list","data":[{{"id":"{model}","object":"model"}}]}}"#);
        Self {
            models_status: "200 OK",
            models: models.into_bytes(),
            models_retry_after: None,
            props: None,
            counts: false,
        }
    }
}

fn event(delta: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{delta}}}]}}\n\n")
}

const TEXT_ONE: &str = "{\"content\":\"Hello \"}";
const TEXT_TWO: &str = "{\"content\":\"world\"}";
const FINISH: &str = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":6}}}\n\ndata: [DONE]\n\n";

struct Harness {
    server: RawServer,
    seen: UnboundedReceiver<Request>,
    left: UnboundedReceiver<bool>,
}

impl Harness {
    async fn start(routes: Routes, chat: Chat) -> Res<Self> {
        #[expect(
            clippy::disallowed_methods,
            reason = "the harness records what the server saw, a few messages a test (R20)"
        )]
        let (seen_tx, seen) = unbounded_channel();
        #[expect(
            clippy::disallowed_methods,
            reason = "the harness records what the server saw, a few messages a test (R20)"
        )]
        let (left_tx, left) = unbounded_channel();
        let server = RawServer::start(move |_, conn| {
            serve(conn, routes.clone(), chat, seen_tx.clone(), left_tx.clone())
        })
        .await?;
        Ok(Self { server, seen, left })
    }

    fn url(&self) -> String {
        self.server.url()
    }

    fn lines(&mut self) -> Vec<String> {
        self.requests()
            .iter()
            .map(|r| r.request_line().to_owned())
            .collect()
    }

    fn requests(&mut self) -> Vec<Request> {
        let mut all = Vec::new();
        while let Ok(request) = self.seen.try_recv() {
            all.push(request);
        }
        all
    }

    async fn client_left(&mut self) -> bool {
        timeout(LEAVE, self.left.recv())
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    async fn chat_arrived(&mut self) {
        while let Some(request) = self.seen.recv().await {
            if request.request_line().starts_with("POST ") {
                return;
            }
        }
    }
}

async fn serve(
    mut conn: Conn,
    routes: Routes,
    chat: Chat,
    seen: UnboundedSender<Request>,
    left: UnboundedSender<bool>,
) {
    const JSON: &[&str] = &["content-type: application/json"];
    while let Ok(Some(request)) = conn.request().await {
        let line = request.request_line().to_owned();
        seen.send(request).ok();
        let sent = if line.starts_with("GET /v1/models ") {
            let retry = routes
                .models_retry_after
                .map(|s| format!("retry-after: {s}"));
            let headers: Vec<&str> = JSON.iter().copied().chain(retry.as_deref()).collect();
            conn.respond(routes.models_status, &headers, &routes.models)
                .await
        } else if line.starts_with("GET /props ") {
            match &routes.props {
                Some((status, body)) => conn.respond(status, JSON, body).await,
                None => {
                    conn.respond(
                        "404 Not Found",
                        JSON,
                        b"{\"error\":{\"message\":\"no such route\"}}",
                    )
                    .await
                }
            }
        } else if line.starts_with("POST /v1/chat/completions/input_tokens ") && routes.counts {
            match chat {
                Chat::Silent => {
                    left.send(conn.client_left_within(LEAVE).await).ok();
                    return;
                }
                Chat::Whole | Chat::WholeThenOpen | Chat::Stall => {
                    conn.respond(
                        "200 OK",
                        JSON,
                        b"{\"object\":\"response.input_tokens\",\"input_tokens\":11}",
                    )
                    .await
                }
            }
        } else if line.starts_with("POST /v1/chat/completions ") {
            match answer(&mut conn, chat).await {
                Ok(true) => {
                    left.send(conn.client_left_within(LEAVE).await).ok();
                    return;
                }
                Ok(false) => Ok(()),
                Err(failed) => Err(failed),
            }
        } else {
            conn.respond("404 Not Found", JSON, b"{}").await
        };
        if sent.is_err() {
            return;
        }
    }
}

async fn answer(conn: &mut Conn, chat: Chat) -> io::Result<bool> {
    match chat {
        Chat::Whole => {
            conn.start_stream().await?;
            conn.chunk(&event(TEXT_ONE)).await?;
            conn.chunk(&event(TEXT_TWO)).await?;
            conn.chunk(FINISH).await?;
            conn.end_chunks().await?;
            Ok(false)
        }
        Chat::WholeThenOpen => {
            conn.start_stream().await?;
            conn.chunk(&format!("{}{}{FINISH}", event(TEXT_ONE), event(TEXT_TWO)))
                .await?;
            Ok(true)
        }
        Chat::Silent => Ok(true),
        Chat::Stall => {
            conn.start_stream().await?;
            conn.chunk(&event(TEXT_ONE)).await?;
            conn.chunk(&event(TEXT_TWO)).await?;
            Ok(true)
        }
    }
}

struct Trip {
    token: Option<CancellationToken>,
    text: String,
}

impl Trip {
    fn after_first(token: &CancellationToken) -> Self {
        Self {
            token: Some(token.clone()),
            text: String::new(),
        }
    }

    fn never() -> Self {
        Self {
            token: None,
            text: String::new(),
        }
    }
}

impl Sink for Trip {
    fn delta(&mut self, delta: Delta<'_>) {
        if let Delta::Text(text) = delta {
            self.text.push_str(text);
        }
        if let Some(token) = &self.token {
            token.cancel();
        }
    }
}

async fn connect(harness: &Harness) -> Res<OpenAi> {
    Ok(OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&harness.url())?)).await?)
}

#[tokio::test]
async fn each_captured_server_is_identified_by_what_it_declares_and_a_turn_asks_nothing_more()
-> Res<()> {
    for (set, served, backend) in [
        ("bloomery", "Qwen4-35B-A3B", "bloomery"),
        ("llama", "<model-path>", "unknown"),
        ("bloomery-inkling2", "Inkling-2-Mini", "bloomery"),
    ] {
        let mut harness = Harness::start(Routes::of(set)?, Chat::Whole).await?;
        let engine = connect(&harness).await?;
        let id = engine.id();
        assert_eq!(id.served_model.as_str(), served, "{set}: served model");
        assert_eq!(id.backend, backend, "{set}: backend");
        assert_eq!(id.fingerprint.len(), 64, "{set}: a SHA-256 in hex");
        assert_eq!(
            engine.context_window().map(Tokens::get),
            Some(16_384),
            "{set}: the window the server declared, read with the same two routes"
        );
        let mut read = harness.lines();
        crate::sort::ord(&mut read);
        assert_eq!(
            read,
            ["GET /props HTTP/1.1", "GET /v1/models HTTP/1.1"],
            "{set}: connect reads the two routes once each, together, so either may arrive first"
        );
        engine
            .complete(
                &chat_request(served),
                &mut Trip::never(),
                &CancellationToken::new(),
            )
            .await?;
        assert_eq!(
            harness.lines(),
            ["POST /v1/chat/completions HTTP/1.1"],
            "{set}: a turn sends the chat request and probes nothing"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_server_without_a_usable_props_is_the_baseline_engine() -> Res<()> {
    let not_there = None;
    let html = Some(("200 OK", b"<html>welcome</html>".to_vec()));
    let refused = Some((
        "501 Not Implemented",
        b"{\"error\":{\"message\":\"no\"}}".to_vec(),
    ));
    let forbidden = Some(("403 Forbidden", b"{}".to_vec()));
    for (what, props) in [
        ("404", not_there),
        ("html", html),
        ("501", refused),
        ("403", forbidden),
    ] {
        let mut routes = Routes::plain("only-model");
        routes.props = props;
        let harness = Harness::start(routes, Chat::Whole).await?;
        let engine = connect(&harness).await?;
        let id = engine.id();
        assert_eq!(id.served_model.as_str(), "only-model", "{what}");
        assert_eq!(id.backend, "unknown", "{what}");
        assert_eq!(id.fingerprint, "unknown", "{what}");
        assert_eq!(
            engine.context_window(),
            None,
            "{what}: a server with no props declares no window, and none is guessed"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_credential_goes_on_every_route_the_adapter_uses() -> Res<()> {
    let mut harness = Harness::start(Routes::of("bloomery")?, Chat::Whole).await?;
    let config = OpenAiConfig::new(Endpoint::parse(&harness.url())?).bearer(Bearer::new("sekret")?);
    let engine = OpenAi::connect(config).await?;
    engine
        .complete(
            &chat_request("Qwen4-35B-A3B"),
            &mut Trip::never(),
            &CancellationToken::new(),
        )
        .await?;
    let requests = harness.requests();
    assert_eq!(requests.len(), 3, "models, props, chat");
    for request in requests {
        assert_eq!(
            request.header("authorization").as_deref(),
            Some("Bearer sekret"),
            "{}",
            request.request_line()
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_body_sent_is_the_requests_own_bytes_and_asks_for_usage() -> Res<()> {
    let mut harness = Harness::start(Routes::plain("m"), Chat::Whole).await?;
    let engine = connect(&harness).await?;
    let request = chat_request("m");
    engine
        .complete(&request, &mut Trip::never(), &CancellationToken::new())
        .await?;
    let sent = harness.requests().pop().ok_or("no request seen")?;
    assert_eq!(
        sent.body,
        request.body(),
        "byte for byte, no second serialisation"
    );
    let text = String::from_utf8(sent.body)?;
    assert!(
        text.contains("\"stream\":true,\"stream_options\":{\"include_usage\":true}"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_whole_turn_returns_the_answer_the_counts_and_every_delta_in_order() -> Res<()> {
    let harness = Harness::start(Routes::plain("m"), Chat::Whole).await?;
    let engine = connect(&harness).await?;
    let mut seen = Lines::default();
    let done = engine
        .complete(&chat_request("m"), &mut seen, &CancellationToken::new())
        .await?;
    assert_eq!(done.answer.text, "Hello world");
    assert_eq!(done.answer.finish.as_deref(), Some("stop"));
    assert_eq!(
        seen.0,
        ["Hello ", "world"],
        "the sink saw each delta, in order"
    );
    assert_eq!(
        done.usage.reused,
        Reused::Reported {
            prompt: Tokens::new(10),
            cached: Tokens::new(6)
        }
    );
    assert_eq!(done.usage.completion, Some(Tokens::new(2)));
    Ok(())
}

#[derive(Default)]
struct Lines(Vec<String>);

impl Sink for Lines {
    fn delta(&mut self, delta: Delta<'_>) {
        if let Delta::Text(text) = delta {
            self.0.push(text.to_owned());
        }
    }
}

#[tokio::test]
async fn a_token_that_fires_while_the_call_waits_returns_cancelled_and_the_client_leaves() -> Res<()>
{
    let mut harness = Harness::start(Routes::plain("m"), Chat::Silent).await?;
    let engine = connect(&harness).await?;
    let token = CancellationToken::new();
    let request = chat_request("m");
    let mut sink = Trip::never();
    let call = engine.complete(&request, &mut sink, &token);
    let canceller = async {
        harness.chat_arrived().await;
        token.cancel();
    };
    let (result, ()) = tokio::join!(call, canceller);
    assert!(
        matches!(&result, Err(EngineError::Cancelled { partial }) if partial.text.is_empty() && partial.calls.is_empty()),
        "{result:?}"
    );
    assert!(
        harness.client_left().await,
        "the connection closed with the call"
    );
    Ok(())
}

#[tokio::test]
async fn a_token_that_fires_mid_stream_returns_what_arrived_as_cancelled() -> Res<()> {
    let mut harness = Harness::start(Routes::plain("m"), Chat::Stall).await?;
    let engine = connect(&harness).await?;
    let token = CancellationToken::new();
    let mut sink = Trip::after_first(&token);
    let result = engine.complete(&chat_request("m"), &mut sink, &token).await;
    let Err(EngineError::Cancelled { partial }) = result else {
        return Err(format!("expected Cancelled, got {result:?}").into());
    };
    assert!(
        !sink.text.is_empty(),
        "the sink saw text before the token fired"
    );
    assert_eq!(
        partial.text, sink.text,
        "the partial is what the sink was handed"
    );
    assert!(
        harness.client_left().await,
        "the connection closed with the call"
    );
    Ok(())
}

#[tokio::test]
async fn a_token_already_fired_sends_nothing() -> Res<()> {
    let mut harness = Harness::start(Routes::plain("m"), Chat::Whole).await?;
    let engine = connect(&harness).await?;
    harness.requests();
    let token = CancellationToken::new();
    token.cancel();
    let result = engine
        .complete(&chat_request("m"), &mut Trip::never(), &token)
        .await;
    assert!(
        matches!(&result, Err(EngineError::Cancelled { .. })),
        "{result:?}"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        harness.lines(),
        Vec::<String>::new(),
        "no request left the client"
    );
    Ok(())
}

#[tokio::test]
async fn a_token_that_fires_after_done_while_the_body_stays_open_still_returns_the_whole_answer()
-> Res<()> {
    let harness = Harness::start(Routes::plain("m"), Chat::WholeThenOpen).await?;
    let engine = connect(&harness).await?;
    let token = CancellationToken::new();
    let mut sink = Trip::after_first(&token);
    let done = engine
        .complete(&chat_request("m"), &mut sink, &token)
        .await?;
    assert_eq!(
        done.answer.text, "Hello world",
        "the answer was whole when the token fired"
    );
    assert_eq!(done.usage.completion, Some(Tokens::new(2)));
    Ok(())
}

#[tokio::test]
async fn a_dropped_call_closes_the_connection_while_it_waits_and_while_it_streams() -> Res<()> {
    for chat in [Chat::Silent, Chat::Stall] {
        let mut harness = Harness::start(Routes::plain("m"), chat).await?;
        let engine = connect(&harness).await?;
        let token = CancellationToken::new();
        let request = chat_request("m");
        let mut sink = Trip::never();
        let call = engine.complete(&request, &mut sink, &token);
        let outcome = timeout(PATIENCE, call).await;
        assert!(
            outcome.is_err(),
            "{chat:?}: the call is still waiting when the future is dropped"
        );
        assert!(
            harness.client_left().await,
            "{chat:?}: the server saw the client leave"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_count_route_receives_the_requests_own_bytes_and_answers_the_servers_number() -> Res<()>
{
    let mut routes = Routes::plain("m");
    routes.counts = true;
    let mut harness = Harness::start(routes, Chat::Whole).await?;
    let engine = connect(&harness).await?;
    let request = chat_request("m");
    let counted = engine
        .count_input(&request, &CancellationToken::new())
        .await;
    assert_eq!(counted, Counted::Tokens(Tokens::new(11)));
    let sent = harness
        .requests()
        .into_iter()
        .find(|request| request.request_line().starts_with("POST "))
        .ok_or("no count request seen")?;
    assert!(
        sent.request_line()
            .starts_with("POST /v1/chat/completions/input_tokens "),
        "{}",
        sent.request_line()
    );
    assert_eq!(sent.body, request.body(), "the same bytes as the turn");
    Ok(())
}

#[tokio::test]
async fn a_server_with_no_count_route_is_refused_by_status_once_and_says_so() -> Res<()> {
    let harness = Harness::start(Routes::plain("m"), Chat::Whole).await?;
    let engine = connect(&harness).await?;
    let counted = engine
        .count_input(&chat_request("m"), &CancellationToken::new())
        .await;
    assert_eq!(counted, Counted::Refused(CountRefusal::Status(404)));
    Ok(())
}

#[tokio::test]
async fn a_token_that_fires_while_the_count_waits_returns_cancelled_and_the_client_leaves()
-> Res<()> {
    let mut routes = Routes::plain("m");
    routes.counts = true;
    let mut harness = Harness::start(routes, Chat::Silent).await?;
    let engine = connect(&harness).await?;
    let token = CancellationToken::new();
    let request = chat_request("m");
    let call = engine.count_input(&request, &token);
    let canceller = async {
        harness.chat_arrived().await;
        token.cancel();
    };
    let (counted, ()) = tokio::join!(call, canceller);
    assert_eq!(counted, Counted::Refused(CountRefusal::Cancelled));
    assert!(
        harness.client_left().await,
        "the connection closed with the call"
    );
    Ok(())
}

#[tokio::test]
async fn a_dropped_count_closes_the_connection_while_it_waits() -> Res<()> {
    let mut routes = Routes::plain("m");
    routes.counts = true;
    let mut harness = Harness::start(routes, Chat::Silent).await?;
    let engine = connect(&harness).await?;
    let request = chat_request("m");
    let token = CancellationToken::new();
    let call = engine.count_input(&request, &token);
    let outcome = timeout(PATIENCE, call).await;
    assert!(
        outcome.is_err(),
        "the count is still waiting when the future is dropped"
    );
    assert!(
        harness.client_left().await,
        "the server saw the client leave"
    );
    Ok(())
}

#[tokio::test]
async fn a_silent_server_is_a_first_token_timeout_at_the_adapters_limit() -> Res<()> {
    let harness = Harness::start(Routes::plain("m"), Chat::Silent).await?;
    let config = OpenAiConfig::new(Endpoint::parse(&harness.url())?).timeouts(
        Timeouts::default()
            .with_connect(GENEROUS)
            .with_first_byte(Duration::from_millis(150)),
    );
    let engine = OpenAi::connect(config).await?;
    let result = engine
        .complete(
            &chat_request("m"),
            &mut Trip::never(),
            &CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(&result, Err(EngineError::FirstTokenTimeout { waited }) if waited.get() >= 150),
        "{result:?}"
    );
    Ok(())
}

#[tokio::test]
async fn another_first_byte_limit_keeps_the_engine_and_changes_only_the_wait() -> Res<()> {
    let harness = Harness::start(Routes::plain("m"), Chat::Silent).await?;
    let engine = connect(&harness).await?;
    let quick = engine.with_first_byte(Duration::from_millis(100));
    assert_eq!(quick.id(), engine.id(), "the same engine");
    let result = quick
        .complete(
            &chat_request("m"),
            &mut Trip::never(),
            &CancellationToken::new(),
        )
        .await;
    assert!(
        matches!(&result, Err(EngineError::FirstTokenTimeout { waited }) if waited.get() >= 100 && waited.get() < 5_000),
        "{result:?}"
    );
    Ok(())
}

async fn refusal(status: &'static str, body: &[u8]) -> Res<(String, ConnectError)> {
    let mut routes = Routes::plain("m");
    routes.models_status = status;
    routes.models = body.to_vec();
    let harness = Harness::start(routes, Chat::Whole).await?;
    let url = harness.url();
    let failed = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&url)?)).await;
    Ok((url, failed.err().ok_or("connect succeeded")?))
}

#[tokio::test]
async fn a_refused_model_list_names_the_endpoint_and_what_to_do() -> Res<()> {
    let (url, unauthorized) = refusal(
        "401 Unauthorized",
        b"{\"error\":{\"message\":\"bad key\",\"type\":\"authentication_error\"}}",
    )
    .await?;
    assert_eq!(
        unauthorized.state(),
        Some(ServerState::Unauthorized),
        "{unauthorized:?}"
    );
    let text = unauthorized.to_string();
    assert!(text.starts_with("key_refused: "), "{text}");
    assert!(
        text.contains(&url)
            && text.contains("401")
            && text.contains("bad key")
            && text.contains("--key-env NAME"),
        "{text}"
    );

    let (_, missing) = refusal("404 Not Found", b"{\"error\":{\"message\":\"no route\"}}").await?;
    let text = missing.to_string();
    assert!(
        text.starts_with("http_404: ") && text.contains("ending in its version"),
        "{text}"
    );

    let (_, broken) = refusal("500 Internal Server Error", b"{}").await?;
    assert!(broken.to_string().contains("the server failed"), "{broken}");
    Ok(())
}

#[tokio::test]
async fn an_endpoint_that_is_not_an_openai_server_is_named_as_that() -> Res<()> {
    let (url, page) = refusal("200 OK", b"<html>welcome to nginx</html>").await?;
    assert!(matches!(&page, ConnectError::NotOpenAi { .. }), "{page:?}");
    let text = page.to_string();
    assert!(
        text.starts_with("not_openai: ") && text.contains(&url) && text.contains("model list"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_port_nothing_listens_on_is_unreachable_with_the_url_and_a_next_step() -> Res<()> {
    let dead = tongs_fake::DeadPort::bind()?;
    let url = dead.url();
    let failed = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&url)?)).await;
    let error = failed.err().ok_or("connect succeeded")?;
    assert!(
        matches!(&error, ConnectError::Unreachable { .. }),
        "{error:?}"
    );
    let text = error.to_string();
    assert!(
        text.starts_with(&format!("connect: no response from {url} ("))
            && text.ends_with("check that the server is running and the URL is right"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_never_answers_the_model_list_times_out_naming_itself() -> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        if conn.request().await.ok().flatten().is_some() {
            conn.client_left_within(LEAVE).await;
        }
    })
    .await?;
    let config = OpenAiConfig::new(Endpoint::parse(&server.url())?).timeouts(
        Timeouts::default()
            .with_connect(GENEROUS)
            .with_first_byte(Duration::from_millis(150)),
    );
    let error = OpenAi::connect(config)
        .await
        .err()
        .ok_or("connect succeeded")?;
    assert!(matches!(&error, ConnectError::TimedOut { .. }), "{error:?}");
    assert!(
        error.to_string().starts_with("first_byte_timeout: "),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn a_model_the_server_does_not_list_is_refused_before_any_turn() -> Res<()> {
    let harness = Harness::start(Routes::of("bloomery")?, Chat::Whole).await?;
    let config =
        OpenAiConfig::new(Endpoint::parse(&harness.url())?).model(ModelName::new("gpt-nope"));
    let error = OpenAi::connect(config)
        .await
        .err()
        .ok_or("connect succeeded")?;
    assert_eq!(
        error.to_string(),
        "model_not_served: the server serves Qwen4-35B-A3B, not gpt-nope — pick one of them (tongs run --model NAME)"
    );
    Ok(())
}

async fn refusal_after(
    status: &'static str,
    body: &[u8],
    retry_after: Option<&'static str>,
) -> Res<(String, ConnectError)> {
    let mut routes = Routes::plain("m");
    routes.models_status = status;
    routes.models = body.to_vec();
    routes.models_retry_after = retry_after;
    let harness = Harness::start(routes, Chat::Whole).await?;
    let url = harness.url();
    let failed = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&url)?)).await;
    Ok((url, failed.err().ok_or("connect succeeded")?))
}

const LOADING_LLAMA: &[u8] =
    br#"{"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#;
const LOADING_BLOOMERY: &[u8] = br#"{"status":"loading","phase":"load","bytes_done":1048576,"bytes_total":4194304,"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#;

#[tokio::test]
async fn a_server_that_is_loading_its_model_is_named_loading_in_both_documented_bodies() -> Res<()>
{
    for (who, body) in [
        ("llama-server", LOADING_LLAMA),
        ("bloomery-serve", LOADING_BLOOMERY),
    ] {
        let (url, error) = refusal_after("503 Service Unavailable", body, None).await?;
        assert_eq!(
            error.state(),
            Some(ServerState::Loading),
            "{who}: {error:?}"
        );
        let text = error.to_string();
        assert!(
            text.starts_with("loading: ")
                && text.contains(&url)
                && text.contains("loading its model"),
            "{who}: {text}"
        );
        assert!(
            !text.contains("http_503"),
            "{who}: a state has its own name, not the status's: {text}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_loading_body_of_bloomery_serve_carries_its_step_and_bytes_and_llama_servers_carries_none()
-> Res<()> {
    let (_, bloomery) = refusal_after("503 Service Unavailable", LOADING_BLOOMERY, None).await?;
    assert_eq!(
        bloomery.progress(),
        Some(&LoadProgress {
            step: Some("load".to_owned()),
            bytes_done: Some(1_048_576),
            bytes_total: Some(4_194_304),
        })
    );
    let (_, llama) = refusal_after("503 Service Unavailable", LOADING_LLAMA, None).await?;
    assert_eq!(llama.progress(), None);
    let stepped = br#"{"step":"mmap","error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#;
    let (_, by_step) = refusal_after("503 Service Unavailable", stepped, None).await?;
    assert_eq!(
        by_step
            .progress()
            .and_then(|progress| progress.step.as_deref()),
        Some("mmap")
    );
    Ok(())
}

#[tokio::test]
async fn a_server_with_no_free_slot_is_named_busy_with_the_wait_it_asked_for() -> Res<()> {
    let body =
        br#"{"error":{"code":503,"message":"all slots are busy","type":"unavailable_error"}}"#;
    let (_, busy) = refusal_after("503 Service Unavailable", body, Some("7")).await?;
    assert_eq!(
        busy.state(),
        Some(ServerState::Busy {
            retry_after: RetryAfter::Delay(Millis::new(7_000))
        }),
        "{busy:?}"
    );
    let text = busy.to_string();
    assert!(
        text.starts_with("busy: ") && text.contains("all slots are busy") && text.contains("7 s"),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn a_refusal_that_names_no_state_stays_the_generic_failure() -> Res<()> {
    let busy_words =
        br#"{"error":{"code":503,"message":"all slots are busy","type":"unavailable_error"}}"#;
    let (_, no_wait) = refusal_after("503 Service Unavailable", busy_words, None).await?;
    let (_, lowercase) = refusal_after(
        "503 Service Unavailable",
        br#"{"error":{"message":"loading model","type":"unavailable_error"}}"#,
        None,
    )
    .await?;
    let (_, other_type) = refusal_after(
        "503 Service Unavailable",
        br#"{"error":{"message":"Loading model","type":"server_error"}}"#,
        Some("1"),
    )
    .await?;
    let (_, limited) = refusal_after(
        "429 Too Many Requests",
        br#"{"error":{"message":"slow down","type":"rate_limit_error"}}"#,
        Some("2"),
    )
    .await?;
    for (what, error) in [
        ("no Retry-After", no_wait),
        ("another case of the words", lowercase),
        ("another type", other_type),
        ("a rate limit", limited),
    ] {
        assert_eq!(error.state(), None, "{what}: {error:?}");
        assert!(error.to_string().starts_with("http_"), "{what}: {error}");
    }
    Ok(())
}

#[tokio::test]
async fn a_forbidden_key_is_the_same_state_as_a_missing_one() -> Res<()> {
    let (_, forbidden) = refusal_after(
        "403 Forbidden",
        br#"{"error":{"message":"no access","type":"permission_error"}}"#,
        None,
    )
    .await?;
    assert_eq!(forbidden.state(), Some(ServerState::Unauthorized));
    assert!(forbidden.to_string().contains("403"), "{forbidden}");
    Ok(())
}

async fn loading_server(loading: usize) -> Res<RawServer> {
    const JSON: &[&str] = &["content-type: application/json"];
    let asked = Arc::new(AtomicUsize::new(0));
    Ok(RawServer::start(move |_, mut conn| {
        let asked = Arc::clone(&asked);
        async move {
            while let Ok(Some(request)) = conn.request().await {
                let line = request.request_line().to_owned();
                let sent = if line.starts_with("GET /v1/models ") {
                    if asked.fetch_add(1, Ordering::SeqCst) < loading {
                        conn.respond("503 Service Unavailable", JSON, LOADING_LLAMA)
                            .await
                    } else {
                        conn.respond(
                            "200 OK",
                            JSON,
                            br#"{"object":"list","data":[{"id":"m","object":"model"}]}"#,
                        )
                        .await
                    }
                } else {
                    conn.respond("404 Not Found", JSON, b"{}").await
                };
                if sent.is_err() {
                    return;
                }
            }
        }
    })
    .await?)
}

#[tokio::test]
async fn a_loading_server_is_waited_for_by_the_second_and_attached_when_ready() -> Res<()> {
    let server = loading_server(3).await?;
    let clock = Arc::new(FixedClock::new(UnixMillis::new(1_000_000)));
    let timer = FixedTimer::new(Arc::clone(&clock));
    let wait = Wait {
        clock: &*clock,
        timer: &timer,
        limit: crate::units::Millis::new(60_000),
    };
    let mut told = Vec::new();
    let config = OpenAiConfig::new(Endpoint::parse(&server.url())?);
    let engine = OpenAi::connect_ready(config, &wait, &mut |loading: Loading| {
        told.push(loading.elapsed.get());
    })
    .await?;
    assert_eq!(engine.id().served_model.as_str(), "m", "it attached");
    assert_eq!(
        told,
        [0, 1_000, 2_000],
        "each ask that found it loading, at the second"
    );
    assert_eq!(
        timer
            .slept()
            .iter()
            .map(|slept| slept.get())
            .collect::<Vec<_>>(),
        [1_000, 1_000, 1_000],
        "one second between asks"
    );
    Ok(())
}

#[tokio::test]
async fn the_wait_for_a_loading_server_ends_at_its_limit_with_the_loading_state() -> Res<()> {
    let server = loading_server(usize::MAX).await?;
    let clock = Arc::new(FixedClock::new(UnixMillis::new(0)));
    let timer = FixedTimer::new(Arc::clone(&clock));
    let wait = Wait {
        clock: &*clock,
        timer: &timer,
        limit: crate::units::Millis::new(2_500),
    };
    let mut told = Vec::new();
    let config = OpenAiConfig::new(Endpoint::parse(&server.url())?);
    let error = OpenAi::connect_ready(config, &wait, &mut |loading: Loading| {
        told.push(loading.elapsed.get());
    })
    .await
    .err()
    .ok_or("attached to a server that never finished loading")?;
    assert_eq!(error.state(), Some(ServerState::Loading), "{error}");
    assert_eq!(
        timer
            .slept()
            .iter()
            .map(|slept| slept.get())
            .collect::<Vec<_>>(),
        [1_000, 1_000, 500],
        "the last sleep is what the limit leaves"
    );
    assert_eq!(told, [0, 1_000, 2_000]);
    Ok(())
}

#[tokio::test]
async fn only_the_loading_state_is_waited_for() -> Res<()> {
    let clock = Arc::new(FixedClock::new(UnixMillis::new(0)));
    let timer = FixedTimer::new(Arc::clone(&clock));
    let wait = Wait {
        clock: &*clock,
        timer: &timer,
        limit: crate::units::Millis::new(60_000),
    };
    let mut told = 0_u32;
    let mut routes = Routes::plain("m");
    routes.models_status = "403 Forbidden";
    let harness = Harness::start(routes, Chat::Whole).await?;
    let error = OpenAi::connect_ready(
        OpenAiConfig::new(Endpoint::parse(&harness.url())?),
        &wait,
        &mut |_| told += 1,
    )
    .await
    .err()
    .ok_or("attached")?;
    assert_eq!(error.state(), Some(ServerState::Unauthorized), "{error}");
    assert_eq!(
        (told, timer.slept().len()),
        (0, 0),
        "a refused key is not waited on"
    );
    Ok(())
}

#[tokio::test]
async fn an_optional_probe_that_drops_the_connection_leaves_the_fact_unknown_and_never_fails_connect()
-> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        while let Ok(Some(req)) = conn.request().await {
            if req.head.starts_with("GET /v1/models ") {
                let body = br#"{"object":"list","data":[{"id":"m"}]}"#;
                if conn
                    .respond("200 OK", &["content-type: application/json"], body)
                    .await
                    .is_err()
                {
                    return;
                }
            } else if req.head.starts_with("GET /props ") {
                if conn
                    .respond("404 Not Found", &["content-type: application/json"], b"{}")
                    .await
                    .is_err()
                {
                    return;
                }
            } else {
                conn.hang_up().await;
                return;
            }
        }
    })
    .await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    assert_eq!(engine.id().served_model.as_str(), "m");
    assert_eq!(engine.id().backend, "unknown");
    assert_eq!(engine.loaded_window(), None);
    Ok(())
}

#[tokio::test]
async fn an_optional_probe_that_never_answers_times_out_at_the_short_bound_without_failing_connect()
-> Res<()> {
    let server = RawServer::start(|_, mut conn| async move {
        while let Ok(Some(req)) = conn.request().await {
            if req.head.starts_with("GET /v1/models ") {
                let body = br#"{"object":"list","data":[{"id":"m"}]}"#;
                if conn
                    .respond("200 OK", &["content-type: application/json"], body)
                    .await
                    .is_err()
                {
                    return;
                }
            } else if req.head.starts_with("GET /props ") {
                if conn
                    .respond("404 Not Found", &["content-type: application/json"], b"{}")
                    .await
                    .is_err()
                {
                    return;
                }
            } else {
                std::future::pending::<()>().await;
            }
        }
    })
    .await?;
    let short = Duration::from_millis(300);
    let config = OpenAiConfig::new(Endpoint::parse(&server.url())?)
        .timeouts(Timeouts::default().with_short(short));
    let began = tokio::time::Instant::now();
    let engine = OpenAi::connect(config).await?;
    assert_eq!(engine.id().served_model.as_str(), "m");
    assert_eq!(engine.id().backend, "unknown");
    assert_eq!(engine.loaded_window(), None);
    let elapsed = began.elapsed();
    assert!(
        elapsed >= short && elapsed < Duration::from_secs(60),
        "bounded by the short read bound, not the 600 s first-byte ceiling: {elapsed:?}"
    );
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn an_unreachable_or_silent_props_fails_connect_under_the_first_byte_bound() -> Res<()> {
    let dropper = RawServer::start(|_, mut conn| async move {
        while let Ok(Some(req)) = conn.request().await {
            if req.head.starts_with("GET /v1/models ") {
                let body = br#"{"object":"list","data":[{"id":"m"}]}"#;
                if conn
                    .respond("200 OK", &["content-type: application/json"], body)
                    .await
                    .is_err()
                {
                    return;
                }
            } else {
                conn.hang_up().await;
                return;
            }
        }
    })
    .await?;
    let failed = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&dropper.url())?))
        .await
        .expect_err("a dropped /props fails connect");
    assert!(
        matches!(failed, ConnectError::Unreachable { .. }),
        "dropped /props is Unreachable: {failed:?}"
    );

    let silent = RawServer::start(|_, mut conn| async move {
        while let Ok(Some(req)) = conn.request().await {
            if req.head.starts_with("GET /v1/models ") {
                let body = br#"{"object":"list","data":[{"id":"m"}]}"#;
                if conn
                    .respond("200 OK", &["content-type: application/json"], body)
                    .await
                    .is_err()
                {
                    return;
                }
            } else {
                std::future::pending::<()>().await;
            }
        }
    })
    .await?;
    let began = tokio::time::Instant::now();
    let timed = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&silent.url())?))
        .await
        .expect_err("a silent /props fails connect");
    assert!(
        matches!(timed, ConnectError::TimedOut { .. }),
        "silent /props is TimedOut: {timed:?}"
    );
    assert!(
        began.elapsed() >= Duration::from_secs(600),
        "/props uses the 600 s first-byte bound, not 10 s: {:?}",
        began.elapsed()
    );
    Ok(())
}

async fn props_seen_times(gate: &tokio::sync::watch::Sender<usize>, times: usize) -> bool {
    let mut seen = gate.subscribe();
    timeout(Duration::from_secs(2), seen.wait_for(|n| *n >= times))
        .await
        .is_ok_and(|waited| waited.is_ok())
}

#[tokio::test]
async fn models_and_props_at_connect_and_status_routes_go_out_together() -> Res<()> {
    let props_seen = Arc::new(tokio::sync::watch::channel(0_usize).0);
    let gate = Arc::clone(&props_seen);
    let server = RawServer::start(move |_, mut conn| {
        let gate = Arc::clone(&gate);
        async move {
            while let Ok(Some(req)) = conn.request().await {
                if req.head.starts_with("GET /v1/models ") {
                    if !props_seen_times(&gate, 1).await {
                        conn.hang_up().await;
                        return;
                    }
                    let body = br#"{"object":"list","data":[{"id":"m"}]}"#;
                    if conn
                        .respond("200 OK", &["content-type: application/json"], body)
                        .await
                        .is_err()
                    {
                        return;
                    }
                } else if req.head.starts_with("GET /props ") {
                    gate.send_modify(|n| *n += 1);
                    let body =
                        br#"{"model_alias":"m","default_generation_settings":{"n_ctx":4096}}"#;
                    if conn
                        .respond("200 OK", &["content-type: application/json"], body)
                        .await
                        .is_err()
                    {
                        return;
                    }
                } else if req.head.starts_with("GET /health ") {
                    if !props_seen_times(&gate, 2).await {
                        conn.hang_up().await;
                        return;
                    }
                    if conn
                        .respond(
                            "200 OK",
                            &["content-type: application/json"],
                            br#"{"status":"ok"}"#,
                        )
                        .await
                        .is_err()
                    {
                        return;
                    }
                } else if conn
                    .respond("404 Not Found", &["content-type: application/json"], b"{}")
                    .await
                    .is_err()
                {
                    return;
                }
            }
        }
    })
    .await?;
    let config = OpenAiConfig::new(Endpoint::parse(&server.url())?);
    let engine = OpenAi::connect(config.clone()).await?;
    assert_eq!(
        engine.context_window(),
        Some(crate::units::Tokens::new(4096)),
        "/v1/models waited for /props, so connect must send them concurrently"
    );
    let transport = config.status_transport()?;
    let status = transport
        .status(&mut super::super::Remembered::default())
        .await;
    assert_eq!(
        status.health.answered().map(|h| h.status.as_str()),
        Some("ok"),
        "/health waited for /props, so status must send them concurrently: {:?}",
        status.health
    );
    Ok(())
}
