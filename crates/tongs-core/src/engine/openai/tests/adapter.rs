//! The adapter against a raw socket server: what the fake cannot show. What each real server says about itself, a
//! credential on every route, a token that fires while the call waits, mid-stream or after `[DONE]`, a future that is
//! dropped, and what `connect` says when the server is not there.

use std::io;
use std::time::Duration;

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::time::timeout;

use super::super::{Bearer, ConnectError, Endpoint, OpenAi, OpenAiConfig, Timeouts};
use super::raw::{Conn, RawServer, Request};
use super::shapes::read;
use super::support::GENEROUS;
use crate::engine::{CancellationToken, Delta, Engine, EngineError, ModelName, Sink};
use crate::outcome::Reused;
use crate::units::Tokens;
use crate::wire::{ChatRequest, RequestFields, UserPart, WireHeader, WireMessage, WireVersion};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// How long a test waits for the server to see the client leave.
// PIN(2026-12-09): a test guard; the client leaves in milliseconds.
const LEAVE: Duration = Duration::from_secs(5);

/// How long a test lets a call run before it drops the future, or the token fires on its own.
// PIN(2026-12-09): a test guard; long enough for the request to arrive on loopback.
const PATIENCE: Duration = Duration::from_millis(250);

/// The one request every test sends.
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

/// What the server answers a chat request with.
#[derive(Clone, Copy, Debug)]
enum Chat {
    /// `Hello world`, a finish with usage, `[DONE]` and the body's end.
    Whole,
    /// The same, in one chunk, and the body stays open after `[DONE]`.
    WholeThenOpen,
    /// The request is read and nothing is said.
    Silent,
    /// The head and two pieces of text, then silence.
    Stall,
}

/// What the server answers the read routes with.
#[derive(Clone)]
struct Routes {
    models_status: &'static str,
    models: Vec<u8>,
    /// The status line and the body, or `None` for the route that is not there.
    props: Option<(&'static str, Vec<u8>)>,
}

impl Routes {
    /// What a captured set answers both routes with.
    fn of(set: &str) -> Res<Self> {
        Ok(Self {
            models_status: "200 OK",
            models: read(set, "02-models.body")?,
            props: Some(("200 OK", read(set, "03-props.body")?)),
        })
    }

    /// One listed model and no `/props`.
    fn plain(model: &str) -> Self {
        let models = format!(r#"{{"object":"list","data":[{{"id":"{model}","object":"model"}}]}}"#);
        Self {
            models_status: "200 OK",
            models: models.into_bytes(),
            props: None,
        }
    }
}

fn event(delta: &str) -> String {
    format!("data: {{\"choices\":[{{\"delta\":{delta}}}]}}\n\n")
}

const TEXT_ONE: &str = "{\"content\":\"Hello \"}";
const TEXT_TWO: &str = "{\"content\":\"world\"}";
const FINISH: &str = "data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":10,\"completion_tokens\":2,\"prompt_tokens_details\":{\"cached_tokens\":6}}}\n\ndata: [DONE]\n\n";

/// A server for the adapter: every request it gets goes to `seen`, and `left` gets whether the client left a connection
/// the server stopped answering on.
struct Harness {
    server: RawServer,
    seen: UnboundedReceiver<Request>,
    left: UnboundedReceiver<bool>,
}

impl Harness {
    async fn start(routes: Routes, chat: Chat) -> Res<Self> {
        let (seen_tx, seen) = unbounded_channel();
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

    /// The request lines the server has seen since the last call.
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

    /// Whether the server saw the client leave, within [`LEAVE`].
    async fn client_left(&mut self) -> bool {
        timeout(LEAVE, self.left.recv())
            .await
            .ok()
            .flatten()
            .unwrap_or(false)
    }

    /// Waits until the server has the chat request.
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
            conn.respond(routes.models_status, JSON, &routes.models)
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

/// Answers a chat request; `true` when the server then stops answering and waits for the client to leave.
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

/// A sink that keeps the text and fires a token at its first delta.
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
        assert_eq!(
            harness.lines(),
            ["GET /v1/models HTTP/1.1", "GET /props HTTP/1.1"],
            "{set}: connect reads the two routes once"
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

/// A sink that keeps each text delta.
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

/// The refusal `connect` gives for a server that answers the model list with `status` and `body`.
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
    assert!(
        matches!(&unauthorized, ConnectError::Refused { status: 401, .. }),
        "{unauthorized:?}"
    );
    let text = unauthorized.to_string();
    assert!(text.starts_with("http_401: "), "{text}");
    assert!(
        text.contains(&url) && text.contains("bad key") && text.contains("--key-env NAME"),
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
    // Held until the end of the test: a port nobody listens on that no other test can take.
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
