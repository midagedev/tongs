use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tongs_fake::{Caps, CountsMode, Declares, FakeServer, Profile, PropsRoute, Reply, StatusCode};

use crate::support::{IO_LIMIT, Res, call, chat};

async fn get_with_key(addr: std::net::SocketAddr, path: &str, key: &str) -> Res<(u16, String)> {
    let mut stream = TcpStream::connect(addr).await?;
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: fake\r\nConnection: close\r\nAuthorization: Bearer {key}\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).await?;
    let mut bytes = Vec::new();
    timeout(IO_LIMIT, stream.read_to_end(&mut bytes)).await??;
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let status = text
        .split_whitespace()
        .nth(1)
        .ok_or("no status line")?
        .parse()?;
    Ok((status, text))
}

#[tokio::test]
async fn a_loading_server_refuses_every_route_for_its_first_requests_and_is_then_ready() -> Res<()>
{
    for profile in [Profile::Slot, Profile::Bloomery] {
        let server = FakeServer::builder(profile).loading(3).start().await?;
        for (n, path) in ["/v1/models", "/v1/models", "/v1/chat/completions"]
            .into_iter()
            .enumerate()
        {
            let method = if path.ends_with("completions") {
                "POST"
            } else {
                "GET"
            };
            let answer = call(server.addr(), method, path, "{}").await?;
            assert_eq!(
                answer.status, 503,
                "{profile:?} request {n}: {}",
                answer.body
            );
            let error = answer.json()?;
            assert_eq!(
                error.pointer("/error/type").and_then(Value::as_str),
                Some("unavailable_error"),
                "{profile:?} request {n}: {error}"
            );
            assert_eq!(
                error.pointer("/error/message").and_then(Value::as_str),
                Some("Loading model"),
                "{profile:?} request {n}: llama-server's own wording"
            );
        }
        let ready = call(server.addr(), "GET", "/v1/models", "").await?;
        assert_eq!(
            ready.status, 200,
            "{profile:?}: the fourth request finds it loaded"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_busy_server_refuses_with_the_wait_it_asks_for() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot).busy(7).start().await?;
    for _ in 0..2 {
        let answer = call(server.addr(), "GET", "/v1/models", "").await?;
        assert_eq!(answer.status, 503, "{}", answer.body);
        assert_eq!(
            answer.header("retry-after"),
            Some("7"),
            "Retry-After in seconds"
        );
        let error = answer.json()?;
        assert_eq!(
            error.pointer("/error/type").and_then(Value::as_str),
            Some("unavailable_error"),
            "{error}"
        );
        assert_ne!(
            error.pointer("/error/message").and_then(Value::as_str),
            Some("Loading model"),
            "busy is not loading"
        );
    }
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_wants_a_key_refuses_a_request_without_it_and_one_with_another() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .requires_key("sesame")
        .start()
        .await?;
    let bare = call(server.addr(), "GET", "/v1/models", "").await?;
    assert_eq!(bare.status, 401, "no key: {}", bare.body);
    let (wrong, _) = get_with_key(server.addr(), "/v1/models", "nope").await?;
    assert_eq!(wrong, 401, "another key");
    let (right, _) = get_with_key(server.addr(), "/v1/models", "sesame").await?;
    assert_eq!(right, 200, "the key");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_props_document_declares_what_a_test_says_beyond_the_sight() -> Res<()> {
    let declares = Declares {
        window: Some(16_384),
        build: Some("b1-fake".to_owned()),
        slots: Some(4),
        caps: Some(Caps {
            tools: true,
            parallel: false,
        }),
        thinking_off: Some("switch".to_owned()),
        reasoning_budget: Some("request".to_owned()),
        cache_release: Some(1),
    };
    let server = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(declares)
        .start()
        .await?;
    let document = call(server.addr(), "GET", "/props", "").await?.json()?;
    server.shutdown().await?;
    for (pointer, expected) in [
        ("/default_generation_settings/n_ctx", json!(16_384)),
        ("/build_info", json!("b1-fake")),
        ("/total_slots", json!(4)),
        ("/chat_template_caps/supports_tools", json!(true)),
        (
            "/chat_template_caps/supports_parallel_tool_calls",
            json!(false),
        ),
        ("/thinking_off", json!("switch")),
        ("/reasoning_budget", json!("request")),
        ("/cache_release", json!(1)),
    ] {
        assert_eq!(
            document.pointer(pointer),
            Some(&expected),
            "{pointer}: {document}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_document_without_caps_has_no_chat_template_caps_key_at_all() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(Declares {
            window: Some(8_192),
            ..Declares::default()
        })
        .start()
        .await?;
    let document = call(server.addr(), "GET", "/props", "").await?.json()?;
    server.shutdown().await?;
    assert!(document.get("chat_template_caps").is_none(), "{document}");
    assert!(document.get("build_info").is_none(), "{document}");
    assert!(
        document.get("reasoning_budget").is_none(),
        "a document that declares no budget has no key for one: {document}"
    );
    assert_eq!(
        document.pointer("/default_generation_settings/n_ctx"),
        Some(&json!(8_192))
    );
    Ok(())
}

#[tokio::test]
async fn a_prompt_rate_puts_a_time_in_timings_that_matches_it() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::UsageAndTimings)
        .prompt_rate(1_000)
        .replies([Reply::text("ok")])
        .start()
        .await?;
    let body = json!({
        "model": "tongs-fake",
        "stream": true,
        "stream_options": {"include_usage": true},
        "messages": [{"role": "user", "content": "x".repeat(400)}],
    });
    let answer = chat(server.addr(), &body).await?;
    server.shutdown().await?;
    let timings = answer
        .chunks()?
        .into_iter()
        .find_map(|chunk| chunk.get("timings").cloned())
        .ok_or("no timings in the stream")?;
    assert_eq!(timings["prompt_per_second"], json!(1000.0), "{timings}");
    let read = timings["prompt_n"].as_f64().ok_or("no prompt_n")?;
    let millis = timings["prompt_ms"].as_f64().ok_or("no prompt_ms")?;
    assert!(
        (millis - read).abs() < 1e-6,
        "{read} tokens at 1000 a second take {read} ms: {timings}"
    );
    Ok(())
}

async fn rates_reported(script: Vec<Reply>, displaced: Option<usize>) -> Res<Vec<Option<f64>>> {
    let asked = script.len();
    let server = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::UsageAndTimings)
        .start_up_rate(78)
        .prompt_rate(2_613)
        .replies(script)
        .start()
        .await?;
    let mut reported = Vec::new();
    for index in 0..asked {
        if displaced == Some(index) {
            server.displace();
        }
        let body = json!({
            "model": "tongs-fake",
            "stream": true,
            "stream_options": {"include_usage": true},
            "messages": [{"role": "user", "content": format!("{index} {}", "x".repeat(400))}],
        });
        let answer = chat(server.addr(), &body).await?;
        reported.push(if answer.status == 200 {
            let timings = answer
                .chunks()?
                .into_iter()
                .find_map(|chunk| chunk.get("timings").cloned())
                .ok_or("no timings in the stream")?;
            Some(
                timings["prompt_per_second"]
                    .as_f64()
                    .ok_or("no prompt_per_second")?,
            )
        } else {
            None
        });
    }
    server.shutdown().await?;
    Ok(reported)
}

type Row = (&'static str, Vec<Reply>, Option<usize>, Vec<Option<f64>>);

#[tokio::test]
async fn the_start_up_rate_is_the_first_prompt_the_server_reads_whatever_came_before_it() -> Res<()>
{
    let busy = || Reply::error(StatusCode::SERVICE_UNAVAILABLE, "busy");
    let rows: Vec<Row> = vec![
        (
            "the first request reads the first prompt",
            vec![Reply::text("a"), Reply::text("b")],
            None,
            vec![Some(78.0), Some(2_613.0)],
        ),
        (
            "an error answers before any prompt is read: the next request is the first read",
            vec![busy(), Reply::text("a"), Reply::text("b")],
            None,
            vec![None, Some(78.0), Some(2_613.0)],
        ),
        (
            "two errors, then the first read",
            vec![busy(), busy(), Reply::text("a"), Reply::text("b")],
            None,
            vec![None, None, Some(78.0), Some(2_613.0)],
        ),
        (
            "a slot another client took is not a server that has just started",
            vec![Reply::text("a"), Reply::text("b"), Reply::text("c")],
            Some(1),
            vec![Some(78.0), Some(2_613.0), Some(2_613.0)],
        ),
    ];
    for (row, script, displaced, expected) in rows {
        assert_eq!(rates_reported(script, displaced).await?, expected, "{row}");
    }
    Ok(())
}

#[tokio::test]
async fn a_release_is_answered_where_cache_release_is_declared_recorded_and_refused_elsewhere()
-> Res<()> {
    let server = FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .start()
        .await?;
    let document = call(server.addr(), "GET", "/props", "").await?.json()?;
    assert_eq!(document.get("cache_release"), Some(&json!(1)), "{document}");
    let body = r#"{"cache_key":"00112233445566778899aabbccddeeff"}"#;
    let answer = call(server.addr(), "POST", "/cache/release", body).await?;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let answer = answer.json()?;
    assert_eq!(
        answer.pointer("/released/states"),
        Some(&json!(2)),
        "{answer}"
    );
    assert_eq!(
        answer.pointer("/freed/host_bytes"),
        Some(&json!(4096)),
        "{answer}"
    );
    assert_eq!(answer.get("gave_back"), Some(&Value::Null), "{answer}");
    let recorded = server.requests();
    let release = recorded
        .iter()
        .find(|request| request.path == "/cache/release")
        .ok_or("the release is recorded")?;
    assert_eq!(
        (release.method.as_str(), release.body.as_str()),
        ("POST", body)
    );
    server.shutdown().await?;

    let silent = FakeServer::builder(Profile::Bloomery)
        .props(PropsRoute::Silent)
        .start()
        .await?;
    let document = call(silent.addr(), "GET", "/props", "").await?.json()?;
    assert!(document.get("cache_release").is_none(), "{document}");
    let answer = call(silent.addr(), "POST", "/cache/release", body).await?;
    assert_eq!(answer.status, 404, "{}", answer.body);
    silent.shutdown().await?;
    Ok(())
}
