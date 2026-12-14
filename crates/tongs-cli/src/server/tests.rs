use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use tokio::task::yield_now;
use tongs_core::clock::FixedClock;
use tongs_core::engine::openai::{Endpoint, OpenAiConfig};
use tongs_core::run::FixedTimer;
use tongs_core::units::UnixMillis;
use tongs_fake::{FakeServer, Page, Profile, pages};

use super::*;

const SLOTS: &str = "/slots";

fn aimed_at(fake: &FakeServer) -> (Aim, Transport) {
    let endpoint = Endpoint::parse(&fake.url()).unwrap();
    let aim = Aim::new(fake.url(), OpenAiConfig::new(endpoint));
    let transport = aim.config.status_transport().unwrap();
    (aim, transport)
}

fn asked(fake: &FakeServer, path: &str) -> usize {
    fake.requests()
        .iter()
        .filter(|request| request.path == path)
        .count()
}

fn asked_per_route(fake: &FakeServer) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for request in fake.requests() {
        *counts.entry(request.path).or_insert(0) += 1;
    }
    counts
}

async fn watched(fake: &FakeServer, readings: usize) -> (String, Vec<Millis>) {
    let (aim, transport) = aimed_at(fake);
    let timer = FixedTimer::new(Arc::new(FixedClock::new(UnixMillis::new(0))));
    let stop = async {
        while timer.slept().len() < readings {
            yield_now().await;
        }
        Exit::Interrupted
    };
    let shape = Shape {
        json: false,
        watch: NonZeroU64::new(2),
    };
    let mut out = Vec::new();
    let exit = watch(
        &aim,
        &transport,
        &shape,
        Stdout::Elsewhere,
        &mut out,
        &timer,
        stop,
    )
    .await
    .unwrap();
    assert_eq!(exit, Exit::Interrupted);
    (String::from_utf8(out).unwrap(), timer.slept())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_watch_every_two_seconds_prints_a_reading_then_waits_two_seconds_until_told_to_stop() {
    let fake = FakeServer::builder(Profile::Slot)
        .page(SLOTS, Page::json(pages::LLAMA_SLOTS_IDLE))
        .start()
        .await
        .unwrap();
    let (text, slept) = watched(&fake, 3).await;
    assert_eq!(slept, vec![Millis::new(2_000); 3]);
    let readings: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with("endpoint  "))
        .collect();
    assert_eq!(
        readings,
        vec![format!("endpoint  {}", fake.url()); 3],
        "three readings were printed:\n{text}"
    );
    fake.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn routes_that_said_404_are_not_asked_again_and_ollama_is_not_asked_when_props_answers() {
    let fake = FakeServer::builder(Profile::Slot)
        .page("/health", Page::json(pages::LLAMA_HEALTH))
        .page("/props", Page::json(pages::LLAMA_PROPS))
        .page(SLOTS, Page::json(pages::LLAMA_SLOTS_IDLE))
        .start()
        .await
        .unwrap();
    watched(&fake, 3).await;
    let expected: BTreeMap<String, usize> = [
        ("/cache", 1),
        ("/cache/files", 1),
        ("/health", 3),
        ("/metrics", 1),
        ("/props", 3),
        (SLOTS, 3),
    ]
    .into_iter()
    .map(|(path, count)| (path.to_owned(), count))
    .collect();
    assert_eq!(asked_per_route(&fake), expected);
    fake.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn without_props_the_version_is_the_probe_for_ollama_and_a_404_there_is_asked_once() {
    let fake = FakeServer::builder(Profile::Plain).start().await.unwrap();
    watched(&fake, 3).await;
    let expected: BTreeMap<String, usize> = [
        ("/api/version", 1),
        ("/cache", 1),
        ("/cache/files", 1),
        ("/health", 1),
        ("/metrics", 1),
        ("/props", 1),
        (SLOTS, 1),
    ]
    .into_iter()
    .map(|(path, count)| (path.to_owned(), count))
    .collect();
    assert_eq!(asked_per_route(&fake), expected);
    fake.shutdown().await.unwrap();

    let ollama = FakeServer::builder(Profile::Plain)
        .page("/api/version", Page::json(pages::OLLAMA_VERSION))
        .page("/api/ps", Page::json(pages::OLLAMA_PS))
        .start()
        .await
        .unwrap();
    watched(&ollama, 3).await;
    let counts = asked_per_route(&ollama);
    assert_eq!(
        (counts.get("/api/version"), counts.get("/api/ps")),
        (Some(&3), Some(&3)),
        "an Ollama that answers is read on every tick"
    );
    ollama.shutdown().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_slow_route_does_not_hold_back_the_others_and_an_interrupt_ends_the_reading_at_once() {
    let fake = FakeServer::builder(Profile::Slot)
        .page(SLOTS, Page::hold())
        .page("/metrics", Page::text(pages::LLAMA_METRICS))
        .page("/cache", Page::json(pages::BLOOMERY_CACHE))
        .page("/cache/files", Page::json(pages::BLOOMERY_CACHE_FILES))
        .start()
        .await
        .unwrap();
    let (aim, transport) = aimed_at(&fake);
    let timer = FixedTimer::new(Arc::new(FixedClock::new(UnixMillis::new(0))));
    let stop = async {
        while ["/health", SLOTS, "/metrics", "/cache", "/cache/files"]
            .iter()
            .any(|path| asked(&fake, path) == 0)
        {
            yield_now().await;
        }
        Exit::Interrupted
    };
    let shape = Shape {
        json: false,
        watch: None,
    };
    let mut out = Vec::new();
    let ended = tokio::time::timeout(
        Duration::from_secs(20),
        watch(
            &aim,
            &transport,
            &shape,
            Stdout::Elsewhere,
            &mut out,
            &timer,
            stop,
        ),
    )
    .await
    .expect("the reading was held back by the route that does not answer");
    assert_eq!(ended.unwrap(), Exit::Interrupted);
    assert_eq!(
        out,
        Vec::<u8>::new(),
        "an interrupted reading prints nothing"
    );
    assert_eq!(timer.slept(), Vec::<Millis>::new());
    fake.shutdown().await.unwrap();
}
