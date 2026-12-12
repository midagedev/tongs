#![cfg(test)]
//! `tongs doctor` as the real binary runs it, against `tongs-fake`: what a person sees of an engine that can do everything
//! and of the ones that cannot, the JSON object, what `--save` keeps and a run then reads, and the named states a server
//! can be in before it answers (loading, busy, a refused key).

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

/// A call of the offered tool for `city`.
fn weather(id: &str, city: &str) -> ToolCallReply {
    ToolCallReply::new(id, "get_weather", format!(r#"{{"city":"{city}"}}"#))
}

/// The answers to the plain, repeated and extended questions.
fn texts() -> Vec<Reply> {
    vec![
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("A keeper tends a lighthouse."),
        Reply::text("Keeper, lighthouse."),
    ]
}

/// `replies` after the three text answers.
fn then(last: Reply) -> Vec<Reply> {
    let mut replies = texts();
    replies.push(last);
    replies
}

/// The tool question answered with two calls in one turn.
fn two_calls() -> Reply {
    Reply::Answer(
        Answer::tool_call(weather("call_1", "Paris")).with_call(weather("call_2", "Rome")),
    )
}

/// What llama-server declares in its captured document, as far as `tongs doctor` reads it.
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
    }
}

/// An engine that does everything `tongs doctor` asks about, and reads a prompt at 909 tokens a second.
async fn full(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .declares(declares(true))
        .prompt_rate(909)
        .replies(replies)
        .start()
        .await?)
}

/// `tongs doctor` against `url` with `more` flags, the state directory `state` and `vars` in the environment.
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

/// `tongs doctor` against `server`, with a state directory of its own.
async fn doctor(server: &FakeServer, more: &[&str]) -> Res<Ran> {
    doctor_in(&server.url(), &Tmp::new()?, more, &[]).await
}

/// Fails unless every line of `text` fits 80 columns.
fn fits(text: &str) {
    for line in text.lines() {
        assert!(
            line.chars().count() <= 80,
            "a line of {} columns:\n{line}",
            line.chars().count()
        );
    }
}

/// The chat requests `server` saw, as the tokens it counted for each prompt and kept from its cache.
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
/// What `tongs doctor` printed for the engine that does everything (`full`, two calls in one turn), with the numbers the
/// fake counted: the first prompt 256 tokens, 252 of them kept by the exact repeat, 271 of 289 by the extension.
const FULL: &str = "server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls yes · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · 2 calls in one turn
– budget  not declared: set \"effort_field\": \"reasoning_budget\" in the entry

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

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 909 tokens a second as this engine's facts
";

/// The documents that show the output of `FULL`: what they print is what the program printed, not a copy that drifts.
const README: &str = include_str!("../../../README.md");
const GUIDE: &str = include_str!("../../../docs/guide.md");
const DOCTOR_DOC: &str = include_str!("../../../docs/doctor.md");

#[test]
fn the_doctor_doc_and_the_guide_show_what_doctor_prints_for_the_engine_that_does_everything() {
    // 2026-12-12: the README's whole transcript moved to `docs/doctor.md`; the README keeps its rows (the next test).
    for (name, text) in [("docs/doctor.md", DOCTOR_DOC), ("docs/guide.md", GUIDE)] {
        assert!(
            text.contains(FULL),
            "{name} holds the transcript of the full-featured engine exactly as the test above pins it"
        );
    }
}

#[test]
fn the_readme_shows_the_rows_doctor_prints_for_the_engine_that_does_everything_exactly() {
    let rows = FULL
        .split_once("\n\ntongs will:")
        .map_or("", |(rows, _)| rows);
    assert!(
        rows.lines().count() >= 8 && rows.contains("✓ tools"),
        "the rows are the transcript up to the line `tongs will:`, tools row included: {rows:?}"
    );
    assert!(
        README.contains(rows),
        "README.md holds the header and the five rows of the full-featured engine exactly as the test above pins them"
    );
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
    // The numbers are the server's own count of what it was sent, not tongs's.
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

/// The engine whose model writes the call out as text.
const TEXT_CALL: &str = "server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls no · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✗ tools   call_as_text: the call came back as text, not as a tool call
– budget  not declared: set \"effort_field\": \"reasoning_budget\" in the entry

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

/// A thinking model's answer to the tool question when the limit cuts it: the call is named and its arguments are not
/// begun (what a server sends of a call the limit fell inside), after reasoning that used the tokens.
fn cut_call() -> Reply {
    Reply::Answer(
        Answer::tool_call(ToolCallReply::new("call_1", "get_weather", ""))
            .with_reasoning("The user asks for the weather in Paris, so I should call get_weather with the city")
            .with_finish(Finish::Length),
    )
}

/// The text of a report with its line breaks and the indents after them read as single spaces.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The same cut with no call begun at all: the model was still reasoning.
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
        assert!(
            shown.contains("– tools not checked: the answer was cut at 512 tokens, before it was done, so this check could not judge it"),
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
                "- not know whether the model calls tools: its answer was cut at 512 tokens"
            ),
            "{what}: {}",
            ran.stdout
        );
        let limits: Vec<bool> = server
            .requests()
            .iter()
            .filter(|request| request.path == "/v1/chat/completions")
            .map(|request| request.body.contains(r#""max_tokens":512"#))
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

/// A plain answer the limit cut with the model still reasoning: no text.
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

/// A hosted prompt cache: nothing under 100 tokens, then whole steps of 100, which is no rule a three-request run can
/// read. The repeat reuses 200 of its 256 and the extension, with 282, has a floor above 200.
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

/// The engine with no `/props`, no counts and a model that does call tools.
const BARE: &str = "server not named · model tongs-fake · slots not declared · window not declared
/props was not answered, so nothing is declared

✗ usage   no_usage: the stream carried no usage though the request asked for it
– cached  not declared: the server counts no cached tokens
– speed   not declared: the stream has no timings
– reuse   not checked: the server reports no counts, so a repeat would show
          nothing
✓ tools   a native call with arguments that parse · parallel calls not declared,
          one was asked for
– budget  not declared: set \"effort_field\": \"reasoning_budget\" in the entry

tongs will:
  - offer its tools and run the calls the model makes
  - write each request's verdict as not_reported and show no token counts: the
    server sends no usage
  - keep no prompt rate: the wait for a first token has no limit but the
    transport's ceiling, and a reopened session's re-read has no seconds
  - name no window: write `context` in the engine's entry to show how full the
    context is and to compact by itself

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

/// The engine that sends timings and no usage, with four slots and a template that says nothing of tools.
const TIMINGS: &str = "server not named · model tongs-fake · 4 slots · window 8192
declares nothing of its template or its sight

✗ usage   no_usage: the stream carried no usage though the request asked for it
✓ cached  252 of 256 prompt tokens counted cached, in timings
✓ speed   120 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · parallel calls not declared,
          one was asked for
– budget  not declared: set \"effort_field\": \"reasoning_budget\" in the entry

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

nothing saved: add --save to keep the reuse rule live-append:4 and the prompt
  rate 120 tokens a second as this engine's facts
";

/// An engine that sends `timings` and never `usage`, holds four slots and declares no template capability.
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

/// The first-token limit the request of a `tongs run -p` announces, in milliseconds, with `state` as its state directory.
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

    // The same engine, a new server and one more answer: the next run on the same state directory.
    let server = full(vec![Reply::text("Hi.")]).await?;
    let limit = first_token_limit(&state, &server.url()).await?;
    let ms = limit
        .as_u64()
        .ok_or("the limit was derived, so it is a number")?;
    // 30 s plus the request read cold at 909 tokens a second, times the margin of 4 a probed rate gets: this request
    // read in 877 ms, so 33,508 ms (measured 2026-12-12). The band says "derived from the rate, not the transport's
    // ceiling of 600 s"; the margin itself is held by the `run_api` test of the 60k-token prompt.
    assert!(
        (30_001..=35_000).contains(&ms),
        "30 s plus 4 times the read of the request at 909 tokens a second: {ms} ms"
    );
    server.shutdown().await?;

    // Without the save, the same request has no derived limit.
    let unsaved = Tmp::new()?;
    let server = full(vec![Reply::text("Hi.")]).await?;
    let limit = first_token_limit(&unsaved, &server.url()).await?;
    assert_eq!(limit, Value::Null, "no rate recorded, no derived limit");
    server.shutdown().await?;
    Ok(())
}

// ---- reasoning_budget: the read, the fact `--save` keeps, and the run that reads it ----------------------------------------

/// A server like [`full`] whose `/props` says `word` as its `reasoning_budget` (no such key for `None`).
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

/// `tongs run hello` against `url` in `state`, with `more` flags.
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

/// The bodies of the chat requests `server` saw.
fn bodies(server: &FakeServer) -> Res<Vec<Value>> {
    server
        .requests()
        .iter()
        .filter(|request| request.path == "/v1/chat/completions")
        .map(|request| serde_json::from_str(&request.body).map_err(Into::into))
        .collect()
}

/// `text`'s words with single spaces: a row wrapped at 80 columns, as one line.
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
        ran.stdout
            .lines()
            .any(|line| line
                == "✓ budget  declared: a thinking budget in each request, -1 for no cap"),
        "the row passes and says what the server takes: {}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains("set \"effort_field\""),
        "no entry line to write for a server that declares it: {}",
        ran.stdout
    );
    let flat = joined(&ran.stdout);
    assert!(
        flat.contains("with --save, ask for a thinking budget of tokens by level (low 1024, medium 4096, high 16384, xhigh 32768, max -1) with --effort, and for medium (4096 tokens) when no effort is set"),
        "what tongs will do, with the table and the default: {}",
        ran.stdout
    );
    assert!(
        flat.contains("and the thinking budget taken in each request as this engine's facts"),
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
        joined(&ran.stdout).contains("source probed: the reuse rule live-append:4 and the prompt rate 909 tokens a second; source declared: the thinking budget taken in each request, in"),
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
            "– budget not declared: set \"effort_field\": \"reasoning_budget\" in the entry",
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

    // The same engine, a new server, the same state directory: no `effort_field` anywhere, and the kept fact says it.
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
        !high.stderr.contains("thinking capped"),
        "an effort that was asked for is not the default: {}",
        high.stderr
    );
    assert!(
        by_default.stderr.contains(
            "thinking capped at 4096 tokens (effort medium, as this engine's saved facts say it takes a budget); --effort max lifts it"
        ),
        "the default says where it comes from, as an entry's does not need to: {}",
        by_default.stderr
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn without_the_save_an_effort_of_an_entry_that_declares_nothing_is_refused_after_the_connect_and_before_any_request()
-> Res<()> {
    let server = budgeted(Some("request"), vec![Reply::text("ok")]).await?;
    let state = Tmp::new()?;
    let ran = run_in(&server.url(), &state, &["--effort", "high"]).await?;
    assert_eq!(ran.code, Some(64), "stderr: {}", ran.stderr);
    assert!(
        ran.stderr.contains("declares no `effort_field`"),
        "refused by name: {}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains("tongs doctor --save"),
        "and the refusal names the other way to declare it: {}",
        ran.stderr
    );
    assert!(
        bodies(&server)?.is_empty(),
        "the server declares a budget, and only a kept fact or the entry makes tongs send one: no chat request"
    );
    // With no effort set, nothing is sent either.
    let plain = run_in(&server.url(), &state, &[]).await?;
    assert_eq!(plain.code, Some(0), "stderr: {}", plain.stderr);
    assert!(
        bodies(&server)?[0].get("reasoning_budget").is_none(),
        "the live declaration alone is not the fact: {}",
        bodies(&server)?[0]
    );
    assert!(
        !plain.stderr.contains("thinking capped"),
        "{}",
        plain.stderr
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
        !plain.stderr.contains("thinking capped"),
        "the entry's field takes no default budget: {}",
        plain.stderr
    );
    server.shutdown().await?;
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
