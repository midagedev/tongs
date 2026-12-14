#![cfg(test)]
#![cfg(unix)]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::time::{Duration, Instant};

use tongs_fake::{
    FakeBuilder, FakeServer, Page, Profile, RecordedRequest, Reply, Tokens, WindowRoute, pages,
};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

const CHAT: &str = "/v1/chat/completions";

fn llama() -> FakeBuilder {
    FakeServer::builder(Profile::Slot)
        .page("/health", Page::json(pages::LLAMA_HEALTH))
        .page("/props", Page::json(pages::LLAMA_PROPS))
        .page("/slots", Page::json(pages::LLAMA_SLOTS_BUSY))
        .page("/metrics", Page::text(pages::LLAMA_METRICS))
}

fn ollama() -> FakeBuilder {
    FakeServer::builder(Profile::Plain)
        .window(WindowRoute::OllamaPs(Tokens::new(4096)))
        .page("/api/version", Page::json(pages::OLLAMA_VERSION))
}

async fn tongs_in(
    server: &FakeServer,
    command: &str,
    more: &[&str],
    last: &[&str],
) -> Res<(Ran, Instant)> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    let state = tmp.path().join("state").display().to_string();
    let url = server.url();
    let mut words = vec![command, "--endpoint", &url];
    if command != "server" {
        words.extend_from_slice(&["--state-dir", &state]);
    }
    words.extend_from_slice(more);
    words.extend_from_slice(last);
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    let started = Instant::now();
    let ran = tongs_with(
        DEADLINE,
        &args,
        &[],
        Setup {
            dir: Some(&work),
            stdin: None,
        },
    )
    .await?;
    Ok((ran, started))
}

fn counts(requests: &[RecordedRequest]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for request in requests {
        *counts
            .entry(format!("{} {}", request.method, request.path))
            .or_insert(0) += 1;
    }
    counts
}

fn expected(pairs: &[(&str, usize)]) -> BTreeMap<String, usize> {
    pairs
        .iter()
        .map(|(route, count)| ((*route).to_owned(), *count))
        .collect()
}

fn before_the_first_chat(server: &FakeServer) -> BTreeMap<String, usize> {
    let requests = server.requests();
    let first = requests
        .iter()
        .position(|request| request.path == CHAT)
        .unwrap_or(requests.len());
    counts(&requests[..first])
}

#[tokio::test]
async fn run_reads_each_connect_page_once_and_never_asks_lmstudio_on_ollama() -> Res<()> {
    let cases = [
        (
            "llama",
            llama(),
            expected(&[("GET /props", 1), ("GET /v1/models", 1)]),
        ),
        (
            "ollama",
            ollama(),
            expected(&[("GET /api/ps", 1), ("GET /props", 1), ("GET /v1/models", 1)]),
        ),
    ];
    for (style, builder, want) in cases {
        let fake = builder.replies([Reply::text("Done.")]).start().await?;
        let (ran, _) = tongs_in(&fake, "run", &["--no-tools", "--json"], &["say hi"]).await?;
        assert_eq!(ran.code, Some(0), "{style} run stderr: {}", ran.stderr);
        assert_eq!(before_the_first_chat(&fake), want, "{style} run reads");
        fake.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn doctor_reads_each_connect_page_once_before_its_probes() -> Res<()> {
    let cases = [
        (
            "llama",
            llama(),
            expected(&[
                ("GET /props", 1),
                ("GET /v1/models", 1),
                ("POST /v1/chat/completions", 3),
                ("POST /v1/chat/completions/input_tokens", 1),
            ]),
        ),
        (
            "ollama",
            ollama(),
            expected(&[
                ("GET /api/ps", 1),
                ("GET /props", 1),
                ("GET /v1/models", 1),
                ("POST /v1/chat/completions", 3),
                ("POST /v1/chat/completions/input_tokens", 1),
            ]),
        ),
    ];
    for (style, builder, want) in cases {
        let fake = builder.replies([Reply::text("Done.")]).start().await?;
        let (_, _) = tongs_in(&fake, "doctor", &[], &[]).await?;
        assert_eq!(counts(&fake.requests()), want, "{style} doctor requests");
        fake.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn server_reads_six_routes_on_llama_and_eight_on_ollama() -> Res<()> {
    let cases = [
        (
            "llama",
            llama(),
            expected(&[
                ("GET /cache", 1),
                ("GET /cache/files", 1),
                ("GET /health", 1),
                ("GET /metrics", 1),
                ("GET /props", 1),
                ("GET /slots", 1),
            ]),
        ),
        (
            "ollama",
            ollama(),
            expected(&[
                ("GET /api/ps", 1),
                ("GET /api/version", 1),
                ("GET /cache", 1),
                ("GET /cache/files", 1),
                ("GET /health", 1),
                ("GET /metrics", 1),
                ("GET /props", 1),
                ("GET /slots", 1),
            ]),
        ),
    ];
    for (style, builder, want) in cases {
        let fake = builder.start().await?;
        let (ran, _) = tongs_in(&fake, "server", &[], &[]).await?;
        assert_eq!(ran.code, Some(0), "{style} server stderr: {}", ran.stderr);
        assert_eq!(counts(&fake.requests()), want, "{style} server reads");
        fake.shutdown().await?;
    }
    Ok(())
}

fn median(mut samples: Vec<Duration>) -> Duration {
    samples.sort();
    samples[samples.len() / 2]
}

#[tokio::test]
#[ignore = "a timing measurement; run it with --ignored --nocapture"]
async fn the_wall_time_from_process_start_to_the_first_chat_request() -> Res<()> {
    for (style, build) in [
        ("llama", llama as fn() -> FakeBuilder),
        ("ollama", ollama as fn() -> FakeBuilder),
    ] {
        let mut samples = Vec::new();
        for _ in 0..10 {
            let fake = build()
                .read_delay(Duration::from_millis(20))
                .replies([Reply::text("Done.")])
                .start()
                .await?;
            let (ran, started) =
                tongs_in(&fake, "run", &["--no-tools", "--json"], &["say hi"]).await?;
            assert_eq!(ran.code, Some(0), "{style} run stderr: {}", ran.stderr);
            let chat = fake
                .requests()
                .into_iter()
                .find(|request| request.path == CHAT)
                .ok_or("no chat request")?;
            samples.push(chat.first_byte_at.saturating_duration_since(started));
            fake.shutdown().await?;
        }
        eprintln!(
            "WALL {style}: median {:?} of {:?}",
            median(samples.clone()),
            samples
        );
    }
    Ok(())
}
