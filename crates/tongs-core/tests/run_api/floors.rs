#![cfg(test)]
//! Floors through the run beyond the M0 script (design §4.3): a prompt after a cancelled turn merges into the
//! cancelled list (L's list is read again from the journal), a template that drops past reasoning, and floors kept
//! per `EngineId`. Each runs straight and with a reopen before the request it checks.

use std::sync::Arc;

use tongs_core::engine::{CancellationToken, Engine, EngineId};
use tongs_core::entry::EntryBody;
use tongs_core::events::Event;
use tongs_core::facts::{
    Echo, EngineFacts, Fact, PastReasoning, PositiveTokens, ReuseModel, Tenancy,
};
use tongs_core::ids::RandomIds;
use tongs_core::outcome::Verdict;
use tongs_core::run::{Harness, HarnessConfig, Session, SessionSpec, UserInput};
use tongs_core::store::{MemStore, Store};
use tongs_core::units::Tokens;

use super::support::{Rig, Scripted, Step, cancel_after, drain, engine_id, rig};

async fn prompt(session: &Session, text: &str) -> Verdict {
    let end = session
        .prompt(UserInput::typed(text), CancellationToken::new())
        .await
        .unwrap();
    let EntryBody::Assistant(assistant) = &end.last.body else {
        panic!("an assistant entry last");
    };
    assistant.verdict.clone()
}

/// The session closed and opened again when `reopen`.
async fn maybe_reopen(rig: &Rig, session: Session, reopen: bool) -> Session {
    if !reopen {
        return session;
    }
    let id = session.id();
    drop(session);
    rig.harness.open_session(&id).await.unwrap()
}

fn met(floor: u64, cached: u64) -> Verdict {
    Verdict::Met {
        floor: Tokens::new(floor),
        cached: Tokens::new(cached),
    }
}

#[tokio::test]
async fn a_prompt_after_a_cancelled_turn_reads_the_cancelled_list_again() {
    for reopen in [false, true] {
        let rig = rig().reuse("live-append:1", Tenancy::Exclusive).build(vec![
            Step::reply(&["Red."]).usage(30, 0),
            Step::hang(&["The "]),
            Step::reply(&["Fine."]).usage(60, 30),
        ]);
        let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
        prompt(&session, "Name a colour.").await;
        cancel_after(&session, "Describe the sea.", 1).await;
        let session = maybe_reopen(&rig, session, reopen).await;
        // [u1] qualifies: a prefix of N and of the cancelled list [u1, a1, u2]. The cancelled list is now a prefix of N
        // too, but its request reported no counts, so it gives no estimate: the floor is still [u1]'s 30.
        assert_eq!(
            prompt(&session, "Shorter.").await,
            met(30, 30),
            "reopen {reopen}"
        );
        let seen = rig.engine.seen();
        // RE-PIN 2026-12-11: N's list was 3 messages, [u1, a1, u2 merged with u3]; the next message after
        // a stopped answer now carries what arrived, so it is [u1, a1, u2, the cut answer "The ", u3 with the note] = 5,
        // and the stopped list is its prefix. FAIL-first: the old pin read `left: (3, 5) right: (3, 3)` against the
        // carrying code. The verdict above did not move.
        assert_eq!((seen[1].messages, seen[2].messages), (3, 5));
        assert_ne!(seen[1].digest, seen[2].digest);
    }
}

#[tokio::test]
async fn a_template_that_drops_past_reasoning_backs_the_floor_from_before_it() {
    let slack = PositiveTokens::new(Tokens::new(1)).unwrap();
    // R1 = [q1] (30); R2 = [q1, a1 with reasoning, t1] (50), reasoning after its last user message; N = [.., a2, q2].
    for (past, floor) in [(PastReasoning::Rendered, 50), (PastReasoning::Dropped, 30)] {
        for reopen in [false, true] {
            let facts = EngineFacts {
                reuse: Some(Fact::configured(ReuseModel::LiveAppend { slack })),
                echo: Fact::configured(Echo {
                    short_by: Tokens::new(0),
                    past_reasoning: past,
                }),
                tenancy: Fact::configured(Tenancy::Exclusive),
                prefill: None,
                budget: None,
            };
            let rig = rig().facts(facts).build(vec![
                Step::reply(&[])
                    .reasoning(&["Read it first."])
                    .calls(&[("c1", "read")])
                    .usage(30, 0),
                Step::reply(&["Done."]).usage(50, 30),
                Step::reply(&["Sure."]).usage(80, 80),
            ]);
            let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
            assert_eq!(prompt(&session, "Fix it.").await, met(30, 30));
            let session = maybe_reopen(&rig, session, reopen).await;
            assert_eq!(
                prompt(&session, "Thanks.").await,
                met(floor, 80),
                "{past:?} reopen {reopen}"
            );
        }
    }
}

#[tokio::test]
async fn floors_use_only_requests_the_same_engine_answered() {
    let store: Arc<dyn Store> = Arc::new(MemStore::new());
    let harness = |engine: Arc<Scripted>, id: EngineId| {
        let facts =
            EngineFacts::from_flags(Some("live-append:1"), Some(Tenancy::Exclusive)).unwrap();
        Harness::new(
            HarnessConfig::new(Arc::clone(&store), Arc::new(RandomIds::new().unwrap()))
                .engine(engine as Arc<dyn Engine>)
                .facts(id, facts),
        )
        .unwrap()
    };
    let a = engine_id();
    let b = EngineId {
        fingerprint: "another".into(),
        ..engine_id()
    };
    let first = harness(
        Scripted::serving(a.clone(), vec![Step::reply(&["Red."]).usage(30, 0)]),
        a,
    );
    let session = first.new_session(SessionSpec::new()).await.unwrap();
    prompt(&session, "Name a colour.").await;
    let id = session.id();
    drop(session);

    // The same journal on a harness that serves another engine: its first request has no earlier one of its own.
    let second = harness(
        Scripted::serving(
            b.clone(),
            vec![
                Step::reply(&["Blue."]).usage(60, 30),
                Step::reply(&["Green."]).usage(90, 60),
            ],
        ),
        b.clone(),
    );
    let session = second.open_session(&id).await.unwrap();
    let mut events = session.events();
    assert_eq!(prompt(&session, "Another.").await, Verdict::NoFloor);
    assert_eq!(prompt(&session, "And one more.").await, met(60, 60));
    assert!(matches!(
        drain(&mut events).first(),
        Some(Event::RunStarted { engine, .. }) if *engine == b
    ));
}
