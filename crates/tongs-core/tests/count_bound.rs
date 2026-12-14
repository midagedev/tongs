#![cfg(test)]

use std::sync::Arc;

use tongs_core::clock::{Clock, FixedClock};
use tongs_core::compaction::{Line, Upkeep};
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, CountRefusal, Counted, Engine as _};
use tongs_core::events::Event;
use tongs_core::facts::EngineFacts;
use tongs_core::ids::RandomIds;
use tongs_core::run::{
    COUNT_LIMIT, FixedTimer, Harness, HarnessConfig, SessionSpec, Stop, Timer, UserInput,
};
use tongs_core::store::{MemStore, Store};
use tongs_core::units::{Tokens, UnixMillis};
use tongs_fake::{CountRoute, FakeServer, Profile, Reply};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

#[tokio::test]
async fn a_count_not_answered_in_time_is_estimated_for_that_turn_and_asked_again_on_the_next()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .count_route(CountRoute::Stall)
        .replies([
            Reply::text("One."),
            Reply::text("Two."),
            Reply::text("Three."),
        ])
        .start()
        .await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let id = engine.id().clone();
    let clock = Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000)));
    let timer = Arc::new(FixedTimer::new(Arc::clone(&clock)));
    let harness = Harness::new(
        HarnessConfig::new(
            Arc::new(MemStore::new()) as Arc<dyn Store>,
            Arc::new(RandomIds::new()?),
        )
        .clock(clock as Arc<dyn Clock>)
        .timer(Arc::clone(&timer) as Arc<dyn Timer>)
        .engine(Arc::new(engine))
        .facts(id, EngineFacts::from_flags(None, None)?),
    )?;
    let session = harness.new_session(SessionSpec::new()).await?;
    let line = Line::new(Tokens::new(10_000), 60).ok_or("a line")?;
    session.set_upkeep(Upkeep::Armed(line))?;
    let mut events = session.events();
    for text in ["one", "two", "three"] {
        let end = session
            .prompt(UserInput::typed(text), CancellationToken::new())
            .await?;
        assert_eq!(end.stop, Stop::EndTurn, "{text}");
    }
    let mut counted = Vec::new();
    while let Some(event) = events.try_next() {
        if let Event::ContextCounted { counted: said } = event {
            counted.push(said);
        }
    }
    server.shutdown().await?;
    let timed_out = Counted::Refused(CountRefusal::TimedOut {
        waited: COUNT_LIMIT,
    });
    assert_eq!(
        counted,
        [timed_out.clone(), timed_out],
        "the first turn has no earlier prompt to be near the line with; each of the next two was counted, and neither count came back"
    );
    assert_eq!(
        timer
            .slept()
            .into_iter()
            .filter(|slept| *slept == COUNT_LIMIT)
            .count(),
        2,
        "each count raced the bound once"
    );
    Ok(())
}
