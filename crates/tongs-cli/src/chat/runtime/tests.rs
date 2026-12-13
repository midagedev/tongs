use std::io;

use tokio::task::yield_now;

use super::*;
use crate::chat::term::given_back;
use crate::mcp::Off;

/// The owner of a chat started with `--no-mcp`: these tests open sessions that list no MCP tool.
fn no_servers() -> Servers {
    Servers::off(Off::NoMcp)
}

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
    use tongs_core::run::{Price, SessionSpec, UserInput};
    use tongs_core::store::Store as _;
    use tongs_fake::{FakeServer, Profile, Reply};

    use crate::chat::tests::journals::{Dir, harness, stored};

    // Written before the run: with no reuse fact the core reports no count, and the picture is unknown under both. What
    // the decision (`engine_holds`) changes is pinned where it is made, by the controller's test of the opening action
    // and `held_by_price`'s table. So each row is one reuse fact.
    // RE-PIN 2026-12-11: with the reuse fact `live-append:1` the tip of a one-turn session is priced
    // `floor 8, reread 10` on the slot fake (the next prompt is 18 tokens: no system text, no tools), and the picture is
    // cold by the word's rule, `kept >= reread` (8 is under 10): more than half of this prompt is read again. On main it
    // was cold for another reason (any count above zero was); under `kept > 0`, tried first in this round, it read Warm.
    // FAIL-first: that Warm pin read `left: Cold` against the rule. The numbers are asserted below, so a move of the
    // fake's counts moves this pin by a failure and not by chance. This call passes `engine_holds` true; the table pins
    // false.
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
        let (opened, replay, held) =
            open(&reader, &no_servers(), Admitted::anyway(id, &work), true)
                .await
                .unwrap_or_else(|error| panic!("{name}: the open is refused: {error}"));
        assert_eq!(opened.id(), id, "{name}: the session the admission names");
        assert!(
            !replay.messages.is_empty(),
            "{name}: the transcript it replays holds the turn"
        );
        assert_eq!(held, expected, "{name}: the opening's picture");
        if reuse.is_some() {
            let tree = opened.tree().unwrap();
            let tip = tree.tree().head(tree.active()).unwrap();
            match opened.price(tip).unwrap() {
                Some(Price::Floor { floor, reread, .. }) => assert_eq!(
                    (floor.get(), reread.get()),
                    (8, 10),
                    "{name}: what the engine keeps and what it may read again"
                ),
                other => panic!("{name}: a floor was expected, not {other:?}"),
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tree_read_that_has_not_run_holds_no_lock_on_the_session_it_was_read_from() {
    use tongs_core::engine::CancellationToken;
    use tongs_core::run::SessionSpec;
    use tongs_core::store::MemStore;
    use tongs_fake::{FakeServer, Profile, Reply};

    use crate::chat::tests::journals::harness_over;

    // The chat leaves a session for another and comes back to it (Ctrl-O, A to B to A). The read the chat's refresh
    // started on A is a closure the blocking pool has not run: here the test holds it, which is the gate, and runs it
    // after the second open. The store is a `MemStore`, whose lock is the handles alive and no descriptor: a read that
    // kept a handle would be refused as locked at once, and no process another test starts can do that to this one.
    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("First.")])
        .start()
        .await
        .unwrap();
    let (harness, _engine) =
        harness_over(Arc::new(MemStore::new()), &fake, Some("live-append:1")).await;
    let work = WorkFolder::none();
    let made = harness
        .new_session(SessionSpec::new().work(work.clone()))
        .await
        .unwrap();
    made.prompt(UserInput::typed("one"), CancellationToken::new())
        .await
        .unwrap();
    let id = made.id();
    let unfinished = tree_read(&made, None, true, true).expect("a session with no run on is read");
    drop(made);
    let (again, _replay, _held) = open(
        &harness,
        &no_servers(),
        Admitted::anyway(id, &work),
        true,
    )
    .await
    .unwrap_or_else(|error| {
        panic!(
            "the open of the session the chat left is refused while its read is unfinished: {error}"
        )
    });
    assert_eq!(again.id(), id, "the session the admission names");
    let refreshed = unfinished();
    assert_eq!(
        refreshed.title, "one",
        "and the read that was waiting is of the state it was taken at"
    );
    assert!(
        refreshed.card.is_some(),
        "with the resume card it was asked for"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reopened_session_is_warm_where_the_engine_holds_it_and_cold_once_the_chat_sent_it_another_request()
 {
    use tongs_core::engine::CancellationToken;
    use tongs_core::entry::{EntryBody, HeadName};
    use tongs_core::run::{SessionSpec, UserInput};
    use tongs_core::store::Store as _;
    use tongs_fake::{FakeServer, Profile, Reply};

    use crate::chat::tests::journals::{Dir, harness, stored};

    // The only tip a reopened session can have that no reuse model re-reads a token of is a request the session sent
    // twice: a head moved back to the user's message, where the next request is the one that was answered (the floor
    // is then the whole prompt, which the hosted cache's `granular:0:1` keeps whole). The reuse fact is a configured
    // fact, not what the fake reports: a request sent once re-reads at least its last token under every other model,
    // so the first test's rows are cold. What `engine_holds` decides is the floor: held, the picture is warm; once the
    // chat sent the engine another session's request, the floor is gone and the whole prompt is read again.
    for (name, engine_holds, expected) in [
        ("held-warm", true, Held::Warm),
        ("elsewhere-cold", false, Held::Cold),
    ] {
        let fake = FakeServer::builder(Profile::Slot)
            .replies([Reply::text("First.")])
            .start()
            .await
            .unwrap();
        let reuse = Some("granular:0:1");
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
        let message = made
            .tree()
            .unwrap()
            .tree()
            .entries()
            .iter()
            .find(|entry| matches!(entry.body, EntryBody::User(_)))
            .map(|entry| entry.id)
            .expect("the user's message is in the journal");
        made.branch(message, HeadName::new("again").unwrap())
            .await
            .unwrap();
        let journal = author_store.read(&id).await.unwrap();

        let (_stored, reader, _store) =
            stored(&format!("{name}-stored"), &fake, reuse, id, &journal).await;
        let (_opened, _replay, held) = open(
            &reader,
            &no_servers(),
            Admitted::anyway(id, &work),
            engine_holds,
        )
        .await
        .unwrap_or_else(|error| panic!("{name}: the open is refused: {error}"));
        assert_eq!(
            held, expected,
            "{name}: the picture of a session whose next request was answered, engine_holds {engine_holds}"
        );
    }
}

/// A directory for a history file, removed when it drops.
struct Scratch(std::path::PathBuf);

impl Scratch {
    fn new(what: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("tongs-history-{what}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("a scratch directory");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn store_in(dir: &std::path::Path) -> DirStore {
    DirStore::new(dir.to_path_buf(), tongs_core::store::Holder::fixed(1))
}

#[tokio::test(flavor = "current_thread")]
async fn a_write_waits_for_the_one_asked_before_it_and_the_end_waits_for_the_last() {
    use std::sync::{Arc, Mutex, PoisonError};

    let order = Arc::new(Mutex::new(Vec::new()));
    let mut tasks = Tasks::new();
    let (release, gate) = tokio::sync::oneshot::channel::<()>();
    let (begun, first_has_begun) = tokio::sync::oneshot::channel::<()>();
    let first = Arc::clone(&order);
    tasks.spawn_write(async move {
        // R4 reason: the receiver is this test's, held until it has seen the write begin.
        begun.send(()).ok();
        // R4 reason: the gate's sender is this test's, dropped only after it sent.
        gate.await.ok();
        first.lock().unwrap_or_else(PoisonError::into_inner).push(1);
        Ok(0)
    });
    let second = Arc::clone(&order);
    tasks.spawn_write(async move {
        second
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(2);
        Ok(0)
    });
    // The first write has begun and waits at its gate. On a runtime of one thread every task that can run runs each time
    // this one yields, and the second write has no wait of its own: had it not been chained behind the first it would
    // have run to its end in the first of these.
    first_has_begun
        .await
        .expect("the first write ran to its beginning");
    for _ in 0..3 {
        tokio::task::yield_now().await;
    }
    assert!(
        order
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty(),
        "the second write does not start while the first has not ended"
    );
    release
        .send(())
        .expect("the first write is waiting on its gate");
    assert_eq!(
        tasks.writes_done(Duration::from_secs(10)).await,
        Flushed::Saved,
        "both ended well"
    );
    assert_eq!(
        *order.lock().unwrap_or_else(PoisonError::into_inner),
        [1, 2],
        "the writes ran in the order they were asked, and the wait for the last returned after both"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_wait_for_the_last_write_is_bounded_when_the_write_never_ends_and_says_so() {
    let mut tasks = Tasks::new();
    tasks.spawn_write(std::future::pending());
    let began = Instant::now();
    let flushed = tasks.writes_done(Duration::from_millis(30)).await;
    assert!(
        began.elapsed() < Duration::from_secs(5),
        "the end of the chat does not wait for a disk that does not answer"
    );
    assert_eq!(
        flushed,
        Flushed::Expired,
        "a write still out when the wait ran out is said, not dropped without a word"
    );
    // With no write out the wait is no wait.
    assert_eq!(
        tasks.writes_done(Duration::from_secs(60)).await,
        Flushed::Expired,
        "the write is still in the set: the end is still not known"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_with_no_write_out_has_nothing_to_say_and_a_failed_write_is_named() {
    let mut none = Tasks::new();
    assert_eq!(
        none.writes_done(Duration::from_secs(60)).await,
        Flushed::Saved,
        "no write was asked"
    );
    let mut failing = Tasks::new();
    failing.spawn_write(async {
        Err(StoreError::Io {
            op: tongs_core::store::StoreOp::AppendHistory,
            path: "history".into(),
            source: io::Error::from(io::ErrorKind::PermissionDenied),
        })
    });
    failing.spawn_write(async { Ok(0) });
    let flushed = failing.writes_done(Duration::from_secs(10)).await;
    let Flushed::Failed(reason) = &flushed else {
        panic!("a write that failed after the loop ended is named: {flushed:?}");
    };
    assert!(
        reason.contains("history"),
        "the reason names the file: {reason}"
    );
    let line = flushed
        .line(Duration::from_secs(2))
        .expect("a failed write is said");
    assert!(
        line.starts_with("history_not_saved: ") && !line.contains('\n'),
        "one line with the stable prefix: {line:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_prompt_over_the_bound_whose_write_the_loop_did_not_read_is_said_by_the_chat_s_end() {
    use tongs_core::store::ENTRY_MAX;

    // The loop reads a write's end as `Wake::Remembered`, and a prompt the write left out for its length is a row
    // (`composing::kept_event`). The end of a write the loop never read is read here instead, and it says the same of
    // that prompt: which of the two read the end decides where the person is told, never whether they are.
    let mut tasks = Tasks::new();
    tasks.spawn_write(async { Ok(2) });
    tasks.spawn_write(async { Ok(0) });
    let flushed = tasks.writes_done(Duration::from_secs(10)).await;
    let line = flushed
        .line(Duration::from_secs(2))
        .expect("a prompt that is not in the file is said once the terminal is given back");
    assert_eq!(
        line,
        format!("history_not_saved: 2 prompts over {ENTRY_MAX} bytes"),
        "the line is the row's own words: {line:?}"
    );
    let Some(tongs_tui::UiEvent::Note { reason, .. }) = crate::chat::composing::kept_event(Ok(2))
    else {
        panic!("the loop's read of the same end is a row");
    };
    assert_eq!(reason, line, "the row and the line say the same");
}

#[test]
fn the_line_says_what_may_be_missing_and_never_carries_a_control_character() {
    let two = Duration::from_secs(2);
    assert_eq!(
        Flushed::Saved.line(two),
        None,
        "nothing to say when it was saved"
    );
    let expired = Flushed::Expired.line(two).expect("a line");
    assert_eq!(
        expired,
        "history_not_saved: a write was still out after 2 s and ends with the process"
    );
    let both = Flushed::FailedThenExpired("denied\u{1b}[31m\nnext".to_owned())
        .line(two)
        .expect("a line");
    assert!(
        both.starts_with("history_not_saved: denied")
            && both.contains("still out after 2 s")
            && !both.chars().any(char::is_control),
        "the reason is made inert and both causes are said: {both:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn keep_appends_in_order_counts_the_prompts_over_the_bound_and_names_a_failed_write() {
    use tongs_core::store::{ENTRY_MAX, HistoryKey};

    let scratch = Scratch::new("keep");
    let store = store_in(&scratch.0);
    let key = HistoryKey::of_folder("/work/a");
    let long = "x".repeat(ENTRY_MAX + 1);
    let kept = keep(&store, &key, &["one".to_owned(), long, "two".to_owned()]).await;
    assert!(
        matches!(kept, Ok(1)),
        "one prompt was over the bound: {kept:?}"
    );
    let read = store
        .read_history(&key, 10)
        .await
        .expect("the history reads");
    assert_eq!(
        read.entries,
        ["one", "two"],
        "the others are written, in order"
    );

    // A root that is a file: no folder can be made under it, by any user.
    let file = scratch.0.join("a-file");
    std::fs::write(&file, "x").expect("a file");
    let broken = store_in(&file);
    let failed = keep(&broken, &key, &["three".to_owned()]).await;
    assert!(
        matches!(failed, Err(StoreError::Io { .. })),
        "a write that cannot be made is an error naming the file: {failed:?}"
    );
}

/// A session whose first request asked for `reasoning_effort` high (and whose first header holds `enable_thinking: false`
/// when `header_off`), written by one harness and opened by a second that has locked nothing: what the chat's own opening
/// is given, and what keeps it all alive.
async fn opened_asking_high(
    tag: &str,
    header_off: bool,
) -> (Box<dyn std::any::Any>, tongs_core::run::Session) {
    use tongs_core::wire::{Reasoning, ReasoningEffort};

    opened_asking(
        tag,
        Reasoning {
            effort: Some(ReasoningEffort::High),
            ..Reasoning::default()
        },
        header_off,
    )
    .await
}

/// [`opened_asking_high`] for a session whose first request asked for `asked`, whatever it is.
async fn opened_asking(
    tag: &str,
    asked: tongs_core::wire::Reasoning,
    header_off: bool,
) -> (Box<dyn std::any::Any>, tongs_core::run::Session) {
    use tongs_core::engine::CancellationToken;
    use tongs_core::run::{SessionSpec, UserInput};
    use tongs_core::store::Store as _;
    use tongs_core::wire::RenderSettings;
    use tongs_fake::{FakeServer, Profile, Reply};

    use crate::chat::tests::journals::{Dir, harness, stored};

    let fake = FakeServer::builder(Profile::Slot)
        .replies([Reply::text("First.")])
        .start()
        .await
        .unwrap();
    let written = Dir::new(&format!("{tag}-written"));
    let (author, author_store, _engine) = harness(&written.0, &fake, None).await;
    let work = WorkFolder::new([written.0.join("work")]).unwrap();
    let mut spec = SessionSpec::new().work(work.clone()).reasoning(asked);
    if header_off {
        spec = spec.settings(RenderSettings::from_json(r#"{"enable_thinking":false}"#).unwrap());
    }
    let made = author.new_session(spec).await.unwrap();
    made.prompt(UserInput::typed("one"), CancellationToken::new())
        .await
        .unwrap();
    let id = made.id();
    let journal = author_store.read(&id).await.unwrap();
    let (kept, reader, _store) = stored(&format!("{tag}-stored"), &fake, None, id, &journal).await;
    let opened = reader.open_session_with(&id, work).await.unwrap();
    (
        Box::new((fake, written, author, made, kept, reader)),
        opened,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_opened_in_a_chat_keeps_its_effort_where_the_engine_declares_it_and_says_so_where_it_does_not()
 {
    use tongs_core::wire::{Reasoning, ReasoningEffort};

    use crate::effort::{EffortField, Settled, carry};

    let (_alive, opened) = opened_asking_high("carry-effort", false).await;
    let high = Reasoning {
        effort: Some(ReasoningEffort::High),
        thinking: None,
        budget: None,
    };
    assert_eq!(
        opened.reasoning().unwrap(),
        high,
        "a reopened session carries its last request's"
    );
    let declares = Settled::declaring(Some(EffortField::ReasoningEffort), &[ReasoningEffort::High]);
    assert_eq!(
        carry(&opened, declares).unwrap(),
        None,
        "an engine that declares it keeps it quietly"
    );
    assert_eq!(opened.reasoning().unwrap(), high);
    let row = carry(&opened, Settled::declaring(None, &[]))
        .unwrap()
        .expect("a row says it is dropped");
    assert!(row.starts_with("session_effort_not_taken: "), "{row}");
    assert_eq!(
        opened.reasoning().unwrap(),
        Reasoning::default(),
        "and none is asked of that engine"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_opened_in_a_chat_is_told_when_its_first_header_lacks_the_effort_the_engine_asks_for()
 {
    use crate::effort::{EffortField, Settled, carry};

    let mut header_off = Settled::declaring(Some(EffortField::TemplateKwargs), &[]);
    (header_off.asked, header_off.template_off) = (true, true);
    let (_alive, with) = opened_asking_high("carry-header-with", true).await;
    assert_eq!(
        carry(&with, header_off).unwrap(),
        None,
        "this session's header holds it"
    );
    let (_alive, without) = opened_asking_high("carry-header-without", false).await;
    let row = carry(&without, header_off)
        .unwrap()
        .expect("a row says the header lacks it");
    assert!(row.starts_with("session_effort_in_header: "), "{row}");
}

/// The settled ask of an engine declared as `reasoning_budget` when nothing is set: the default.
fn budget_default() -> crate::effort::Settled {
    use crate::config::Resolved;
    use crate::effort::{EffortField, settle};

    settle(&Resolved {
        effort_field: Some(EffortField::ReasoningBudget),
        ..Resolved::default()
    })
    .unwrap()
}

/// The settled ask of an engine declared as `reasoning_budget` when a flag asked for `effort`.
fn budget_asked(effort: crate::effort::Effort) -> crate::effort::Settled {
    use crate::config::{Origin, Resolved};
    use crate::effort::{EffortField, settle};

    settle(&Resolved {
        effort_field: Some(EffortField::ReasoningBudget),
        effort: Some((effort, Origin::Flag)),
        ..Resolved::default()
    })
    .unwrap()
}

fn capped(tokens: u32) -> tongs_core::wire::Reasoning {
    tongs_core::wire::Reasoning {
        budget: Some(tongs_core::wire::ReasoningBudget::Tokens(tokens)),
        ..tongs_core::wire::Reasoning::default()
    }
}

// 2026-12-12: the engine's default is under a session's own: a session that carried a budget keeps it when nothing is set,
// and one that carried nothing is given the default, in a chat and in a run, and the line that says the default says only
// what the session carries.
#[tokio::test(flavor = "multi_thread")]
async fn a_session_that_carried_nothing_gets_the_default_and_one_that_carried_a_budget_keeps_it() {
    use crate::effort::{apply, carry, default_row};
    use tongs_core::wire::Reasoning;

    let default = budget_default();
    let line = "thinking capped at 4096 tokens (effort medium); --effort max lifts it";

    let (_alive, bare) = opened_asking("default-bare", Reasoning::default(), false).await;
    assert_eq!(carry(&bare, default).unwrap(), None);
    assert_eq!(bare.reasoning().unwrap(), capped(4096));
    assert_eq!(default_row(&bare, default).unwrap().as_deref(), Some(line));

    let (_alive, held) = opened_asking("default-held", capped(16_384), false).await;
    assert_eq!(carry(&held, default).unwrap(), None);
    assert_eq!(
        held.reasoning().unwrap(),
        capped(16_384),
        "a reopened session's own level is not moved to the default"
    );
    assert_eq!(
        default_row(&held, default).unwrap(),
        None,
        "and the default is not said of a budget the session brought"
    );

    let (_alive, run_bare) = opened_asking("default-run-bare", Reasoning::default(), false).await;
    apply(&run_bare, default).unwrap();
    assert_eq!(run_bare.reasoning().unwrap(), capped(4096));
    let (_alive, run_held) = opened_asking("default-run-held", capped(16_384), false).await;
    apply(&run_held, default).unwrap();
    assert_eq!(run_held.reasoning().unwrap(), capped(16_384));

    // A person's ask wins over what the session carried, as every ask does.
    let (_alive, asked) = opened_asking("default-asked", capped(16_384), false).await;
    let low = budget_asked(crate::effort::Effort::Level(
        tongs_core::wire::ReasoningEffort::Low,
    ));
    assert_eq!(carry(&asked, low).unwrap(), None);
    assert_eq!(asked.reasoning().unwrap(), capped(1024));
    assert_eq!(default_row(&asked, low).unwrap(), None);
}

// 2026-12-13: an engine nothing says takes a thinking budget is sent none, and the row that says so is said of a session that
// carries none; a session that carries a budget of its own is not told it, and a run that reopens it is refused by name.
#[tokio::test(flavor = "multi_thread")]
async fn an_engine_nothing_says_takes_a_budget_is_sent_none_and_the_row_is_said_of_a_session_that_carries_none()
 {
    use crate::config::Resolved;
    use crate::effort::{Ask, Learned, Silence, apply, carry, default_row};
    use tongs_core::wire::Reasoning;

    let none = Ask::of(&Resolved::default())
        .settle(Learned::Unknown(Silence::OtherWord))
        .unwrap();
    let (_alive, bare) = opened_asking("unknown-bare", Reasoning::default(), false).await;
    assert_eq!(carry(&bare, none).unwrap(), None);
    assert_eq!(bare.reasoning().unwrap(), Reasoning::default());
    let row = default_row(&bare, none).unwrap();
    assert!(
        row.as_deref().is_some_and(
            |row| row.starts_with("thinking_budget_unknown: no thinking budget is sent — ")
        ),
        "{row:?}"
    );

    let (_alive, held) = opened_asking("unknown-held", capped(16_384), false).await;
    assert_eq!(
        default_row(&held, none).unwrap(),
        None,
        "the row is not said of a session whose requests carry a budget of their own"
    );
    assert!(
        apply(&held, none).is_err(),
        "a run reopening it on an engine nothing says takes a budget is refused by name, as before"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_session_started_with_thinking_off_is_given_no_default_and_no_budget() {
    use crate::effort::{Effort, apply, carry, default_row};
    use tongs_core::wire::{Reasoning, ReasoningEffort};

    let default = budget_default();
    let (_alive, off) = opened_asking("header-off-default", Reasoning::default(), true).await;
    assert_eq!(carry(&off, default).unwrap(), None);
    assert_eq!(
        off.reasoning().unwrap(),
        Reasoning::default(),
        "the server ignores a budget on a prompt with no thought, so none is sent"
    );
    assert_eq!(default_row(&off, default).unwrap(), None);
    apply(&off, default).unwrap();
    assert_eq!(off.reasoning().unwrap(), Reasoning::default());

    let high = budget_asked(Effort::Level(ReasoningEffort::High));
    let row = carry(&off, high)
        .unwrap()
        .expect("a row says the header holds thinking off");
    assert!(row.starts_with("session_effort_in_header: "), "{row}");
    assert_eq!(off.reasoning().unwrap(), Reasoning::default());
    let refused = apply(&off, high).expect_err("a level is refused by name");
    assert!(
        refused.to_string().contains("session_effort_in_header"),
        "{refused}"
    );

    // The same session takes off again, and a session without that header is refused the off, as `template_kwargs` is.
    let again = budget_asked(Effort::Off);
    assert_eq!(carry(&off, again).unwrap(), None);
    let (_alive, plain) = opened_asking("header-lacks-off", Reasoning::default(), false).await;
    let row = carry(&plain, again).unwrap().expect("the header lacks it");
    assert!(row.starts_with("session_effort_in_header: "), "{row}");
    assert!(
        apply(&plain, again)
            .expect_err("refused")
            .to_string()
            .contains("session_effort_in_header")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_carried_budget_is_held_to_the_engine_that_takes_it() {
    use crate::effort::{EffortField, Settled, apply};
    use tongs_core::wire::ReasoningEffort;

    let (_alive, held) = opened_asking("budget-not-taken", capped(4096), false).await;
    let other = Settled::declaring(Some(EffortField::ReasoningEffort), &[ReasoningEffort::High]);
    let refused =
        apply(&held, other).expect_err("an engine that does not take it refuses it by name");
    assert!(
        refused.to_string().contains("session_effort_not_taken")
            && refused.to_string().contains("`reasoning_budget` 4096"),
        "{refused}"
    );
}

#[test]
fn parse_git_head_reads_branches_and_detached_shas() {
    assert_eq!(
        parse_git_head("ref: refs/heads/main\n"),
        Some("main".to_owned())
    );
    assert_eq!(
        parse_git_head("ref: refs/heads/feat/tui-polish\n"),
        Some("feat/tui-polish".to_owned())
    );
    assert_eq!(
        parse_git_head("0123456789abcdef0123456789abcdef01234567\n"),
        Some("@0123456".to_owned())
    );
    assert_eq!(parse_git_head(""), None);
    assert_eq!(parse_git_head("not-a-sha"), None);
}
