#![cfg(test)]
//! `tongs doctor`'s questions against `tongs-fake`, through the public API only: a full-featured engine and each gap an engine
//! can have, what each check comes to, how many requests were sent, what is kept as a fact, and the run's bound.

use std::sync::Arc;

use tongs_core::clock::{Clock, FixedClock, SystemClock};
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::entry::FactSource;
use tongs_core::facts::{EngineFacts, Fact, PrefillRate, ReuseModel, ThinkingBudget};
use tongs_core::probe::{
    BOUND, BUDGET_ASK_LIMIT, BudgetAsked, CachedSeen, Check, CountSource, Failure, Findings,
    GranularOptions, GranularResult, Measured, NoAnswer, Parallel, RATE_FLOOR, Seats, Skipped,
    ask_budget, probe_granular, run,
};
use tongs_core::run::{FixedTimer, TokioTimer};
use tongs_core::units::{Tokens, UnixMillis};
use tongs_core::wire::{BudgetField, ReasoningBudget, ReasoningRule};
use tongs_fake::{
    Answer, Caps, CountsMode, Declares, Echo, FakeServer, Finish, Profile, PropsRoute, Reply,
    ReuseModel as FakeReuse, StatusCode, ToolCallReply,
};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A call of the offered tool for `city`.
fn weather(id: &str, city: &str) -> ToolCallReply {
    ToolCallReply::new(id, "get_weather", format!(r#"{{"city":"{city}"}}"#))
}

/// The three answers to the plain, repeated and extended questions.
fn three_texts() -> [Reply; 3] {
    [
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("Keeper, lighthouse."),
    ]
}

/// The tool question answered with two calls in one turn.
fn two_calls() -> Reply {
    Reply::Answer(
        Answer::tool_call(weather("call_1", "Paris")).with_call(weather("call_2", "Rome")),
    )
}

/// What llama-server declares in the captured document, as far as the probe reads it.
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
    }
}

/// A llama-server-like fake with `replies`, a prompt rate of 909 a second and the declarations above.
async fn llama(replies: impl IntoIterator<Item = Reply>, parallel: bool) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(llama_declares(parallel))
        .prompt_rate(909)
        .replies(replies)
        .start()
        .await?)
}

/// Runs the probe against `server` on the real timer.
async fn probe(server: &FakeServer) -> Res<Findings> {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let seats = Seats {
        clock: &SystemClock,
        timer: &TokioTimer,
    };
    Ok(run(&engine, &seats, SystemClock.now(), ReasoningRule::Send).await)
}

/// The three answers to the text questions and then `tool`.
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
    let found = run(&engine, &seats, before, ReasoningRule::Send).await;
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
    let found = run(&engine, &seats, began, ReasoningRule::Send).await;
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

/// A prompt rate of `tokens` a second, probed once under `build`.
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
    // A run of a server that declares none leaves the stored declaration as it was.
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
    // Only the rate was measured: the stored reuse rule stays, the rate is the new one, and the facts a probe never
    // measures (the echo, the tenancy) are untouched.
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
    // The reuse rule measured replaces the stored one, with its own build.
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
    // A run that measured nothing changes nothing.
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

/// The budget question to `server`, on the real timer, and every request the server saw.
async fn ask(server: &FakeServer) -> Res<BudgetAsked> {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    Ok(ask_budget(&engine, &TokioTimer, ReasoningBudget::Tokens(4096), None).await)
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
    // 2026-12-13: the bytes of the question, whole. The model is the one the engine serves; the rest is the question: no system
    // message, one user message, one answer token, the field, then the streaming fields every request of the adapter carries.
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
    let asked = ask_budget(&engine, &timer, ReasoningBudget::Tokens(4096), None).await;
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

// 2026-12-13 (issue #23): a server that holds the whole sequence (re-reading the exact repeat, reusing the extension)
// passes as `whole` in every count shape tongs reads (usage, timings, usage totals + timings, and usage-on-hit).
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

// 2026-12-13 (issue #23): a server that reports usage totals without cached_tokens and no timings is not a reuse
// failure: cached is NotDeclared and reuse is NotChecked(CountsNotReported).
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

// 2026-12-13 (issue #23): the tool probe allows 2048 tokens for thinking models and marks a cut answer CutByLimit(2048).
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
    )
    .await;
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

/// Runs `probe_granular` against `server` on the real clock and timer.
async fn granular_probe(server: &FakeServer, options: GranularOptions) -> Res<GranularResult> {
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let seats = Seats {
        clock: &SystemClock,
        timer: &TokioTimer,
    };
    Ok(probe_granular(&engine, &seats, SystemClock.now(), options).await)
}

#[tokio::test]
async fn probe_granular_measures_hosted_openai_glm_and_deepseek_rules_end_to_end() -> Res<()> {
    // 1. Default Profile::Hosted -> granular:1024:128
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

    // 2. GLM-5.4-shaped hosted cache -> granular:4096:64 (measured live on api.z.ai 2026-12-14)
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

    // 3. DeepSeek-shaped cache -> granular:64:64 (small min == step)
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
    // Non-caching server -> NoReuse in 2 requests.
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

    // LiveAppend slot server -> NoRule (never misclassified as Granular).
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

    // Server reporting no cached counts -> CountsNotReported in 2 requests.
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

    // Drop / cancel safety (R17):
    // 1. Dropping the `probe_granular` future mid-await while a request is in flight cancels cleanly and leaves the
    //    engine usable for a subsequent call.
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
        let mut fut = std::pin::pin!(probe_granular(
            &drop_engine,
            &seats,
            SystemClock.now(),
            GranularOptions::default(),
        ));
        // Poll until `drop_server` has deterministically received the stalled request (R42: never rely on a fixed
        // wall-clock sleep to decide when the request is in flight).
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
        // Explicit drop mid-await.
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
    )
    .await;
    drop_server.shutdown().await?;
    assert!(
        matches!(after_drop, GranularResult::Measured(_)),
        "engine remains usable after dropping probe_granular mid-await: {after_drop:#?}"
    );

    // 2. Time-bound expiry: stalling server hits `Bound` cleanly on `FixedTimer`.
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
    let result = probe_granular(&engine, &seats, clock.now(), GranularOptions::default()).await;
    stalled.shutdown().await?;
    assert!(
        matches!(result, GranularResult::Bound { requests: 1, .. }),
        "stalled server hits Bound cleanly on timer: {result:#?}"
    );
    Ok(())
}
