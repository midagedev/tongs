#![cfg(test)]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;

use serde_json::Value;
use tongs_fake::{
    Answer, Caps, CountsMode, DeadPort, Declares, FakeServer, Finish, Profile, PropsRoute, Reply,
    ReuseModel, StatusCode, Tokens, ToolCallReply,
};

use common::{DEADLINE, Ran, Res, Tmp, tongs};

fn weather(id: &str, city: &str) -> ToolCallReply {
    ToolCallReply::new(id, "get_weather", format!(r#"{{"city":"{city}"}}"#))
}

fn texts() -> Vec<Reply> {
    vec![
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("Keeper, lighthouse."),
    ]
}

fn then(last: Reply) -> Vec<Reply> {
    let mut replies = texts();
    replies.push(last);
    replies
}

fn two_calls() -> Reply {
    Reply::Answer(
        Answer::tool_call(weather("call_1", "Paris")).with_call(weather("call_2", "Rome")),
    )
}

fn declares(parallel: bool) -> Declares {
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

async fn full(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(declares(true))
        .prompt_rate(909)
        .replies(replies)
        .start()
        .await?)
}

async fn doctor_in(url: &str, state: &Tmp, more: &[&str], vars: &[(&str, &str)]) -> Res<Ran> {
    let state = state.path().join("state");
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("doctor"),
        OsStr::new("--endpoint"),
        OsStr::new(url),
        OsStr::new("--state-dir"),
        state.as_os_str(),
    ];
    args.extend(more.iter().map(OsStr::new));
    tongs(DEADLINE, &args, vars).await
}

async fn doctor(server: &FakeServer, more: &[&str]) -> Res<Ran> {
    doctor_in(&server.url(), &Tmp::new()?, more, &[]).await
}

fn fits(text: &str) {
    for line in text.lines() {
        assert!(
            line.chars().count() <= 80,
            "a line of {} columns:\n{line}",
            line.chars().count()
        );
    }
}

fn counted(server: &FakeServer) -> Vec<(usize, usize)> {
    server
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| {
            (
                request.prompt_tokens.map_or(0, tongs_fake::Tokens::get),
                request.cached_tokens.map_or(0, tongs_fake::Tokens::get),
            )
        })
        .collect()
}

// RE-PIN(2026-12-12): every transcript of this file, the README's and the guide's gains one row after the five checks, `budget`.
// For an engine whose `/props` declares no budget (the fakes here declare none, as no captured document of `tests/shapes` does)
// it says `not declared` and the entry line to write; the row asks no request. No line that was there changed or moved.
// FAIL-first: the four goldens here fail with the row left out of the report (`doctor::report::text` without the chained
// row), as the mutant run records.
const FULL: &str = "server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls yes · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · 2 calls in one turn
✓ window  16384 tokens, read at /props · the config file names none
– count   POST /v1/chat/completions/input_tokens · not available: http_404: the
          server answered the count route with another status
– budget  not declared: set \"effort_field\": \"reasoning_budget\" (or
          \"budget_field\") in the entry

tongs will:
  - offer its tools and run the calls the model makes
  - show what each request kept and re-read, from the server's usage, and judge
    it against a floor where a reuse rule gives one
  - with --save, limit the wait for a first token at 30 s plus 4 times the
    prompt's size read at 909 tokens a second (a long prompt reads slower than
    this short one), and give a reopened session's re-read its seconds as an
    estimate
  - with --save, price a session and its tree by live-append:4, and judge each
    request against that rule's floor
  - use the window of 16384 the server declares for the context meter and
    compaction, unless `context` in the engine's entry names another
  - plan by tongs's own estimate, the last prompt's count, near the compaction
    line: the server counts nothing (http_404: the server answered the count
    route with another status)

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 909 tokens a second as this engine's facts
";

const GUIDE: &str = include_str!("../../../docs/guide.md");
const DOCTOR_DOC: &str = include_str!("../../../docs/doctor.md");

#[test]
fn the_doctor_doc_and_the_guide_show_what_doctor_prints_for_the_engine_that_does_everything() {
    for (name, text) in [("docs/doctor.md", DOCTOR_DOC), ("docs/guide.md", GUIDE)] {
        assert!(
            text.contains(FULL),
            "{name} holds the transcript of the full-featured engine exactly as the test above pins it"
        );
    }
}

#[tokio::test]
async fn an_engine_that_does_everything_is_shown_row_by_row_with_the_numbers_it_counted() -> Res<()>
{
    let server = full(then(two_calls())).await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.stderr, "");
    assert_eq!(ran.stdout, FULL);
    fits(&ran.stdout);
    let seen = counted(&server);
    assert_eq!(seen.len(), 4, "four chat requests, no more: {seen:?}");
    assert_eq!(
        seen.first(),
        Some(&(256, 0)),
        "the first prompt, nothing kept"
    );
    assert_eq!(
        seen.get(1),
        Some(&(256, 252)),
        "the repeat re-reads 4 tokens"
    );
    assert_eq!(seen.get(2), Some(&(289, 271)), "the extension");
    server.shutdown().await?;
    Ok(())
}

const TEXT_CALL: &str = "server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls no · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✗ tools   call_as_text: the call came back as text, not as a tool call
✓ window  16384 tokens, read at /props · the config file names none
– count   POST /v1/chat/completions/input_tokens · not available: http_404: the
          server answered the count route with another status
– budget  not declared: set \"effort_field\": \"reasoning_budget\" (or
          \"budget_field\") in the entry

tongs will:
  - show what the model writes as its answer, a call written out as text
    included, and run nothing; start with --no-tools to leave the tools out, or
    serve a model whose template calls tools
  - show what each request kept and re-read, from the server's usage, and judge
    it against a floor where a reuse rule gives one
  - with --save, limit the wait for a first token at 30 s plus 4 times the
    prompt's size read at 909 tokens a second (a long prompt reads slower than
    this short one), and give a reopened session's re-read its seconds as an
    estimate
  - with --save, price a session and its tree by live-append:4, and judge each
    request against that rule's floor
  - use the window of 16384 the server declares for the context meter and
    compaction, unless `context` in the engine's entry names another
  - plan by tongs's own estimate, the last prompt's count, near the compaction
    line: the server counts nothing (http_404: the server answered the count
    route with another status)

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 909 tokens a second as this engine's facts
";

#[tokio::test]
async fn a_model_that_writes_its_call_as_text_is_named_and_the_exit_says_tools_do_not_work()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(declares(false))
        .prompt_rate(909)
        .replies(then(Reply::text(
            r#"{"name":"get_weather","arguments":{"city":"Paris"}}"#,
        )))
        .start()
        .await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(69), "unavailable: {}", ran.stderr);
    assert_eq!(ran.stderr, "", "the report is the explanation");
    assert_eq!(ran.stdout, TEXT_CALL);
    fits(&ran.stdout);
    let count = counted(&server).len();
    assert_eq!(
        count, 4,
        "one question about tools, with one call asked for"
    );
    server.shutdown().await?;
    Ok(())
}

fn cut_call() -> Reply {
    Reply::Answer(
        Answer::tool_call(ToolCallReply::new("call_1", "get_weather", ""))
            .with_reasoning("The user asks for the weather in Paris, so I should call get_weather with the city")
            .with_finish(Finish::Length),
    )
}

fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn cut_thought() -> Reply {
    Reply::Answer(
        Answer::text("")
            .with_reasoning(
                "The user asks for the weather in Paris, so I should call get_weather with",
            )
            .with_finish(Finish::Length),
    )
}

#[tokio::test]
async fn a_tool_answer_the_limit_cut_is_not_judged_and_the_report_claims_no_trouble_with_tools()
-> Res<()> {
    for (what, cut) in [
        ("the call named and its arguments not begun", cut_call()),
        ("reasoning and no call", cut_thought()),
    ] {
        let server = full(then(cut)).await?;
        let ran = doctor(&server, &[]).await?;
        assert_eq!(
            ran.code,
            Some(79),
            "{what}: incomplete, not unavailable: {}",
            ran.stderr
        );
        assert_eq!(ran.stderr, "", "{what}: the report is the explanation");
        fits(&ran.stdout);
        let shown = flat(&ran.stdout);
        // RE-PIN(2026-12-13, issue #23): the tool question now allows 2048 tokens (was 512) and reports a cut answer
        // with "cut at the length limit (2048 tokens), retry with ...".
        assert!(
            shown.contains(
                "– tools not checked: cut at the length limit (2048 tokens), retry with "
            ),
            "{what}: {}",
            ran.stdout
        );
        for word in [
            "bad_tool_call",
            "unknown_tool",
            "bad_arguments",
            "no_tool_call",
            "✗ tools",
        ] {
            assert!(
                !shown.contains(word),
                "{what}: a cut answer is no {word}: {}",
                ran.stdout
            );
        }
        assert!(
            shown.contains(
                "- not know whether the model calls tools: its answer was cut at the length limit (2048 tokens)"
            ),
            "{what}: {}",
            ran.stdout
        );
        let limits: Vec<bool> = server
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .map(|request| request.body.contains(r#""max_tokens":2048"#))
            .collect();
        assert_eq!(
            limits,
            [false, false, false, true],
            "{what}: only the tool question, the fourth request, asks for room to reason"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn the_json_says_a_cut_answer_was_not_checked_and_why() -> Res<()> {
    let server = full(then(cut_call())).await?;
    let ran = doctor(&server, &["--json"]).await?;
    assert_eq!(ran.code, Some(79), "stderr: {}", ran.stderr);
    let object: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(object["checks"]["tools"]["status"], "not_checked");
    assert_eq!(object["checks"]["tools"]["why"], "cut_by_limit");
    assert_eq!(object["can_run_tools"], false);
    server.shutdown().await?;
    Ok(())
}

fn cut_thought_plain() -> Reply {
    Reply::Answer(
        Answer::text("")
            .with_reasoning("Reading the paragraph about the lighthouse and")
            .with_finish(Finish::Length),
    )
}

#[tokio::test]
async fn answers_the_limit_cut_before_any_text_still_show_a_rule_and_save_keeps_it() -> Res<()> {
    let replies = vec![
        cut_thought_plain(),
        cut_thought_plain(),
        Reply::text("Keeper."),
        two_calls(),
    ];
    let server = full(replies).await?;
    let state = Tmp::new()?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✓ reuse live-append:4 ·")
            && shown.contains("the answers were cut at 32 tokens, before any text"),
        "the rule is read from the answers the server held, and the row says what they were: {}",
        ran.stdout
    );
    assert!(
        shown.contains("saved as this engine's facts, source probed: the reuse rule live-append:4 and the prompt rate"),
        "--save keeps the rule: {}",
        ran.stdout
    );
    let sent: Vec<String> = server
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| request.body.clone())
        .collect();
    assert_eq!(sent.len(), 4, "the extension is sent: {}", sent.len());
    assert!(
        sent.get(2).is_some_and(|body| body
            .contains(r#""reasoning_content":"Reading the paragraph about the lighthouse and""#)),
        "it carries the reasoning the server wrote, as a session's request would"
    );
    server.shutdown().await?;
    Ok(())
}

async fn steps_of_a_hundred(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(declares(true))
        .prompt_rate(909)
        .reuse(ReuseModel::Granular {
            min: Tokens::new(100),
            step: Tokens::new(100),
        })
        .replies(replies)
        .start()
        .await?)
}

#[tokio::test]
async fn counts_that_fit_no_rule_are_not_checked_after_cut_answers_and_failed_after_answers_with_text()
-> Res<()> {
    let server = steps_of_a_hundred(vec![
        cut_thought_plain(),
        cut_thought_plain(),
        Reply::text("Keeper."),
        two_calls(),
    ])
    .await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(0), "tools still pass: {}", ran.stderr);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("– reuse not checked: the answers were cut at 32 tokens, before any text, and the counts fit no rule (the repeat reused "),
        "the numbers are shown: {}",
        ran.stdout
    );
    assert!(!shown.contains("no_rule_fits"), "{}", ran.stdout);
    assert!(
        shown.contains("the plain questions' answers were cut at 32 tokens before any text"),
        "{}",
        ran.stdout
    );
    server.shutdown().await?;
    let said = || {
        Reply::Answer(
            Answer::text("A keeper tends a lighthouse.")
                .with_reasoning("Reading the paragraph first."),
        )
    };
    let server =
        steps_of_a_hundred(vec![said(), said(), Reply::text("Keeper."), two_calls()]).await?;
    let ran = doctor(&server, &[]).await?;
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✗ reuse no_rule_fits:"),
        "the same counts after answers with text are the server's: {}",
        ran.stdout
    );
    server.shutdown().await?;
    Ok(())
}

// RE-PIN(2026-12-12): the second case here was "reasoning and no text, ended by the model" (finish `stop`), which this
// test pinned as an answer the extension sends back. Since `Answer::held_nothing` (25f5c81) a session keeps such an answer
// off its path as an `empty` entry and asks again, so it never sends one back and the probe sends none
// (`Skipped::HeldNothing`, the test below). What a session still replays is an answer the limit cut, so that is the case
// now. FAIL-first, for the test below: with the `held_nothing` guard in `probe::text` off, the extension is sent for a
// `stop` answer, the three scripted replies run out a request early, and doctor exits 75 where the test expects 0.
#[tokio::test]
async fn a_thinking_models_answer_goes_back_in_the_extension_as_a_session_sends_it() -> Res<()> {
    let thoughts = "Reading the paragraph first.";
    for (what, text) in [
        ("reasoning and text", "A keeper tends a lighthouse."),
        ("reasoning and no text, cut by the limit", ""),
    ] {
        let finish = if text.is_empty() {
            Finish::Length
        } else {
            Finish::Natural
        };
        let said = || {
            Reply::Answer(
                Answer::text(text)
                    .with_reasoning(thoughts)
                    .with_finish(finish),
            )
        };
        let server = full(vec![said(), said(), Reply::text("Keeper."), two_calls()]).await?;
        let ran = doctor(&server, &[]).await?;
        assert_eq!(ran.code, Some(0), "{what}: {}", ran.stderr);
        let shown = flat(&ran.stdout);
        assert!(
            shown.contains("✓ reuse live-append:4"),
            "{what}: the server holds the reasoning it wrote, and the extension sends it back: {}",
            ran.stdout
        );
        let extension = server
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .nth(2)
            .map(|request| request.body.clone())
            .unwrap_or_default();
        assert!(
            extension.contains(&format!(r#""reasoning_content":"{thoughts}""#)),
            "{what}: {extension}"
        );
        assert!(
            !extension.contains("Ok."),
            "{what}: nothing is made up: {extension}"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_plain_answer_the_model_ended_with_nothing_is_not_sent_back_as_a_session_asks_again()
-> Res<()> {
    for (what, reasoning) in [
        ("no text and no reasoning", None),
        (
            "reasoning and no text",
            Some("Reading the paragraph first."),
        ),
    ] {
        let said = || {
            let answer = Answer::text("").with_finish(Finish::Natural);
            Reply::Answer(match reasoning {
                Some(thoughts) => answer.with_reasoning(thoughts),
                None => answer,
            })
        };
        let server = full(vec![said(), said(), two_calls()]).await?;
        let ran = doctor(&server, &[]).await?;
        assert_eq!(ran.code, Some(0), "{what}: {}", ran.stderr);
        fits(&ran.stdout);
        let shown = flat(&ran.stdout);
        assert!(
            shown.contains("– reuse not checked: the plain question's answer held nothing"),
            "{what}: {}",
            ran.stdout
        );
        assert!(
            shown.contains("✓ cached "),
            "{what}: the repeat's counts still stand: {}",
            ran.stdout
        );
        let sent: Vec<String> = server
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .map(|request| request.body.clone())
            .collect();
        assert_eq!(
            sent.len(),
            3,
            "{what}: the plain question, its repeat and the tool question: no extension"
        );
        assert!(
            !sent
                .iter()
                .any(|body| body.contains(r#""role":"assistant""#)),
            "{what}: no request carries an answer a session would not send back"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_has_just_started_is_not_saved_at_the_rate_of_its_first_request() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(declares(true))
        .prompt_rate(2613)
        .start_up_rate(78)
        .replies(then(two_calls()))
        .start()
        .await?;
    let state = Tmp::new()?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
    assert_eq!(ran.code, Some(0), "{}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✓ speed 2613 tokens a second, reading ")
            && shown.contains("(the first request read 78 a second"),
        "{}",
        ran.stdout
    );
    assert!(
        shown.contains("the prompt rate 2613 tokens a second, in "),
        "what --save wrote is the later read, not 78: {}",
        ran.stdout
    );
    server.shutdown().await?;
    Ok(())
}

// RE-PIN(2026-12-13, issue #23): `cached`, `speed` and `reuse` now say `not reported:` when the server's stream
// reports no cached tokens or timings (only `/props` keys stay `not declared:`).
const BARE: &str = "server not named · model tongs-fake · slots not declared · window not declared
/props was not answered, so nothing is declared

✗ usage   no_usage: the stream carried no usage though the request asked for it
– cached  not reported: the server counts no cached tokens
– speed   not reported: the stream has no timings
– reuse   not reported: the server reports no cached tokens, so a repeat would
          show nothing
✓ tools   a native call with arguments that parse · parallel calls not declared,
          one was asked for
– window  unknown: none of /props, /api/ps and /api/v1/models named it · the
          config file names none
– count   POST /v1/chat/completions/input_tokens · not available: http_404: the
          server answered the count route with another status
– budget  not declared: set \"effort_field\": \"reasoning_budget\" (or
          \"budget_field\") in the entry

tongs will:
  - offer its tools and run the calls the model makes
  - write each request's verdict as not_reported and show no token counts: the
    server sends no usage
  - keep no prompt rate: the wait for a first token has no limit but the
    transport's ceiling, and a reopened session's re-read has no seconds
  - name no window: write `context` in the engine's entry to show how full the
    context is and to compact by itself
  - plan by tongs's own estimate, the last prompt's count, near the compaction
    line: the server counts nothing (http_404: the server answered the count
    route with another status)

nothing saved: no check measured a fact to keep
";

#[tokio::test]
async fn an_engine_that_declares_nothing_and_counts_nothing_costs_two_requests_and_still_runs_tools()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::Unreported)
        .replies([
            Reply::text("A keeper tends a lighthouse."),
            Reply::tool_call(weather("call_1", "Paris")),
        ])
        .start()
        .await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(0), "tools work: {}", ran.stderr);
    assert_eq!(ran.stdout, BARE);
    fits(&ran.stdout);
    let count = counted(&server).len();
    assert_eq!(
        count, 2,
        "with no counts a repeat would show nothing, so none is sent"
    );
    server.shutdown().await?;
    Ok(())
}

const TIMINGS: &str = "server not named · model tongs-fake · 4 slots · window 8192
declares nothing of its template or its sight

✗ usage   no_usage: the stream carried no usage though the request asked for it
✓ cached  252 of 256 prompt tokens counted cached, in timings
✓ speed   120 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · parallel calls not declared,
          one was asked for
✓ window  8192 tokens, read at /props · the config file names none
– count   POST /v1/chat/completions/input_tokens · not available: http_404: the
          server answered the count route with another status
– budget  not declared: set \"effort_field\": \"reasoning_budget\" (or
          \"budget_field\") in the entry

tongs will:
  - offer its tools and run the calls the model makes
  - show what each request kept and re-read, from the server's timings, and
    judge it against a floor where a reuse rule gives one
  - with --save, limit the wait for a first token at 30 s plus 4 times the
    prompt's size read at 120 tokens a second (a long prompt reads slower than
    this short one), and give a reopened session's re-read its seconds as an
    estimate
  - with --save, price a session and its tree by live-append:4, and judge each
    request against that rule's floor
  - use the window of 8192 the server declares for the context meter and
    compaction, unless `context` in the engine's entry names another
  - with 4 slots, 8192 is one slot's window or the whole server's: llama-server
    and bloomery-serve declare a slot's; if this server declares the whole,
    write `context` as one slot's share
  - plan by tongs's own estimate, the last prompt's count, near the compaction
    line: the server counts nothing (http_404: the server answered the count
    route with another status)

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 120 tokens a second as this engine's facts
";

async fn timings_only(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .counts(CountsMode::TimingsOnly)
        .props(PropsRoute::Silent)
        .declares(Declares {
            window: Some(8_192),
            build: None,
            slots: Some(4),
            caps: None,
            thinking_off: None,
            reasoning_budget: None,
            cache_release: None,
        })
        .prompt_rate(120)
        .replies(replies)
        .start()
        .await?)
}

#[tokio::test]
async fn an_engine_with_timings_and_no_usage_gets_its_numbers_from_timings_and_a_window_that_may_be_shared()
-> Res<()> {
    let server = timings_only(then(Reply::tool_call(weather("call_1", "Paris")))).await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, TIMINGS);
    fits(&ran.stdout);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_first_request_the_server_refuses_ends_the_run_with_that_refusal_and_no_other_question()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .replies([Reply::error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "out of memory",
        )])
        .start()
        .await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(75), "try_again: {}", ran.stderr);
    assert!(
        ran.stdout.contains("✗ usage   http_500: ")
            && ran.stdout.contains("out of memory")
            && ran
                .stdout
                .contains("– tools   not checked: the first request failed")
            && ran.stdout.contains("ask nothing more of this server"),
        "{}",
        ran.stdout
    );
    fits(&ran.stdout);
    assert_eq!(
        counted(&server).len(),
        1,
        "nothing is asked after the first refusal"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn json_is_one_object_with_the_facts_the_rows_show() -> Res<()> {
    let server = full(then(two_calls())).await?;
    let ran = doctor(&server, &["--json"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout.lines().count(), 1, "one object on one line");
    let object: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(object["connected"], true);
    assert_eq!(object["requests"], 4);
    assert_eq!(object["can_run_tools"], true);
    assert_eq!(object["model"], "tongs-fake");
    assert_eq!(object["declared"]["window"], 16_384);
    assert_eq!(object["declared"]["slots"], 1);
    assert_eq!(object["declared"]["build"], "b13129-79fb30779");
    assert_eq!(object["declared"]["parallel_tools"], true);
    assert_eq!(
        object["declared"]["thinking_off"],
        Value::Null,
        "not declared is null"
    );
    assert_eq!(object["checks"]["usage"]["status"], "passed");
    assert_eq!(object["checks"]["usage"]["seen"]["prompt"], 256);
    assert_eq!(object["checks"]["cached"]["seen"]["cached"], 252);
    assert_eq!(object["checks"]["cached"]["seen"]["from"], "usage");
    assert_eq!(object["checks"]["speed"]["seen"]["tokens_a_second"], 909);
    assert_eq!(object["checks"]["reuse"]["seen"]["rule"], "live-append:4");
    assert_eq!(object["checks"]["tools"]["seen"]["calls"], 2);
    assert_eq!(object["kept"]["state"], "not_saved");
    assert_eq!(object["kept"]["reuse"], "live-append:4");
    assert_eq!(object["kept"]["prompt_rate"], 909);
    assert_eq!(
        object["will"][0],
        "offer its tools and run the calls the model makes"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn json_names_a_failed_check_and_a_check_that_was_not_made() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::Unreported)
        .replies([
            Reply::text("A keeper tends a lighthouse."),
            Reply::text("Calling get_weather now."),
        ])
        .start()
        .await?;
    let ran = doctor(&server, &["--json"]).await?;
    assert_eq!(ran.code, Some(69), "stderr: {}", ran.stderr);
    let object: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(object["can_run_tools"], false);
    assert_eq!(object["checks"]["usage"]["status"], "failed");
    assert_eq!(object["checks"]["usage"]["name"], "no_usage");
    assert_eq!(object["checks"]["cached"]["status"], "not_declared");
    assert_eq!(object["checks"]["reuse"]["status"], "not_checked");
    assert_eq!(object["checks"]["reuse"]["why"], "counts_not_reported");
    assert_eq!(object["checks"]["tools"]["name"], "call_as_text");
    assert_eq!(object["declared"]["answered"], false);
    assert_eq!(object["kept"]["state"], "nothing_measured");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn without_save_nothing_is_written_and_with_it_the_run_says_what_was_kept() -> Res<()> {
    let server = full(then(two_calls())).await?;
    let state = Tmp::new()?;
    let ran = doctor_in(&server.url(), &state, &[], &[]).await?;
    assert_eq!(ran.code, Some(0));
    assert!(
        !state.path().join("state").exists(),
        "no state directory was made without --save"
    );
    assert!(
        ran.stdout
            .ends_with("rate 909 tokens a second as this engine's facts\n"),
        "{}",
        ran.stdout
    );
    server.shutdown().await?;

    let server = full(then(two_calls())).await?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let last = ran
        .stdout
        .trim_end()
        .rsplit_once("\n\n")
        .map(|(_, last)| last);
    let want = format!(
        "saved as this engine's facts, source probed: the reuse rule live-append:4 and the prompt\n  rate 909 tokens a second, in {}",
        state.path().join("state").display()
    );
    assert_eq!(
        last.map(|last| last.split_whitespace().collect::<Vec<_>>().join(" ")),
        Some(want.split_whitespace().collect::<Vec<_>>().join(" ")),
        "{}",
        ran.stdout
    );
    let dir = state.path().join("state").join("sessions").join("facts");
    let files: Vec<_> = std::fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
    let [file] = files.as_slice() else {
        return Err(format!("one fact file, not {files:?}").into());
    };
    let text = std::fs::read_to_string(file.path())?;
    assert!(
        text.contains("live-append:4") && text.contains("909") && text.contains("probed"),
        "{text}"
    );
    server.shutdown().await?;
    Ok(())
}

async fn first_token_limit(state: &Tmp, url: &str) -> Res<Value> {
    let state = state.path().join("state");
    let args: Vec<&OsStr> = vec![
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(url),
        OsStr::new("--state-dir"),
        state.as_os_str(),
        OsStr::new("--events"),
        OsStr::new("-p"),
        OsStr::new("hello"),
    ];
    let ran = tongs(DEADLINE, &args, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    for line in ran.stderr.lines() {
        let Ok(event) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if event["event"] == "waiting" && event["wait"]["kind"] == "request_sent" {
            return Ok(event["wait"]["first_token_limit_ms"].clone());
        }
    }
    Err(format!("no waiting event in:\n{}", ran.stderr).into())
}

#[tokio::test]
async fn after_save_a_request_is_limited_by_the_rate_the_run_measured_and_not_by_the_ceiling()
-> Res<()> {
    let state = Tmp::new()?;
    let server = full(then(two_calls())).await?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    server.shutdown().await?;

    let server = full(vec![Reply::text("Hi.")]).await?;
    let limit = first_token_limit(&state, &server.url()).await?;
    let ms = limit
        .as_u64()
        .ok_or("the limit was derived, so it is a number")?;
    assert!(
        (30_001..=35_000).contains(&ms),
        "30 s plus 4 times the read of the request at 909 tokens a second: {ms} ms"
    );
    server.shutdown().await?;

    let unsaved = Tmp::new()?;
    let server = full(vec![Reply::text("Hi.")]).await?;
    let limit = first_token_limit(&unsaved, &server.url()).await?;
    assert_eq!(limit, Value::Null, "no rate recorded, no derived limit");
    server.shutdown().await?;
    Ok(())
}

async fn budgeted(word: Option<&str>, replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(Declares {
            reasoning_budget: word.map(str::to_owned),
            ..declares(true)
        })
        .prompt_rate(909)
        .replies(replies)
        .start()
        .await?)
}

async fn run_in(url: &str, state: &Tmp, more: &[&str]) -> Res<Ran> {
    let state = state.path().join("state");
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(url),
        OsStr::new("--state-dir"),
        state.as_os_str(),
    ];
    args.extend(more.iter().map(OsStr::new));
    args.push(OsStr::new("hello"));
    tongs(DEADLINE, &args, &[]).await
}

async fn asking_in(url: &str, state: &Tmp, more: &[&str]) -> Res<Ran> {
    let state = state.path().join("state");
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("run"),
        OsStr::new("--endpoint"),
        OsStr::new(url),
        OsStr::new("--state-dir"),
        state.as_os_str(),
    ];
    args.extend(more.iter().map(OsStr::new));
    args.push(OsStr::new("hello"));
    tongs(DEADLINE, &args, &[("TONGS_ASK_BUDGET", "on")]).await
}

fn posts(server: &FakeServer) -> usize {
    server
        .requests()
        .iter()
        .filter(|request| request.method == "POST")
        .count()
}

fn budgets_of(server: &FakeServer) -> Res<Vec<Option<i64>>> {
    Ok(bodies(server)?
        .iter()
        .map(|body| body["reasoning_budget"].as_i64())
        .collect())
}

fn rows_named<'a>(stderr: &'a str, name: &str) -> Vec<&'a str> {
    stderr
        .lines()
        .filter(|line| line.starts_with(name))
        .collect()
}

fn fact_file(state: &Tmp) -> Res<Option<String>> {
    let dir = state.path().join("state").join("sessions").join("facts");
    if !dir.exists() {
        return Ok(None);
    }
    let files: Vec<_> = std::fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
    let [file] = files.as_slice() else {
        return Err(format!("one fact file, not {files:?}").into());
    };
    Ok(Some(std::fs::read_to_string(file.path())?))
}

fn bodies(server: &FakeServer) -> Res<Vec<Value>> {
    server
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| serde_json::from_str(&request.body).map_err(Into::into))
        .collect()
}

fn joined(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[tokio::test]
async fn a_server_that_declares_a_budget_per_request_is_shown_as_taking_one_and_save_keeps_it_as_a_declared_fact()
-> Res<()> {
    let server = budgeted(Some("request"), then(two_calls())).await?;
    let state = Tmp::new()?;
    let ran = doctor_in(&server.url(), &state, &[], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    assert!(
        joined(&ran.stdout).contains(
            "✓ budget declared: a thinking budget in each request via reasoning_budget, -1 for no cap"
        ),
        "the row passes and says what the server takes: {}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains("set \"effort_field\""),
        "no entry line to write for a server that declares it: {}",
        ran.stdout
    );
    let flat = joined(&ran.stdout);
    // RE-PIN(2026-12-13): was "with --save, ask for a thinking budget …": the line waited for `--save`. A start reads the
    // server's own declaration, so the line holds without it, and says so.
    assert!(
        flat.contains("ask for a thinking budget via reasoning_budget by level (low 1024, medium 4096, high 16384, xhigh 32768, max -1) with --effort, and for medium (4096 tokens) when no effort is set, in a start whose engine's entry declares no `effort_field`: the server's /props declares it, so no --save is needed")
            && !flat.contains("with --save, ask for a thinking budget"),
        "what tongs will do, with the table and the default, and that --save is not what turns it on: {}",
        ran.stdout
    );
    assert!(
        flat.contains("and the thinking budget declared for each request as this engine's facts"),
        "the closing line names the fact it would keep: {}",
        ran.stdout
    );
    assert!(
        !state.path().join("state").exists(),
        "nothing is written without --save"
    );
    server.shutdown().await?;

    let server = budgeted(Some("request"), then(two_calls())).await?;
    let ran = doctor_in(&server.url(), &state, &["--save", "--json"], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let object: Value = serde_json::from_str(ran.stdout.trim())?;
    assert_eq!(object["declared"]["reasoning_budget"], "request");
    assert_eq!(object["kept"]["state"], "saved");
    assert_eq!(object["kept"]["thinking_budget"], "request");
    let dir = state.path().join("state").join("sessions").join("facts");
    let files: Vec<_> = std::fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
    let [file] = files.as_slice() else {
        return Err(format!("one fact file, not {files:?}").into());
    };
    let kept: Value = serde_json::from_str(std::fs::read_to_string(file.path())?.trim())?;
    assert_eq!(
        kept["budget"],
        serde_json::json!({"value": "request", "source": {"declared": {"route": "/props"}}}),
        "the budget is kept as a fact the server declared, at /props, not as one a probe measured: {kept}"
    );
    server.shutdown().await?;

    let server = budgeted(Some("request"), then(two_calls())).await?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
    assert!(
        joined(&ran.stdout).contains("source probed: the reuse rule live-append:4 and the prompt rate 909 tokens a second; source declared: the thinking budget declared for each request, in"),
        "the closing line gives each fact its source: {}",
        ran.stdout
    );
    assert!(
        !joined(&ran.stdout).contains("with --save, ask for a thinking budget"),
        "once kept, the line waits for nothing: {}",
        ran.stdout
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_budget_declared_in_another_word_or_not_at_all_is_not_declared_and_nothing_of_it_is_kept()
-> Res<()> {
    for (word, row) in [
        (
            Some("server"),
            "– budget not declared: /props says reasoning_budget \"server\", which is not a word tongs reads",
        ),
        (
            None,
            "– budget not declared: set \"effort_field\": \"reasoning_budget\" (or \"budget_field\") in the entry",
        ),
    ] {
        let server = budgeted(word, then(two_calls())).await?;
        let state = Tmp::new()?;
        let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        fits(&ran.stdout);
        assert!(
            joined(&ran.stdout).contains(row),
            "{word:?}: {}",
            ran.stdout
        );
        assert!(
            !joined(&ran.stdout).contains("thinking budget"),
            "{word:?}: no line says tongs sends a budget: {}",
            ran.stdout
        );
        let dir = state.path().join("state").join("sessions").join("facts");
        let files: Vec<_> = std::fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
        let [file] = files.as_slice() else {
            return Err(format!("one fact file, not {files:?}").into());
        };
        let text = std::fs::read_to_string(file.path())?;
        assert!(
            !text.contains("budget"),
            "{word:?}: the file keeps no budget: {text}"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn after_save_a_run_on_an_entry_that_declares_nothing_takes_its_effort_as_a_budget_and_by_default_medium()
-> Res<()> {
    let state = Tmp::new()?;
    let server = budgeted(Some("request"), then(two_calls())).await?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    server.shutdown().await?;

    let server = budgeted(Some("request"), (0..3).map(|_| Reply::text("ok")).collect()).await?;
    let high = run_in(&server.url(), &state, &["--effort", "high"]).await?;
    assert_eq!(high.code, Some(0), "stderr: {}", high.stderr);
    let by_default = run_in(&server.url(), &state, &[]).await?;
    assert_eq!(by_default.code, Some(0), "stderr: {}", by_default.stderr);
    let off = run_in(&server.url(), &state, &["--effort", "off"]).await?;
    assert_eq!(off.code, Some(0), "stderr: {}", off.stderr);
    let sent = bodies(&server)?;
    let budgets: Vec<Option<i64>> = sent
        .iter()
        .map(|body| body["reasoning_budget"].as_i64())
        .collect();
    assert_eq!(
        budgets,
        [Some(16_384), Some(4_096), None],
        "a level is its tokens, no effort is the default medium, and off is no budget"
    );
    assert_eq!(
        sent[2]["chat_template_kwargs"],
        serde_json::json!({"enable_thinking": false}),
        "off is the first header's switch, as the entry's reasoning_budget takes it"
    );
    assert!(
        !high.stderr.contains("budget 4096") && !high.stderr.contains("thinking capped"),
        "an effort that was asked for is not the default: {}",
        high.stderr
    );
    assert!(
        by_default
            .stderr
            .contains("budget 4096 (medium, saved; --effort max lifts it)"),
        "the default says where it comes from, as an entry's does not need to: {}",
        by_default.stderr
    );
    server.shutdown().await?;
    Ok(())
}

// RE-PIN(2026-12-13): this was `without_the_save_an_effort_of_an_entry_that_declares_nothing_is_refused_after_the_connect_and_before_any_request`,
// which held that "the live declaration alone is not the fact": a start on a server whose `/props` declares `request`, with
// no saved fact, sent no budget, and `--effort high` was refused. The defect it pinned: a start by `--endpoint` alone, what
// a first run and an adapter type, ran without the budget the product holds as its default (4,096 tokens, `effort.rs`
// PIN 2026-12-12: an abnormal first answer 6 of 8 times without a budget, 1 of 8 with one) even on a server that said it
// takes one. A start now reads that declaration as a fact of its own ("declared"), with nothing to save and no request
// beyond the connect's. Red line of the test below before the change: `["reasoning_budget"]` of the first request was
// null, not 4096. It runs with the request that asks turned on, so that it also holds that a declaration comes first.
#[tokio::test]
async fn a_start_by_an_endpoint_alone_sends_the_budget_the_server_declares_and_asks_nothing_though_asking_is_on()
-> Res<()> {
    let server = budgeted(Some("request"), (0..4).map(|_| Reply::text("ok")).collect()).await?;
    let state = Tmp::new()?;
    let by_default = asking_in(&server.url(), &state, &[]).await?;
    assert_eq!(by_default.code, Some(0), "stderr: {}", by_default.stderr);
    let high = asking_in(&server.url(), &state, &["--effort", "high"]).await?;
    assert_eq!(high.code, Some(0), "stderr: {}", high.stderr);
    let off = asking_in(&server.url(), &state, &["--effort", "off"]).await?;
    assert_eq!(off.code, Some(0), "stderr: {}", off.stderr);
    let sent = bodies(&server)?;
    let budgets: Vec<Option<i64>> = sent
        .iter()
        .map(|body| body["reasoning_budget"].as_i64())
        .collect();
    assert_eq!(
        budgets,
        [Some(4_096), Some(16_384), None],
        "no effort is the default medium, a level is its tokens, and off is the first header's switch"
    );
    assert_eq!(
        sent[2]["chat_template_kwargs"],
        serde_json::json!({"enable_thinking": false}),
        "off is the template's switch, as the entry's reasoning_budget takes it"
    );
    assert!(
        by_default
            .stderr
            .contains("budget 4096 (medium, /props; --effort max lifts it)"),
        "the default says whose word it rests on: {}",
        by_default.stderr
    );
    assert!(
        !by_default.stderr.contains("thinking_budget_unknown")
            && !high.stderr.contains("budget 4096")
            && !high.stderr.contains("thinking capped"),
        "{} / {}",
        by_default.stderr,
        high.stderr
    );
    let posts = server
        .requests()
        .iter()
        .filter(|request| request.method == "POST")
        .count();
    assert_eq!(
        posts, 3,
        "the declaration is read at the connect, with the asking turned on: no request is sent to find out, one POST a run"
    );
    assert!(
        !state
            .path()
            .join("state")
            .join("sessions")
            .join("facts")
            .exists(),
        "and nothing is saved for it: the declaration is read at every start"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_entry_of_the_config_file_that_declares_no_field_takes_the_servers_declared_budget_too()
-> Res<()> {
    let server = budgeted(Some("request"), vec![Reply::text("ok")]).await?;
    let state = Tmp::new()?;
    let config = state.path().join("c.json");
    std::fs::write(
        &config,
        format!(
            r#"{{"engines":{{"e":{{"endpoint":"{}"}}}},"default":"e"}}"#,
            server.url()
        ),
    )?;
    let config = config.display().to_string();
    let ran = run_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "e"],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(bodies(&server)?[0]["reasoning_budget"], 4_096);
    server.shutdown().await?;
    Ok(())
}

fn pinned_config(state: &Tmp, url: &str) -> Res<String> {
    let config = state.path().join("pinned.json");
    std::fs::write(
        &config,
        format!(
            r#"{{"engines":{{"e":{{"endpoint":"{url}","extra_body":{{"provider":{{"only":["one/fp8"],"allow_fallbacks":false}}}}}}}},"default":"e"}}"#
        ),
    )?;
    Ok(config.display().to_string())
}

fn every_post_is_pinned(server: &FakeServer) -> Res<usize> {
    const PINNED: &str =
        r#","provider":{"allow_fallbacks":false,"only":["one/fp8"]},"stream":true"#;
    let posts: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST")
        .collect();
    for post in &posts {
        if !post.body.contains(PINNED) {
            return Err(format!(
                "{} was sent without the entry's field: {}",
                post.path, post.body
            )
            .into());
        }
    }
    Ok(posts.len())
}

#[tokio::test]
async fn the_doctor_sends_an_entrys_extra_body_with_every_request_it_makes_and_names_the_fields()
-> Res<()> {
    let mut replies = then(two_calls());
    replies.push(Reply::text("ok"));
    let server = full(replies).await?;
    let state = Tmp::new()?;
    let config = pinned_config(&state, &server.url())?;
    let ran = doctor_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "e"],
        &[("TONGS_ASK_BUDGET", "on")],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    assert!(
        ran.stdout
            .contains("every request also carries `provider` (the entry's `extra_body`)\n"),
        "{}",
        ran.stdout
    );
    assert!(
        every_post_is_pinned(&server)? >= 5,
        "the checks, the count and the question about a budget: {:?}",
        server
            .requests()
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>()
    );
    server.shutdown().await?;

    let server = full(then(two_calls())).await?;
    let config = pinned_config(&state, &server.url())?;
    let ran = doctor_in(
        &server.url(),
        &Tmp::new()?,
        &["--config", &config, "--engine", "e", "--json"],
        &[],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let object: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(
        object["extra_body"]["provider"]["only"],
        serde_json::json!(["one/fp8"])
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_one_question_a_start_asks_about_a_budget_carries_the_entrys_extra_body_as_the_turn_does()
-> Res<()> {
    let server = budgeted(None, (0..2).map(|_| Reply::text("ok")).collect()).await?;
    let state = Tmp::new()?;
    let config = pinned_config(&state, &server.url())?;
    let ran = asking_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "e"],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let sent = bodies(&server)?;
    assert_eq!(sent.len(), 2, "the question and the turn");
    assert_eq!(sent[0]["max_tokens"], 1, "the question: {}", sent[0]);
    assert_eq!(every_post_is_pinned(&server)?, 2);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_start_by_an_endpoint_alone_asks_once_whether_the_field_is_refused_keeps_the_answer_and_asks_nothing_the_next_time()
-> Res<()> {
    let server = budgeted(None, (0..6).map(|_| Reply::text("ok")).collect()).await?;
    let state = Tmp::new()?;
    let first = asking_in(&server.url(), &state, &[]).await?;
    assert_eq!(first.code, Some(0), "stderr: {}", first.stderr);
    assert_eq!(
        posts(&server),
        2,
        "the first start is the question and the turn"
    );
    let sent = bodies(&server)?;
    assert_eq!(
        sent[0]["max_tokens"], 1,
        "the question is the smallest legal request: {}",
        sent[0]
    );
    assert!(
        sent[0].get("tools").is_none_or(Value::is_null),
        "it offers no tool: {}",
        sent[0]
    );
    assert_eq!(sent[0]["messages"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        budgets_of(&server)?,
        [Some(4_096), Some(4_096)],
        "the question carries the default and so does the turn it was asked for"
    );
    let rows = rows_named(&first.stderr, "thinking_budget_asked:");
    let [row] = rows.as_slice() else {
        return Err(format!("the first start says once that it asked: {rows:?}").into());
    };
    assert!(
        row.contains("thinking_budget_asked: 4096 (medium, 2xx unconfirmed)"),
        "{row}"
    );
    let kept = fact_file(&state)?.ok_or("the answer is kept for the engine")?;
    assert!(
        kept.contains("\"request\"") && kept.contains("probed"),
        "kept as a probed fact: {kept}"
    );

    let second = asking_in(&server.url(), &state, &[]).await?;
    assert_eq!(second.code, Some(0), "stderr: {}", second.stderr);
    assert_eq!(
        posts(&server),
        3,
        "the second start is the turn alone: the answer is read from the engine's facts"
    );
    assert_eq!(budgets_of(&server)?[2], Some(4_096));
    assert!(
        !second.stderr.contains("thinking_budget_asked")
            && second
                .stderr
                .contains("budget 4096 (medium, 2xx unconfirmed; --effort max lifts it)"),
        "the second start says where the budget comes from and that nothing was asked: {}",
        second.stderr
    );
    let high = asking_in(&server.url(), &state, &["--effort", "high"]).await?;
    assert_eq!(high.code, Some(0), "stderr: {}", high.stderr);
    assert_eq!(budgets_of(&server)?[3], Some(16_384));
    assert_eq!(posts(&server), 4, "a level is taken on the kept fact too");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_session_with_a_budget_whose_engine_facts_are_gone_asks_the_server_again_and_goes_on()
-> Res<()> {
    for (more, budget) in [(&[][..], 4_096), (&["--effort", "high"][..], 16_384)] {
        let server = budgeted(None, (0..5).map(|_| Reply::text("ok")).collect()).await?;
        let state = Tmp::new()?;
        let work = state.path().to_str().ok_or("a path that is not text")?;
        let first = asking_in(&server.url(), &state, &[&["--work", work], more].concat()).await?;
        assert_eq!(first.code, Some(0), "stderr: {}", first.stderr);
        std::fs::remove_dir_all(state.path().join("state/sessions/facts"))?;
        for _ in 0..2 {
            let on = [&["--work", work, "-c"], more].concat();
            let on = asking_in(&server.url(), &state, &on).await?;
            assert_eq!(on.code, Some(0), "stderr: {}", on.stderr);
        }
        assert_eq!(
            budgets_of(&server)?,
            [4_096, budget, 4_096, budget, budget].map(Some),
            "a question and its turn, the same once the fact is gone, and then the turn alone"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_session_with_a_budget_says_that_the_server_did_not_settle_it_again() -> Res<()> {
    let busy = Reply::error(StatusCode::SERVICE_UNAVAILABLE, "busy");
    let server = budgeted(None, vec![Reply::text("ok"), Reply::text("ok"), busy]).await?;
    let state = Tmp::new()?;
    let work = state.path().to_str().ok_or("a path that is not text")?;
    let first = asking_in(&server.url(), &state, &["--work", work]).await?;
    assert_eq!(first.code, Some(0), "stderr: {}", first.stderr);
    std::fs::remove_dir_all(state.path().join("state/sessions/facts"))?;
    let on = asking_in(&server.url(), &state, &["--work", work, "-c"]).await?;
    assert_eq!(on.code, Some(75), "stderr: {}", on.stderr);
    assert!(
        on.stderr.contains("effort_unsettled") && on.stderr.contains("503"),
        "{}",
        on.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_session_with_a_budget_is_refused_where_no_fact_is_kept_and_asking_is_off() -> Res<()> {
    let server = budgeted(None, (0..3).map(|_| Reply::text("ok")).collect()).await?;
    let state = Tmp::new()?;
    let work = state.path().to_str().ok_or("a path that is not text")?;
    let first = asking_in(&server.url(), &state, &["--work", work]).await?;
    assert_eq!(first.code, Some(0), "stderr: {}", first.stderr);
    std::fs::remove_dir_all(state.path().join("state/sessions/facts"))?;
    let url = server.url();
    let place = state.path().join("state");
    let args = [
        "run",
        "--endpoint",
        &url,
        "--work",
        work,
        "-c",
        "on",
        "--state-dir",
    ]
    .map(OsStr::new);
    let off = [("TONGS_ASK_BUDGET", "off")];
    let on = tongs(DEADLINE, &[&args[..], &[place.as_os_str()]].concat(), &off).await?;
    assert_eq!(on.code, Some(64), "stderr: {}", on.stderr);
    assert!(
        on.stderr.contains("session_effort_not_taken"),
        "{}",
        on.stderr
    );
    assert_eq!(posts(&server), 2, "nothing was sent");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_level_asked_on_a_first_start_is_carried_by_the_question_too_and_the_start_still_says_it_asked()
-> Res<()> {
    let server = budgeted(None, (0..3).map(|_| Reply::text("ok")).collect()).await?;
    let state = Tmp::new()?;
    let ran = asking_in(&server.url(), &state, &["--effort", "high"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(posts(&server), 2);
    assert_eq!(
        budgets_of(&server)?,
        [Some(4_096), Some(16_384)],
        "the question carries the default, the turn the level asked for"
    );
    assert_eq!(
        rows_named(&ran.stderr, "thinking_budget_asked:").len(),
        1,
        "{}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_refuses_the_field_is_sent_no_budget_and_the_refusal_is_said_once_and_kept()
-> Res<()> {
    for status in [400, 422] {
        let server = budgeted(
            None,
            vec![
                Reply::error(
                    StatusCode::from_u16(status)?,
                    "unknown field reasoning_budget",
                ),
                Reply::text("ok"),
                Reply::text("ok"),
                Reply::text("ok"),
            ],
        )
        .await?;
        let state = Tmp::new()?;
        let first = asking_in(&server.url(), &state, &[]).await?;
        assert_eq!(first.code, Some(0), "{status}: stderr: {}", first.stderr);
        assert_eq!(posts(&server), 2, "{status}: the question and the turn");
        assert_eq!(
            budgets_of(&server)?,
            [Some(4_096), None],
            "{status}: the turn carries no budget"
        );
        let rows = rows_named(&first.stderr, "thinking_budget_refused:");
        let [row] = rows.as_slice() else {
            return Err(format!("{status}: said once: {rows:?}").into());
        };
        assert!(
            row.contains(&format!(
                "asked for a budget via reasoning_budget and the server refused it with {status}"
            )) && row.contains("so that it is not asked again")
                && row.contains("`effort_field`"),
            "{status}: {row}"
        );
        let kept = fact_file(&state)?.ok_or("the refusal is kept")?;
        assert!(kept.contains("refused"), "{status}: {kept}");

        let second = asking_in(&server.url(), &state, &[]).await?;
        assert_eq!(second.code, Some(0), "{status}: stderr: {}", second.stderr);
        assert_eq!(posts(&server), 3, "{status}: not asked again");
        assert_eq!(budgets_of(&server)?[2], None);
        assert!(
            !second.stderr.contains("thinking_budget"),
            "{status}: a kept refusal stands quietly: {}",
            second.stderr
        );
        let high = asking_in(&server.url(), &state, &["--effort", "high"]).await?;
        assert_eq!(high.code, Some(64), "{status}: stderr: {}", high.stderr);
        assert!(
            high.stderr.contains("declares no `effort_field`")
                && high
                    .stderr
                    .contains("the server refused a request that carried a thinking budget")
                && high.stderr.contains("tongs doctor --save"),
            "{status}: an effort asked of a refusing server is refused by name: {}",
            high.stderr
        );
        assert_eq!(posts(&server), 3, "{status}: refused before any request");
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn an_answer_that_says_nothing_of_the_field_sends_no_budget_keeps_nothing_and_is_asked_again()
-> Res<()> {
    for status in [401, 404, 429, 503] {
        let server = budgeted(
            None,
            vec![
                Reply::error(StatusCode::from_u16(status)?, "not now"),
                Reply::text("ok"),
                Reply::text("ok"),
                Reply::text("ok"),
            ],
        )
        .await?;
        let state = Tmp::new()?;
        let first = asking_in(&server.url(), &state, &[]).await?;
        assert_eq!(first.code, Some(0), "{status}: stderr: {}", first.stderr);
        assert_eq!(budgets_of(&server)?, [Some(4_096), None], "{status}");
        let rows = rows_named(&first.stderr, "thinking_budget_unknown:");
        let [row] = rows.as_slice() else {
            return Err(format!("{status}: said once: {rows:?}").into());
        };
        assert!(
            row.contains("no thinking budget is sent")
                && row.contains(&format!("{status}"))
                && row.contains("asked again at the next start"),
            "{status}: {row}"
        );
        assert!(
            fact_file(&state)?.is_none(),
            "{status}: nothing is kept of an answer that said nothing of the field"
        );
        let second = asking_in(&server.url(), &state, &[]).await?;
        assert_eq!(second.code, Some(0), "{status}: stderr: {}", second.stderr);
        assert_eq!(
            posts(&server),
            4,
            "{status}: the second start asks again, and its question is answered now"
        );
        assert_eq!(
            budgets_of(&server)?[2..],
            [Some(4_096), Some(4_096)],
            "{status}"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_answers_no_props_is_asked_once_too_and_a_kept_refusal_leaves_a_clean_run_silent()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .replies(vec![
            Reply::error(
                StatusCode::BAD_REQUEST,
                "Unrecognized request argument: reasoning_budget",
            ),
            Reply::text("ok"),
            Reply::text("ok"),
        ])
        .start()
        .await?;
    let state = Tmp::new()?;
    let first = asking_in(&server.url(), &state, &[]).await?;
    assert_eq!(first.code, Some(0), "stderr: {}", first.stderr);
    assert_eq!(
        rows_named(&first.stderr, "thinking_budget_refused:").len(),
        1,
        "{}",
        first.stderr
    );
    assert!(bodies(&server)?[1].get("reasoning_budget").is_none());
    let quiet = asking_in(&server.url(), &state, &[]).await?;
    assert_eq!(quiet.code, Some(0), "stderr: {}", quiet.stderr);
    assert!(
        !quiet.stderr.contains("thinking"),
        "a hosted API that refused once is not asked again and says nothing: {}",
        quiet.stderr
    );
    assert_eq!(posts(&server), 3);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn effort_off_an_entry_field_and_the_variable_each_stop_the_question() -> Res<()> {
    let server = budgeted(None, (0..4).map(|_| Reply::text("ok")).collect()).await?;
    let state = Tmp::new()?;
    let off = asking_in(&server.url(), &state, &["--effort", "off"]).await?;
    assert_eq!(off.code, Some(64), "stderr: {}", off.stderr);
    assert!(
        off.stderr
            .contains("it was not asked: `--effort off` has no budget to ask about"),
        "--effort off has no budget to send, so none is asked about, and it is refused naming why: {}",
        off.stderr
    );
    assert_eq!(posts(&server), 0, "refused before any request");
    assert!(fact_file(&state)?.is_none());

    let config = state.path().join("c.json");
    std::fs::write(
        &config,
        format!(
            r#"{{"engines":{{"e":{{"endpoint":"{}","effort_field":"reasoning_budget"}}}},"default":"e"}}"#,
            server.url()
        ),
    )?;
    let config = config.display().to_string();
    let entry = asking_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "e"],
    )
    .await?;
    assert_eq!(entry.code, Some(0), "stderr: {}", entry.stderr);
    assert_eq!(posts(&server), 1, "an entry's field is never asked about");
    assert_eq!(budgets_of(&server)?[0], Some(4_096));
    assert!(fact_file(&state)?.is_none());

    let mut args: Vec<&OsStr> = vec![OsStr::new("run"), OsStr::new("--endpoint")];
    let url = server.url();
    args.push(OsStr::new(&url));
    let state_dir = state.path().join("state");
    args.extend([
        OsStr::new("--state-dir"),
        state_dir.as_os_str(),
        OsStr::new("hello"),
    ]);
    let variable = tongs(DEADLINE, &args, &[("TONGS_ASK_BUDGET", "off")]).await?;
    assert_eq!(variable.code, Some(0), "stderr: {}", variable.stderr);
    assert_eq!(posts(&server), 2, "TONGS_ASK_BUDGET=off asks nothing");
    assert_eq!(budgets_of(&server)?[1], None);
    assert!(
        !variable.stderr.contains("thinking"),
        "and says nothing of it: {}",
        variable.stderr
    );

    let bad = tongs(DEADLINE, &args, &[("TONGS_ASK_BUDGET", "maybe")]).await?;
    assert_eq!(bad.code, Some(78), "stderr: {}", bad.stderr);
    assert!(bad.stderr.contains("bad_ask_budget:"), "{}", bad.stderr);
    assert_eq!(posts(&server), 2, "refused before any request");
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_effort_asked_where_the_question_is_off_is_refused_naming_why_and_the_way_out() -> Res<()>
{
    let server = budgeted(None, vec![Reply::text("ok")]).await?;
    let state = Tmp::new()?;
    let ran = run_in(&server.url(), &state, &["--effort", "high"]).await?;
    assert_eq!(ran.code, Some(64), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("declares no `effort_field`")
            && ran
                .stderr
                .contains("it was not asked: `--effort off` has no budget to ask about, or `$TONGS_ASK_BUDGET` is off")
            && ran.stderr.contains("`tongs doctor`"),
        "refused by name, with why and the way out: {}",
        ran.stderr
    );
    assert!(
        !ran.stderr.contains("a start by --endpoint alone has none"),
        "the old words, which said what a start could not do and not why: {}",
        ran.stderr
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.method != "POST"),
        "refused before the first request"
    );
    server.shutdown().await?;
    Ok(())
}

fn then_asked(answer: Reply) -> Vec<Reply> {
    let mut replies = then(two_calls());
    replies.push(answer);
    replies
}

#[tokio::test]
async fn the_doctor_asks_the_one_question_a_start_asks_shows_the_answer_and_save_keeps_it()
-> Res<()> {
    let on = [("TONGS_ASK_BUDGET", "on")];
    let server = budgeted(None, then_asked(Reply::text("ok"))).await?;
    let state = Tmp::new()?;
    let ran = doctor_in(&server.url(), &state, &[], &on).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    assert_eq!(
        bodies(&server)?.len(),
        5,
        "the four questions, then the one that asks about the budget"
    );
    let asked = &bodies(&server)?[4];
    assert_eq!(asked["max_tokens"], 1, "{asked}");
    assert_eq!(asked["reasoning_budget"], 4_096, "{asked}");
    assert!(
        joined(&ran.stdout).contains(
            "– budget unconfirmed: asked for a budget of 4096 via reasoning_budget — the server answered 2xx, which gives no sign it was read (set \"budget_field\" in the entry if it reads another name)"
        ) && !ran.stdout.contains("✓ budget"),
        "the row is open (never a green check) and says what the probe came to: {}",
        ran.stdout
    );
    assert!(
        joined(&ran.stdout).contains(
            "a probe got 2xx, which gives no sign the server read reasoning_budget (a start asks and keeps this by itself, so no --save is needed; set `budget_field` if the server reads another name)"
        ),
        "{}",
        ran.stdout
    );
    assert!(
        fact_file(&state)?.is_none(),
        "nothing is written without --save"
    );
    server.shutdown().await?;

    let server = budgeted(None, then_asked(Reply::text("ok"))).await?;
    let ran = doctor_in(&server.url(), &state, &["--save", "--json"], &on).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let object: Value = serde_json::from_str(ran.stdout.trim())?;
    assert_eq!(
        object["budget_ask"],
        serde_json::json!({"status": "unconfirmed", "field": "reasoning_budget"})
    );
    assert_eq!(object["kept"]["thinking_budget"], "request");
    assert_eq!(object["requests"], 4, "the four questions are still four");
    let kept: Value = serde_json::from_str(fact_file(&state)?.ok_or("the answer is kept")?.trim())?;
    assert_eq!(kept["budget"]["value"], "request");
    assert!(
        kept["budget"]["source"].get("probed").is_some(),
        "kept as a fact a request showed, not as one the server declared: {kept}"
    );
    server.shutdown().await?;

    let server = budgeted(None, vec![Reply::text("ok")]).await?;
    let start = asking_in(&server.url(), &state, &[]).await?;
    assert_eq!(start.code, Some(0), "stderr: {}", start.stderr);
    assert_eq!(posts(&server), 1, "the doctor's answer is the start's");
    assert_eq!(budgets_of(&server)?, [Some(4_096)]);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_refusal_the_doctor_sees_is_shown_with_its_status_and_save_undoes_a_refusal_a_start_kept()
-> Res<()> {
    let on = [("TONGS_ASK_BUDGET", "on")];
    let state = Tmp::new()?;
    let server = budgeted(
        None,
        vec![
            Reply::error(StatusCode::UNPROCESSABLE_ENTITY, "no such field"),
            Reply::text("ok"),
        ],
    )
    .await?;
    let kept = asking_in(&server.url(), &state, &[]).await?;
    assert_eq!(kept.code, Some(0), "stderr: {}", kept.stderr);
    assert!(fact_file(&state)?.is_some_and(|text| text.contains("refused")));
    server.shutdown().await?;

    let server = budgeted(None, then_asked(Reply::text("ok"))).await?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &on).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        bodies(&server)?.len(),
        5,
        "the doctor asks again whatever is kept: it is how a refusal is undone"
    );
    assert!(
        fact_file(&state)?
            .is_some_and(|text| text.contains("request") && !text.contains("refused")),
        "the fact now says the field was not refused"
    );
    server.shutdown().await?;

    let server = budgeted(
        None,
        then_asked(Reply::error(
            StatusCode::BAD_REQUEST,
            "unsupported parameter",
        )),
    )
    .await?;
    let ran = doctor_in(&server.url(), &Tmp::new()?, &["--json"], &on).await?;
    assert_eq!(
        ran.code,
        Some(0),
        "refusing the field is not a failed engine: {}",
        ran.stderr
    );
    let object: Value = serde_json::from_str(ran.stdout.trim())?;
    assert_eq!(
        object["budget_ask"],
        serde_json::json!({"status": "refused", "http": 400, "field": "reasoning_budget"})
    );
    server.shutdown().await?;

    let server = budgeted(
        None,
        then_asked(Reply::error(
            StatusCode::BAD_REQUEST,
            "unsupported parameter",
        )),
    )
    .await?;
    let ran = doctor_in(&server.url(), &Tmp::new()?, &[], &on).await?;
    assert!(
        joined(&ran.stdout).contains(
            "– budget refused: asked for a budget of 4096 via reasoning_budget and the server refused with 400"
        ),
        "{}",
        ran.stdout
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn the_doctor_asks_nothing_of_a_server_that_declares_a_budget_or_where_asking_is_off()
-> Res<()> {
    let server = budgeted(Some("request"), then(two_calls())).await?;
    let declared = doctor_in(
        &server.url(),
        &Tmp::new()?,
        &["--json"],
        &[("TONGS_ASK_BUDGET", "on")],
    )
    .await?;
    assert_eq!(declared.code, Some(0), "stderr: {}", declared.stderr);
    assert_eq!(bodies(&server)?.len(), 4, "a declaration comes first");
    let object: Value = serde_json::from_str(declared.stdout.trim())?;
    assert!(object["budget_ask"].is_null());
    server.shutdown().await?;

    let server = budgeted(None, then(two_calls())).await?;
    let off = doctor_in(&server.url(), &Tmp::new()?, &[], &[]).await?;
    assert_eq!(off.code, Some(0), "stderr: {}", off.stderr);
    assert_eq!(bodies(&server)?.len(), 4);
    assert!(
        joined(&off.stdout).contains(
            "– budget not declared: set \"effort_field\": \"reasoning_budget\" (or \"budget_field\") in the entry"
        ),
        "{}",
        off.stdout
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_p_run_and_a_script_send_the_bytes_they_always_sent_whatever_the_server_declares()
-> Res<()> {
    let server = budgeted(None, (0..2).map(|_| Reply::text("ok")).collect()).await?;
    let state = Tmp::new()?;
    let state_dir = state.path().join("state");
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("run"),
            OsStr::new("--endpoint"),
            OsStr::new(&server.url()),
            OsStr::new("--state-dir"),
            state_dir.as_os_str(),
            OsStr::new("-p"),
            OsStr::new("hello"),
        ],
        &[("TONGS_ASK_BUDGET", "on")],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(posts(&server), 1, "-p asks nothing, though asking is on");
    assert!(
        bodies(&server)?[0].get("reasoning_budget").is_none(),
        "-p is the byte-fixed check of an address: {}",
        bodies(&server)?[0]
    );
    assert!(
        !ran.stderr.contains("budget 4096")
            && !ran.stderr.contains("thinking capped")
            && !ran.stderr.contains("thinking_budget_unknown"),
        "and it says nothing of a budget it does not send: {}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_entry_that_declares_a_field_keeps_it_whatever_the_kept_fact_says() -> Res<()> {
    let state = Tmp::new()?;
    let server = budgeted(Some("request"), then(two_calls())).await?;
    let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    server.shutdown().await?;

    let server = budgeted(Some("request"), (0..2).map(|_| Reply::text("ok")).collect()).await?;
    let config = state.path().join("c.json");
    std::fs::write(
        &config,
        format!(
            r#"{{"engines":{{"e":{{"endpoint":"{}","effort_field":"thinking"}}}},"default":"e"}}"#,
            server.url()
        ),
    )?;
    let config = config.display().to_string();
    let level = run_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "e", "--effort", "high"],
    )
    .await?;
    assert_eq!(level.code, Some(64), "stderr: {}", level.stderr);
    assert!(
        level.stderr.contains("takes off only"),
        "the entry says a switch that takes off only, and a fact does not turn it into a budget: {}",
        level.stderr
    );
    assert!(bodies(&server)?.is_empty(), "no request was sent");
    let off = run_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "e", "--effort", "off"],
    )
    .await?;
    assert_eq!(off.code, Some(0), "stderr: {}", off.stderr);
    let sent = bodies(&server)?;
    assert_eq!(
        sent[0]["thinking"],
        serde_json::json!({"type": "disabled"}),
        "off is the entry's own field"
    );
    assert!(sent[0].get("reasoning_budget").is_none(), "{}", sent[0]);
    let plain = run_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "e"],
    )
    .await?;
    assert!(
        !plain.stderr.contains("budget 4096") && !plain.stderr.contains("thinking capped"),
        "the entry's field takes no default budget: {}",
        plain.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn doctor_probes_with_the_engines_budget_field_and_reports_it_as_unconfirmed() -> Res<()> {
    let on = [("TONGS_ASK_BUDGET", "on")];
    let server = budgeted(None, then_asked(Reply::text("ok"))).await?;
    let state = Tmp::new()?;
    let config = state.path().join("c.json");
    std::fs::write(
        &config,
        format!(
            r#"{{"engines":{{"strata":{{"endpoint":"{}","budget_field":"reasoning_budget_tokens"}}}},"default":"strata"}}"#,
            server.url()
        ),
    )?;
    let config = config.display().to_string();
    let ran = doctor_in(
        &server.url(),
        &state,
        &["--config", &config, "--engine", "strata"],
        &on,
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    let sent = bodies(&server)?;
    assert_eq!(sent.len(), 5, "four checks plus the budget probe");
    assert_eq!(sent[4]["reasoning_budget_tokens"], 4_096, "{}", sent[4]);
    assert!(sent[4].get("reasoning_budget").is_none(), "{}", sent[4]);
    let flat = joined(&ran.stdout);
    assert!(
        flat.contains(
            "– budget unconfirmed: asked for a budget of 4096 via reasoning_budget_tokens — the server answered 2xx, which gives no sign it was read"
        ) && !ran.stdout.contains("✓ budget"),
        "{}",
        ran.stdout
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_entry_that_names_its_window_and_a_field_other_than_a_budget_is_asked_nothing_of_a_budget()
-> Res<()> {
    let on = [("TONGS_ASK_BUDGET", "on")];
    for (what, declares_window, last) in [
        (
            "a hosted API that answers no /props",
            false,
            Reply::tool_call(weather("call_1", "Paris")),
        ),
        (
            "a server that declares a window of its own",
            true,
            two_calls(),
        ),
    ] {
        let mut builder = FakeServer::builder(Profile::Slot)
            .prompt_rate(909)
            .replies(then(last));
        if declares_window {
            builder = builder.props(PropsRoute::Sees).declares(declares(true));
        }
        let server = builder.start().await?;
        let state = Tmp::new()?;
        let config = state.path().join("c.json");
        std::fs::write(
            &config,
            format!(
                r#"{{"engines":{{"glm":{{"endpoint":"{}","context":1000000,"effort_field":"reasoning_effort"}}}},"default":"glm"}}"#,
                server.url()
            ),
        )?;
        let config = config.display().to_string();
        let ran = doctor_in(
            &server.url(),
            &state,
            &["--config", &config, "--engine", "glm"],
            &on,
        )
        .await?;
        assert_eq!(ran.code, Some(0), "{what}: stderr: {}", ran.stderr);
        fits(&ran.stdout);
        let sent = bodies(&server)?;
        assert_eq!(
            sent.len(),
            4,
            "{what}: the four questions, and no fifth asking about a thinking budget: {sent:?}"
        );
        assert!(
            sent.iter()
                .all(|body| body.get("reasoning_budget").is_none()),
            "{what}: no request carries a thinking budget: {sent:?}"
        );
        let shown = joined(&ran.stdout);
        let planned = if declares_window {
            "plan against the window of 16384 tokens the server loaded (read at /props), not the 1000000 the engine's entry names: the server uses the loaded one, and a request over it is refused"
        } else {
            "use the configured window of 1000000 from the engine's entry for the context meter and compaction"
        };
        assert!(
            shown.contains(planned),
            "{what}: the window tongs plans against is the one the server loaded, or the entry's where the server names none: {}",
            ran.stdout
        );
        assert!(
            !shown.contains("write `context`") && !shown.contains("name no window"),
            "{what}: the entry already names one, so it is not asked to write it: {}",
            ran.stdout
        );
        assert!(
            !shown.contains("overriding"),
            "{what}: nothing is said to be overridden: the entry's 1000000 is above what the server can hold, so the loaded window is planned against and the entry's is named as the other number: {}",
            ran.stdout
        );
        assert!(
            !shown.contains("ask for a thinking budget via reasoning_budget"),
            "{what}: tongs sends this engine its effort as reasoning_effort, so no line says it asks for a budget: {}",
            ran.stdout
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_server_loading_its_model_is_named_with_its_own_words_and_the_exit_says_try_again()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .loading(1)
        .start()
        .await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(75), "try_again: {}", ran.stdout);
    assert_eq!(ran.stdout, "");
    assert!(
        ran.stderr.starts_with("tongs: loading: ")
            && ran.stderr.contains("is loading its model (")
            && ran.stderr.contains("Loading model")
            && ran.stderr.contains(" — "),
        "{}",
        ran.stderr
    );
    assert_eq!(ran.stderr.lines().count(), 1, "one line: {}", ran.stderr);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn json_says_not_connected_and_which_state_when_the_server_is_loading() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .loading(1)
        .start()
        .await?;
    let ran = doctor(&server, &["--json"]).await?;
    assert_eq!(ran.code, Some(75));
    let object: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(object["connected"], false);
    assert_eq!(object["state"], "loading");
    assert!(
        object["detail"]
            .as_str()
            .is_some_and(|text| text.starts_with("loading: ")),
        "{object}"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_with_no_free_slot_is_busy_and_says_how_long_it_asks_to_wait() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot).busy(7).start().await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(75), "try_again: {}", ran.stdout);
    assert!(
        ran.stderr.starts_with("tongs: busy: ") && ran.stderr.contains("asks to wait 7 s"),
        "{}",
        ran.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_wants_a_key_is_named_and_the_right_key_gets_in() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .requires_key("sesame")
        .props(PropsRoute::Sees)
        .declares(declares(true))
        .prompt_rate(909)
        .replies(then(two_calls()))
        .start()
        .await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(ran.code, Some(77), "no_permission: {}", ran.stdout);
    assert!(
        ran.stderr.starts_with("tongs: key_refused: ")
            && ran.stderr.contains("--key-env NAME")
            && !ran.stderr.contains("sesame"),
        "{}",
        ran.stderr
    );
    let state = Tmp::new()?;
    let ran = doctor_in(
        &server.url(),
        &state,
        &["--key-env", "DOCTOR_TEST_KEY"],
        &[("DOCTOR_TEST_KEY", "sesame")],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "the key opened it: {}", ran.stderr);
    assert_eq!(ran.stdout, FULL);
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_dead_port_is_unavailable_and_asks_nothing() -> Res<()> {
    let dead = DeadPort::bind()?;
    let ran = doctor_in(&dead.url(), &Tmp::new()?, &[], &[]).await?;
    assert_eq!(ran.code, Some(69), "unavailable: {}", ran.stdout);
    assert!(
        ran.stderr.starts_with("tongs: connect: no response from "),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn no_endpoint_is_refused_by_name_before_the_network() -> Res<()> {
    let args: Vec<&OsStr> = vec![OsStr::new("doctor")];
    let ran = tongs(DEADLINE, &args, &[]).await?;
    assert_eq!(ran.code, Some(64), "usage: {}", ran.stderr);
    assert!(
        ran.stderr
            .starts_with("tongs: missing_flag: --endpoint is required"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_whole_sequence_server_passes_doctor_reuse_and_saves_whole_in_each_count_shape() -> Res<()>
{
    for (name, mode, source) in [
        ("usage", CountsMode::Usage, "in usage"),
        ("timings", CountsMode::TimingsOnly, "in timings"),
        (
            "usage totals + timings",
            CountsMode::UsageTotalsAndTimings,
            "in timings",
        ),
        ("usage on hit", CountsMode::UsageOnHit, "in usage"),
    ] {
        let server = FakeServer::builder(Profile::Slot)
            .props(PropsRoute::Sees)
            .declares(declares(true))
            .reuse(ReuseModel::Whole)
            .echo(tongs_fake::Echo::default())
            .counts(mode)
            .prompt_rate(324)
            .replies(then(two_calls()))
            .start()
            .await?;
        let state = Tmp::new()?;
        let ran = doctor_in(&server.url(), &state, &["--save"], &[]).await?;
        assert_eq!(ran.code, Some(0), "{name}: stderr: {}", ran.stderr);
        fits(&ran.stdout);
        let shown = flat(&ran.stdout);
        assert!(
            shown.contains("✓ reuse whole · the repeat kept 0 of 256, the extension 272 of 289"),
            "{name}: reuse row should pass as whole: {}",
            ran.stdout
        );
        assert!(
            shown.contains(&format!(
                "✓ cached 272 of 289 prompt tokens counted cached, {source}"
            )),
            "{name}: cached row should show the extension's reuse {source}: {}",
            ran.stdout
        );
        assert!(
            !shown.contains("no_reuse"),
            "{name}: never fails as no_reuse when the extension reused: {}",
            ran.stdout
        );
        let kept = fact_file(&state)?.ok_or("saved fact file")?;
        assert!(
            kept.contains("\"whole\""),
            "{name}: saved fact file holds `whole`: {kept}"
        );
        server.shutdown().await?;
    }
    Ok(())
}

#[tokio::test]
async fn doctor_reuse_row_says_not_reported_when_cache_is_unreported_and_fails_on_zero_reuse()
-> Res<()> {
    let usage_no_cache = FakeServer::builder(Profile::Slot)
        .counts(CountsMode::UsageWithoutCached)
        .replies(then(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let ran = doctor(&usage_no_cache, &[]).await?;
    assert_eq!(ran.code, Some(0), "tools pass: {}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✓ usage prompt 256 · completion 16 tokens")
            && shown.contains("– cached not reported:")
            && shown.contains("– reuse not reported:"),
        "usage passed while cached and reuse say not reported: {}",
        ran.stdout
    );
    assert!(
        !shown.contains("✗ reuse") && !shown.contains("no_reuse"),
        "never failed when cache is not reported: {}",
        ran.stdout
    );
    usage_no_cache.shutdown().await?;

    let no_reuse = FakeServer::builder(Profile::Plain)
        .replies(then(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let ran = doctor(&no_reuse, &[]).await?;
    assert_eq!(ran.code, Some(0), "tools pass: {}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✗ reuse no_reuse:"),
        "explicit 0 cached on repeat and extension is no_reuse: {}",
        ran.stdout
    );
    no_reuse.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn doctor_tools_row_reports_cut_at_length_limit_with_retry_advice() -> Res<()> {
    let server = full(then(cut_thought())).await?;
    let ran = doctor(&server, &[]).await?;
    assert_eq!(
        ran.code,
        Some(79),
        "incomplete, not unavailable: {}",
        ran.stderr
    );
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("– tools not checked: cut at the length limit (2048 tokens), retry with "),
        "tools row reports cut at length limit with retry advice: {}",
        ran.stdout
    );
    assert!(
        !shown.contains("✗ tools")
            && !shown.contains("no_tool_call")
            && !shown.contains("bad_tool_call"),
        "never blames the server for failing tool calls: {}",
        ran.stdout
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn doctor_clamps_the_tools_probe_answer_limit_to_a_small_declared_window() -> Res<()> {
    let small = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(Declares {
            window: Some(2048),
            ..declares(false)
        })
        .prompt_rate(909)
        .replies(then(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let ran = doctor(&small, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✓ tools a native call with arguments that parse")
            && shown.contains("answer capped at 1648 tokens for the declared window"),
        "the tools row says the answer ceiling was capped: {}",
        ran.stdout
    );
    let tool_body = small
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .nth(3)
        .map(|request| request.body.clone())
        .unwrap_or_default();
    assert!(
        tool_body.contains(r#""max_tokens":1648"#),
        "small window clamps max_tokens on the wire: {tool_body}"
    );
    small.shutdown().await?;

    let small_json = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(Declares {
            window: Some(2048),
            ..declares(false)
        })
        .prompt_rate(909)
        .replies(then(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let ran = doctor(&small_json, &["--json"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let object: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(
        object["checks"]["tools"]["seen"]["answer_limit_clamped"], 1648,
        "doctor --json records the clamped max_tokens for a 2048-token window"
    );
    small_json.shutdown().await?;

    let four_k = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(Declares {
            window: Some(4096),
            ..declares(false)
        })
        .prompt_rate(909)
        .replies(then(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let ran = doctor(&four_k, &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        !flat(&ran.stdout).contains("answer capped at"),
        "a 4k window does not clamp: {}",
        ran.stdout
    );
    let tool_body = four_k
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .nth(3)
        .map(|request| request.body.clone())
        .unwrap_or_default();
    assert!(
        tool_body.contains(r#""max_tokens":2048"#),
        "a 4k window sends the full 2048 ceiling: {tool_body}"
    );
    four_k.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn doctor_hosted_cache_measures_granular_rule_saves_fact_and_skips_when_already_known()
-> Res<()> {
    let hosted_plain = FakeServer::builder(Profile::Hosted)
        .replies(then(Reply::tool_call(weather("call_1", "Paris"))))
        .start()
        .await?;
    let ran = doctor(&hosted_plain, &[]).await?;
    assert_eq!(ran.code, Some(0), "tools pass: {}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✗ reuse no_reuse:") && shown.contains("tongs doctor --hosted-cache"),
        "without --hosted-cache, short-prompt no_reuse points to --hosted-cache: {}",
        ran.stdout
    );
    assert_eq!(
        counted(&hosted_plain).len(),
        4,
        "without --hosted-cache, only the four plain questions are sent"
    );
    hosted_plain.shutdown().await?;

    let hosted_save = FakeServer::builder(Profile::Hosted)
        .replies(
            then(Reply::tool_call(weather("call_1", "Paris")))
                .into_iter()
                .chain((0..32).map(|_| Reply::text("ok"))),
        )
        .start()
        .await?;
    let state = Tmp::new()?;
    let ran = doctor_in(
        &hosted_save.url(),
        &state,
        &["--hosted-cache", "--save"],
        &[],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✓ reuse granular:1024:128 (hosted granular probe:")
            && shown.contains(
                "saved as this engine's facts, source probed: the reuse rule granular:1024:128"
            ),
        "hosted probe measures granular:1024:128 and saves it: {}",
        ran.stdout
    );
    let dir = state.path().join("state").join("sessions").join("facts");
    let files: Vec<_> = std::fs::read_dir(&dir)?.collect::<Result<_, _>>()?;
    let [file] = files.as_slice() else {
        return Err(format!("expected one saved fact file, got {files:?}").into());
    };
    let saved = std::fs::read_to_string(file.path())?;
    assert!(
        saved.contains("granular:1024:128") && saved.contains("probed"),
        "saved fact file contains granular:1024:128: {saved}"
    );
    hosted_save.shutdown().await?;

    let hosted_json = FakeServer::builder(Profile::Hosted)
        .replies(
            then(Reply::tool_call(weather("call_1", "Paris")))
                .into_iter()
                .chain((0..32).map(|_| Reply::text("ok"))),
        )
        .start()
        .await?;
    let ran = doctor(&hosted_json, &["--hosted-cache", "--json"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let object: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(
        object["checks"]["reuse"]["status"], "passed",
        "hosted reuse JSON passes: {object}"
    );
    assert_eq!(
        object["checks"]["reuse"]["probe"], "hosted_granular",
        "hosted reuse JSON names hosted_granular: {object}"
    );
    assert_eq!(
        object["checks"]["reuse"]["model"], "granular:1024:128",
        "hosted reuse JSON records granular:1024:128: {object}"
    );
    assert_eq!(
        object["kept"]["reuse"], "granular:1024:128",
        "hosted reuse JSON records kept reuse rule: {object}"
    );
    hosted_json.shutdown().await?;

    let slot = full(then(two_calls())).await?;
    let ran = doctor(&slot, &["--hosted-cache"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        counted(&slot).len(),
        4,
        "when plain probe already measured live-append, --hosted-cache sends no extra requests"
    );
    assert!(
        flat(&ran.stdout).contains("✓ reuse live-append:4"),
        "plain live-append row is preserved: {}",
        ran.stdout
    );
    slot.shutdown().await?;

    let plain = FakeServer::builder(Profile::Plain)
        .replies(
            then(Reply::tool_call(weather("call_1", "Paris")))
                .into_iter()
                .chain((0..8).map(|_| Reply::text("ok"))),
        )
        .start()
        .await?;
    let ran = doctor(&plain, &["--hosted-cache"]).await?;
    assert_eq!(ran.code, Some(0), "tools still pass: {}", ran.stderr);
    fits(&ran.stdout);
    let shown = flat(&ran.stdout);
    assert!(
        shown.contains("✗ reuse hosted granular probe: even the hosted-length prompt of")
            && shown.contains("cached 0 tokens"),
        "non-caching server reports hosted NoReuse clearly: {}",
        ran.stdout
    );
    plain.shutdown().await?;
    Ok(())
}
