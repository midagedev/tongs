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
//! The default run counts what each operation asks of the store, which is what "one pass" stands for: open and view read
//! the journal once and write nothing, a switch is one synced append and no read, and the tree and the prices are in
//! memory and ask nothing; those hold at any load. The time is the `#[ignore]`d test, which prints p50 and p99 of each
//! and fails only past a bound far above them, for a slow shared runner, and runs when asked, on a quiet machine:
//! `cargo test -p tongs-core --test tree_overhead -- --ignored --nocapture`.

mod common;
#[path = "common/silent.rs"]
mod silent;
#[path = "common/traffic.rs"]
mod traffic;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{PathBuilder, assistant, header, tool, user};
use silent::Silent;
use tongs_core::engine::{CallId, Engine};
use tongs_core::entry::{Entry, EntryBody, HeadEntry, HeadName, StartedEntry};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{RandomIds, SessionId};
use tongs_core::journal::Journal;
use tongs_core::run::{Harness, HarnessConfig};
use tongs_core::store::{Durability, Store};
use traffic::{Counts, Traffic, distinct};

/// Turns before the branches.
const TURNS: usize = 2_000;
/// Branches, at evenly spaced questions.
const BRANCHES: usize = 10;
/// Rounds of each operation in the timed test: each reads the whole session.
const ROUNDS: usize = 5;
/// Rounds of pricing every branch point in the timed test, the one operation that grows faster than the journal.
const PRICE_ROUNDS: usize = 2;
/// Rounds of each operation in the default run: two, so that a switch goes to the branch and back, which is all the
/// counts need.
const COUNTED_ROUNDS: usize = 2;
/// The timed test's bound on any operation's p99: far above what it measures, for a shared CI runner in the test
/// profile.
const BOUND: Duration = Duration::from_secs(5);
/// What opening or viewing the session asks of the store (design §3.3): the one read of the journal, nothing written (a
/// clean journal needs no repair), nothing cut.
const ONE_READ: Counts = Counts {
    reads: 1,
    truncates: 0,
    appends: 0,
    synced: 0,
};
/// What a switch asks of the store: one synced append (a `head` entry is always synced) and no read.
const ONE_SYNCED_APPEND: Counts = Counts {
    reads: 0,
    truncates: 0,
    appends: 1,
    synced: 1,
};
/// What the node pass and the pricing ask of the store: nothing, they read the tree in memory.
const NOTHING: Counts = Counts {
    reads: 0,
    truncates: 0,
    appends: 0,
    synced: 0,
};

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

/// What one operation took and asked of the store, per round.
#[derive(Default)]
struct Sampled {
    times: Vec<Duration>,
    asked: Vec<Counts>,
}

impl Sampled {
    /// Notes a round that began at `started`, when the store had been asked `before`.
    fn note(&mut self, started: Instant, before: Counts, store: &Traffic) {
        self.times.push(started.elapsed());
        self.asked.push(store.counts().since(before));
    }
}

/// What the operations of the 10k-entry session did.
struct Run {
    bytes: usize,
    nodes: usize,
    points: usize,
    open: Sampled,
    view: Sampled,
    switch: Sampled,
    tree: Sampled,
    prices: Sampled,
}

/// Plants the session and runs each operation `rounds` times (`price_rounds` for the pricing), checking each switch
/// for one appended line and no rewritten byte.
async fn run(rounds: usize, price_rounds: usize) -> Run {
    let traffic = Arc::new(Traffic::default());
    let store: Arc<dyn Store> = Arc::clone(&traffic) as Arc<dyn Store>;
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

    let mut open = Sampled::default();
    for _ in 0..rounds {
        let before = traffic.counts();
        let started = Instant::now();
        let session = harness.open_session(&id).await.unwrap();
        open.note(started, before, &traffic);
        drop(session);
    }
    let mut view = Sampled::default();
    let mut nodes = 0;
    for _ in 0..rounds {
        let before = traffic.counts();
        let started = Instant::now();
        let read = harness.view_session(&id).await.unwrap();
        view.note(started, before, &traffic);
        nodes = read.nodes().len();
        assert_eq!(read.card().heads, 11, "main and ten branches");
    }

    let session = harness.open_session(&id).await.unwrap();
    let deepest = HeadName::new(format!("b{BRANCHES}")).unwrap();
    let mut switch = Sampled::default();
    for round in 0..rounds {
        let before_bytes = store.read(&id).await.unwrap();
        let target = if round % 2 == 0 {
            &deepest
        } else {
            &HeadName::main()
        };
        let before = traffic.counts();
        let started = Instant::now();
        session.switch(target).await.unwrap();
        switch.note(started, before, &traffic);
        let after = store.read(&id).await.unwrap();
        assert_eq!(
            &after[..before_bytes.len()],
            &before_bytes[..],
            "a switch rewrites no earlier byte"
        );
        let added = &after[before_bytes.len()..];
        assert_eq!(
            (added.split(|&b| b == b'\n').count(), added.last()),
            (2, Some(&b'\n')),
            "a switch appends exactly one line"
        );
    }
    let mut tree = Sampled::default();
    for _ in 0..rounds {
        let before = traffic.counts();
        let started = Instant::now();
        let read = session.tree().await.unwrap();
        tree.note(started, before, &traffic);
        assert_eq!(
            read.nodes().len(),
            nodes,
            "the same nodes as the viewer read"
        );
    }
    let mut prices = Sampled::default();
    let mut points = 0;
    for _ in 0..price_rounds {
        let before = traffic.counts();
        let started = Instant::now();
        points = session.prices().await.unwrap().len();
        prices.note(started, before, &traffic);
    }
    Run {
        bytes,
        nodes,
        points,
        open,
        view,
        switch,
        tree,
        prices,
    }
}

#[tokio::test]
async fn open_view_and_switch_on_a_10k_entry_session_take_one_pass() {
    let run = run(COUNTED_ROUNDS, 1).await;
    for (what, sampled, want) in [
        ("open_session", &run.open, ONE_READ),
        ("view_session", &run.view, ONE_READ),
        ("a switch", &run.switch, ONE_SYNCED_APPEND),
        ("Session::tree", &run.tree, NOTHING),
        ("Session::prices", &run.prices, NOTHING),
    ] {
        assert_eq!(
            distinct(&sampled.asked),
            [want],
            "{what}, on {} journal bytes of 10k entries, asked the store the same in every round, and for no more than \
             it needs",
            run.bytes
        );
    }
}

#[tokio::test]
#[ignore = "wall-clock budget: run on a quiet machine, `cargo test -p tongs-core --test tree_overhead -- --ignored --nocapture`, or `just budgets`"]
async fn open_view_and_switch_on_a_10k_entry_session_stay_inside_the_budget() {
    let mut run = run(ROUNDS, PRICE_ROUNDS).await;
    println!(
        "tree overhead: {} entries, {} path entries, {} journal bytes on MemStore; {} branch points",
        10_000 + 1 + 3 * BRANCHES,
        run.nodes,
        run.bytes,
        run.points
    );
    report("open_session", &mut run.open.times);
    report("view_session", &mut run.view.times);
    report(
        "switch (synced append + projection + requests + gate)",
        &mut run.switch.times,
    );
    report("Session::tree", &mut run.tree.times);
    report("Session::prices", &mut run.prices.times);
}
