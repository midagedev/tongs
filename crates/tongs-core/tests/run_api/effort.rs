#![cfg(test)]
//! `reasoning_effort`, a request field a host may set (design §3.4): a session that sets none sends the request every
//! earlier build sent; one that sets it sends it in every request, records it in each `assistant` entry's request
//! fields, and a reopened session goes on with the one its last request was sent with until the host says another.

use tongs_core::engine::CancellationToken;
use tongs_core::run::{Session, SessionSpec, UserInput};
use tongs_core::wire::{Reasoning, ReasoningEffort, Thinking};

use super::support::{Rig, Step, rig};

async fn ask(session: &Session, text: &str) {
    session
        .prompt(UserInput::typed(text), CancellationToken::new())
        .await
        .unwrap();
}

/// The reasoning fields each request the engine saw carried, in order: the `reasoning_effort` word, or `thinking:` and the
/// switch's `type`.
fn efforts(rig: &Rig) -> Vec<Option<String>> {
    rig.engine
        .seen()
        .iter()
        .map(|seen| {
            let body: serde_json::Value = serde_json::from_slice(&seen.body).unwrap();
            body.get("reasoning_effort")
                .map(|value| value.as_str().unwrap().to_owned())
                .or_else(|| {
                    body.get("thinking")
                        .map(|value| format!("thinking:{}", value["type"].as_str().unwrap()))
                })
        })
        .collect()
}

#[tokio::test]
async fn a_session_with_no_effort_sends_none_and_one_with_it_sends_it_and_a_reopen_carries_it_until_changed()
 {
    let steps = || (0..4).map(|_| Step::reply(&["ok."]).usage(10, 0)).collect();
    let plain = rig().build(steps());
    let session = plain.harness.new_session(SessionSpec::new()).await.unwrap();
    ask(&session, "one").await;
    assert_eq!(
        efforts(&plain),
        [None],
        "no effort asked: the request has no such field"
    );

    let asked = rig().build(steps());
    let session = asked
        .harness
        .new_session(SessionSpec::new().reasoning(Reasoning {
            effort: Some(ReasoningEffort::High),
            thinking: None,
            budget: None,
            budget_field: None,
        }))
        .await
        .unwrap();
    ask(&session, "one").await;
    session
        .set_reasoning(Reasoning {
            effort: Some(ReasoningEffort::Low),
            thinking: None,
            budget: None,
            budget_field: None,
        })
        .unwrap();
    ask(&session, "two").await;
    let id = session.id();
    drop(session);
    let session = asked.harness.open_session(&id).await.unwrap();
    ask(&session, "three").await;
    session
        .set_reasoning(Reasoning {
            effort: None,
            thinking: Some(Thinking::Disabled),
            budget: None,
            budget_field: None,
        })
        .unwrap();
    ask(&session, "four").await;
    assert_eq!(
        efforts(&asked),
        [
            Some("high".to_owned()),
            Some("low".to_owned()),
            Some("low".to_owned()),
            Some("thinking:disabled".to_owned())
        ],
        "the session's own, the host's next, the reopen's carried one, then the switch"
    );
}
