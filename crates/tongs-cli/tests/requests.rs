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

fn before_the_first_chat(server: &FakeServer) -> BTreeMap<String, usize> {
    let requests = server.requests();
    let first = requests
        .iter()
        .position(|request| request.path == CHAT)
        .unwrap_or(requests.len());
    counts(&requests[..first])
}

fn said(label: &str, counts: &BTreeMap<String, usize>) {
    let line: Vec<String> = counts
        .iter()
        .map(|(path, count)| format!("{path} x{count}"))
        .collect();
    eprintln!("REQUESTS {label}: {}", line.join(", "));
}

#[tokio::test]
async fn how_many_requests_each_command_sends_before_its_first_chat_request() -> Res<()> {
    for (style, builder) in [("llama", llama()), ("ollama", ollama())] {
        let fake = builder.replies([Reply::text("Done.")]).start().await?;
        let (ran, _) = tongs_in(&fake, "run", &["--no-tools", "--json"], &["say hi"]).await?;
        assert_eq!(ran.code, Some(0), "{style} run stderr: {}", ran.stderr);
        said(&format!("run on {style}"), &before_the_first_chat(&fake));
        fake.shutdown().await?;
    }
    for (style, builder) in [("llama", llama()), ("ollama", ollama())] {
        let fake = builder.replies([Reply::text("Done.")]).start().await?;
        let (_, _) = tongs_in(&fake, "doctor", &[], &[]).await?;
        said(&format!("doctor on {style}"), &counts(&fake.requests()));
        fake.shutdown().await?;
    }
    for (style, builder) in [("llama", llama()), ("ollama", ollama())] {
        let fake = builder.start().await?;
        let (ran, _) = tongs_in(&fake, "server", &[], &[]).await?;
        assert_eq!(ran.code, Some(0), "{style} server stderr: {}", ran.stderr);
        said(&format!("server on {style}"), &counts(&fake.requests()));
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
