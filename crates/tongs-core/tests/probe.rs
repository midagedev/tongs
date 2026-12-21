#![cfg(test)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tongs_core::BoxFuture;
use tongs_core::clock::{Clock, FixedClock, SystemClock};
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::entry::FactSource;
use tongs_core::events::RetryCause;
use tongs_core::facts::{EngineFacts, Fact, PrefillRate, ReuseModel, ThinkingBudget};
use tongs_core::probe::{
    AskAgain, BOUND, BUDGET_ASK_LIMIT, BudgetAsked, BusyQuestion, CachedSeen, Check, CountSource,
    EFFORT_ASK_LIMIT, Failure, Findings, GranularOptions, GranularResult, Measured, NoAnswer,
    Parallel, RATE_FLOOR, Seats, Skipped, ask_budget, ask_budget_while_busy, probe_granular, run,
};
use tongs_core::run::{FixedJitter, FixedTimer, Timer, TokioTimer};
use tongs_core::units::{Millis, Tokens, UnixMillis};
use tongs_core::wire::{
    BudgetField, ExtraFault, ExtraField, ExtraFields, ReasoningBudget, ReasoningRule, WireError,
};
use tongs_fake::{
    Answer, Caps, CountsMode, Declares, Echo, ErrorObject, FakeServer, Finish, Profile, PropsRoute,
    Reply, ReuseModel as FakeReuse, StatusCode, ToolCallReply,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

fn weather(id: &str, city: &str) -> ToolCallReply {
    ToolCallReply::new(id, "get_weather", format!(r#"{{"city":"{city}"}}"#))
}

fn three_texts() -> [Reply; 3] {
    [
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("Keeper, lighthouse."),
    ]
}

fn two_calls() -> Reply {
    Reply::Answer(
        Answer::tool_call(weather("call_1", "Paris")).with_call(weather("call_2", "Rome")),
    )
}

fn llama_declares(parallel: bool) -> Declares {
    Declares {
        window: Some(16_384),
        build: Some("b13129-79fb30779".to_owned()),
        slots: Some(1),
        caps: Some(Caps {
            tools: true,
            parallel,
        }),
        thinking_off: None,
        reasoning_budget: None,
        cache_release: None,
    }
}

async fn llama(replies: impl IntoIterator<Item = Reply>, parallel: bool) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(llama_declares(parallel))
        .prompt_rate(909)
        .replies(replies)
        .start()
        .await?)
}

async fn probe(server: &FakeServer) -> Res<Findings> {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let seats = Seats {
        clock: &SystemClock,
        timer: &TokioTimer,
    };
    Ok(run(
        &engine,
        &seats,
        SystemClock.now(),
        ReasoningRule::Send,
        &ExtraFields::new(),
    )
    .await)
}

fn four(tool: Reply) -> [Reply; 4] {
    let [a, b, c] = three_texts();
    [a, b, c, tool]
}

#[tokio::test]
async fn a_full_featured_engine_passes_every_check_with_the_numbers_it_showed() -> Res<()> {
    let server = llama(four(two_calls()), true).await?;
    let found = probe(&server).await?;
    let requests = server.requests();
    server.shutdown().await?;

    assert_eq!(found.requests, 4, "{found:#?}");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .count(),
        4,
        "four chat requests reached the server"
    );
    let Check::Passed(usage) = found.usage else {
        return Err(format!("usage: {:?}", found.usage).into());
    };
    assert!(
        usage.prompt >= RATE_FLOOR && usage.completion.get() > 0,
        "{usage:?}"
    );
    let Check::Passed(CachedSeen { counts, from }) = found.cached else {
        return Err(format!("cached: {:?}", found.cached).into());
    };
    assert_eq!(from, CountSource::Usage);
    assert_eq!(
        counts.prompt.get() - counts.cached.get(),
        4,
        "the fake's llama-server re-reads 4 tokens of an exact repeat, as the capture shows"
    );
    let Check::Passed(speed) = found.speed else {
        return Err(format!("speed: {:?}", found.speed).into());
    };
    assert_eq!(speed.rate, Tokens::new(909));
    assert!(speed.computed >= RATE_FLOOR, "{speed:?}");
    let Check::Passed(reuse) = found.reuse else {
        return Err(format!("reuse: {:?}", found.reuse).into());
    };
    assert_eq!(reuse.model.to_string(), "live-append:4");
    assert_eq!(
        reuse.first.cached,
        Tokens::new(0),
        "the first request found nothing cached"
    );
    let Check::Passed(tools) = found.tools else {
        return Err(format!("tools: {:?}", found.tools).into());
    };
    assert_eq!(tools.calls, 2);
    assert_eq!(tools.parallel, Parallel::Seen { calls: 2 });
    Ok(())
}

#[tokio::test]
async fn the_probe_asks_for_one_call_when_the_server_declares_no_parallel_calls() -> Res<()> {
    let server = llama(four(Reply::tool_call(weather("call_1", "Paris"))), false).await?;
    let found = probe(&server).await?;
    let asked = server
        .requests()
        .last()
        .map(|request| request.body.clone())
        .ok_or("no request")?;
    server.shutdown().await?;
    assert!(
        asked.contains("Paris right now?") && !asked.contains("Rome"),
        "{asked}"
    );
    let Check::Passed(tools) = found.tools else {
        return Err(format!("tools: {:?}", found.tools).into());
    };
    assert_eq!((tools.calls, tools.parallel), (1, Parallel::NotAsked));
    Ok(())
}

#[tokio::test]
async fn two_were_asked_for_and_one_came_is_named_not_failed() -> Res<()> {
    let server = llama(four(Reply::tool_call(weather("call_1", "Paris"))), true).await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    let Check::Passed(tools) = found.tools else {
        return Err(format!("tools: {:?}", found.tools).into());
    };
    assert_eq!(
        tools.parallel,
        Parallel::OneCall,
        "the call itself came back native"
    );
    Ok(())
}

#[tokio::test]
async fn a_call_that_comes_back_as_text_is_named_and_so_is_an_answer_with_no_call() -> Res<()> {
    let as_text = r#"{"name":"get_weather","arguments":{"city":"Paris"}}"#;
    let server = llama(four(Reply::text(as_text)), true).await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    assert_eq!(found.tools, Check::Failed(Failure::CallAsText));

    let server = llama(four(Reply::text("It is sunny in Paris.")), true).await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    assert_eq!(found.tools, Check::Failed(Failure::NoCall));

    let broken = Reply::tool_call(ToolCallReply::new("call_1", "get_weather", "{not json"));
    let server = llama(four(broken), true).await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    assert!(
        matches!(&found.tools, Check::Failed(Failure::BadCall { name, arguments }) if name == "get_weather" && arguments == "{not json"),
        "{:?}",
        found.tools
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_reports_no_counts_gets_two_requests_and_each_gap_named() -> Res<()> {
    let [a, _, _] = three_texts();
    let server = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::Unreported)
        .replies([a, Reply::tool_call(weather("call_1", "Paris"))])
        .start()
        .await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    assert_eq!(
        found.requests, 2,
        "nothing a repeat could show, so none was sent: {found:#?}"
    );
    assert_eq!(found.usage, Check::Failed(Failure::NoUsage));
    assert_eq!(found.cached, Check::NotDeclared);
    assert_eq!(found.speed, Check::NotDeclared);
    assert_eq!(found.reuse, Check::NotChecked(Skipped::CountsNotReported));
    assert!(matches!(found.tools, Check::Passed(_)), "{:?}", found.tools);
    Ok(())
}

#[tokio::test]
async fn a_server_that_sends_timings_and_no_usage_still_counts_its_cache() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::TimingsOnly)
        .prompt_rate(500)
        .replies(four(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    assert_eq!(found.usage, Check::Failed(Failure::NoUsage));
    assert!(
        matches!(
            found.cached,
            Check::Passed(CachedSeen {
                from: CountSource::Timings,
                ..
            })
        ),
        "{:?}",
        found.cached
    );
    assert!(matches!(found.speed, Check::Passed(_)), "{:?}", found.speed);
    assert!(matches!(found.reuse, Check::Passed(_)), "{:?}", found.reuse);
    Ok(())
}

#[tokio::test]
async fn a_server_with_usage_only_has_no_speed_to_report_and_one_that_reuses_nothing_says_so()
-> Res<()> {
    let server = FakeServer::builder(Profile::Plain)
        .replies(four(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    assert!(matches!(found.usage, Check::Passed(_)), "{:?}", found.usage);
    assert_eq!(
        found.speed,
        Check::NotDeclared,
        "usage only: no timings, no rate"
    );
    assert!(
        matches!(found.reuse, Check::Failed(Failure::NoReuse { prompt }) if prompt >= RATE_FLOOR),
        "{:?}",
        found.reuse
    );
    let kept = found.facts("unknown");
    assert!(kept.reuse.is_none() && kept.prefill.is_none(), "{kept:?}");
    Ok(())
}

#[tokio::test]
async fn a_refused_first_request_stops_the_run_with_the_reason_and_asks_nothing_more() -> Res<()> {
    let refused = Reply::error(
        StatusCode::BAD_REQUEST,
        "unsupported parameter: stream_options",
    );
    let server = llama([refused], true).await?;
    let found = probe(&server).await?;
    let chats = server
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .count();
    server.shutdown().await?;
    assert_eq!((found.requests, chats), (1, 1), "{found:#?}");
    assert!(
        matches!(&found.usage, Check::Failed(Failure::Request(error)) if error.to_string().starts_with("http_400: ")),
        "{:?}",
        found.usage
    );
    assert_eq!(found.cached, Check::NotChecked(Skipped::PlainRequestFailed));
    assert_eq!(found.speed, Check::NotChecked(Skipped::PlainRequestFailed));
    assert_eq!(found.reuse, Check::NotChecked(Skipped::PlainRequestFailed));
    assert_eq!(found.tools, Check::NotChecked(Skipped::PlainRequestFailed));
    Ok(())
}

#[tokio::test]
async fn a_server_that_goes_silent_ends_the_run_at_its_bound_with_every_check_not_tried() -> Res<()>
{
    let server = llama([Reply::Stall(Answer::text("A keeper"))], true).await?;
    let clock = Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000)));
    let timer = FixedTimer::new(Arc::clone(&clock));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let seats = Seats {
        clock: &*clock,
        timer: &timer,
    };
    assert_eq!(
        BOUND.get(),
        60_000,
        "the whole doctor, its connect and its questions, is bound to one minute"
    );
    let before = clock.now();
    let found = run(
        &engine,
        &seats,
        before,
        ReasoningRule::Send,
        &ExtraFields::new(),
    )
    .await;
    server.shutdown().await?;
    assert_eq!(found.requests, 1, "{found:#?}");
    assert_eq!(
        timer
            .slept()
            .iter()
            .map(|slept| slept.get())
            .collect::<Vec<_>>(),
        [BOUND.get()],
        "the request raced the whole bound"
    );
    assert_eq!(
        clock.now().get() - before.get(),
        BOUND.get(),
        "the clock moved by the bound"
    );
    assert_eq!(
        found.cached,
        Check::NotChecked(Skipped::Bound),
        "the cached count was not asked once the bound was spent"
    );
    assert_eq!(found.usage, Check::NotChecked(Skipped::Bound));
    assert_eq!(found.tools, Check::NotChecked(Skipped::Bound));
    Ok(())
}

#[tokio::test]
async fn a_connect_that_took_part_of_the_minute_leaves_the_questions_the_rest_of_it() -> Res<()> {
    let server = llama([Reply::Stall(Answer::text("A keeper"))], true).await?;
    let clock = Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000)));
    let timer = FixedTimer::new(Arc::clone(&clock));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let seats = Seats {
        clock: &*clock,
        timer: &timer,
    };
    let connect_took = 45_000;
    let began = UnixMillis::new(clock.now().get() - connect_took);
    let found = run(
        &engine,
        &seats,
        began,
        ReasoningRule::Send,
        &ExtraFields::new(),
    )
    .await;
    server.shutdown().await?;
    assert_eq!(found.requests, 1, "{found:#?}");
    assert_eq!(
        timer
            .slept()
            .iter()
            .map(|slept| slept.get())
            .collect::<Vec<_>>(),
        [BOUND.get() - connect_took],
        "the request raced what the connect left of the bound, not the whole bound"
    );
    assert_eq!(
        found.usage,
        Check::NotChecked(Skipped::Bound),
        "the bound ended the first request"
    );
    Ok(())
}

#[tokio::test]
async fn what_a_run_measured_becomes_probed_facts_with_the_requests_and_the_build_behind_them()
-> Res<()> {
    let server = llama(four(two_calls()), true).await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    let kept = found.facts("b13129-79fb30779");
    let reuse = kept.reuse.ok_or("no reuse fact")?;
    assert_eq!(reuse.value.to_string(), "live-append:4");
    assert_eq!(
        reuse.source,
        FactSource::Probed {
            requests: 3,
            server_version: "b13129-79fb30779".to_owned()
        }
    );
    let prefill = kept.prefill.ok_or("no prefill fact")?;
    assert_eq!(prefill.value.get(), Tokens::new(909));
    assert_eq!(
        prefill.source,
        FactSource::Probed {
            requests: 1,
            server_version: "b13129-79fb30779".to_owned()
        }
    );
    Ok(())
}

fn rate(tokens: u64, build: &str) -> Res<Fact<PrefillRate>> {
    let rate = PrefillRate::per_second(Tokens::new(tokens)).ok_or("a rate of zero")?;
    Ok(Fact::probed(rate, 1, build))
}

#[test]
fn a_declared_thinking_budget_is_a_fact_to_keep_that_goes_over_the_stored_one_and_leaves_the_others()
-> Res<()> {
    let stored = EngineFacts {
        prefill: Some(rate(500, "b1")?),
        ..EngineFacts::default()
    };
    let declared = Fact::declared(ThinkingBudget::PerRequest, "/props");
    let measured = Measured {
        reuse: None,
        prefill: None,
        budget: Some(declared.clone()),
    };
    assert!(
        !measured.is_empty(),
        "a run that measured nothing but read a declaration has a fact to keep"
    );
    let merged = measured.over(stored.clone());
    assert_eq!(merged.budget, Some(declared), "the declaration is kept");
    assert_eq!(merged.prefill, stored.prefill, "and the stored rate stays");
    let silent = Measured {
        reuse: None,
        prefill: None,
        budget: None,
    };
    assert_eq!(silent.over(merged.clone()).budget, merged.budget);
    Ok(())
}

#[test]
fn what_a_run_measured_goes_over_the_stored_facts_it_names_and_leaves_every_other_as_it_was()
-> Res<()> {
    let stored = EngineFacts {
        reuse: Some(Fact::probed("whole".parse::<ReuseModel>()?, 3, "b1")),
        prefill: Some(rate(500, "b1")?),
        ..EngineFacts::default()
    };
    let measured = Measured {
        reuse: None,
        prefill: Some(rate(909, "b2")?),
        budget: None,
    };
    let merged = measured.over(stored.clone());
    assert_eq!(
        merged.reuse, stored.reuse,
        "a fact not measured stays as stored"
    );
    assert_eq!(
        merged.prefill,
        Some(rate(909, "b2")?),
        "a fact measured is the probed one"
    );
    assert_eq!(merged.echo, stored.echo, "the echo is not a probe's to say");
    assert_eq!(
        merged.tenancy, stored.tenancy,
        "the tenancy is not a probe's to say"
    );
    let measured = Measured {
        reuse: Some(Fact::probed(
            "live-append:4".parse::<ReuseModel>()?,
            3,
            "b2",
        )),
        prefill: None,
        budget: None,
    };
    let merged = measured.over(stored.clone());
    assert_eq!(
        merged.reuse,
        Some(Fact::probed(
            "live-append:4".parse::<ReuseModel>()?,
            3,
            "b2"
        )),
        "the rule measured replaces the stored one"
    );
    assert_eq!(merged.prefill, stored.prefill, "the stored rate stays");
    let none = Measured {
        reuse: None,
        prefill: None,
        budget: None,
    };
    assert!(none.is_empty(), "no fact measured");
    assert_eq!(
        none.over(stored.clone()),
        stored,
        "nothing measured, nothing changed"
    );
    Ok(())
}

async fn ask(server: &FakeServer) -> Res<BudgetAsked> {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    Ok(ask_budget(
        &engine,
        &TokioTimer,
        ReasoningBudget::Tokens(4096),
        None,
        &ExtraFields::new(),
    )
    .await?)
}

struct AnnouncedWaits {
    clock: Arc<FixedClock>,
    announced: AtomicBool,
}

impl AnnouncedWaits {
    fn new() -> Self {
        Self {
            clock: Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000))),
            announced: AtomicBool::new(false),
        }
    }
}

impl Timer for AnnouncedWaits {
    fn sleep(&self, duration: Millis) -> BoxFuture<'_, ()> {
        if self.announced.swap(false, Ordering::SeqCst) {
            self.clock.advance(duration);
            return Box::pin(std::future::ready(()));
        }
        Box::pin(std::future::pending())
    }
}

struct Waited {
    asked: BudgetAsked,
    waits: Vec<AskAgain>,
    bodies: Vec<String>,
}

impl Waited {
    fn after_ms(&self) -> Vec<u64> {
        self.waits.iter().map(|wait| wait.after.get()).collect()
    }
}

async fn ask_again(
    replies: impl IntoIterator<Item = Reply>,
    limit: Millis,
    jitter: FixedJitter,
) -> Res<Waited> {
    let server = llama(replies, false).await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let timer = AnnouncedWaits::new();
    let seats = Seats {
        clock: timer.clock.as_ref(),
        timer: &timer,
    };
    let mut waits = Vec::new();
    let asked = ask_budget_while_busy(
        &engine,
        &seats,
        &jitter,
        &question(&ExtraFields::new(), limit),
        &mut |again| {
            timer.announced.store(true, Ordering::SeqCst);
            waits.push(again);
        },
    )
    .await?;
    let bodies = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| request.body)
        .collect();
    server.shutdown().await?;
    Ok(Waited {
        asked,
        waits,
        bodies,
    })
}

fn busy(status: StatusCode, after: Option<u64>) -> Reply {
    Reply::Error {
        status,
        error: ErrorObject::new("rate_limit_error", "slow down"),
        retry_after: after.map(|seconds| Duration::from_secs(seconds).into()),
    }
}

const fn question(extra: &ExtraFields, limit: Millis) -> BusyQuestion<'_> {
    BusyQuestion {
        budget: ReasoningBudget::Tokens(4096),
        field: None,
        extra,
        limit,
    }
}

#[tokio::test]
async fn a_429_to_the_budget_question_is_asked_again_by_the_runs_schedule_with_the_same_bytes()
-> Res<()> {
    let limited = || busy(StatusCode::TOO_MANY_REQUESTS, None);
    let got = ask_again(
        [limited(), limited(), Reply::text("ok")],
        EFFORT_ASK_LIMIT,
        FixedJitter::middle(),
    )
    .await?;
    assert_eq!(got.asked, BudgetAsked::Taken);
    assert_eq!(
        got.waits,
        [(1, 1_000), (2, 2_000)].map(|(attempt, after)| AskAgain {
            attempt,
            of: 6,
            after: Millis::new(after),
            cause: RetryCause::Status(429),
        }),
        "each wait is told before it begins"
    );
    assert_eq!(got.bodies.len(), 3);
    assert!(
        got.bodies.iter().all(|body| *body == got.bodies[0]),
        "{:?}",
        got.bodies
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_is_always_busy_is_given_up_on_inside_the_limit_at_every_spread() -> Res<()> {
    assert_eq!(EFFORT_ASK_LIMIT.get(), 75_000);
    for (status, asks) in [
        (StatusCode::TOO_MANY_REQUESTS, 7),
        (StatusCode::SERVICE_UNAVAILABLE, 6),
    ] {
        for jitter in [
            FixedJitter::lowest(),
            FixedJitter::middle(),
            FixedJitter::highest(),
        ] {
            let replies = (0..20).map(|_| busy(status, None));
            let got = ask_again(replies, EFFORT_ASK_LIMIT, jitter).await?;
            assert_eq!(
                got.asked,
                BudgetAsked::NoAnswer(NoAnswer::Status(status.as_u16())),
                "{status} {jitter:?}"
            );
            assert_eq!(got.bodies.len(), asks, "{status} {jitter:?}");
            assert!(
                got.after_ms().iter().sum::<u64>() < EFFORT_ASK_LIMIT.get(),
                "{status} {jitter:?}: {:?}",
                got.waits
            );
            assert!(
                got.waits.iter().all(|wait| wait.attempt <= wait.of),
                "{:?}",
                got.waits
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_retry_after_is_waited_as_written_and_only_where_it_leaves_a_second_for_the_answer()
-> Res<()> {
    let after = |seconds| busy(StatusCode::TOO_MANY_REQUESTS, Some(seconds));
    for (limit, replies, waited) in [
        (75_000, vec![after(40), after(34)], vec![40_000, 34_000]),
        (75_000, vec![after(40), after(35)], vec![40_000]),
        (75_000, vec![after(61)], vec![]),
        (5_000, vec![after(4)], vec![4_000]),
        (5_000, vec![after(5)], vec![]),
        (0, vec![after(0)], vec![]),
    ] {
        let asks = waited.len() + 1;
        let told = format!("{limit} ms: {waited:?}");
        let settles = waited.len() == replies.len();
        let replies = replies.into_iter().chain([Reply::text("ok")]);
        let got = ask_again(replies, Millis::new(limit), FixedJitter::middle()).await?;
        assert_eq!(got.after_ms(), waited, "{told}");
        assert_eq!(got.bodies.len(), asks, "{told}");
        let asked = if settles {
            BudgetAsked::Taken
        } else {
            BudgetAsked::NoAnswer(NoAnswer::Status(429))
        };
        assert_eq!(got.asked, asked, "{told}");
    }
    Ok(())
}

#[tokio::test]
async fn a_spent_quota_is_named_and_not_asked_again() -> Res<()> {
    let spent = Reply::Error {
        status: StatusCode::TOO_MANY_REQUESTS,
        error: ErrorObject::new("insufficient_quota", "You exceeded your current quota."),
        retry_after: None,
    };
    let got = ask_again(
        [spent, Reply::text("never sent")],
        EFFORT_ASK_LIMIT,
        FixedJitter::middle(),
    )
    .await?;
    assert_eq!(got.asked, BudgetAsked::NoAnswer(NoAnswer::QuotaSpent));
    assert!(got.waits.is_empty() && got.bodies.len() == 1);
    Ok(())
}

#[tokio::test]
async fn a_connection_lost_after_the_connect_is_asked_again_as_a_run_asks_it() -> Res<()> {
    let server = llama([Reply::text("ok")], false).await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    server.shutdown().await?;
    let timer = AnnouncedWaits::new();
    let seats = Seats {
        clock: timer.clock.as_ref(),
        timer: &timer,
    };
    let mut causes = Vec::new();
    let asked = ask_budget_while_busy(
        &engine,
        &seats,
        &FixedJitter::middle(),
        &question(&ExtraFields::new(), EFFORT_ASK_LIMIT),
        &mut |again| {
            timer.announced.store(true, Ordering::SeqCst);
            causes.push(again.cause);
        },
    )
    .await?;
    assert_eq!(causes, [RetryCause::Connect; 5]);
    assert_eq!(asked, BudgetAsked::NoAnswer(NoAnswer::Connect));
    Ok(())
}

#[tokio::test]
async fn a_server_that_answers_the_budget_question_did_not_refuse_the_field_and_one_small_request_carried_it()
-> Res<()> {
    let server = llama([Reply::text("ok")], false).await?;
    let asked = ask(&server).await?;
    let chats: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .collect();
    server.shutdown().await?;
    assert_eq!(asked, BudgetAsked::Taken);
    assert_eq!(chats.len(), 1, "one request, and no other");
    let body: serde_json::Value = serde_json::from_str(&chats[0].body)?;
    assert_eq!(body["reasoning_budget"], 4096, "{body}");
    assert_eq!(body["max_tokens"], 1, "one answer token: {body}");
    assert_eq!(
        body["messages"].as_array().map(Vec::len),
        Some(1),
        "one short message: {body}"
    );
    assert!(
        body.get("tools")
            .is_none_or(|tools| tools.as_array().is_some_and(Vec::is_empty)),
        "no tools: {body}"
    );
    let model = body["model"].as_str().ok_or("the model")?;
    assert_eq!(
        chats[0].body,
        format!(
            r#"{{"model":"{model}","max_tokens":1,"reasoning_budget":4096,"stream":true,"stream_options":{{"include_usage":true}},"messages":[{{"role":"user","content":"Say ok."}}]}}"#
        ),
        "the one request that asks whether a server takes a thinking budget is these bytes and no others"
    );
    let fact = asked.fact("b13129-79fb30779").ok_or("a fact")?;
    assert_eq!(fact.value, ThinkingBudget::PerRequest);
    assert_eq!(
        fact.source,
        FactSource::Probed {
            requests: 1,
            server_version: "b13129-79fb30779".to_owned()
        },
        "what the ask settled is a probed fact of one request, not a declared one"
    );
    Ok(())
}

#[tokio::test]
async fn only_a_400_or_a_422_is_a_refusal_of_the_field_and_it_is_kept_as_one() -> Res<()> {
    for status in [StatusCode::BAD_REQUEST, StatusCode::UNPROCESSABLE_ENTITY] {
        let server = llama(
            [Reply::error(status, "unknown field: reasoning_budget")],
            false,
        )
        .await?;
        let asked = ask(&server).await?;
        server.shutdown().await?;
        assert_eq!(
            asked,
            BudgetAsked::Refused {
                status: status.as_u16()
            }
        );
        let fact = asked.fact("unknown").ok_or("a fact")?;
        assert_eq!(fact.value, ThinkingBudget::Refused, "{status}");
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_that_says_nothing_of_the_field_settles_nothing_and_keeps_nothing() -> Res<()> {
    for status in [
        StatusCode::UNAUTHORIZED,
        StatusCode::FORBIDDEN,
        StatusCode::NOT_FOUND,
        StatusCode::REQUEST_TIMEOUT,
        StatusCode::TOO_MANY_REQUESTS,
        StatusCode::INTERNAL_SERVER_ERROR,
        StatusCode::SERVICE_UNAVAILABLE,
    ] {
        let server = llama(
            [Reply::error(
                status,
                "a refusal that is not about the field",
            )],
            false,
        )
        .await?;
        let asked = ask(&server).await?;
        server.shutdown().await?;
        assert_eq!(
            asked,
            BudgetAsked::NoAnswer(NoAnswer::Status(status.as_u16())),
            "{status}: a wrong key, a missing route and a busy server are not a server that refuses a budget"
        );
        assert!(asked.fact("unknown").is_none(), "{status}: nothing is kept");
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_stays_silent_is_given_the_limit_and_no_more_and_nothing_is_kept() -> Res<()>
{
    let server = llama([Reply::Stall(Answer::text("ok"))], false).await?;
    let clock = Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000)));
    let timer = FixedTimer::new(Arc::clone(&clock));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let asked = ask_budget(
        &engine,
        &timer,
        ReasoningBudget::Tokens(4096),
        None,
        &ExtraFields::new(),
    )
    .await?;
    server.shutdown().await?;
    assert_eq!(asked, BudgetAsked::NoAnswer(NoAnswer::TimedOut));
    assert_eq!(BUDGET_ASK_LIMIT.get(), 10_000);
    assert_eq!(
        timer
            .slept()
            .iter()
            .map(|slept| slept.get())
            .collect::<Vec<_>>(),
        [BUDGET_ASK_LIMIT.get()],
        "the request raced the limit, once"
    );
    assert!(asked.fact("unknown").is_none());
    Ok(())
}

#[tokio::test]
async fn a_whole_sequence_server_passes_reuse_in_every_count_shape_tongs_reads() -> Res<()> {
    let shapes = [
        ("usage", CountsMode::Usage, CountSource::Usage),
        (
            "usage+timings",
            CountsMode::UsageAndTimings,
            CountSource::Usage,
        ),
        ("timings", CountsMode::TimingsOnly, CountSource::Timings),
        (
            "usage totals + timings",
            CountsMode::UsageTotalsAndTimings,
            CountSource::Timings,
        ),
        ("usage on hit", CountsMode::UsageOnHit, CountSource::Usage),
    ];
    for (name, mode, source) in shapes {
        let server = FakeServer::builder(Profile::Slot)
            .props(PropsRoute::Sees)
            .declares(llama_declares(true))
            .reuse(FakeReuse::Whole)
            .echo(Echo::default())
            .counts(mode)
            .prompt_rate(324)
            .replies(four(two_calls()))
            .start()
            .await?;
        let found = probe(&server).await?;
        server.shutdown().await?;
        let Check::Passed(reuse) = found.reuse else {
            return Err(format!(
                "{name}: expected reuse to pass as whole, got {:?}",
                found.reuse
            )
            .into());
        };
        assert_eq!(
            reuse.model,
            ReuseModel::Whole,
            "{name}: repeat kept {} of {}, extension kept {} of {}",
            reuse.repeat.cached.get(),
            reuse.repeat.prompt.get(),
            reuse.extended.cached.get(),
            reuse.extended.prompt.get()
        );
        assert_eq!(
            reuse.repeat.cached,
            Tokens::new(0),
            "{name}: the exact repeat re-read all tokens"
        );
        assert!(
            reuse.extended.cached >= reuse.repeat.prompt,
            "{name}: the extension reused at least the prior prompt"
        );
        let Check::Passed(CachedSeen { counts, from }) = found.cached else {
            return Err(format!("{name}: expected cached to pass, got {:?}", found.cached).into());
        };
        assert_eq!(from, source, "{name}: cached source");
        assert_eq!(
            counts, reuse.extended,
            "{name}: when the repeat cached 0 and the extension reused, cached reports the extension"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_server_with_usage_totals_and_no_cache_counts_reports_reuse_as_not_reported() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::UsageWithoutCached)
        .replies(four(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let found = probe(&server).await?;
    server.shutdown().await?;
    assert!(
        matches!(found.usage, Check::Passed(_)),
        "usage totals passed: {:?}",
        found.usage
    );
    assert_eq!(
        found.cached,
        Check::NotDeclared,
        "no cached count was reported"
    );
    assert_eq!(
        found.reuse,
        Check::NotChecked(Skipped::CountsNotReported),
        "no cached count means reuse is not reported, never failed"
    );
    assert!(
        matches!(found.tools, Check::Passed(_)),
        "tools still checked: {:?}",
        found.tools
    );
    Ok(())
}

#[tokio::test]
async fn the_tool_probe_allows_room_for_thinking_and_names_the_cut_limit() -> Res<()> {
    let cut = Reply::Answer(
        Answer::text("")
            .with_reasoning("Reasoning about the weather in Paris and Rome")
            .with_finish(Finish::Length),
    );
    let server = llama(four(cut), true).await?;
    let found = probe(&server).await?;
    let tool_body = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .nth(3)
        .map(|request| request.body)
        .ok_or("missing tool request")?;
    server.shutdown().await?;
    assert!(
        tool_body.contains(r#""max_tokens":2048"#),
        "tool request leaves room for thinking models: {tool_body}"
    );
    assert_eq!(
        found.tools,
        Check::NotChecked(Skipped::CutByLimit {
            allowed: Tokens::new(2048)
        }),
        "a cut answer is not_checked with the 2048 limit, never failed"
    );
    Ok(())
}

#[tokio::test]
async fn the_budget_question_carries_the_configured_budget_field_when_set() -> Res<()> {
    let server = llama([Reply::text("ok")], false).await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let field = BudgetField::new("reasoning_budget_tokens")?;
    let asked = ask_budget(
        &engine,
        &TokioTimer,
        ReasoningBudget::Tokens(4096),
        Some(&field),
        &ExtraFields::new(),
    )
    .await?;
    let chats: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .collect();
    server.shutdown().await?;
    assert_eq!(asked, BudgetAsked::Taken);
    let body: serde_json::Value = serde_json::from_str(&chats[0].body)?;
    assert_eq!(body["reasoning_budget_tokens"], 4096, "{body}");
    assert!(body.get("reasoning_budget").is_none(), "{body}");
    Ok(())
}

#[tokio::test]
async fn every_probe_request_carries_the_extra_fields_in_the_same_bytes() -> Res<()> {
    let mut replies = four(two_calls()).to_vec();
    replies.push(Reply::text("ok"));
    let server = llama(replies, true).await?;
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let seats = Seats {
        clock: &SystemClock,
        timer: &TokioTimer,
    };
    let mut extra = ExtraFields::new();
    extra.insert(
        ExtraField::new("provider")?,
        serde_json::json!({"only": ["one/fp8"], "allow_fallbacks": false}),
    );
    let found = run(
        &engine,
        &seats,
        SystemClock.now(),
        ReasoningRule::Send,
        &extra,
    )
    .await;
    let asked = ask_budget(
        &engine,
        &TokioTimer,
        ReasoningBudget::Tokens(4096),
        None,
        &extra,
    )
    .await?;
    let before = server.requests().len();
    let nested = BudgetField::new("provider.max_tokens")?;
    let refused = ask_budget(
        &engine,
        &TokioTimer,
        ReasoningBudget::Tokens(4096),
        Some(&nested),
        &extra,
    )
    .await;
    assert!(
        matches!(
            refused,
            Err(WireError::BadExtraField { ref given, why: ExtraFault::ExtraField }) if given == "provider"
        ),
        "an extra field in the place the budget is written is an error, not a field left out: {refused:?}"
    );
    assert_eq!(server.requests().len(), before, "and nothing is sent");
    tongs_core::probe::ask_count(&engine, &TokioTimer, &extra).await;
    let posts: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST")
        .collect();
    server.shutdown().await?;
    assert_eq!(found.requests, 4, "{found:#?}");
    assert_eq!(asked, BudgetAsked::Taken);
    assert_eq!(
        posts.len(),
        6,
        "four checks, the budget question, the count"
    );
    let sent = r#","provider":{"allow_fallbacks":false,"only":["one/fp8"]},"stream":true"#;
    for post in &posts {
        assert!(
            post.body.contains(sent),
            "{} was sent without the fields, or with other bytes: {}",
            post.path,
            post.body
        );
    }
    Ok(())
}

async fn granular_probe(server: &FakeServer, options: GranularOptions) -> Res<GranularResult> {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let seats = Seats {
        clock: &SystemClock,
        timer: &TokioTimer,
    };
    Ok(probe_granular(
        &engine,
        &seats,
        SystemClock.now(),
        options,
        &ExtraFields::new(),
    )
    .await)
}

#[tokio::test]
async fn probe_granular_measures_hosted_openai_glm_and_deepseek_rules_end_to_end() -> Res<()> {
    let hosted = FakeServer::builder(Profile::Hosted)
        .replies((0..32).map(|_| Reply::text("ok")))
        .start()
        .await?;
    let result = granular_probe(
        &hosted,
        GranularOptions {
            known_zero_at: Some(Tokens::new(232)),
            ..GranularOptions::default()
        },
    )
    .await?;
    hosted.shutdown().await?;
    let GranularResult::Measured(seen) = result else {
        return Err(format!("expected Measured for Profile::Hosted, got {result:#?}").into());
    };
    assert_eq!(
        seen.model.to_string(),
        "granular:1024:128",
        "Profile::Hosted granular rule is measured exactly"
    );
    assert!(
        seen.requests <= 20,
        "measured granular:1024:128 in bounded requests: {}",
        seen.requests
    );
    let fact = seen.fact("unknown");
    assert_eq!(
        fact.source,
        FactSource::Probed {
            requests: seen.requests,
            server_version: "unknown".to_owned(),
        },
        "measured granular fact is tagged as Probed with its exact request count"
    );

    let glm = FakeServer::builder(Profile::Hosted)
        .reuse(FakeReuse::Granular {
            min: tongs_fake::Tokens::new(4096),
            step: tongs_fake::Tokens::new(64),
        })
        .replies((0..36).map(|_| Reply::text("ok")))
        .start()
        .await?;
    let result = granular_probe(&glm, GranularOptions::default()).await?;
    glm.shutdown().await?;
    let GranularResult::Measured(seen) = result else {
        return Err(format!("expected Measured for granular:4096:64, got {result:#?}").into());
    };
    assert_eq!(
        seen.model.to_string(),
        "granular:4096:64",
        "GLM-5.4-shaped 4096-min 64-token step rule is measured exactly"
    );

    let deepseek = FakeServer::builder(Profile::Hosted)
        .reuse(FakeReuse::Granular {
            min: tongs_fake::Tokens::new(64),
            step: tongs_fake::Tokens::new(64),
        })
        .replies((0..32).map(|_| Reply::text("ok")))
        .start()
        .await?;
    let result = granular_probe(&deepseek, GranularOptions::default()).await?;
    deepseek.shutdown().await?;
    let GranularResult::Measured(seen) = result else {
        return Err(format!("expected Measured for granular:64:64, got {result:#?}").into());
    };
    assert_eq!(
        seen.model.to_string(),
        "granular:64:64",
        "small-min DeepSeek-shaped rule is measured exactly"
    );
    Ok(())
}

#[tokio::test]
async fn probe_granular_distinguishes_no_reuse_live_append_unreported_and_cancel_safety() -> Res<()>
{
    let plain = FakeServer::builder(Profile::Plain)
        .replies((0..8).map(|_| Reply::text("ok")))
        .start()
        .await?;
    let result = granular_probe(&plain, GranularOptions::default()).await?;
    plain.shutdown().await?;
    assert!(
        matches!(result, GranularResult::NoReuse { requests: 2, .. }),
        "non-caching server stops after 1 pair with NoReuse: {result:#?}"
    );

    let slot = FakeServer::builder(Profile::Slot)
        .replies((0..16).map(|_| Reply::text("ok")))
        .start()
        .await?;
    let result = granular_probe(&slot, GranularOptions::default()).await?;
    slot.shutdown().await?;
    assert!(
        matches!(result, GranularResult::NoRule { .. }),
        "live-append server is rejected as NoRule: {result:#?}"
    );

    let silent_counts = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::Unreported)
        .replies((0..8).map(|_| Reply::text("ok")))
        .start()
        .await?;
    let result = granular_probe(&silent_counts, GranularOptions::default()).await?;
    silent_counts.shutdown().await?;
    assert!(
        matches!(result, GranularResult::CountsNotReported { requests: 2 }),
        "unreported cached counts stop cleanly: {result:#?}"
    );

    let drop_server = FakeServer::builder(Profile::Hosted)
        .replies(
            std::iter::once(Reply::Stall(Answer::text("ok")))
                .chain((0..32).map(|_| Reply::text("ok"))),
        )
        .start()
        .await?;
    let drop_engine =
        OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&drop_server.url())?)).await?;
    {
        let seats = Seats {
            clock: &SystemClock,
            timer: &TokioTimer,
        };
        let none = ExtraFields::new();
        let mut fut = std::pin::pin!(probe_granular(
            &drop_engine,
            &seats,
            SystemClock.now(),
            GranularOptions::default(),
            &none,
        ));
        let wait_in_flight = async {
            loop {
                let seen = drop_server
                    .requests()
                    .iter()
                    .any(|req| req.path == "/v1/chat/completions");
                if seen {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(2)).await;
            }
        };
        let arrived = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::select! {
                _ = &mut fut => false,
                () = wait_in_flight => true,
            }
        })
        .await;
        assert!(
            matches!(arrived, Ok(true)),
            "probe_granular should be awaiting the in-flight stalled request before drop: {arrived:?}"
        );
    }
    let seats = Seats {
        clock: &SystemClock,
        timer: &TokioTimer,
    };
    let after_drop = probe_granular(
        &drop_engine,
        &seats,
        SystemClock.now(),
        GranularOptions::default(),
        &ExtraFields::new(),
    )
    .await;
    drop_server.shutdown().await?;
    assert!(
        matches!(after_drop, GranularResult::Measured(_)),
        "engine remains usable after dropping probe_granular mid-await: {after_drop:#?}"
    );

    let stalled = FakeServer::builder(Profile::Hosted)
        .replies([Reply::Stall(Answer::text("ok"))])
        .start()
        .await?;
    let clock = Arc::new(FixedClock::new(UnixMillis::new(1_765_000_000_000)));
    let timer = FixedTimer::new(Arc::clone(&clock));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&stalled.url())?)).await?;
    let seats = Seats {
        clock: &*clock,
        timer: &timer,
    };
    let result = probe_granular(
        &engine,
        &seats,
        clock.now(),
        GranularOptions::default(),
        &ExtraFields::new(),
    )
    .await;
    stalled.shutdown().await?;
    assert!(
        matches!(result, GranularResult::Bound { requests: 1, .. }),
        "stalled server hits Bound cleanly on timer: {result:#?}"
    );
    Ok(())
}
