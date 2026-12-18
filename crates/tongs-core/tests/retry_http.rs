#![cfg(test)]

use std::sync::Arc;

use tongs_core::clock::{Clock, FixedClock};
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine as _};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::SeqIds;
use tongs_core::run::{
    FixedJitter, FixedTimer, Harness, HarnessConfig, Jitter, SessionSpec, Stop, Timer, UserInput,
};
use tongs_core::store::{MemStore, Store};
use tongs_core::units::{Millis, UnixMillis};
use tongs_fake::{ErrorCode, ErrorObject, FakeServer, Profile, Reply, StatusCode};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const BASE: u64 = 1_765_000_000_000;

fn rate() -> ErrorObject {
    ErrorObject::new("rate_limit_error", "slow down: too many requests")
}

fn refused(error: ErrorObject, retry_after_ms: Option<u64>) -> Reply {
    Reply::Error {
        status: StatusCode::TOO_MANY_REQUESTS,
        error,
        retry_after: retry_after_ms
            .map(|ms| tongs_fake::RetryAfter::from(std::time::Duration::from_millis(ms))),
    }
}

struct Rig {
    harness: Harness,
    timer: Arc<FixedTimer>,
    _server: FakeServer,
}

async fn rig(replies: Vec<Reply>) -> Res<Rig> {
    let server = FakeServer::builder(Profile::Plain)
        .replies(replies)
        .start()
        .await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let id = engine.id().clone();
    let clock = Arc::new(FixedClock::new(UnixMillis::new(BASE)));
    let timer = Arc::new(FixedTimer::new(Arc::clone(&clock)));
    let harness = Harness::new(
        HarnessConfig::new(
            Arc::new(MemStore::new()) as Arc<dyn Store>,
            Arc::new(SeqIds::new()),
        )
        .clock(Arc::clone(&clock) as Arc<dyn Clock>)
        .timer(Arc::clone(&timer) as Arc<dyn Timer>)
        .jitter(Arc::new(FixedJitter::middle()) as Arc<dyn Jitter>)
        .engine(Arc::new(engine))
        .facts(id, EngineFacts::from_flags(None, None)?),
    )?;
    Ok(Rig {
        harness,
        timer,
        _server: server,
    })
}

fn ms(values: &[u64]) -> Vec<Millis> {
    values.iter().copied().map(Millis::new).collect()
}

#[tokio::test]
async fn a_request_rate_429_waits_past_the_old_31_s_and_then_a_200_answers() -> Res<()> {
    let rig = rig(vec![
        refused(rate(), None),
        refused(rate(), None),
        refused(rate(), None),
        refused(rate(), None),
        refused(rate(), None),
        refused(rate(), None),
        Reply::text("Hello."),
    ])
    .await?;
    let session = rig.harness.new_session(SessionSpec::new()).await?;
    let end = session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await?;
    assert_eq!(end.stop, Stop::EndTurn);
    assert_eq!(
        rig.timer.slept(),
        ms(&[1_000, 2_000, 4_000, 8_000, 16_000, 30_000]),
        "the sixth retry waits the fixed 30 s step after the five waits"
    );
    Ok(())
}

// PIN(2026-12-19): each message is the line https://docs.z.ai/api-reference/api-code lists for the code with HTTP 429
// (read 2026-12-19), `{next_flush_time}` filled with a made-up time; no body of these was observed [u].
const ZAI_429: [(&str, &str, Ends); 10] = [
    (
        "1113",
        "Insufficient balance or no resource package. Please recharge.",
        Ends::Spent,
    ),
    (
        "1314",
        "Your enterprise package has expired. Please contact your enterprise administrator.",
        Ends::Spent,
    ),
    (
        "1308",
        "Usage limit reached for 5 hours. Your limit will reset at 2026-12-19 18:00:00",
        Ends::Resets,
    ),
    (
        "1310",
        "Weekly/Monthly Limit Exhausted. Your limit will reset at 2026-12-21 00:00:00",
        Ends::Resets,
    ),
    (
        "1316",
        "Usage limit reached for the past 5 hours. Insufficient balance for extra usage. Resets at 2026-12-19 18:00:00.",
        Ends::Resets,
    ),
    (
        "1317",
        "Usage limit reached for the past 7 days. Insufficient balance for extra usage. Resets at 2026-12-21 00:00:00.",
        Ends::Resets,
    ),
    (
        "1318",
        "Usage limit reached for the past 5 hours. Extra usage is not available due to monthly spend limit. Resets at \
         2026-12-19 18:00:00.",
        Ends::Resets,
    ),
    (
        "1319",
        "Usage limit reached for the past 7 days. Extra usage is not available due to monthly spend limit. Resets at \
         2026-12-21 00:00:00.",
        Ends::Resets,
    ),
    (
        "1320",
        "Usage limit reached for the past 5 hours. Extra usage is not available due to monthly spend limit. Resets at \
         2026-12-19 18:00:00.",
        Ends::Resets,
    ),
    (
        "1321",
        "Usage limit reached for the past 7 days. Extra usage is not available due to monthly spend limit. Resets at \
         2026-12-21 00:00:00.",
        Ends::Resets,
    ),
];

#[derive(Clone, Copy, Debug)]
enum Ends {
    Spent,
    Resets,
}

#[tokio::test]
async fn each_zai_429_that_retrying_cannot_help_ends_at_once_with_its_next_step() -> Res<()> {
    for (code, message, ends) in ZAI_429 {
        let rig = rig(vec![
            refused(
                ErrorObject::new("rate_limit_error", message)
                    .with_code(ErrorCode::Text(code.to_owned())),
                Some(0),
            ),
            Reply::text("never sent"),
        ])
        .await?;
        let session = rig.harness.new_session(SessionSpec::new()).await?;
        let error = session
            .prompt(UserInput::typed("Hi."), CancellationToken::new())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            error.starts_with("quota_spent: ") && error.contains(message),
            "{code}: its own name and the server's words, which hold any reset time: {error}"
        );
        let step = match ends {
            Ends::Spent => "renew or top up the plan",
            Ends::Resets => "run again after the time the server names",
        };
        assert!(
            error.contains(step) && !error.contains("wait a while"),
            "{code} ({ends:?}): its next step: {error}"
        );
        assert!(
            rig.timer.slept().is_empty(),
            "{code}: no wait: {:?}",
            rig.timer.slept()
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_quota_spent_429_body_ends_at_once_with_its_own_name() -> Res<()> {
    let expired = || {
        ErrorObject::new(
            "rate_limit_error",
            "Your GLM Coding Plan package has expired and is temporarily unavailable.",
        )
        .with_code(ErrorCode::Text("1309".to_owned()))
    };
    let rig = rig(vec![
        refused(expired(), None),
        refused(expired(), None),
        refused(expired(), None),
        refused(expired(), None),
        refused(expired(), None),
        refused(expired(), None),
    ])
    .await?;
    let session = rig.harness.new_session(SessionSpec::new()).await?;
    let error = session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(
        error.to_string().starts_with("quota_spent: "),
        "a spent quota has its own name: {error}"
    );
    assert!(
        !error.to_string().contains("wait a while"),
        "a spent quota does not say to wait: {error}"
    );
    assert!(
        rig.timer.slept().is_empty(),
        "no wait: {:?}",
        rig.timer.slept()
    );
    Ok(())
}

#[tokio::test]
async fn a_retry_after_on_a_later_429_is_honoured_within_the_cap_and_a_short_one_waits_the_step()
-> Res<()> {
    let rig = rig(vec![
        refused(rate(), None),
        refused(rate(), Some(1_000)),
        refused(rate(), None),
        refused(rate(), None),
        refused(rate(), None),
        refused(rate(), Some(1_000)),
        refused(rate(), Some(45_000)),
        Reply::text("Hello."),
    ])
    .await?;
    let session = rig.harness.new_session(SessionSpec::new()).await?;
    let end = session
        .prompt(UserInput::typed("Hi."), CancellationToken::new())
        .await?;
    assert_eq!(end.stop, Stop::EndTurn);
    assert_eq!(
        rig.timer.slept(),
        ms(&[1_000, 1_000, 4_000, 8_000, 16_000, 30_000, 45_000]),
        "a 1 s hint is kept as written in the first five and raised to the 30 s step after them; 45 s wins"
    );
    Ok(())
}
