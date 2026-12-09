#![cfg(test)]
//! The tree's own costs on a long session (design §3.3, §6.1): opening it, viewing it and switching heads on a
//! session of about 10k entries, in the test profile, with `MemStore`.
//!
//! The session is 2,000 turns of a question, an answer with one call, its `started` mark, its result and a closing
//! answer (five entries a turn, about 220 message bytes), then ten branches at evenly spaced questions, each answered
//! once, with main made active again after each: 10,031 entries. Timed, each `ROUNDS` times: `Harness::open_session`
//! (one read, the replay, the repair check, the active path's projection, the requests and the tools' gate),
//! `Harness::view_session` (one read, the replay, the node pass), `Session::switch` between the deepest branch and
//! main (one synced append, the target's projection, the requests and the gate), `Session::tree` (the node pass over
//! the tree in memory) and `Session::prices` (one walk pricing every branch point). Each switch is checked to append
//! exactly one line and rewrite no earlier byte.
//!
//! The test prints p50 and p99 of each and fails only past a bound far above them, for a slow shared CI runner.
//! `cargo test -p tongs-core --test tree_overhead -- --nocapture` prints the numbers.

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{PathBuilder, assistant, header, tool, user};
use tongs_core::BoxFuture;
use tongs_core::engine::{CallId, CancellationToken, Completion, Engine, EngineError, Sink};
use tongs_core::entry::{Entry, EntryBody, HeadEntry, HeadName, StartedEntry};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::journal::Journal;
use tongs_core::run::{Harness, HarnessConfig};
use tongs_core::store::{Durability, MemStore, Store};
use tongs_core::wire::ChatRequest;

/// Turns before the branches.
const TURNS: usize = 2_000;
/// Branches, at evenly spaced questions.
const BRANCHES: usize = 10;
/// Timed rounds of each operation: few, since each reads the whole session and the test runs in every `cargo test`.
const ROUNDS: usize = 5;
/// Timed rounds of pricing every branch point, the one operation that grows faster than the journal.
const PRICE_ROUNDS: usize = 2;
/// The bound on any operation's p99: far above what it measures, for a shared CI runner in the test profile.
const BOUND: Duration = Duration::from_secs(5);

/// An engine the test never calls: opening, viewing and switching send nothing.
struct Silent {
    id: tongs_core::engine::EngineId,
}

impl Engine for Silent {
    fn id(&self) -> &tongs_core::engine::EngineId {
        &self.id
    }

    fn complete<'a>(
        &'a self,
        _request: &'a ChatRequest,
        _sink: &'a mut (dyn Sink + Send),
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async { panic!("the tree's operations send no request") })
    }
}

fn head_entry(p: &mut PathBuilder, name: &str, to: tongs_core::ids::EntryId) -> Entry {
    p.entry(
        p.tip,
        EntryBody::Head(HeadEntry {
            name: HeadName::new(name).unwrap(),
            to,
        }),
    )
}

/// The session's entries: `TURNS` turns on main, then `BRANCHES` branches, main active at the end.
fn session_entries() -> Vec<Entry> {
    let mut p = PathBuilder::new();
    let mut entries = vec![p.path(header("You fix bugs in a small Rust crate."))];
    let mut questions = Vec::with_capacity(TURNS);
    for turn in 0..TURNS {
        let question = p.path(user(&format!(
            "Turn {turn}: why does the parser drop the last line?"
        )));
        questions.push(question.id);
        let calls = p.path(assistant("Let me read it.", &["read"]));
        let mark = p.entry(
            p.tip,
            EntryBody::Started(StartedEntry {
                entry: calls.id,
                call: CallId::new("read"),
            }),
        );
        let output = p.path(tool(
            "read",
            "fn parse(text: &str) -> Vec<Line> { text.lines().take_while(|l| !l.is_empty()).map(Line::new).collect() }",
        ));
        let answer = p.path(assistant("take_while stops at the first blank line.", &[]));
        entries.extend([question, calls, mark, output, answer]);
    }
    let main = p.tip.unwrap();
    for branch in 1..=BRANCHES {
        let at = questions[branch * TURNS / BRANCHES - 1];
        entries.push(head_entry(&mut p, &format!("b{branch}"), at));
        p.tip = Some(at);
        entries.push(p.path(assistant("Another answer.", &[])));
        entries.push(head_entry(&mut p, "main", main));
        p.tip = Some(main);
    }
    entries
}

/// The `p`-th percentile of `samples`, sorted in place.
fn percentile(samples: &mut [Duration], p: usize) -> Duration {
    samples.sort_unstable();
    samples[(samples.len() - 1) * p / 100]
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

/// Prints `what`'s p50 and p99 and checks the p99 against [`BOUND`].
fn report(what: &str, samples: &mut [Duration]) {
    let (p50, p99) = (percentile(samples, 50), percentile(samples, 99));
    println!(
        "tree overhead: {what}: p50 {:.3} ms p99 {:.3} ms over {} rounds",
        ms(p50),
        ms(p99),
        samples.len()
    );
    assert!(
        p99 < BOUND,
        "{what} stays under {} ms at p99; measured {:.3} ms",
        BOUND.as_millis(),
        ms(p99)
    );
}

#[tokio::test]
async fn open_view_and_switch_on_a_10k_entry_session_take_one_pass() {
    let store: Arc<dyn Store> = Arc::new(MemStore::new());
    let id = SessionId::from_bytes([3; 16]);
    let mut entries = session_entries().into_iter();
    let mut journal = Journal::create(Arc::clone(&store), id, entries.next().unwrap())
        .await
        .unwrap();
    for entry in entries {
        journal.append(entry, Durability::Written).await.unwrap();
    }
    drop(journal);
    let bytes = store.read(&id).await.unwrap().len();

    let engine = Arc::new(Silent {
        id: common::engine(),
    });
    let harness = Harness::new(
        // Random ids: the planted entries count from 1.
        HarnessConfig::new(Arc::clone(&store), Arc::new(RandomIds::new().unwrap()))
            .engine(Arc::clone(&engine) as Arc<dyn Engine>)
            .facts(
                common::engine(),
                EngineFacts::from_flags(Some("live-append:1"), None).unwrap(),
            ),
    )
    .unwrap();

    let mut open = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let session = harness.open_session(&id).await.unwrap();
        open.push(started.elapsed());
        drop(session);
    }
    let mut view = Vec::with_capacity(ROUNDS);
    let mut nodes = 0;
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let read = harness.view_session(&id).await.unwrap();
        view.push(started.elapsed());
        nodes = read.nodes().len();
        assert_eq!(read.card().heads, 11, "main and ten branches");
    }

    let session = harness.open_session(&id).await.unwrap();
    let deepest = HeadName::new(format!("b{BRANCHES}")).unwrap();
    let mut switch = Vec::with_capacity(ROUNDS);
    for round in 0..ROUNDS {
        let before = store.read(&id).await.unwrap();
        let target = if round % 2 == 0 {
            &deepest
        } else {
            &HeadName::main()
        };
        let started = Instant::now();
        session.switch(target).await.unwrap();
        switch.push(started.elapsed());
        let after = store.read(&id).await.unwrap();
        assert_eq!(
            &after[..before.len()],
            &before[..],
            "a switch rewrites no earlier byte"
        );
        let added = &after[before.len()..];
        assert_eq!(
            (added.split(|&b| b == b'\n').count(), added.last()),
            (2, Some(&b'\n')),
            "a switch appends exactly one line"
        );
    }
    let mut tree = Vec::with_capacity(ROUNDS);
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let read = session.tree().unwrap();
        tree.push(started.elapsed());
        assert_eq!(
            read.nodes().len(),
            nodes,
            "the same nodes as the viewer read"
        );
    }
    let mut prices = Vec::with_capacity(PRICE_ROUNDS);
    let mut points = 0;
    for _ in 0..PRICE_ROUNDS {
        let started = Instant::now();
        points = session.prices().unwrap().len();
        prices.push(started.elapsed());
    }

    println!(
        "tree overhead: {} entries, {nodes} path entries, {bytes} journal bytes on MemStore; {points} branch points",
        10_000 + 1 + 3 * BRANCHES
    );
    report("open_session", &mut open);
    report("view_session", &mut view);
    report(
        "switch (synced append + projection + requests + gate)",
        &mut switch,
    );
    report("Session::tree", &mut tree);
    report("Session::prices", &mut prices);
}
