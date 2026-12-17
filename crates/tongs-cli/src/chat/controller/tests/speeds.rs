use tongs_core::engine::CancellationToken;
use tongs_core::journal::Journal;
use tongs_core::run::{SessionSpec, UserInput};
use tongs_fake::{Answer, FakeServer, Profile, Reply};

use super::Rig;
use crate::chat::tests::journals::{Dir, harness};
use crate::speed::{card, ledger_of};

async fn live_and_reopened_agree(name: &str, thought: &str, counted: usize) {
    let dir = Dir::new(name);
    let nothing = Reply::Answer(Answer::text("").with_reasoning(thought));
    let fake = FakeServer::builder(Profile::Slot)
        .replies([nothing, Reply::text("Seen.")])
        .start()
        .await
        .unwrap();
    let (harness, store, _) = harness(&dir.0, &fake, None).await;
    let session = harness.new_session(SessionSpec::new()).await.unwrap();
    let mut events = session.events();
    session
        .prompt(UserInput::typed("hello"), CancellationToken::new())
        .await
        .unwrap();
    let mut rig = Rig::new();
    while let Some(event) = events.try_next() {
        rig.core(&event);
    }
    let live = &rig.chat.here.speeds;
    let reopened = ledger_of(&Journal::view(&*store, session.id()).await.unwrap().path());
    assert_eq!(live.requests().len(), counted, "{name}");
    assert_eq!(live.requests(), reopened.requests(), "{name}");
    assert_eq!(card(live), card(&reopened), "{name}: what /stats draws");
}

#[tokio::test(flavor = "multi_thread")]
async fn stats_count_a_kept_thought_live_as_they_do_in_a_reopened_chat_and_no_other_empty_answer() {
    live_and_reopened_agree("speeds-kept", &"a long plan; ".repeat(1_400), 2).await;
    live_and_reopened_agree("speeds-empty", "a long plan", 1).await;
}
