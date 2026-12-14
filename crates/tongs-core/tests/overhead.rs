#![cfg(test)]

mod common;
#[path = "common/disk.rs"]
mod disk;
#[path = "common/traffic.rs"]
mod traffic;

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
use tongs_core::store::{DirStore, Durability, Holder, Store};
use tongs_core::units::Tokens;
use tongs_core::wire::{ChatRequest, RequestFields, WireMessage};
use traffic::{Counts, Traffic, distinct};

const PATH_BYTES: usize = 100_000 * 4;
const TURNS: usize = 50;
const BUDGET: Duration = Duration::from_millis(5);
const BOUND: Duration = Duration::from_millis(50);
const JOURNAL_TURN: Counts = Counts {
    reads: 0,
    truncates: 0,
    appends: 2,
    synced: 1,
};
const TEXT_RUN: Counts = Counts {
    reads: 0,
    truncates: 0,
    appends: 3,
    synced: 1,
};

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

fn percentile(samples: &mut [Duration], p: usize) -> Duration {
    samples.sort_unstable();
    samples[(samples.len() - 1) * p / 100]
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1e3
}

struct JournalTurns {
    start_messages: usize,
    start_body: usize,
    requests: Vec<Duration>,
    turns: Vec<Duration>,
    asked: Vec<Counts>,
    copied: usize,
    rendered_again: usize,
    syncs: Vec<Duration>,
}

async fn journal_turns() -> JournalTurns {
    let traffic = Arc::new(Traffic::default());
    let store: Arc<dyn Store> = traffic.clone();
    let mut p = PathBuilder::new();
    let session = p.ids.session();
    let root = p.path(header(&text(2_000, 0)));
    let mut journal = Journal::create(Arc::clone(&store), session, root)
        .await
        .unwrap();
    let mut projection = Projection::new(journal.tree().path()).unwrap();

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
    let history: Vec<WireMessage> = projection.messages().to_vec();

    let (mut requests, mut turns) = (Vec::with_capacity(TURNS), Vec::with_capacity(TURNS));
    let (mut asked, mut copied) = (Vec::with_capacity(TURNS), 0);
    for n in 0..TURNS {
        let before = traffic.counts();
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
        copied += not_shared(request.messages(), projection.messages());
        let answered = Instant::now();
        let entry = journal
            .append(p.path(assistant(&answer, &[])), Durability::Synced)
            .await
            .unwrap();
        projection.push(entry).unwrap();
        drop(request);
        requests.push(sent);
        turns.push(sent + answered.elapsed());
        asked.push(traffic.counts().since(before));
    }
    let rendered_again = not_shared(projection.messages(), &history);

    let dir = TempDir::new();
    let disk = DirStore::new(dir.path().join("sessions"), Holder::fixed(1));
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
    JournalTurns {
        start_messages,
        start_body,
        requests,
        turns,
        asked,
        copied,
        rendered_again,
        syncs,
    }
}

fn not_shared(sent: &[WireMessage], held: &[WireMessage]) -> usize {
    held.iter()
        .enumerate()
        .filter(|&(at, held)| {
            sent.get(at)
                .is_none_or(|sent| !std::ptr::eq(sent.as_bytes(), held.as_bytes()))
        })
        .count()
}

#[tokio::test]
async fn a_turn_on_a_100k_token_session_asks_the_store_for_its_own_entries_only_and_copies_no_history()
 {
    let run = journal_turns().await;
    assert!(
        run.start_messages > 100,
        "the history is long: {} messages",
        run.start_messages
    );
    assert_eq!(
        distinct(&run.asked),
        [JOURNAL_TURN],
        "every turn, the first on a 400 KB history and the last on 400 KB and fifty turns more, asked the store for \
         its two entries and one sync, and for nothing else"
    );
    assert_eq!(
        run.copied, 0,
        "every request sent the closed messages the projection holds, not copies of them"
    );
    assert_eq!(
        run.rendered_again, 0,
        "no message of the history was rendered again in {TURNS} turns"
    );
}

#[tokio::test]
#[ignore = "wall-clock budget: run on a quiet machine, `cargo test -p tongs-core --test overhead -- --ignored --nocapture`"]
async fn a_turn_on_a_100k_token_session_stays_inside_the_budget() {
    let mut run = journal_turns().await;
    let (request_p50, request_p99) = (
        percentile(&mut run.requests, 50),
        percentile(&mut run.requests, 99),
    );
    let (turn_p50, turn_p99) = (
        percentile(&mut run.turns, 50),
        percentile(&mut run.turns, 99),
    );
    println!(
        "overhead: {} messages, a {}-byte body at the start; {TURNS} turns on MemStore; \
         request p50 {:.3} ms p99 {:.3} ms; whole turn p50 {:.3} ms p99 {:.3} ms (budget {} ms); \
         DirStore synced append p50 {:.3} ms",
        run.start_messages,
        run.start_body,
        ms(request_p50),
        ms(request_p99),
        ms(turn_p50),
        ms(turn_p99),
        BUDGET.as_millis(),
        ms(percentile(&mut run.syncs, 50)),
    );
    assert!(
        turn_p99 < BOUND,
        "a turn's host work stays under {} ms at p99 (design §12 budgets {} ms); measured {:.3} ms",
        BOUND.as_millis(),
        BUDGET.as_millis(),
        ms(turn_p99)
    );
}

struct Canned {
    id: EngineId,
    answer: std::sync::Mutex<String>,
    body: std::sync::atomic::AtomicUsize,
    sent: std::sync::Mutex<Vec<WireMessage>>,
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
            *self.sent.lock().unwrap() = request.messages().to_vec();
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
                told: tongs_core::speed::Told::default(),
                model: None,
            })
        })
    }
}

struct RunTurns {
    warm: usize,
    start_body: usize,
    turns: Vec<Duration>,
    asked: Vec<Counts>,
    rendered_again: usize,
}

async fn run_turns() -> RunTurns {
    let id = EngineId {
        backend: "canned".into(),
        served_model: ModelName::new("m"),
        fingerprint: "test".into(),
    };
    let engine = Arc::new(Canned {
        id: id.clone(),
        answer: std::sync::Mutex::new(String::new()),
        body: std::sync::atomic::AtomicUsize::new(0),
        sent: std::sync::Mutex::new(Vec::new()),
    });
    let traffic = Arc::new(Traffic::default());
    let facts = EngineFacts::from_flags(Some("live-append:1"), Some(Tenancy::Exclusive)).unwrap();
    let harness = Harness::new(
        HarnessConfig::new(traffic.clone(), Arc::new(SeqIds::new()))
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

    let mut warm = 0;
    while engine.body.load(std::sync::atomic::Ordering::Relaxed) < PATH_BYTES {
        warm += 1;
        *engine.answer.lock().unwrap() = text(3_000, warm + 1);
        prompt(text(1_000, warm)).await.unwrap();
    }
    let start_body = engine.body.load(std::sync::atomic::Ordering::Relaxed);
    let history = engine.sent.lock().unwrap().clone();

    let (mut turns, mut asked) = (Vec::with_capacity(TURNS), Vec::with_capacity(TURNS));
    for n in 0..TURNS {
        let before = traffic.counts();
        let (question, answer) = (text(100, n), text(200, n + 7));
        *engine.answer.lock().unwrap() = answer;
        let started = Instant::now();
        prompt(question).await.unwrap();
        turns.push(started.elapsed());
        asked.push(traffic.counts().since(before));
    }
    let closed = &history[..history.len() - 1];
    let rendered_again = not_shared(&engine.sent.lock().unwrap(), closed);
    RunTurns {
        warm,
        start_body,
        turns,
        asked,
        rendered_again,
    }
}

#[tokio::test]
async fn a_turn_through_the_run_api_asks_the_store_for_its_own_entries_only_and_renders_no_history()
{
    let run = run_turns().await;
    assert!(run.warm > 50, "the history is long: {} turns", run.warm);
    assert_eq!(
        distinct(&run.asked),
        [TEXT_RUN],
        "every run, on a history of 400 KB and more, wrote its user entry and its answer, synced once at its end, and \
         read and cut nothing"
    );
    assert_eq!(
        run.rendered_again, 0,
        "no message of the history was rendered again in {TURNS} runs"
    );
}

#[tokio::test]
#[ignore = "wall-clock budget: run on a quiet machine, `cargo test -p tongs-core --test overhead -- --ignored --nocapture`"]
async fn a_turn_through_the_run_api_stays_inside_the_budget() {
    let mut run = run_turns().await;
    let (p50, p99) = (
        percentile(&mut run.turns, 50),
        percentile(&mut run.turns, 99),
    );
    println!(
        "overhead (run API): {} turns of history, a {}-byte body at the start; {TURNS} turns on MemStore; \
         whole turn p50 {:.3} ms p99 {:.3} ms (budget {} ms)",
        run.warm,
        run.start_body,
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
