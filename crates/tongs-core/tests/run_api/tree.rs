#![cfg(test)]
//! The tree through the run API (design §3.3, §6.1): a retry and an edit branch, a switch goes back, a run goes on
//! from the head now active; the refusals; busy; a head move dropped while it writes; the view of an open session.

use std::pin::pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Waker};

use serde_json::json;
use tongs_core::engine::CancellationToken;
use tongs_core::entry::{EntryBody, HeadName, Kind, ToolResult};
use tongs_core::events::{Event, Wait};
use tongs_core::ids::EntryId;
use tongs_core::outcome::Verdict;
use tongs_core::run::{Price, RunError, SessionError, SessionSpec, Stop, UserInput};
use tongs_core::store::{Durability, Store};
use tongs_core::tools::{Decision, Scripted};
use tongs_core::units::{Bytes, Tokens};
use tongs_core::workfolder::WorkFolder;

use super::support::{
    Stalling, Step, Tearing, TempDir, drain, kinds, result_of, rig, tool_spec, within,
};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

fn token() -> CancellationToken {
    CancellationToken::new()
}

fn head(name: &str) -> HeadName {
    HeadName::new(name).unwrap()
}

#[tokio::test]
async fn a_retry_branches_at_the_question_and_sends_the_same_list_again() {
    let rig = rig()
        .reuse("live-append:1", tongs_core::facts::Tenancy::Exclusive)
        .build(vec![
            Step::reply(&["First."]).usage(30, 0),
            Step::reply(&["Second."]).usage(30, 29),
        ]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    session.prompt(typed("q1"), token()).await.unwrap();
    let mut events = session.events();
    drain(&mut events);

    let view = session.tree().await.unwrap();
    let answer = view
        .nodes()
        .iter()
        .find(|node| node.kind == Kind::Assistant)
        .unwrap()
        .id;
    let question = view.tree().retry_point(answer).unwrap();
    assert_eq!(
        view.node(question).unwrap().kind,
        Kind::User,
        "a retry branches at the entry the answer's request ended at"
    );
    // The list [system, q1] is the first request's whole list: its prompt is known, and live-append:1 keeps all but
    // the last token of it.
    let expected = Price::Floor {
        prompt: Tokens::new(30),
        floor: Tokens::new(29),
        reread: Tokens::new(1),
        time: None,
    };
    assert_eq!(
        session.price(question).await.unwrap(),
        Some(expected),
        "a retry re-reads at most the slack: its list is a request the engine answered and still holds"
    );

    let name = view.tree().unused_head().unwrap();
    assert_eq!(name.as_str(), "b1", "the first free name is b1");
    session.branch(question, name.clone()).await.unwrap();
    let branched = drain(&mut events);
    let [
        Event::Branched {
            head: made,
            at,
            price,
            ..
        },
    ] = branched.as_slice()
    else {
        panic!("one Branched event, not {branched:?}");
    };
    assert_eq!(
        (made, *at, *price),
        (&name, question, expected),
        "the event names the head, where it starts and the price of its next request"
    );

    session.resume_run(token()).await.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        seen[1].digest, seen[0].digest,
        "the retry sends the first request's list again, byte for byte"
    );
    let estimates: Vec<Option<Tokens>> = drain(&mut events)
        .iter()
        .filter_map(|event| {
            if let Event::Waiting {
                wait: Wait::RequestSent {
                    reread_estimate, ..
                },
                ..
            } = event
            {
                Some(*reread_estimate)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        estimates,
        [Some(Tokens::new(1))],
        "the retry's request announces its price as the predicted re-read"
    );
    let view = session.tree().await.unwrap();
    let heads: Vec<(&str, bool)> = view
        .heads()
        .iter()
        .map(|head| (head.name.as_str(), head.active))
        .collect();
    assert_eq!(
        heads,
        [("b1", true), ("main", false)],
        "the branch is active; main stays at the first answer"
    );
    let retried = view.node(view.tree().head(&name).unwrap()).unwrap();
    assert_eq!(
        (retried.kind, retried.parent),
        (Kind::Assistant, Some(question)),
        "the new answer hangs off the question"
    );
    assert_eq!(
        retried.verdict,
        Some(Verdict::Met {
            floor: Tokens::new(29),
            cached: Tokens::new(29)
        }),
        "the turn that paid the price meets the floor the price named"
    );
    assert_eq!(
        view.node(question).unwrap().children,
        2,
        "the question now has two answers"
    );
}

#[tokio::test]
async fn an_edit_branches_before_the_prompt_and_a_switch_goes_back_to_main() {
    let rig = rig()
        .reuse("live-append:1", tongs_core::facts::Tenancy::Exclusive)
        .build(vec![
            Step::reply(&["A1."]).usage(30, 0),
            Step::reply(&["A2."]).usage(50, 30),
            Step::reply(&["A2 again."]).usage(48, 30),
            Step::reply(&["A3."]).usage(70, 50),
        ]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    session.prompt(typed("q1"), token()).await.unwrap();
    session.prompt(typed("q2"), token()).await.unwrap();
    let view = session.tree().await.unwrap();
    let main_tip = view.tree().head(&HeadName::main()).unwrap();
    let q2 = view.node(main_tip).unwrap().parent.unwrap();
    let a1 = view.tree().edit_point(q2).unwrap();
    assert_eq!(
        view.node(a1).unwrap().kind,
        Kind::Assistant,
        "an edit of q2 branches at the answer before it"
    );
    assert_eq!(
        session.price(a1).await.unwrap(),
        Some(Price::NotReported),
        "the engine reported no completion count for A1, so the list through it has no known size"
    );

    let mut events = session.events();
    session.branch(a1, head("edit")).await.unwrap();
    session.prompt(typed("q2, edited"), token()).await.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        (seen[2].messages, seen[2].last.contains("\"q2, edited\"")),
        (4, true),
        "the edited prompt takes q2's place: [system, q1, A1, q2']"
    );
    assert_ne!(
        seen[2].digest, seen[1].digest,
        "the edited list is not the old one"
    );

    session.switch(&HeadName::main()).await.unwrap();
    session.prompt(typed("q3"), token()).await.unwrap();
    let seen = rig.engine.seen();
    assert_eq!(
        seen[3].messages, 6,
        "back on main the run goes on from A2: [system, q1, A1, q2, A2, q3]"
    );
    // Pricing the whole tree in one walk agrees with pricing each place alone. The edited question's list is the
    // edit's request again; it does not hold the last request's list (main's, six messages), so the walk reads that
    // list from the one projection of main's path it made: the first request's [system, q1] is shared by both, and
    // live-append:1 backs its 30 tokens.
    let edited = rig.entries(session.id()).await.iter().find_map(|entry| {
        let EntryBody::User(user) = &entry.body else {
            return None;
        };
        (user.text == "q2, edited").then_some(entry.id)
    });
    let all = session.prices().await.unwrap();
    for (id, each) in &all {
        assert_eq!(
            session.price(*id).await.unwrap(),
            Some(*each),
            "the walk prices {id} as pricing it alone does"
        );
    }
    let edited = edited.unwrap();
    assert_eq!(
        all.iter()
            .find(|(id, _)| *id == edited)
            .map(|(_, price)| *price),
        Some(Price::Floor {
            prompt: Tokens::new(48),
            floor: Tokens::new(30),
            reread: Tokens::new(18),
            time: None,
        }),
        "the edit's list again: its prompt, the shared first request as the floor"
    );

    let events = drain(&mut events);
    let switched: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let Event::HeadSwitched { from, head, to, .. } = event {
                Some((from.clone(), head.clone(), *to))
            } else {
                None
            }
        })
        .collect();
    assert_eq!(
        switched,
        [(head("edit"), HeadName::main(), main_tip)],
        "one HeadSwitched, from the edit back to main's answer"
    );

    // A switch to the active head writes nothing and says nothing.
    let before = rig.entries(session.id()).await.len();
    let mut quiet = session.events();
    drain(&mut quiet);
    session.switch(&HeadName::main()).await.unwrap();
    assert_eq!(
        rig.entries(session.id()).await.len(),
        before,
        "a switch to the active head appends no entry"
    );
    assert!(drain(&mut quiet).is_empty(), "and sends no event");
    let entries = rig.entries(session.id()).await;
    let heads = entries
        .iter()
        .filter(|entry| entry.kind() == Kind::Head)
        .count();
    assert_eq!(
        heads, 2,
        "the branch and the switch are one head entry each"
    );
}

#[tokio::test]
async fn a_head_move_that_breaks_a_rule_is_refused_by_name_and_writes_nothing() {
    let rig = rig().build(vec![
        Step::reply(&["Look."]).calls(&[("c1", "read"), ("c2", "read")]),
        Step::reply(&["Done."]),
    ]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session
        .prompt(typed("Read two files."), token())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries),
        ["header", "user", "assistant", "tool", "tool", "assistant"]
    );
    let (calls, first, last) = (entries[2].id, entries[3].id, entries[4].id);
    let written = entries.len();

    let refusals = [
        (
            session.branch(entries[1].id, HeadName::main()).await,
            "head_exists",
        ),
        (
            session
                .branch(EntryId::from_bytes([9; 16]), head("x"))
                .await,
            "unknown_entry",
        ),
        (session.branch(calls, head("x")).await, "not_a_branch_point"),
        (session.branch(first, head("x")).await, "not_a_branch_point"),
        (session.switch(&head("nowhere")).await, "unknown_head"),
    ];
    for (result, name) in refusals {
        let error = result.unwrap_err();
        assert!(
            error.to_string().starts_with(&format!("{name}: "))
                && error.to_string().contains(" — "),
            "refused as {name} with a next step, not `{error}`"
        );
    }
    assert!(
        matches!(
            session.branch(calls, head("x")).await,
            Err(SessionError::NotABranchPoint {
                kind: Kind::Assistant,
                ..
            })
        ),
        "an answer whose calls wait is no place to branch"
    );
    assert_eq!(
        rig.entries(session.id()).await.len(),
        written,
        "no refusal wrote anything"
    );
    session.branch(last, head("x")).await.unwrap();
    assert_eq!(
        session.tree().await.unwrap().active().as_str(),
        "x",
        "the tool entry answering the turn's last call is a branch point"
    );
}

#[tokio::test]
async fn a_head_move_while_a_run_is_on_is_busy() {
    let rig = rig().build(vec![Step::hang(&["The "])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let root = session.tree().await.unwrap().nodes()[0].id;
    let mut events = session.events();
    let cancel = token();
    let run = tokio::spawn({
        let (session, cancel) = (session.clone(), cancel.clone());
        async move { session.prompt(typed("Describe the sea."), cancel).await }
    });
    within(async { while !matches!(events.next().await, Some(Event::TextDelta { .. })) {} }).await;

    let busy = |result: Result<(), SessionError>| matches!(result, Err(SessionError::Busy { .. }));
    assert!(
        busy(session.branch(root, head("x")).await),
        "branch is busy"
    );
    assert!(busy(session.switch(&head("x")).await), "switch is busy");
    assert!(
        matches!(session.tree().await, Err(SessionError::Busy { .. })),
        "the tree is the run's while it runs"
    );
    assert!(
        rig.harness.view_session(&session.id()).await.is_ok(),
        "a view reads the journal meanwhile"
    );
    cancel.cancel();
    run.await.unwrap().unwrap();
    session.branch(root, head("x")).await.unwrap();
}

/// A call that arrives while a run's closing sync is in flight is [`SessionError::Busy`] or [`RunError::Busy`], by
/// the door's rule: the run holds the state until its end, the sync included.
#[tokio::test]
async fn a_call_while_the_run_syncs_its_last_write_is_busy_and_a_dropped_sync_leaves_the_session_usable()
 {
    let store = Stalling::new();
    // A text run writes the input, writes the answer and syncs: the third append from now is that sync.
    store.stall_on(3);
    let rig = rig()
        .store(Arc::clone(&store) as Arc<dyn Store>)
        .build(vec![Step::reply(&["Hi."]), Step::reply(&["Again."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let root = session.tree().await.unwrap().nodes()[0].id;
    let run = tokio::spawn({
        let session = session.clone();
        async move { session.prompt(typed("Hi."), token()).await }
    });
    store.held().await;

    assert!(
        matches!(
            session.prompt(typed("And?"), token()).await,
            Err(RunError::Busy { .. })
        ),
        "a prompt meets the run in its sync"
    );
    assert!(
        matches!(
            session.resume_run(token()).await,
            Err(RunError::Busy { .. })
        ),
        "a resume meets the run in its sync"
    );
    assert!(
        matches!(
            session.branch(root, head("x")).await,
            Err(SessionError::Busy { .. })
        ),
        "a branch meets the run in its sync"
    );
    assert!(
        matches!(
            session.switch(&head("x")).await,
            Err(SessionError::Busy { .. })
        ),
        "a switch meets the run in its sync"
    );
    assert!(
        matches!(session.tree().await, Err(SessionError::Busy { .. })),
        "a read meets the run in its sync"
    );

    // The future is dropped inside the sync, which writes no line: the lines are whole and the session is the next
    // call's again.
    run.abort();
    assert!(run.await.unwrap_err().is_cancelled());
    assert_eq!(
        kinds(&rig.entries(session.id()).await),
        ["header", "user", "assistant"]
    );
    session.tree().await.unwrap();
    let end = session.prompt(typed("Again."), token()).await.unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
}

/// A read and a call after one another leave the state free each time (design §6.1).
#[tokio::test]
async fn a_read_then_a_call_then_a_read_find_the_state_free() {
    let rig = rig().build(vec![Step::reply(&["A."]), Step::reply(&["B."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.tree().await.unwrap();
    session.prices().await.unwrap();
    session.prompt(typed("q"), token()).await.unwrap();
    session.tree().await.unwrap();
    session.prices().await.unwrap();
    session.prompt(typed("r"), token()).await.unwrap();
    assert_eq!(session.tree().await.unwrap().nodes().len(), 5);
}

/// A call that meets reads on other threads goes after the copy it met, by the order of the tries, and so is never
/// found busy by a read: only a call that holds the state makes the other busy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_that_meets_reads_on_other_threads_waits_for_them_and_is_never_busy() {
    const PROMPTS: usize = 100;
    const READERS: usize = 3;
    let rig = rig().build((0..PROMPTS).map(|_| Step::reply(&["A."])).collect());
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let readers: Vec<_> = (0..READERS)
        .map(|_| {
            let (session, stop) = (session.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                let mut reads = 0_u32;
                while !stop.load(Ordering::Acquire) {
                    // A read that meets the call is busy, which is the call's right; one that meets a read waits.
                    if session.snapshot().is_ok() {
                        reads += 1;
                    }
                }
                reads
            })
        })
        .collect();
    let mut busy_at = None;
    for n in 0..PROMPTS {
        if session.prompt(typed("q"), token()).await.is_err() {
            busy_at = Some(n);
            break;
        }
    }
    stop.store(true, Ordering::Release);
    for reader in readers {
        reader.join().unwrap();
    }
    assert_eq!(
        busy_at, None,
        "a call that meets a read waits for its copy and is never found busy"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reads_from_many_threads_wait_for_each_other_and_never_find_the_state_busy() {
    let rig = rig().build(vec![Step::reply(&["A."]), Step::reply(&["B."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.prompt(typed("q"), token()).await.unwrap();
    session.prompt(typed("r"), token()).await.unwrap();
    std::thread::scope(|scope| {
        for _ in 0..8 {
            let session = session.clone();
            scope.spawn(move || {
                for _ in 0..2_000 {
                    assert!(
                        session.snapshot().is_ok(),
                        "no call holds the state, so a read meeting another read waits its copies out"
                    );
                }
            });
        }
    });
}

#[tokio::test]
async fn a_branch_dropped_while_its_head_entry_is_written_is_cut_and_the_next_call_goes_on() {
    let rig = rig()
        .store(Tearing::new())
        .build(vec![Step::reply(&["A."]), Step::reply(&["B."])]);
    let session = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    session.prompt(typed("q"), token()).await.unwrap();
    let question = rig.entries(session.id()).await[1].id;
    let before = rig.store.read(&session.id()).await.unwrap();

    // Poll until the first half of the head line is on the store, then drop: a torn line.
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut branch = pin!(session.branch(question, head("b")));
        let mut torn = false;
        for _ in 0..8 {
            assert!(
                branch.as_mut().poll(&mut cx).is_pending(),
                "the branch has not finished before its line is whole"
            );
            if rig.store.read(&session.id()).await.unwrap().len() > before.len() {
                torn = true;
                break;
            }
        }
        assert!(torn, "half the head line reached the store");
    }
    let mut events = session.events();
    drain(&mut events);
    session.switch(&HeadName::main()).await.unwrap();
    let repaired = drain(&mut events);
    assert!(
        matches!(repaired.as_slice(), [Event::JournalRepaired { cut, .. }] if *cut > Bytes::new(0)),
        "the next call cut the torn head line first, and main was still active: {repaired:?}"
    );
    assert_eq!(
        rig.store.read(&session.id()).await.unwrap(),
        before,
        "the journal is as it was before the branch"
    );
    session.branch(question, head("b")).await.unwrap();
    session.resume_run(token()).await.unwrap();
    let view = rig.harness.view_session(&session.id()).await.unwrap();
    assert_eq!(
        view.active().as_str(),
        "b",
        "the branch made again is active"
    );
    assert_eq!(view.card().heads, 2, "main and b");
}

#[tokio::test]
async fn a_viewer_reads_an_open_session_without_its_lock_and_counts_a_line_in_flight() {
    let rig = rig().build(vec![Step::reply(&["Hello."]).usage(12, 0)]);
    let session = rig
        .harness
        .new_session(SessionSpec::new().system("s"))
        .await
        .unwrap();
    session.prompt(typed("Hi\nthere"), token()).await.unwrap();
    rig.store
        .append(&session.id(), b"{\"v\":1,", Durability::Written)
        .await
        .unwrap();

    let view = rig.harness.view_session(&session.id()).await.unwrap();
    let card = view.card();
    assert_eq!(
        (card.title.as_str(), card.entries, card.heads, card.turns),
        ("Hi", 3, 1, 1),
        "the card: the first typed line, the whole entries, one head, one turn"
    );
    assert_eq!(
        card.pending,
        Bytes::new(7),
        "the line another client is writing is left out and counted"
    );
    assert_eq!(
        card.last_verdict,
        Some(Verdict::NoFloor),
        "no reuse fact: no floor"
    );
    assert!(!card.unanswered, "no call is unanswered");
    let labels: Vec<(&str, u32, Option<Tokens>)> = view
        .nodes()
        .iter()
        .map(|node| (node.label.as_str(), node.turn, node.tokens))
        .collect();
    assert_eq!(
        labels,
        [
            ("start", 0, None),
            ("Hi", 1, Some(Tokens::new(12))),
            ("Hello.", 1, None),
        ],
        "labels are first lines; the question carries its request's prompt; the answer has no completion count"
    );

    let damaged = rig.harness.new_session(SessionSpec::new()).await.unwrap();
    rig.store
        .append(
            &damaged.id(),
            b"{\"v\":1,\"kind\":\"nonsense\"}\n",
            Durability::Written,
        )
        .await
        .unwrap();
    let listed = rig.harness.sessions().await.unwrap();
    let sessions: Vec<_> = listed.iter().map(|listed| listed.session).collect();
    assert_eq!(
        sessions,
        [session.id(), damaged.id()],
        "both sessions, in the order they were made"
    );
    assert_eq!(
        listed[0].card.as_ref().unwrap(),
        card,
        "the listing reads the same card"
    );
    let error = listed[1].card.as_ref().unwrap_err().to_string();
    assert!(
        error.contains(" — "),
        "a journal that does not read is listed with its named error, hiding no other session: {error}"
    );
    assert!(
        matches!(
            rig.harness.open_session(&session.id()).await,
            Err(SessionError::Locked { .. })
        ),
        "the session stays locked to its client"
    );
    assert_eq!(
        rig.harness
            .view_session(&session.id())
            .await
            .unwrap()
            .tree()
            .len(),
        3,
        "a view never repairs: the line in flight is still there for its writer"
    );
    let EntryBody::Header(_) = &view.tree().get(view.tree().root_id()).unwrap().body else {
        panic!("the root is the header");
    };
}

#[tokio::test]
async fn an_always_grant_holds_on_the_branch_it_was_given_on() {
    let dir = TempDir::new("branch-grant");
    let approver = Arc::new(Scripted::new(vec![
        Ok(Decision::AllowAlways),
        Ok(Decision::RejectOnce {
            why: "not here".into(),
        }),
    ]));
    let echo = || json!({"command": "echo one"});
    let rig = rig().tools(Arc::clone(&approver) as _).build(vec![
        Step::reply(&["Hi."]),
        Step::reply(&[]).call("c1", "shell", &echo()),
        Step::reply(&["Ran."]),
        Step::reply(&[]).call("c2", "shell", &echo()),
        Step::reply(&["Not run."]),
        Step::reply(&[]).call("c3", "shell", &echo()),
        Step::reply(&["Ran again."]),
        Step::reply(&[]).call("c4", "shell", &echo()),
        Step::reply(&["Ran once more."]),
    ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.prompt(typed("Hello."), token()).await.unwrap();
    let hello = session.tree().await.unwrap().tree().active_entry();
    let b1 = head("b1");
    session.branch(hello, b1.clone()).await.unwrap();
    session.prompt(typed("Run it."), token()).await.unwrap();
    assert_eq!(approver.asked().len(), 1, "b1 asked and was granted always");

    session.switch(&HeadName::main()).await.unwrap();
    session
        .prompt(typed("Run it here."), token())
        .await
        .unwrap();
    assert_eq!(
        approver.asked().len(),
        2,
        "main's path holds no grant: the same command asks again"
    );
    let entries = rig.entries(session.id()).await;
    assert!(
        matches!(result_of(&entries, "c2"), ToolResult::Rejected { .. }),
        "and the host's answer there holds"
    );

    session.switch(&b1).await.unwrap();
    session.prompt(typed("Again."), token()).await.unwrap();
    assert_eq!(approver.asked().len(), 2, "back on b1 the grant holds");

    let id = session.id();
    drop(session);
    let session = rig
        .harness
        .open_session_with(&id, WorkFolder::new([dir.path()]).unwrap())
        .await
        .unwrap();
    session.prompt(typed("Once more."), token()).await.unwrap();
    assert_eq!(
        approver.asked().len(),
        2,
        "a reopened session on b1 restores b1's grant"
    );
    let entries = rig.entries(id).await;
    for call in ["c3", "c4"] {
        assert!(
            matches!(result_of(&entries, call), ToolResult::Output { .. }),
            "{call} ran"
        );
    }
}
