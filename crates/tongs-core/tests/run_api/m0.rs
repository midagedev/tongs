#![cfg(test)]
//! The M0 script (design §15.3) through the run API, once per reuse model with the matching configured fact: the
//! five model turns are `no_floor`, `met`, `not_reported` (cancelled after three deltas), `met` (the resume, an exact
//! repeat) and `met`. Then its variants: the resume below its floor (`missed` exclusive, `unknown` shared, `displaced`
//! named), no fact (`no_floor` wherever counts came), and a reopen mid-script that gives the same verdicts.

use tongs_core::engine::CancellationToken;
use tongs_core::events::Event;
use tongs_core::facts::Tenancy;
use tongs_core::run::{Session, SessionSpec, UserInput};
use tongs_core::units::Tokens;

use super::support::{Rig, RigBuilder, Step, cancel_after, drain, event_verdicts, rig, verdicts};

const SYSTEM: &str = "You are terse. Answer in one sentence.";

/// The script's engine side: one step a model turn. `resume_cached` is what the engine reports reused on the resume.
fn steps(resume_cached: u64, cache_refused: Option<&'static str>) -> Vec<Step> {
    let mut resume = Step::reply(&["The sea is wide, deep and cold."]).usage(77, resume_cached);
    if let Some(why) = cache_refused {
        resume = resume.cache_refused(why);
    }
    vec![
        Step::reply(&["Red."]).usage(30, 0),
        Step::reply(&["Blue."]).usage(52, 40),
        Step::hang(&["The ", "sea ", "is ", "wide"]),
        resume,
        Step::reply(&["You are welcome."]).usage(97, 89),
    ]
}

async fn prompt(session: &Session, text: &str) {
    session
        .prompt(UserInput::typed(text), CancellationToken::new())
        .await
        .unwrap();
}

/// The script, with the session closed and opened again before the `resume` line when `reopen`; returns the rig and
/// every turn's verdict as the events give them.
async fn script(builder: RigBuilder, steps: Vec<Step>, reopen: bool) -> (Rig, Vec<Event>) {
    let rig = builder.build(steps);
    let mut session = rig
        .harness
        .new_session(
            SessionSpec::new()
                .system(SYSTEM)
                .max_tokens(Tokens::new(64)),
        )
        .await
        .unwrap();
    let mut events = session.events();
    prompt(&session, "Name one primary colour.").await;
    prompt(&session, "Name a second one.").await;
    cancel_after(&session, "Describe the sea in three sentences.", 3).await;
    let mut all = drain(&mut events);
    if reopen {
        let id = session.id();
        drop(session);
        session = rig.harness.open_session(&id).await.unwrap();
        events = session.events();
    }
    session.resume_run(CancellationToken::new()).await.unwrap();
    prompt(&session, "Thank you.").await;
    all.extend(drain(&mut events));
    (rig, all)
}

fn floors(events: &[Event]) -> Vec<Option<u64>> {
    events
        .iter()
        .filter_map(|event| {
            if let Event::TurnEnded { verdict, .. } = event {
                Some(verdict.floor().map(Tokens::get))
            } else {
                None
            }
        })
        .collect()
}

#[tokio::test]
async fn the_m0_script_is_no_floor_met_not_reported_met_met_under_every_model() {
    let models: [(&str, [u64; 3]); 6] = [
        ("live-append:4", [30, 73, 77]),
        ("live-append:1", [30, 76, 77]),
        ("message-starts", [30, 76, 77]),
        ("doubling:8", [16, 64, 64]),
        ("whole", [30, 0, 77]),
        ("granular:16:8", [24, 72, 72]),
    ];
    for (model, [second, resume, last]) in models {
        let (rig, events) =
            script(rig().reuse(model, Tenancy::Shared), steps(76, None), false).await;
        assert_eq!(
            event_verdicts(&events),
            ["no_floor", "met", "not_reported", "met", "met"],
            "{model}"
        );
        assert_eq!(
            floors(&events),
            [None, Some(second), None, Some(resume), Some(last)],
            "{model}"
        );
        // The resume sent the cancelled list again, byte for byte.
        let seen = rig.engine.seen();
        assert_eq!(seen.len(), 5);
        assert_eq!(seen[3].digest, seen[2].digest, "{model}");
        assert_eq!(seen[2].messages, 6);
        assert_eq!(seen[4].messages, 8);
    }
}

#[tokio::test]
async fn the_journal_keeps_the_verdicts_the_events_gave() {
    let (rig, _) = script(
        rig().reuse("live-append:4", Tenancy::Shared),
        steps(76, None),
        false,
    )
    .await;
    let ids = rig.store.list().await.unwrap();
    let entries = rig.entries(ids[0]).await;
    assert_eq!(verdicts(&entries), ["no_floor", "met", "met", "met"]);
}

#[tokio::test]
async fn the_resume_below_its_floor_is_missed_unknown_or_displaced() {
    let cases = [
        (Tenancy::Exclusive, None, "missed"),
        (Tenancy::Shared, None, "unknown"),
        (
            Tenancy::Exclusive,
            Some("evicted by another slot"),
            "displaced",
        ),
    ];
    for (tenancy, why, name) in cases {
        let (_, events) = script(rig().reuse("live-append:1", tenancy), steps(0, why), false).await;
        assert_eq!(
            event_verdicts(&events),
            ["no_floor", "met", "not_reported", name, "met"],
            "{tenancy:?}"
        );
    }
}

#[tokio::test]
async fn without_a_fact_every_turn_with_counts_is_no_floor() {
    let (_, events) = script(rig(), steps(76, None), false).await;
    assert_eq!(
        event_verdicts(&events),
        [
            "no_floor",
            "no_floor",
            "not_reported",
            "no_floor",
            "no_floor"
        ]
    );
}

#[tokio::test]
async fn a_reopen_mid_script_gives_the_same_verdicts_and_requests() {
    for model in ["live-append:4", "whole", "doubling:8"] {
        let (straight, on) =
            script(rig().reuse(model, Tenancy::Shared), steps(76, None), false).await;
        let (reopened, again) =
            script(rig().reuse(model, Tenancy::Shared), steps(76, None), true).await;
        assert_eq!(event_verdicts(&on), event_verdicts(&again), "{model}");
        assert_eq!(floors(&on), floors(&again), "{model}");
        assert_eq!(straight.engine.seen(), reopened.engine.seen(), "{model}");
    }
}
