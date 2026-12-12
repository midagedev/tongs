#![cfg(test)]
//! The run on stored facts (design §4.2, §6.3, M1): a session reads its engine's facts from the fact store under the
//! configured ones, its floors and verdicts follow them, and with a prefill rate the first-token limit is live.

use std::sync::Arc;

use tongs_core::engine::{CancellationToken, EngineError};
use tongs_core::entry::FactSource;
use tongs_core::events::{Event, Wait};
use tongs_core::facts::{EngineFacts, Fact, PrefillRate, Tenancy};
use tongs_core::outcome::Verdict;
use tongs_core::run::{RunError, SessionSpec, UserInput};
use tongs_core::store::{FactStore, MemStore};
use tongs_core::units::{Millis, Tokens};

use super::support::{Step, drain, engine_id, rig, within};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

/// Facts a probe recorded: live-append:1, exclusive, and `rate` tokens a second when given.
fn probed(rate: Option<u64>) -> EngineFacts {
    let mut facts =
        EngineFacts::from_flags(Some("live-append:1"), Some(Tenancy::Exclusive)).unwrap();
    let probe = FactSource::Probed {
        requests: 4,
        server_version: "test".into(),
    };
    if let Some(reuse) = facts.reuse.as_mut() {
        reuse.source = probe.clone();
    }
    facts.prefill = rate.map(|rate| Fact {
        value: PrefillRate::per_second(Tokens::new(rate)).unwrap(),
        source: probe,
    });
    facts
}

#[tokio::test]
async fn a_session_reads_its_engines_stored_facts_for_its_floors() {
    let store = Arc::new(MemStore::new());
    store
        .write_facts(&engine_id(), &probed(None))
        .await
        .unwrap();
    let rig = rig().fact_store(Arc::clone(&store) as _).build(vec![
        Step::reply(&["A1."]).usage(30, 0),
        Step::reply(&["A2."]).usage(50, 30),
    ]);
    assert_eq!(
        rig.harness.facts(&engine_id()).await.unwrap(),
        probed(None),
        "no configured facts: the store's"
    );
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    session
        .prompt(typed("q1"), CancellationToken::new())
        .await
        .unwrap();
    session
        .prompt(typed("q2"), CancellationToken::new())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    let tongs_core::entry::EntryBody::Assistant(second) = &entries[4].body else {
        panic!("the second answer");
    };
    assert_eq!(
        second.verdict,
        Verdict::Met {
            floor: Tokens::new(30),
            cached: Tokens::new(30)
        },
        "the stored reuse fact backs the second request's floor: the first request's 30 tokens"
    );

    let configured = rig_with_whole(Arc::clone(&store)).await;
    assert_eq!(
        configured.reuse.map(|fact| fact.value.to_string()),
        Some("whole".to_owned()),
        "a configured reuse fact wins over the stored one"
    );
    assert_eq!(
        configured.tenancy.value,
        Tenancy::Exclusive,
        "and the stored tenancy fills the default"
    );
}

/// The facts a harness configured with `--reuse whole` (and no tenancy) reads over `store`.
async fn rig_with_whole(store: Arc<MemStore>) -> EngineFacts {
    let rig = rig()
        .fact_store(store as _)
        .facts(EngineFacts::from_flags(Some("whole"), None).unwrap())
        .build(vec![]);
    rig.harness.facts(&engine_id()).await.unwrap()
}

#[tokio::test]
async fn with_a_prefill_rate_the_first_token_limit_is_live() {
    let store = Arc::new(MemStore::new());
    store
        .write_facts(&engine_id(), &probed(Some(100)))
        .await
        .unwrap();
    let rig = rig()
        .fact_store(Arc::clone(&store) as _)
        .build(vec![Step::reply(&["Hi."]), Step::hang(&[])]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    let mut events = session.events();
    session
        .prompt(typed("Hello."), CancellationToken::new())
        .await
        .unwrap();
    let limits: Vec<Option<Millis>> = drain(&mut events)
        .iter()
        .filter_map(|event| {
            if let Event::Waiting {
                wait:
                    Wait::RequestSent {
                        first_token_limit, ..
                    },
                ..
            } = event
            {
                Some(*first_token_limit)
            } else {
                None
            }
        })
        .collect();
    let [Some(limit)] = limits.as_slice() else {
        panic!("one request with a limit, not {limits:?}");
    };
    assert!(
        *limit > Millis::new(30_000),
        "30 s plus the request read cold at 100 tokens a second: {limit}"
    );
    assert_eq!(
        rig.timer.slept(),
        [*limit],
        "the run waited at most the limit it announced"
    );
    assert_eq!(
        rig.engine.dropped.load(std::sync::atomic::Ordering::SeqCst),
        0,
        "a first delta before the limit lets the answer finish, however long it streams"
    );

    // Guarded: a limit that never fires fails here instead of hanging.
    let failed = within(session.prompt(typed("And?"), CancellationToken::new())).await;
    let Err(RunError::Engine(EngineError::FirstTokenTimeout { waited })) = &failed else {
        panic!("no first delta within the limit ends the run first_token_timeout, not {failed:?}");
    };
    assert!(
        *waited > *limit,
        "the second request is longer, so its limit is: {waited} after {limit}"
    );
    assert_eq!(
        rig.engine.dropped.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the engine call was dropped: its connection closed"
    );
}

/// The first-token limit the first request announces, with a prefill rate of `rate` tokens a second stored.
async fn first_limit(rate: u64) -> Millis {
    let store = Arc::new(MemStore::new());
    store
        .write_facts(&engine_id(), &probed(Some(rate)))
        .await
        .unwrap();
    let rig = rig()
        .fact_store(store as _)
        .build(vec![Step::reply(&["Hi."])]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    let mut events = session.events();
    session
        .prompt(typed("Hello."), CancellationToken::new())
        .await
        .unwrap();
    drain(&mut events)
        .iter()
        .find_map(|event| {
            if let Event::Waiting {
                wait:
                    Wait::RequestSent {
                        first_token_limit, ..
                    },
                ..
            } = event
            {
                *first_token_limit
            } else {
                None
            }
        })
        .unwrap()
}

#[tokio::test]
async fn the_first_token_limit_is_30_s_plus_the_request_read_cold_at_the_rate() {
    let (slow, fast) = (first_limit(100).await, first_limit(200).await);
    let base = 30_000;
    assert!(fast.get() > base, "the request takes time to read: {fast}");
    assert_eq!(
        slow.get() - base,
        2 * (fast.get() - base),
        "half the rate, twice the read: {slow} against {fast}"
    );
}

/// The first-token limit the first request announces when it carries `prompt` and the engine's stored facts are `facts`.
async fn limit_of(facts: &EngineFacts, prompt: &str) -> Millis {
    let store = Arc::new(MemStore::new());
    store.write_facts(&engine_id(), facts).await.unwrap();
    let rig = rig()
        .fact_store(store as _)
        .build(vec![Step::reply(&["Hi."])]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    let mut events = session.events();
    session
        .prompt(typed(prompt), CancellationToken::new())
        .await
        .unwrap();
    drain(&mut events)
        .iter()
        .find_map(|event| {
            if let Event::Waiting {
                wait:
                    Wait::RequestSent {
                        first_token_limit, ..
                    },
                ..
            } = event
            {
                *first_token_limit
            } else {
                None
            }
        })
        .unwrap()
}

#[tokio::test]
async fn a_limit_from_a_probed_rate_does_not_cut_off_a_60k_token_prompt_on_an_engine_three_times_slower()
 {
    // A probe read a short prompt at 909 tokens a second. The engine reads a 60,000 token prompt at a third of that:
    // 303 tokens a second, so 60,000 tokens take 198,020 ms to read, and the first token comes after that. A token is
    // at least a byte, so the request of 60,000 tokens is at least 60,000 bytes long: the prompt below has that many
    // bytes, and the limit, which counts bytes for tokens, cannot be larger for a request with fewer tokens.
    let prompt = "x".repeat(60_000);
    let probed_rate = 909;
    let slow = PrefillRate::per_second(Tokens::new(probed_rate / 3)).unwrap();
    let first_token_at = FIRST_TOKEN_BASE_MS + slow.time(Tokens::new(60_000)).get();
    let limit = limit_of(&probed(Some(probed_rate)), &prompt).await;
    assert!(
        limit.get() > first_token_at,
        "a first token 30 s after a read of 198,020 ms is inside the limit: {limit} against {first_token_at} ms"
    );
    // With the limit as the rate alone gives it (the same facts as a configured rate), the same engine is cut off, which
    // is what the probed rate's margin prevents.
    let mut configured = probed(Some(probed_rate));
    if let Some(rate) = configured.prefill.as_mut() {
        rate.source = FactSource::Configured;
    }
    let bare = limit_of(&configured, &prompt).await;
    assert!(
        bare.get() < first_token_at,
        "a rate somebody configured as the slowest is not given the margin: {bare} against {first_token_at} ms"
    );
    // The margin is the whole difference: the read time, 4 times, over the same 30 s.
    assert_eq!(
        limit.get() - FIRST_TOKEN_BASE_MS,
        4 * (bare.get() - FIRST_TOKEN_BASE_MS),
        "{limit} for the probed rate, {bare} for the configured one"
    );
}

/// Design §6.3's 30 s, which the limit adds to the time to read the request.
const FIRST_TOKEN_BASE_MS: u64 = 30_000;

#[tokio::test]
async fn recorded_facts_are_read_back_and_a_harness_without_a_store_refuses_by_name() {
    let kept = rig()
        .fact_store(Arc::new(MemStore::new()) as _)
        .build(vec![]);
    kept.harness
        .record_facts(&engine_id(), &probed(Some(460)))
        .await
        .unwrap();
    assert_eq!(
        kept.harness.facts(&engine_id()).await.unwrap(),
        probed(Some(460)),
        "what a probe records, the next session reads"
    );
    let bare = rig().build(vec![]);
    let error = bare
        .harness
        .record_facts(&engine_id(), &probed(None))
        .await
        .unwrap_err();
    assert!(
        error.to_string().starts_with("no_fact_store: ") && error.to_string().contains(" — "),
        "{error}"
    );
}
