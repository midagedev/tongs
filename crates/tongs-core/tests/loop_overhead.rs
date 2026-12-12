#![cfg(test)]
//! The loop's own cost for a run with three file-tool calls (design §12: at most 5 ms at p99 per model turn, on a
//! path of about 400 KB of message bytes, in the test profile, with `MemStore`).
//!
//! The budget is a proxy: a run's work does not grow with the history beyond the one copy of each request's body,
//! because the store is asked for the run's own entries and nothing else, and every message of the history is the
//! bytes made when its entry was written, shared by each request that sends it. A session of about 400 KB of message
//! bytes (100k tokens at 4 bytes a token, a derived size, not a tokenizer's count) is built through the run itself.
//! Then each of 50 runs is two model turns: an answer with three calls (`read`, `list`, then a `write` that asks and
//! is allowed), the calls, and a plain answer. The default test counts, for each run:
//!
//! - what it asks of the store: no read of the journal, no cut, eight `append` calls (the user entry, the answer with
//!   its calls, the `tool` entries of `read` and `list`, `started` and the `tool` entry of `write`, the closing
//!   answer, and the closing sync, which is an `append` of no lines) of which three return only once synced:
//!   `started`, `write`'s `tool` entry and the closing sync. The answer that has an effectful call is made durable by
//!   `started`'s sync, which comes before its call runs: design §3.3's "one sync a text turn, two more for each
//!   effectful call";
//! - what it copies: the history's messages at the end of the runs are the very ones the first request sent.
//!
//! The wall-clock budget is the `#[ignore]`d test: it wraps every tool in a timer that sums the time inside the tool's
//! own `plan` (path resolution) and `run` (the file I/O); the run's wall time less that sum is the loop's overhead:
//! two requests and their bodies, the canned engine's deltas and events, the schema check, the gate, the `started` and
//! result appends with their syncs on `MemStore`, the projection and the verdicts. It fails past a bound ten times the
//! budget, for a slow shared runner. A time says what the machine did on one run, so it runs when asked, on a quiet
//! machine: `cargo test -p tongs-core --test loop_overhead -- --ignored --nocapture` prints p50 and p99 of the overhead
//! per run and per model turn, beside the tool time.

#[path = "common/disk.rs"]
#[expect(
    dead_code,
    reason = "the shared helpers' journal-lines writer is not used here"
)]
mod disk;
#[path = "common/traffic.rs"]
mod traffic;

use std::collections::VecDeque;
use std::hint::black_box;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use disk::TempDir;
use tongs_core::engine::{
    Answer, Call, CallId, CancellationToken, Completion, Delta, Engine, EngineError, EngineId,
    ModelName, Sink, ToolName,
};
use tongs_core::facts::{EngineFacts, Tenancy};
use tongs_core::ids::SeqIds;
use tongs_core::outcome::{Reused, Usage};
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, Stop, Toolset, UserInput};
use tongs_core::tools::{
    AllowAll, BoxFuture, LocalExecutor, Plan, Registry, SchemaSubset, Tool, ToolCx, ToolError,
    ToolOutput, ToolSpec, Toolbox,
};
use tongs_core::units::{Millis, Tokens};
use tongs_core::wire::{ChatRequest, WireMessage};
use tongs_core::workfolder::WorkFolder;
use traffic::{Counts, Traffic, distinct};

/// The session's message bytes before the timed runs: 100k tokens at 4 bytes a token.
const PATH_BYTES: usize = 100_000 * 4;
/// Timed runs.
const RUNS: usize = 50;
/// Model turns in each timed run: the answer with the calls, then the answer after them.
const MODEL_TURNS: u32 = 2;
/// What a run with three file calls asks of the store (the module doc counts them): nothing read or cut, eight
/// `append` calls, three of them synced.
const THREE_CALLS: Counts = Counts {
    reads: 0,
    truncates: 0,
    appends: 8,
    synced: 3,
};
/// The design's budget for a model turn's p99 in the test profile.
const BUDGET: Duration = Duration::from_millis(5);
/// The wall test's bound on a run's overhead at p99: ten times the budget for each of its model turns, for a shared
/// runner.
const BOUND: Duration = Duration::from_millis(50 * MODEL_TURNS as u64);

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
        "}\n",
        "the",
        "file",
        "\\n",
        "é",
    ];
    let mut out = String::with_capacity(len + 8);
    let mut n = seed;
    while out.len() < len {
        out.push_str(words[n % words.len()]);
        out.push(' ');
        n = n.wrapping_mul(31).wrapping_add(7);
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

/// A canned engine: it builds the request's body, as an adapter does, and streams the next queued answer, its text
/// as four deltas and each call as a start and its arguments, with counts that leave the last 30 tokens re-read.
struct Canned {
    id: EngineId,
    answers: Mutex<VecDeque<Answer>>,
    /// The last body's bytes.
    body: AtomicUsize,
    /// The last request's messages, held as it sent them.
    sent: Mutex<Vec<WireMessage>>,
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
            self.body.store(body.len(), Ordering::Relaxed);
            *self.sent.lock().unwrap() = request.messages().to_vec();
            let answer = self
                .answers
                .lock()
                .unwrap()
                .pop_front()
                .expect("an answer for every request");
            let quarter = (answer.text.len() / 4).max(1);
            let mut at = 0;
            while at < answer.text.len() {
                let mut end = (at + quarter).min(answer.text.len());
                while !answer.text.is_char_boundary(end) {
                    end += 1;
                }
                sink.delta(Delta::Text(&answer.text[at..end]));
                at = end;
            }
            for (index, call) in answer.calls.iter().enumerate() {
                let index = u32::try_from(index).unwrap();
                sink.delta(Delta::CallStart {
                    index,
                    id: call.id.as_str(),
                    name: call.name.as_str(),
                });
                sink.delta(Delta::CallArgs {
                    index,
                    piece: &call.arguments,
                });
            }
            let prompt = Tokens::new(u64::try_from(body.len() / 4).unwrap());
            Ok(Completion {
                answer,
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

/// A built-in tool with a stopwatch: the time inside its own `plan` and `run` is added to `spent`.
struct Timed {
    inner: Arc<dyn Tool>,
    spent: Arc<Mutex<Duration>>,
}

impl Tool for Timed {
    fn spec(&self) -> &ToolSpec {
        self.inner.spec()
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let started = Instant::now();
        let plan = self.inner.plan(arguments, cx);
        let took = started.elapsed();
        // A poisoned stopwatch means another test thread panicked; that test's failure is the report.
        if let Ok(mut spent) = self.spent.lock() {
            *spent += took;
        }
        plan
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let started = Instant::now();
            let output = self.inner.run(plan, cx, cancel).await;
            *self.spent.lock().unwrap() += started.elapsed();
            output
        })
    }
}

/// A plain answer.
fn said(text: String) -> Answer {
    Answer {
        text,
        finish: Some("stop".into()),
        ..Answer::default()
    }
}

/// The answer with the three calls of run `n`.
fn calling(n: usize) -> Answer {
    let call = |id: String, name: &str, arguments: String| Call {
        id: CallId::new(id),
        name: ToolName::new(name),
        arguments,
    };
    Answer {
        text: text(100, n),
        calls: vec![
            call(format!("r{n}"), "read", r#"{"path":"a.txt"}"#.to_owned()),
            call(format!("l{n}"), "list", r#"{"path":"."}"#.to_owned()),
            call(
                format!("w{n}"),
                "write",
                format!(r#"{{"path":"b.txt","content":"run {n}\n"}}"#),
            ),
        ],
        finish: Some("tool_calls".into()),
        ..Answer::default()
    }
}

/// What the runs did.
struct Runs {
    warm: usize,
    start_body: usize,
    /// Per run: the wall time less the time inside the tools.
    overhead: Vec<Duration>,
    /// Per run: the time inside the tools' own `plan` and `run`.
    tool_time: Vec<Duration>,
    /// Per run: what it asked of the store.
    asked: Vec<Counts>,
    /// History messages (the last request's open message left out: it is rendered for each request) whose bytes the
    /// last request sent are not the bytes the first one sent.
    rendered_again: usize,
}

/// How many of `held`'s messages are not, at the same bytes, the message at their place in `sent`.
fn not_shared(sent: &[WireMessage], held: &[WireMessage]) -> usize {
    held.iter()
        .enumerate()
        .filter(|&(at, held)| {
            sent.get(at)
                .is_none_or(|sent| !std::ptr::eq(sent.as_bytes(), held.as_bytes()))
        })
        .count()
}

/// Builds a session of about 400 KB through the run itself, on a counting store, then runs [`RUNS`] runs of two model
/// turns and three file calls on it.
async fn runs() -> Runs {
    let dir = TempDir::new();
    std::fs::write(dir.path().join("a.txt"), text(2_000, 3)).unwrap();
    let id = EngineId {
        backend: "canned".into(),
        served_model: ModelName::new("m"),
        fingerprint: "test".into(),
    };
    let engine = Arc::new(Canned {
        id: id.clone(),
        answers: Mutex::new(VecDeque::new()),
        body: AtomicUsize::new(0),
        sent: Mutex::new(Vec::new()),
    });
    let spent = Arc::new(Mutex::new(Duration::ZERO));
    let builtin = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).unwrap();
    let mut registry = Registry::new(SchemaSubset::BLOOMERY);
    for spec in builtin.specs() {
        let inner = Arc::clone(builtin.get(spec.name().as_str()).unwrap());
        registry
            .register(Arc::new(Timed {
                inner,
                spent: Arc::clone(&spent),
            }))
            .unwrap();
    }
    let tools = Toolset::new(
        registry,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::new(Millis::new(300))),
    );
    let traffic = Arc::new(Traffic::default());
    let facts = EngineFacts::from_flags(Some("live-append:1"), Some(Tenancy::Exclusive)).unwrap();
    let harness = Harness::new(
        HarnessConfig::new(traffic.clone(), Arc::new(SeqIds::new()))
            .engine(Arc::clone(&engine) as Arc<dyn Engine>)
            .facts(id, facts)
            .tools(tools),
    )
    .unwrap();
    let spec = SessionSpec::new()
        .system(text(2_000, 0))
        .tools(["read", "list", "write"])
        .work(WorkFolder::new([dir.path()]).unwrap());
    let session = harness.new_session(spec).await.unwrap();
    let prompt =
        |question: String| session.prompt(UserInput::typed(question), CancellationToken::new());

    // The history: turns of a question and an answer, about 4 KB of messages each, through the run itself.
    let mut warm = 0;
    while engine.body.load(Ordering::Relaxed) < PATH_BYTES {
        warm += 1;
        engine
            .answers
            .lock()
            .unwrap()
            .push_back(said(text(3_000, warm + 1)));
        prompt(text(1_000, warm)).await.unwrap();
    }
    let start_body = engine.body.load(Ordering::Relaxed);
    let history = engine.sent.lock().unwrap().clone();

    let (mut overhead, mut tool_time) = (Vec::with_capacity(RUNS), Vec::with_capacity(RUNS));
    let mut asked = Vec::with_capacity(RUNS);
    for n in 0..RUNS {
        {
            let mut answers = engine.answers.lock().unwrap();
            answers.push_back(calling(n));
            answers.push_back(said(text(200, n + 7)));
        }
        *spent.lock().unwrap() = Duration::ZERO;
        let before = traffic.counts();
        let started = Instant::now();
        let end = prompt(text(100, n)).await.unwrap();
        let wall = started.elapsed();
        asked.push(traffic.counts().since(before));
        assert_eq!(
            (end.stop, end.turns),
            (Stop::EndTurn, MODEL_TURNS),
            "run {n} answered its calls"
        );
        let tools = *spent.lock().unwrap();
        overhead.push(wall.saturating_sub(tools));
        tool_time.push(tools);
    }
    assert_eq!(
        std::fs::read_to_string(dir.path().join("b.txt")).unwrap(),
        format!("run {}\n", RUNS - 1),
        "every write ran"
    );
    let closed = &history[..history.len() - 1];
    let rendered_again = not_shared(&engine.sent.lock().unwrap(), closed);
    Runs {
        warm,
        start_body,
        overhead,
        tool_time,
        asked,
        rendered_again,
    }
}

#[tokio::test]
async fn a_run_with_three_file_calls_asks_the_store_for_its_own_entries_only_and_renders_no_history()
 {
    let run = runs().await;
    assert!(run.warm > 50, "the history is long: {} turns", run.warm);
    assert_eq!(
        distinct(&run.asked),
        [THREE_CALLS],
        "every run, on a history of 400 KB and more, wrote its eight lines, synced three times, and read and cut \
         nothing"
    );
    assert_eq!(
        run.rendered_again, 0,
        "no message of the history was rendered again in {RUNS} runs"
    );
}

#[tokio::test]
#[ignore = "wall-clock budget: run on a quiet machine, `cargo test -p tongs-core --test loop_overhead -- --ignored --nocapture`"]
async fn a_run_with_three_file_calls_stays_inside_the_budget() {
    let mut run = runs().await;
    let (p50, p99) = (
        percentile(&mut run.overhead, 50),
        percentile(&mut run.overhead, 99),
    );
    let tools50 = percentile(&mut run.tool_time, 50);
    let per_turn = |d: Duration| ms(d) / f64::from(MODEL_TURNS);
    println!(
        "overhead (loop with tools): {} turns of history, a {}-byte body at the start; {RUNS} runs of \
         {MODEL_TURNS} model turns and 3 file calls on MemStore; harness overhead excluding tool I/O per run p50 \
         {:.3} ms p99 {:.3} ms, per model turn p50 {:.3} ms p99 {:.3} ms (budget {} ms); tool plan+run p50 {:.3} ms \
         per run",
        run.warm,
        run.start_body,
        ms(p50),
        ms(p99),
        per_turn(p50),
        per_turn(p99),
        BUDGET.as_millis(),
        ms(tools50),
    );
    assert!(
        p99 < BOUND,
        "a run's overhead stays under {} ms at p99 (design §12 budgets {} ms a model turn); measured {:.3} ms",
        BOUND.as_millis(),
        BUDGET.as_millis(),
        ms(p99)
    );
}
