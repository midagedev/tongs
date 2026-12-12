#![cfg(test)]
#![cfg(unix)]
//! The speed `tongs run` says, end to end through the real binary against the fake server, for the four ways a server
//! reports it: per-second figures with their times (bloomery and `llama-server`), counts and times alone, `usage` alone,
//! and no counts at all.
//!
//! What each test checks the figures against is the run's own reported counts (`tokens` in the result) and the times the
//! fake was told to claim, never the code that makes the figure: tokens over time, worked out here. The wait for the first
//! token is read off the machine's clock, so a test says only that it is there. A fake answers at once, so no clock-timed
//! decode rate reaches 250 ms of span: `usage` alone and no counts leave the rate absent, as the rule says.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;

use serde_json::{Value, json};
use tongs_fake::{CountsMode, FakeServer, Profile, Reply, Spoken, ToolCallReply};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

/// The time the fake claims for reading the prompt it computed, in milliseconds.
const PROMPT_MS: u32 = 500;
/// The time the fake claims for writing the answer, in milliseconds.
const PREDICTED_MS: u32 = 250;

/// `tongs run FLAGS PROMPT` against `server` in a fresh work folder.
async fn run(server: &FakeServer, flags: &[&str], prompt: &str) -> Res<Ran> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    fs::write(work.join("a.txt"), "alpha\n")?;
    let state = tmp.path().join("state").display().to_string();
    let url = server.url();
    let mut words = vec!["run", "--endpoint", &url, "--state-dir", &state];
    words.extend_from_slice(flags);
    words.push(prompt);
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    tongs_with(
        DEADLINE,
        &args,
        &[],
        Setup {
            dir: Some(&work),
            stdin: None,
        },
    )
    .await
}

/// A fake of `profile` that reports its counts as `counts` and claims `spoken`, answering with `replies`.
async fn fake(
    profile: Profile,
    counts: CountsMode,
    spoken: Spoken,
    replies: Vec<Reply>,
) -> Res<FakeServer> {
    Ok(FakeServer::builder(profile)
        .counts(counts)
        .spoken(spoken)
        .replies(replies)
        .start()
        .await?)
}

/// The `result` object of a `--json` run.
fn result_of(ran: &Ran) -> Res<Value> {
    let last = ran.stdout.lines().last().ok_or("no lines")?;
    Ok(serde_json::from_str(last)?)
}

/// The summary line: the last line of stderr.
fn summary_of(ran: &Ran) -> Res<&str> {
    ran.stderr.lines().last().ok_or_else(|| "no summary".into())
}

/// The `turn_ended` events of a `--json` run, in order.
fn turn_ends(ran: &Ran) -> Vec<Value> {
    ran.stdout
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|event| event["event"] == "turn_ended")
        .collect()
}

/// A count of a `tokens` or `usage` object.
fn count(object: &Value, key: &str) -> Res<f64> {
    let n = object[key]
        .as_u64()
        .ok_or_else(|| format!("no {key} in {object}"))?;
    #[expect(
        clippy::cast_precision_loss,
        reason = "a token count of a fake answer is far below 2^53, so it is exact"
    )]
    Ok(n as f64)
}

/// Whether `got` is `want` to the thousandth, the resolution the figure is kept in.
fn same(got: &Value, want: f64) -> bool {
    got.as_f64().is_some_and(|got| (got - want).abs() < 0.001)
}

/// Tokens over `ms` milliseconds as tokens a second.
fn per_second(tokens: f64, ms: u32) -> f64 {
    tokens * 1000.0 / f64::from(ms)
}

/// An answer of well over 32 tokens: its decode rate passes the floor.
const LONG: &str = "alpha is the first letter of the file, and the file holds nothing else: no second line, no header, no trailing text, only that one word and the newline that ends it, as a plain note would.";

/// A short answer, under the floor.
const SHORT: &str = "alpha is the first letter of the file.";

/// The figures of the result and the line, for a server that says both rates: from its own times, the engine's source.
/// `answer` decides whether the decode rate is over enough tokens (`sample` is what it must say).
async fn says_both(profile: Profile, spoken: Spoken, answer: &str, sample: bool) -> Res<()> {
    let server = fake(
        profile,
        CountsMode::UsageAndTimings,
        spoken,
        vec![Reply::text(answer)],
    )
    .await?;
    let ran = run(&server, &["--json"], "what is in a.txt").await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let result = result_of(&ran)?;
    let tokens = &result["tokens"];
    let computed = count(tokens, "prompt")? - count(tokens, "cached")?;
    let speed = &result["speed"];
    assert!(
        same(
            &speed["decode_tps"],
            per_second(count(tokens, "completion")?, PREDICTED_MS)
        ),
        "the decode rate is the answer's tokens over the time the server claimed: {speed} for {tokens}"
    );
    assert_eq!(speed["decode_source"], "server", "{speed}");
    assert_eq!(
        speed["decode_sample"], sample,
        "{} completion tokens against the floor of 32: {speed}",
        tokens["completion"]
    );
    assert_eq!(
        speed["prompt_sample"], false,
        "the first request computes its whole prompt, over the floor of 100: {speed}"
    );
    assert!(
        same(&speed["prompt_tps"], per_second(computed, PROMPT_MS)),
        "the prompt rate is the tokens it computed (not the ones it reused) over its time: {speed} for {tokens}"
    );
    assert_eq!(speed["prompt_source"], "server", "{speed}");
    assert!(
        speed["first_token_ms"].is_u64(),
        "the wait is measured on the clock: {speed}"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_says_its_rates_gives_the_result_its_figures_as_the_server_said_them()
-> Res<()> {
    // bloomery's timings carry `prompt_per_second` and `predicted_per_second` beside the times.
    let rates = Spoken::Rates {
        prompt_ms: PROMPT_MS,
        predicted_ms: PREDICTED_MS,
    };
    says_both(Profile::Bloomery, rates, LONG, false).await?;
    // The same server with a short answer: the rate is still there, marked a sample (the 32-token floor).
    says_both(Profile::Slot, rates, SHORT, true).await
}

#[tokio::test]
async fn a_server_that_says_counts_and_times_only_is_divided_for_and_still_the_server_s_figure()
-> Res<()> {
    let times = Spoken::Times {
        prompt_ms: PROMPT_MS,
        predicted_ms: PREDICTED_MS,
    };
    says_both(Profile::Slot, times, LONG, false).await
}

#[tokio::test]
async fn a_server_with_usage_alone_has_no_rate_a_clock_under_250_ms_could_stand_for() -> Res<()> {
    let server = fake(
        Profile::Plain,
        CountsMode::Usage,
        Spoken::Nothing,
        vec![Reply::text("alpha is the first letter of the file.")],
    )
    .await?;
    let ran = run(&server, &["--json"], "what is in a.txt").await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let speed = result_of(&ran)?["speed"].clone();
    assert_eq!(
        speed["decode_tps"],
        Value::Null,
        "the fake answers at once: the span is under the bound, so no rate is made of it: {speed}"
    );
    assert_eq!(speed["decode_source"], Value::Null, "{speed}");
    assert_eq!(
        speed["prompt_tps"],
        Value::Null,
        "the clock has no form of prompt processing: {speed}"
    );
    assert_eq!(speed["prompt_source"], Value::Null, "{speed}");
    assert!(speed["first_token_ms"].is_u64(), "{speed}");
    Ok(())
}

#[tokio::test]
async fn a_server_that_reports_no_counts_leaves_only_the_wait_and_the_line_says_only_that()
-> Res<()> {
    let server = fake(
        Profile::Slot,
        CountsMode::Unreported,
        Spoken::Nothing,
        vec![Reply::text("alpha is the first letter of the file.")],
    )
    .await?;
    let ran = run(&server, &["--json"], "what is in a.txt").await?;
    let plain = fake(
        Profile::Slot,
        CountsMode::Unreported,
        Spoken::Nothing,
        vec![Reply::text("alpha is the first letter of the file.")],
    )
    .await?;
    let shown = run(&plain, &[], "what is in a.txt").await?;
    server.shutdown().await?;
    plain.shutdown().await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let speed = result_of(&ran)?["speed"].clone();
    assert_eq!(
        speed,
        json!({
            "decode_tps": null,
            "decode_source": null,
            "decode_sample": null,
            "prompt_tps": null,
            "prompt_source": null,
            "prompt_sample": null,
            "first_token_ms": speed["first_token_ms"],
        }),
        "no rate without counts, and nothing is zero: {speed}"
    );
    assert!(speed["first_token_ms"].is_u64(), "{speed}");
    let summary = summary_of(&shown)?;
    assert!(
        !summary.contains("tok/s") && summary.contains(" · first token "),
        "the line leaves out what it did not measure: {summary}"
    );
    Ok(())
}

#[tokio::test]
async fn the_summary_line_says_the_rates_beside_the_tokens_without_a_tilde_for_the_server_s_own()
-> Res<()> {
    let server = fake(
        Profile::Bloomery,
        CountsMode::UsageAndTimings,
        Spoken::Rates {
            prompt_ms: PROMPT_MS,
            predicted_ms: PREDICTED_MS,
        },
        vec![Reply::text(LONG), Reply::text(SHORT)],
    )
    .await?;
    let ran = run(&server, &[], "what is in a.txt").await?;
    let short = run(&server, &[], "what is in a.txt").await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    // A run whose sums are under a floor leaves that rate out of the line.
    let bare = summary_of(&short)?;
    assert!(
        bare.matches("tok/s").count() == 1 && bare.contains(" · pp "),
        "the short answer's decode rate is a sample, so only the prompt rate is said: {bare}"
    );
    let summary = summary_of(&ran)?;
    let at = summary.find("tokens prompt").ok_or("no tokens part")?;
    let rest = summary.get(at..).ok_or("a short line")?;
    let parts: Vec<&str> = rest.split(" · ").collect();
    let speeds: Vec<&&str> = parts.iter().filter(|part| part.contains("tok/s")).collect();
    assert_eq!(speeds.len(), 2, "decode and prompt, each once: {summary}");
    assert!(
        parts
            .iter()
            .any(|part| part.starts_with("pp ") && part.ends_with(" tok/s")),
        "the prompt rate is named pp: {summary}"
    );
    assert!(
        !summary.contains('~'),
        "an engine's own figure has no tilde: {summary}"
    );
    assert!(
        parts.iter().any(|part| part.starts_with("first token ")),
        "{summary}"
    );
    Ok(())
}

#[tokio::test]
async fn a_run_of_two_requests_totals_its_tokens_over_its_time_and_each_event_keeps_its_own()
-> Res<()> {
    let server = fake(
        Profile::Bloomery,
        CountsMode::UsageAndTimings,
        Spoken::Rates {
            prompt_ms: PROMPT_MS,
            predicted_ms: PREDICTED_MS,
        },
        vec![
            Reply::tool_call(ToolCallReply::new("c1", "read", r#"{"path":"a.txt"}"#)),
            Reply::text("alpha."),
        ],
    )
    .await?;
    let ran = run(&server, &["--json"], "read a.txt").await?;
    server.shutdown().await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let ends = turn_ends(&ran);
    assert_eq!(ends.len(), 2, "a tool call makes two requests");
    for end in &ends {
        // Each request says its own: its tokens over the time the server claimed for them.
        assert!(
            same(
                &end["speed"]["decode_tps"],
                per_second(count(&end["usage"], "completion")?, PREDICTED_MS)
            ),
            "{end}"
        );
        assert_eq!(end["speed"]["decode_source"], "server", "{end}");
        // Each request is a sample or not on its own counts: the floors are 32 completion and 100 computed tokens.
        let usage = &end["usage"];
        assert_eq!(
            end["speed"]["decode_sample"],
            count(usage, "completion")? < 32.0,
            "{end}"
        );
        assert_eq!(
            end["speed"]["prompt_sample"],
            count(usage, "prompt")? - count(usage, "cached")? < 100.0,
            "{end}"
        );
    }
    let result = result_of(&ran)?;
    let tokens = &result["tokens"];
    // Over the whole run: every token written over both requests' time, not the first request's rate or a mean of rates.
    assert!(
        same(
            &result["speed"]["decode_tps"],
            per_second(count(tokens, "completion")?, 2 * PREDICTED_MS)
        ),
        "{}",
        result["speed"]
    );
    let computed = count(tokens, "prompt")? - count(tokens, "cached")?;
    assert!(
        same(
            &result["speed"]["prompt_tps"],
            per_second(computed, 2 * PROMPT_MS)
        ),
        "{}",
        result["speed"]
    );
    // The run's rates are judged on the sums, not on each request: that is the one place a sample can become a rate.
    assert_eq!(
        result["speed"]["decode_sample"],
        count(tokens, "completion")? < 32.0,
        "{}",
        result["speed"]
    );
    assert_eq!(
        result["speed"]["prompt_sample"],
        computed < 100.0,
        "{}",
        result["speed"]
    );
    Ok(())
}

/// `tongs run` against `server` with the config file `text` (and `--json` when `json`).
async fn run_with_config(server: &FakeServer, text: &str, json: bool) -> Res<Ran> {
    let tmp = Tmp::new()?;
    let file = tmp.path().join("config.json");
    fs::write(&file, text)?;
    let file = file.display().to_string();
    let mut flags = vec!["--config", file.as_str()];
    if json {
        flags.push("--json");
    }
    run(server, &flags, "what is in a.txt").await
}

#[tokio::test]
async fn show_speed_leaves_parts_out_of_the_summary_line_and_never_out_of_the_result() -> Res<()> {
    // 2026-12-12: the line is a display; what a script reads is the result, and it carries every figure whatever the
    // person chose to see.
    let server = fake(
        Profile::Bloomery,
        CountsMode::UsageAndTimings,
        Spoken::Rates {
            prompt_ms: PROMPT_MS,
            predicted_ms: PREDICTED_MS,
        },
        (0..7).map(|_| Reply::text(LONG)).collect(),
    )
    .await?;
    let parts_of = |ran: &Ran| -> Res<Vec<String>> {
        Ok(summary_of(ran)?.split(" · ").map(str::to_owned).collect())
    };
    let is_speed = |part: &String| {
        part.contains("tok/s") || part.starts_with("pp ") || part.starts_with("first token ")
    };
    // The parts that are the same from one run to the next: the fake's slot reuses a prompt from the run before, and each
    // run is a session of its own.
    let is_fixed = |part: &&String| {
        !is_speed(part) && !part.starts_with("tokens prompt") && !part.starts_with("session ")
    };
    let all = parts_of(&run_with_config(&server, "{}", false).await?)?;
    assert!(
        all.iter().filter(|part| is_speed(part)).count() == 3,
        "the control: the default says decode, prompt and wait: {all:?}"
    );
    let rest: Vec<&String> = all.iter().filter(is_fixed).collect();
    for (word, kept) in [
        (r#""off""#, 0),
        (r#"["first_token"]"#, 1),
        (r#"["decode", "prompt"]"#, 2),
    ] {
        let config = format!(r#"{{"show": {{"speed": {word}}}}}"#);
        let ran = run_with_config(&server, &config, false).await?;
        assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
        let parts = parts_of(&ran)?;
        assert_eq!(
            parts.iter().filter(|part| is_speed(part)).count(),
            kept,
            "{word}: {parts:?}"
        );
        assert_eq!(
            parts.iter().filter(is_fixed).collect::<Vec<_>>(),
            rest,
            "{word}: the other parts of the line are the default's"
        );
        let json = run_with_config(&server, &config, true).await?;
        let speed = &result_of(&json)?["speed"];
        assert!(
            speed["decode_tps"].is_number()
                && speed["prompt_tps"].is_number()
                && speed["first_token_ms"].is_u64(),
            "{word}: the result carries every figure: {speed}"
        );
    }
    server.shutdown().await?;
    Ok(())
}
