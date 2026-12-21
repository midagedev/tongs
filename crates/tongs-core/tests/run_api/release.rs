#![cfg(test)]

use std::time::Duration;

use tongs_core::engine::{CancellationToken, ReleaseError};
use tongs_core::entry::{EntryBody, HeadName};
use tongs_core::run::{SessionSpec, UserInput};

use super::support::{Step, rig};

const BOUND: Duration = Duration::from_secs(2);

fn keys_in(bodies: &[Vec<u8>]) -> Vec<Option<String>> {
    bodies
        .iter()
        .map(|body| {
            let value: serde_json::Value = serde_json::from_slice(body).unwrap();
            value["cache_key"].as_str().map(str::to_owned)
        })
        .collect()
}

#[tokio::test]
async fn every_request_to_an_engine_that_releases_carries_one_key_and_a_reopen_or_a_branch_sends_the_same()
 {
    let rig = rig().build(vec![Step::reply(&["One."]), Step::reply(&["Two."])]);
    rig.engine.release_on();
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let id = session.id();
    session
        .prompt(
            UserInput::typed("first".to_owned()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    session
        .prompt(
            UserInput::typed("second".to_owned()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    drop(session);
    rig.engine.push(vec![Step::reply(&["Three."])]);
    let session = rig.harness.open_session(&id).await.unwrap();
    session
        .prompt(
            UserInput::typed("third".to_owned()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let first_question = rig
        .entries(id)
        .await
        .iter()
        .find(|entry| matches!(entry.body, EntryBody::User(_)))
        .unwrap()
        .id;
    session
        .branch(first_question, HeadName::new("other").unwrap())
        .await
        .unwrap();
    rig.engine.push(vec![Step::reply(&["Again."])]);
    session.resume_run(CancellationToken::new()).await.unwrap();
    let bodies: Vec<_> = rig
        .engine
        .seen()
        .into_iter()
        .map(|seen| seen.body)
        .collect();
    let keys = keys_in(&bodies);
    assert_eq!(
        keys.len(),
        4,
        "two, one after the reopen, one on the other branch"
    );
    let key = keys[0].clone().expect("the first request carries a key");
    assert_eq!(key.len(), 32, "{key}");
    assert!(
        keys.iter()
            .all(|each| each.as_deref() == Some(key.as_str())),
        "one key for the session, across the reopen and the branch: {keys:?}"
    );
    assert_ne!(key, id.to_string(), "the key is not the session id");

    session.release_cache(BOUND).await.unwrap();
    let released: Vec<String> = rig
        .engine
        .released()
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(
        released,
        [key],
        "the release names the key the requests carried"
    );

    let other = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    other.release_cache(BOUND).await.unwrap();
    assert_ne!(
        rig.engine.released()[1],
        rig.engine.released()[0],
        "another session, another key"
    );
}

#[tokio::test]
async fn an_engine_that_does_not_release_gets_no_key_and_no_release() {
    let rig = rig().build(vec![Step::reply(&["One."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session
        .prompt(
            UserInput::typed("first".to_owned()),
            CancellationToken::new(),
        )
        .await
        .unwrap();
    let bodies: Vec<_> = rig
        .engine
        .seen()
        .into_iter()
        .map(|seen| seen.body)
        .collect();
    assert_eq!(keys_in(&bodies), [None]);
    assert!(
        !String::from_utf8_lossy(&bodies[0]).contains("cache_key"),
        "not a byte of it"
    );
    assert_eq!(
        session.release_cache(BOUND).await,
        Err(ReleaseError::NotOffered)
    );
    assert!(rig.engine.released().is_empty());
}

#[tokio::test]
async fn a_release_is_never_sent_during_a_turn() {
    let rig = rig().build(vec![Step::hang(&["The "])]);
    rig.engine.release_on();
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let cancel = CancellationToken::new();
    let turn = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move {
            session
                .prompt(UserInput::typed("talk".to_owned()), cancel)
                .await
        }
    });
    while rig.engine.seen().is_empty() {
        tokio::task::yield_now().await;
    }
    assert_eq!(session.release_cache(BOUND).await, Err(ReleaseError::Busy));
    assert!(rig.engine.released().is_empty());
    cancel.cancel();
    turn.await.unwrap().unwrap();
    session.release_cache(BOUND).await.unwrap();
    assert_eq!(rig.engine.released().len(), 1, "after the turn it is sent");
}
