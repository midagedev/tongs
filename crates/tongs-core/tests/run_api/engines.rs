#![cfg(test)]
//! A session moved onto another engine of its harness (`/model NAME` in the chat): the engine entry that records it,
//! the requests that follow it, a reopened session that continues there, and the refusals by name. The history one
//! engine made is sent to the next as the plain messages it is.

use serde_json::Value;
use tongs_core::engine::{CancellationToken, Engine, EngineId, ModelName};
use tongs_core::entry::{EngineEntry, EngineName, EntryBody};
use tongs_core::facts::EngineFacts;
use tongs_core::journal::Journal;
use tongs_core::run::{Moved, Session, SessionSpec, SwitchError, Unrecorded, UserInput};
use tongs_core::sight::{Declared, Route, Sight, SightSource};

use super::support::{Scripted, Step, engine_id, kinds, rig, within};

/// The second engine every test moves onto: another model on another backend.
fn other_id() -> EngineId {
    EngineId {
        backend: "other".into(),
        served_model: ModelName::new("m2"),
        fingerprint: "test2".into(),
    }
}

/// The `engine` entry that says the session is on `engine`, which the host calls `name`.
fn named(engine: &EngineId, name: &str) -> EngineEntry {
    EngineEntry {
        name: EngineName::Named(name.to_owned()),
        engine: engine.clone(),
    }
}

/// The request body's `model` and the roles of its messages.
fn shape(body: &[u8]) -> (String, Vec<String>) {
    let value: Value = serde_json::from_slice(body).expect("the request body is JSON");
    let model = value["model"].as_str().unwrap_or_default().to_owned();
    let roles = value["messages"]
        .as_array()
        .expect("the request has messages")
        .iter()
        .map(|message| message["role"].as_str().unwrap_or_default().to_owned())
        .collect();
    (model, roles)
}

/// `session` is asked `text`, and the turn ends.
async fn ask(session: &Session, text: &str) {
    session
        .prompt(UserInput::typed(text), CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_moved_session_sends_its_next_request_to_the_new_engine_and_a_reopen_continues_there() {
    let rig = rig().build(vec![Step::reply(&["First."]).reasoning(&["thinking"])]);
    let second = Scripted::serving(
        other_id(),
        vec![Step::reply(&["Second."]), Step::reply(&["Third."])],
    );
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let id = session.id();
    ask(&session, "one").await;

    // Not held yet: refused by name, nothing written.
    let before = rig.entries(id).await.len();
    let error = session
        .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
        .await
        .unwrap_err();
    assert!(
        matches!(error, SwitchError::UnknownEngine { .. }),
        "{error}"
    );
    assert!(error.to_string().starts_with("unknown_engine: "), "{error}");
    assert_eq!(rig.entries(id).await.len(), before, "nothing was written");

    rig.harness.adopt(
        second.clone() as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    assert_eq!(
        session
            .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
            .await
            .unwrap(),
        Moved::Switched
    );
    assert_eq!(
        session
            .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
            .await
            .unwrap(),
        Moved::Already,
        "a session already there writes nothing"
    );
    ask(&session, "two").await;

    assert_eq!(
        rig.engine.seen().len(),
        1,
        "the first engine saw one request"
    );
    assert_eq!(second.seen().len(), 1, "the second saw the next one");
    let (model, roles) = shape(&second.seen()[0].body);
    assert_eq!(
        model, "m2",
        "the request names the served model of the engine it goes to"
    );
    assert_eq!(
        roles,
        ["user", "assistant", "user"],
        "the history the first engine made is sent as plain messages: no engine-specific role or message"
    );
    assert!(
        String::from_utf8_lossy(&second.seen()[0].body)
            .contains(r#""reasoning_content":"thinking""#),
        "the reasoning the first engine sent is sent on by the session's wire rule (send, the default), whichever engine \
         wrote it: a move changes no rule"
    );
    let entries = rig.entries(id).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "assistant", "engine", "user", "assistant"],
        "the move is one side entry, between the turns it separates"
    );
    let tree = Journal::view(rig.store.as_ref(), id).await.unwrap();
    let moved = tree.engine_entry().expect("the move is recorded");
    assert_eq!(
        (&moved.name, &moved.engine),
        (&EngineName::Named("other".to_owned()), &other_id())
    );
    assert!(
        entries
            .iter()
            .any(|entry| matches!(&entry.body, EntryBody::Engine(_))),
        "an engine entry is in the journal"
    );

    // Reopened (the harness holds both, the second is the default): it continues on the engine it was left on.
    drop(session);
    let reopened = rig.harness.open_session(&id).await.unwrap();
    ask(&reopened, "three").await;
    assert_eq!(
        second.seen().len(),
        2,
        "the reopened session's request went to the second engine"
    );
    assert_eq!(rig.engine.seen().len(), 1);
    assert_eq!(
        engine_id(),
        rig.engine.id().clone(),
        "the first engine is the one the session was made on"
    );

    // The default moves only when the host says so: a session made before that runs on the first engine, one after on
    // the second; a default that is not held is refused by name.
    let unheld = EngineId {
        backend: "none".into(),
        served_model: ModelName::new("m3"),
        fingerprint: "test3".into(),
    };
    assert!(matches!(
        rig.harness.make_default(&unheld),
        Err(SwitchError::UnknownEngine { .. })
    ));
    drop(reopened);
    second.push(vec![Step::reply(&["Fourth."])]);
    rig.engine.push(vec![Step::reply(&["Fifth."])]);
    let before = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    ask(&before, "four").await;
    assert_eq!((rig.engine.seen().len(), second.seen().len()), (2, 2));
    rig.harness.make_default(&other_id()).unwrap();
    let after = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    ask(&after, "five").await;
    assert_eq!(
        (rig.engine.seen().len(), second.seen().len()),
        (2, 3),
        "the session made after make_default runs on the second engine"
    );
}

#[tokio::test]
async fn a_session_is_not_moved_while_a_run_is_on_and_nothing_changes() {
    let rig = rig().build(vec![Step::hang(&["Once upon"])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let second = Scripted::serving(other_id(), vec![]);
    rig.harness.adopt(
        second as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    let cancel = CancellationToken::new();
    let run = {
        let (session, cancel) = (session.clone(), cancel.clone());
        tokio::spawn(async move { session.prompt(UserInput::typed("a story"), cancel).await })
    };
    within(async {
        while rig.engine.live.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let error = session
        .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
        .await
        .unwrap_err();
    assert!(matches!(error, SwitchError::Busy { .. }), "{error}");
    cancel.cancel();
    let ended = within(run).await.unwrap();
    assert!(ended.is_ok(), "a cancelled run ends: {ended:?}");
    let kinds = kinds(&rig.entries(session.id()).await);
    assert!(
        !kinds.contains(&"engine"),
        "a refused move wrote nothing: {kinds:?}"
    );
}

#[tokio::test]
async fn a_session_that_holds_no_engine_entry_is_recorded_only_when_the_host_says_nothing_is_taken_as_started()
 {
    // A session made after the chat moved runs on the engine the chat holds as its default, and has no entry: the entry
    // is what a reopened session finds, so with `Record` it is written once, and a second ask names the same engine and
    // writes nothing.
    let rig = rig().build(vec![]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let id = session.id();
    let here = rig.engine.id().clone();
    assert_eq!(
        session
            .use_engine(&named(&here, "fast"), Unrecorded::Record)
            .await
            .unwrap(),
        Moved::Switched
    );
    assert_eq!(
        session
            .use_engine(&named(&here, "fast"), Unrecorded::Record)
            .await
            .unwrap(),
        Moved::Already
    );
    assert_eq!(kinds(&rig.entries(id).await), ["header", "engine"]);
    // The same engine under another name is a new record: the name is what the host reads back.
    assert_eq!(
        session
            .use_engine(&named(&here, "other"), Unrecorded::Record)
            .await
            .unwrap(),
        Moved::Switched
    );
    assert_eq!(
        kinds(&rig.entries(id).await),
        ["header", "engine", "engine"]
    );
    // A session with no entry that is taken as started writes nothing for the engine the host started on, however often
    // it is asked: a chat that never moved adds nothing to a journal it was not asked about.
    let plain = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    for _ in 0..2 {
        assert_eq!(
            plain
                .use_engine(&named(&here, "fast"), Unrecorded::AsStarted)
                .await
                .unwrap(),
            Moved::Already
        );
    }
    assert_eq!(kinds(&rig.entries(plain.id()).await), ["header"]);
}

#[tokio::test]
async fn an_entry_that_names_another_engine_is_corrected_whether_it_was_moved_or_started_as() {
    // The journal says `other`; the host runs the session on its own engine (as started). The next ask writes the entry
    // that says so, once: the journal always says which engine the session last ran on.
    let rig = rig().build(vec![]);
    let second = Scripted::serving(other_id(), vec![]);
    rig.harness.adopt(
        second as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let id = session.id();
    let here = rig.engine.id().clone();
    session
        .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
        .await
        .unwrap();
    let asked = EngineEntry {
        name: EngineName::Addressed,
        engine: here.clone(),
    };
    assert_eq!(
        session
            .use_engine(&asked, Unrecorded::AsStarted)
            .await
            .unwrap(),
        Moved::Switched,
        "an entry that names another engine is not what the host runs the session on"
    );
    assert_eq!(
        session
            .use_engine(&asked, Unrecorded::AsStarted)
            .await
            .unwrap(),
        Moved::Already,
        "and the correction is written once"
    );
    assert_eq!(
        kinds(&rig.entries(id).await),
        ["header", "engine", "engine"]
    );
    let tree = Journal::view(rig.store.as_ref(), id).await.unwrap();
    assert_eq!(
        tree.engine_entry(),
        Some(&asked),
        "the last entry is the correction"
    );
}

#[tokio::test]
async fn the_same_name_on_another_engine_id_is_a_different_entry() {
    // `n` served model m yesterday and serves m2 now: the name is the same and the engine is not, so the entry is
    // written (the journal records what served), and the session's requests go to the engine that serves now.
    let rig = rig().build(vec![]);
    let second = Scripted::serving(other_id(), vec![]);
    rig.harness.adopt(
        second as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let here = rig.engine.id().clone();
    session
        .use_engine(&named(&here, "n"), Unrecorded::Record)
        .await
        .unwrap();
    assert_eq!(
        session
            .use_engine(&named(&other_id(), "n"), Unrecorded::AsStarted)
            .await
            .unwrap(),
        Moved::Switched
    );
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "engine", "engine"]
    );
}

#[tokio::test]
async fn a_session_moved_and_left_without_a_turn_reopens_on_the_engine_it_was_moved_to() {
    // No request followed the move, so the journal's requests all name the first engine: only the `engine` entry says
    // where the session was left.
    let rig = rig().build(vec![Step::reply(&["First."])]);
    let second = Scripted::serving(other_id(), vec![Step::reply(&["Second."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let id = session.id();
    session
        .prompt(UserInput::typed("one"), CancellationToken::new())
        .await
        .unwrap();
    rig.harness.adopt(
        second.clone() as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    session
        .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
        .await
        .unwrap();
    drop(session);

    let reopened = rig.harness.open_session(&id).await.unwrap();
    reopened
        .prompt(UserInput::typed("two"), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (rig.engine.seen().len(), second.seen().len()),
        (1, 1),
        "the reopened session's turn went to the engine it was moved to, which no request of its journal names"
    );
}

#[tokio::test]
async fn a_session_moved_to_another_engine_takes_that_engines_sight_and_back_again() {
    // The first engine is configured to see; the second declares, at `/props`, that its server has no image encoder. A
    // session's sight is the engine's, decided when the session is on it: a move that left the first engine's sight
    // behind would send pictures to a server that cannot read them, and the converse would hide them from one that can.
    let rig = rig().vision(true).build(vec![]);
    let second = Scripted::serving(other_id(), vec![]);
    second.declare(Declared {
        vision: false,
        route: Route::Props,
    });
    rig.harness.adopt(
        second as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    assert!(
        session.sight().unwrap().sees().is_some(),
        "configured to see"
    );
    session
        .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
        .await
        .unwrap();
    assert_eq!(
        session.sight().unwrap(),
        Sight::Blind(SightSource::Declared {
            route: Route::Props
        }),
        "the second engine's declaration is the session's sight after the move"
    );
    session
        .use_engine(&named(rig.engine.id(), "first"), Unrecorded::Record)
        .await
        .unwrap();
    assert!(
        session.sight().unwrap().sees().is_some(),
        "and back on the first engine it is the configured one again"
    );
}

#[tokio::test]
async fn an_adopted_engine_has_the_configured_vision_it_was_adopted_with_and_a_new_connection_replaces_it()
 {
    // The configuration's word is per engine, and an engine connected after the harness was made brings its own: `false`
    // over a server that declares vision (the table's row 1), then the same server connected again with none.
    let rig = rig().build(vec![]);
    let declared = Declared {
        vision: true,
        route: Route::Props,
    };
    let second = Scripted::serving(other_id(), vec![]);
    second.declare(declared);
    rig.harness.adopt(
        second.clone() as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        Some(false),
    );
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session
        .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
        .await
        .unwrap();
    assert_eq!(
        session.sight().unwrap(),
        Sight::Blind(SightSource::Configured),
        "configured false wins over the declaration of vision"
    );
    rig.harness.adopt(
        second as std::sync::Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    let reopened = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    reopened
        .use_engine(&named(&other_id(), "other"), Unrecorded::Record)
        .await
        .unwrap();
    assert!(
        reopened.sight().unwrap().sees().is_some(),
        "a new connection with no word of the file's is decided by the declaration alone"
    );
}
