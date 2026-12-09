#![cfg(test)]
//! The host's own cost per turn on a long session (design §12: at most 5 ms at p99 over 50 turns, on a path of about
//! 400 KB of message bytes, in the test profile, with `MemStore`).
//!
//! A session of about 400 KB of message bytes (100k tokens at 4 bytes a token, a derived size, not a tokenizer's count)
//! is built on `MemStore`; then each of 50 timed turns appends a user entry, pushes it into the projection, builds the
//! request and its body, and appends and projects the answer. The design measures the same gap on the fake server,
//! between an answer's last byte and the next request's first byte; M0 has no HTTP adapter, so this times the host work
//! alone. The test prints p50 and p99 of the request and of the whole turn and fails only past a bound ten times the
//! budget, for a slow shared CI runner. A `DirStore` synced append is printed beside it for scale: that cost is the
//! disk's, not tongs'.
//!
//! A second test times the same turn through the run API (`Session::prompt` over a canned engine that builds the
//! body and streams its answer as four deltas): the input's append, the projection, the request, the engine's body,
//! the events, the verdict over every earlier request, the answer's append and the run's sync. It prints p50 and p99
//! of the whole turn under the same budget and bound.
//!
//! `cargo test -p tongs-core --test overhead -- --nocapture` prints the numbers.

mod common;
#[path = "common/disk.rs"]
mod disk;

use std::hint::black_box;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{PathBuilder, assistant, header, tool, user};
use disk::TempDir;
use tongs_core::BoxFuture;
use tongs_core::engine::{
    Answer, CancellationToken, Completion, Delta, Engine, EngineError, EngineId, ModelName, Sink,
};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::ids::{Ids, SeqIds};
use tongs_core::journal::Journal;
use tongs_core::outcome::{Reused, Usage};
use tongs_core::projection::Projection;
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, UserInput};
use tongs_core::store::{DirStore, Durability, MemStore, Store};
use tongs_core::units::Tokens;
use tongs_core::wire::{ChatRequest, RequestFields};

/// The session's message bytes before the timed turns: 100k tokens at 4 bytes a token.
const PATH_BYTES: usize = 100_000 * 4;
/// Timed turns, as the design's budget counts them; each adds about 400 message bytes.
const TURNS: usize = 50;
/// The design's budget for a turn's p99 in the test profile.
const BUDGET: Duration = Duration::from_millis(5);
/// The test's bound on the whole turn's p99: ten times the budget, for a shared CI runner.
const BOUND: Duration = Duration::from_millis(50);

/// Text of `len` bytes that needs escaping now and then, as code and prose do.
fn text(len: usize, seed: usize) -> String {
    let words = [
        "let",
        "x",
        "=",
        "\"path\";",
        "fn",
        "main()",
        "{",
        "}",
        "\n",
        "the",
        "café",
        "\\n",
        "\t",
    ];
    let mut out = String::with_capacity(len + 8);
    let mut n = seed;
    while out.len() < len {
        n = n
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        out.push_str(words[(n >> 33) % words.len()]);
        out.push(' ');
    }
    out
}

/// The `p`-th percentile of `samples`, sorted in place.
fn percentile(samples: &mut [Duration], p: usize) -> Duration {
    samples.sort_unstable();
    samples[(samples.len() - 1) * p / 100]
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

#[tokio::test]
async fn a_turn_on_a_100k_token_session_stays_inside_the_budget() {
    let store: Arc<dyn Store> = Arc::new(MemStore::new());
    let mut p = PathBuilder::new();
    let session = p.ids.session();
    let root = p.path(header(&text(2_000, 0)));
    let mut journal = Journal::create(Arc::clone(&store), session, root)
        .await
        .unwrap();
    let mut projection = Projection::new(journal.tree().path()).unwrap();

    // The history: turns of a question, a call, its output and an answer, about 4 KB of messages each.
    let mut turn = 0;
    while projection
        .messages()
        .iter()
        .map(|m| m.as_bytes().len())
        .sum::<usize>()
        < PATH_BYTES
    {
        turn += 1;
        let call = format!("call_{turn}");
        for body in [
            user(&text(600, turn)),
            assistant(&text(300, turn + 1), &[&call]),
            tool(&call, &text(2_000, turn + 2)),
            assistant(&text(900, turn + 3), &[]),
        ] {
            let entry = journal
                .append(p.path(body), Durability::Written)
                .await
                .unwrap();
            projection.push(entry).unwrap();
        }
    }
    let start_messages = projection.len();
    let start_body = projection
        .request(RequestFields::model(ModelName::new("m")))
        .unwrap()
        .body()
        .len();

    let (mut requests, mut turns) = (Vec::with_capacity(TURNS), Vec::with_capacity(TURNS));
    for n in 0..TURNS {
        let (question, answer) = (text(100, n), text(200, n + 7));
        let started = Instant::now();
        let entry = journal
            .append(p.path(user(&question)), Durability::Written)
            .await
            .unwrap();
        projection.push(entry).unwrap();
        let request = projection
            .request(RequestFields::model(ModelName::new("m")))
            .unwrap();
        black_box(request.body());
        let sent = started.elapsed();
        // The engine's time is not the host's: the answer is ready when the clock starts again.
        let answered = Instant::now();
        let entry = journal
            .append(p.path(assistant(&answer, &[])), Durability::Synced)
            .await
            .unwrap();
        projection.push(entry).unwrap();
        drop(request);
        requests.push(sent);
        turns.push(sent + answered.elapsed());
    }

    let dir = TempDir::new();
    let disk = DirStore::new(dir.path().join("sessions"));
    let line = disk::lines(&[PathBuilder::new().path(header("s"))]);
    disk.create(&session, &line).await.unwrap();
    let mut syncs = Vec::new();
    for _ in 0..20 {
        let started = Instant::now();
        disk.append(&session, &line, Durability::Synced)
            .await
            .unwrap();
        syncs.push(started.elapsed());
    }

    let (request_p50, request_p99) = (percentile(&mut requests, 50), percentile(&mut requests, 99));
    let (turn_p50, turn_p99) = (percentile(&mut turns, 50), percentile(&mut turns, 99));
    println!(
        "overhead: {start_messages} messages, a {start_body}-byte body at the start; {TURNS} turns on MemStore; \
         request p50 {:.3} ms p99 {:.3} ms; whole turn p50 {:.3} ms p99 {:.3} ms (budget {} ms); \
         DirStore synced append p50 {:.3} ms",
        ms(request_p50),
        ms(request_p99),
        ms(turn_p50),
        ms(turn_p99),
        BUDGET.as_millis(),
        ms(percentile(&mut syncs, 50)),
    );
    assert!(
        turn_p99 < BOUND,
        "a turn's host work stays under {} ms at p99 (design §12 budgets {} ms); measured {:.3} ms",
        BOUND.as_millis(),
        BUDGET.as_millis(),
        ms(turn_p99)
    );
}

/// A canned engine: it builds the request's body, as an adapter does, and streams `answer` as four deltas, with
/// counts that leave the last 30 tokens re-read (4 bytes a token, a derived size).
struct Canned {
    id: EngineId,
    answer: std::sync::Mutex<String>,
    /// The last body's bytes.
    body: std::sync::atomic::AtomicUsize,
}

impl Engine for Canned {
    fn id(&self) -> &EngineId {
        &self.id
    }

    fn complete<'a>(
        &'a self,
        request: &'a ChatRequest,
        sink: &'a mut (dyn Sink + Send),
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<Completion, EngineError>> {
        Box::pin(async move {
            let body = black_box(request.body());
            self.body
                .store(body.len(), std::sync::atomic::Ordering::Relaxed);
            let text = self.answer.lock().unwrap().clone();
            let quarter = text.len() / 4;
            let mut at = 0;
            while at < text.len() {
                let mut end = (at + quarter.max(1)).min(text.len());
                while !text.is_char_boundary(end) {
                    end += 1;
                }
                sink.delta(Delta::Text(&text[at..end]));
                at = end;
            }
            let prompt = Tokens::new(u64::try_from(body.len() / 4).unwrap());
            Ok(Completion {
                answer: Answer {
                    text,
                    finish: Some("stop".into()),
                    ..Answer::default()
                },
                usage: Usage {
                    reused: Reused::Reported {
                        prompt,
                        cached: prompt.checked_sub(Tokens::new(30)).unwrap_or_default(),
                    },
                    completion: None,
                },
                cache_refused: None,
            })
        })
    }
}

#[tokio::test]
async fn a_turn_through_the_run_api_stays_inside_the_budget() {
    let id = EngineId {
        backend: "canned".into(),
        served_model: ModelName::new("m"),
        fingerprint: "test".into(),
    };
    let engine = Arc::new(Canned {
        id: id.clone(),
        answer: std::sync::Mutex::new(String::new()),
        body: std::sync::atomic::AtomicUsize::new(0),
    });
    let facts = EngineFacts::from_flags(Some("live-append:1"), Some(Tenancy::Exclusive)).unwrap();
    let harness = Harness::new(
        HarnessConfig::new(Arc::new(MemStore::new()), Arc::new(SeqIds::new()))
            .engine(Arc::clone(&engine) as Arc<dyn Engine>)
            .facts(id, facts),
    )
    .unwrap();
    let session = harness
        .new_session(SessionSpec::new().system(text(2_000, 0)))
        .await
        .unwrap();
    let prompt =
        |question: String| session.prompt(UserInput::typed(question), CancellationToken::new());

    // The history: turns of a question and an answer, about 4 KB of messages each, through the run itself.
    let mut warm = 0;
    while engine.body.load(std::sync::atomic::Ordering::Relaxed) < PATH_BYTES {
        warm += 1;
        *engine.answer.lock().unwrap() = text(3_000, warm + 1);
        prompt(text(1_000, warm)).await.unwrap();
    }
    let start_body = engine.body.load(std::sync::atomic::Ordering::Relaxed);

    let mut turns = Vec::with_capacity(TURNS);
    for n in 0..TURNS {
        let (question, answer) = (text(100, n), text(200, n + 7));
        *engine.answer.lock().unwrap() = answer;
        let started = Instant::now();
        prompt(question).await.unwrap();
        turns.push(started.elapsed());
    }

    let (p50, p99) = (percentile(&mut turns, 50), percentile(&mut turns, 99));
    println!(
        "overhead (run API): {warm} turns of history, a {start_body}-byte body at the start; {TURNS} turns on MemStore; \
         whole turn p50 {:.3} ms p99 {:.3} ms (budget {} ms)",
        ms(p50),
        ms(p99),
        BUDGET.as_millis(),
    );
    assert!(
        p99 < BOUND,
        "a turn through the run API stays under {} ms at p99 (design §12 budgets {} ms); measured {:.3} ms",
        BOUND.as_millis(),
        BUDGET.as_millis(),
        ms(p99)
    );
}
