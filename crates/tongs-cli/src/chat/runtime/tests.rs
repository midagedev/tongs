use std::io;

use tokio::task::yield_now;

use super::*;
use crate::chat::term::given_back;

/// A runtime on this thread, as the chat's, to run `body` on.
fn on_one_thread<T>(body: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a current-thread runtime")
        .block_on(body)
}

/// A set holding a task that has panicked (the panic's message goes to the test's captured output) and one that
/// returned.
async fn a_set_with_a_panic() -> Tasks {
    let mut tasks = Tasks::new();
    tasks.spawn(async { Done::Listed(Ok(Listing::default())) });
    tasks.spawn(async { panic!("a task of the chat panicked") });
    // The tasks run on this thread when it yields, and a panic is caught where it happens, so their ends are in the
    // set once this returns.
    yield_now().await;
    tasks
}

fn is_task_panic(result: &Result<Exit, ChatError>) -> bool {
    matches!(result, Err(ChatError::Task(error)) if error.is_panic())
}

#[test]
fn the_refusal_of_a_write_after_a_panic_gives_way_to_the_panic_of_the_task_that_caused_it() {
    on_one_thread(async {
        let mut tasks = a_set_with_a_panic().await;
        let ended = first_cause(Err(ChatError::Terminal(given_back())), &mut tasks);
        assert!(
            is_task_panic(&ended),
            "the first cause is the task's panic, not the write it made impossible: {ended:?}"
        );
    });
}

#[test]
fn a_refusal_after_a_panic_with_no_task_to_blame_is_still_the_refusal() {
    on_one_thread(async {
        let mut tasks = Tasks::new();
        tasks.spawn(async { Done::Listed(Ok(Listing::default())) });
        yield_now().await;
        let ended = first_cause(Err(ChatError::Terminal(given_back())), &mut tasks);
        assert!(
            matches!(&ended, Err(error) if error.is_given_back()),
            "a panic on another thread has its message on the screen; the refusal names it: {ended:?}"
        );
    });
}

#[test]
fn an_error_of_the_terminal_itself_is_never_replaced_by_a_later_panic() {
    on_one_thread(async {
        let mut tasks = a_set_with_a_panic().await;
        let broken = io::Error::from(io::ErrorKind::BrokenPipe);
        let ended = first_cause(Err(ChatError::Terminal(broken)), &mut tasks);
        assert!(
            matches!(&ended, Err(ChatError::Terminal(error)) if error.kind() == io::ErrorKind::BrokenPipe),
            "a write that failed while the terminal was held came first: {ended:?}"
        );
        let input = first_cause(Err(ChatError::Input(io::Error::other("gone"))), &mut tasks);
        assert!(
            matches!(input, Err(ChatError::Input(_))),
            "and so does any other error: {input:?}"
        );
    });
}

#[test]
fn a_panic_is_not_a_given_back_refusal_and_a_refusal_is_one_only_by_its_own_type() {
    assert!(ChatError::Terminal(given_back()).is_given_back());
    assert!(
        !ChatError::Terminal(io::Error::other(
            "the terminal was given back after a panic"
        ))
        .is_given_back(),
        "the same words from another error are not the refusal"
    );
    assert!(!ChatError::Input(given_back()).is_given_back());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_saved_session_opens_only_as_an_admitted_one_with_its_replay_and_the_held_the_caller_decided()
 {
    use tongs_core::engine::CancellationToken;
    use tongs_core::run::{SessionSpec, UserInput};
    use tongs_core::store::Store as _;
    use tongs_fake::{FakeServer, Profile, Reply};

    use crate::chat::tests::journals::{Dir, harness, stored};

    // Written before the run: with the reuse fact `live-append:1` the tip of a one-turn session re-reads its answer, so the
    // picture is cold whether or not the engine still holds the session (a count above zero is cold under both); with
    // no reuse fact the core reports no count, and the picture is unknown under both. What the decision
    // (`engine_holds`) changes is the warm price only, which this journal never has: it is pinned where it is made,
    // by the controller's test of the opening action and `held_by_price`'s table. So each row is one reuse fact.
    //
    // The session under test is never locked before the open under test (`journals::stored`): the journal is written
    // by one harness in one directory, whose session is not reopened, and stored whole in a second directory that no
    // `Session` has locked.
    for (name, reuse, expected) in [
        ("open-cold", Some("live-append:1"), Held::Cold),
        ("open-unknown", None, Held::Unknown),
    ] {
        let fake = FakeServer::builder(Profile::Slot)
            .replies([Reply::text("First.")])
            .start()
            .await
            .unwrap();
        let written = Dir::new(&format!("{name}-written"));
        let (author, author_store, _engine) = harness(&written.0, &fake, reuse).await;
        let work = WorkFolder::new([written.0.join("work")]).unwrap();
        let made = author
            .new_session(SessionSpec::new().work(work.clone()))
            .await
            .unwrap();
        made.prompt(UserInput::typed("one"), CancellationToken::new())
            .await
            .unwrap();
        let id = made.id();
        let journal = author_store.read(&id).await.unwrap();

        let (_stored, reader, _store) =
            stored(&format!("{name}-stored"), &fake, reuse, id, &journal).await;
        let (opened, replay, held) = open(&reader, Admitted::anyway(id), work, true)
            .await
            .unwrap_or_else(|error| panic!("{name}: the open is refused: {error}"));
        assert_eq!(opened.id(), id, "{name}: the session the admission names");
        assert!(
            !replay.messages.is_empty(),
            "{name}: the transcript it replays holds the turn"
        );
        assert_eq!(held, expected, "{name}: the opening's picture");
    }
}
