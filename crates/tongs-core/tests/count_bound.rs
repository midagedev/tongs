#![cfg(test)]

use std::sync::Arc;

use tongs_core::clock::{Clock, FixedClock};
use tongs_core::compaction::{Line, Upkeep};
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{
    CancellationToken, CountRefusal, Counted, Engine as _, EngineId, ModelName,
};
use tongs_core::entry::{EngineEntry, EngineName};
use tongs_core::events::Event;
use tongs_core::facts::EngineFacts;
use tongs_core::ids::RandomIds;
use tongs_core::run::{
    COUNT_LIMIT, FixedTimer, Harness, HarnessConfig, Moved, Session, SessionSpec, Stop, Timer,
    Unrecorded, UserInput,
};
use tongs_core::store::{MemStore, Store};
use tongs_core::units::{Tokens, UnixMillis};
use tongs_fake::{CountRoute, FakeServer, Profile, Reply};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const COUNT: &str = "/v1/chat/completions/input_tokens";

type Seated = (FakeServer, OpenAi);

async fn seated(model: &str, route: CountRoute, replies: Vec<Reply>) -> Res<Seated> {
    let server = FakeServer::builder(Profile::Slot)
        .models([model])
        .count_route(route)
        .replies(replies)
        .start()
        .await?;
    let config = OpenAiConfig::new(Endpoint::parse(&server.url())?).model(ModelName::new(model));
    let engine = OpenAi::connect(config).await?;
    Ok((server, engine))
}

fn counts(server: &FakeServer) -> usize {
    server
        .requests()
        .iter()
        .filter(|request| request.path == COUNT)
        .count()
}

async fn moved_session(
    first: CountRoute,
    second: CountRoute,
) -> Res<(Harness, Session, FakeServer, FakeServer, EngineId, EngineId)> {
    let (server_a, engine_a) = seated(
        "m-one",
        first,
        vec![
            Reply::text("One."),
            Reply::text("Two."),
            Reply::text("Five."),
        ],
    )
    .await?;
    let (server_b, engine_b) = seated(
        "m-two",
        second,
        vec![Reply::text("Three."), Reply::text("Four.")],
    )
    .await?;
    let id_a = engine_a.id().clone();
    let id_b = engine_b.id().clone();
    let harness = Harness::new(
        HarnessConfig::new(
            Arc::new(MemStore::new()) as Arc<dyn Store>,
            Arc::new(RandomIds::new()?),
        )
        .engine(Arc::new(engine_a))
        .facts(id_a.clone(), EngineFacts::from_flags(None, None)?),
    )?;
    harness.adopt(Arc::new(engine_b), EngineFacts::default(), None);
    let session = harness.new_session(SessionSpec::new()).await?;
    let line = Line::new(Tokens::new(10_000), 60).ok_or("a line")?;
    session.set_upkeep(Upkeep::Armed(line))?;
    Ok((harness, session, server_a, server_b, id_a, id_b))
}

async fn ask(session: &Session, text: &str) -> Res<()> {
    let end = session
        .prompt(UserInput::typed(text), CancellationToken::new())
        .await?;
    assert_eq!(end.stop, Stop::EndTurn, "{text}");
    Ok(())
}

async fn move_to(session: &Session, engine: &EngineId) -> Res<()> {
    let on = EngineEntry {
        name: EngineName::Named("other".to_owned()),
        engine: engine.clone(),
    };
    assert_eq!(
        session.use_engine(&on, Unrecorded::Record).await?,
        Moved::Switched
    );
    Ok(())
}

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

#[tokio::test]
async fn an_engine_moved_to_after_one_without_the_count_route_is_counted_near_the_line() -> Res<()>
{
    let (_harness, session, without, with, id_without, id_with) =
        moved_session(CountRoute::Absent, CountRoute::InputTokens).await?;
    let mut events = session.events();
    let mut said = Vec::new();
    for (at, text) in ["one", "two", "three", "four", "five"]
        .into_iter()
        .enumerate()
    {
        if at == 2 {
            move_to(&session, &id_with).await?;
        }
        if at == 4 {
            move_to(&session, &id_without).await?;
        }
        ask(&session, text).await?;
        while let Some(event) = events.try_next() {
            if let Event::ContextCounted { counted } = event {
                said.push(counted);
            }
        }
    }
    assert_eq!(
        counts(&with),
        2,
        "the engine moved to has the route: each of its near-line turns is counted there"
    );
    assert_eq!(
        counts(&without),
        1,
        "the engine without the route was asked once, before the move, and not again after the move back"
    );
    assert_eq!(said.len(), 3, "one refusal, then two counts: {said:?}");
    assert_eq!(said[0], Counted::Refused(CountRefusal::Status(404)));
    assert!(
        said[1..]
            .iter()
            .all(|counted| matches!(counted, Counted::Tokens(_))),
        "{said:?}"
    );
    with.shutdown().await?;
    without.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_engine_moved_to_after_one_with_the_count_route_is_asked_once_and_no_more() -> Res<()> {
    let (_harness, session, with, without, id_with, id_without) =
        moved_session(CountRoute::InputTokens, CountRoute::Absent).await?;
    let mut events = session.events();
    let mut said = Vec::new();
    for (at, text) in ["one", "two", "three", "four", "five"]
        .into_iter()
        .enumerate()
    {
        if at == 2 {
            move_to(&session, &id_without).await?;
        }
        if at == 4 {
            move_to(&session, &id_with).await?;
        }
        ask(&session, text).await?;
        while let Some(event) = events.try_next() {
            if let Event::ContextCounted { counted } = event {
                said.push(counted);
            }
        }
    }
    assert_eq!(
        counts(&without),
        1,
        "the engine moved to has no route: it is asked once, at its first near-line turn, and no more"
    );
    assert_eq!(
        counts(&with),
        2,
        "the engine with the route counts each of its near-line turns, before the move and after the move back"
    );
    assert_eq!(said.len(), 3, "a count, one refusal, a count: {said:?}");
    assert_eq!(said[1], Counted::Refused(CountRefusal::Status(404)));
    with.shutdown().await?;
    without.shutdown().await?;
    Ok(())
}
