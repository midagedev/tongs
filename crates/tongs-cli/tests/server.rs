#![cfg(test)]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;

use serde_json::{Value, json};
use tongs_fake::{DeadPort, FakeBuilder, FakeServer, Page, Profile, StatusCode, pages};
use tongs_tui::{Line, Style};

use common::{DEADLINE, Ran, Res, tongs};

fn fits(text: &str) {
    for line in text.lines() {
        let columns = Line::styled(line, Style::DEFAULT).width();
        assert!(columns <= 80, "a line of {columns} columns:\n{line}");
    }
}

fn rows(lines: &[&str]) -> String {
    let mut text = lines.join("\n");
    text.push('\n');
    text
}

async fn server(url: &str, more: &[&str]) -> Res<Ran> {
    let mut args: Vec<&OsStr> = vec![
        OsStr::new("server"),
        OsStr::new("--endpoint"),
        OsStr::new(url),
    ];
    args.extend(more.iter().map(OsStr::new));
    tongs(DEADLINE, &args, &[]).await
}

fn llama() -> FakeBuilder {
    FakeServer::builder(Profile::Slot)
        .page("/health", Page::json(pages::LLAMA_HEALTH))
        .page("/props", Page::json(pages::LLAMA_PROPS))
        .page("/slots", Page::json(pages::LLAMA_SLOTS_BUSY))
        .page("/metrics", Page::text(pages::LLAMA_METRICS))
}

fn asked(fake: &FakeServer) -> Vec<String> {
    let mut paths: Vec<String> = fake
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    paths.sort();
    paths
}

#[tokio::test]
async fn a_llama_style_server_shows_what_it_reports_row_by_row() -> Res<()> {
    let fake = llama().start().await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.stderr, "");
    fits(&ran.stdout);
    assert_eq!(
        ran.stdout,
        rows(&[
            &format!("endpoint  {}", fake.url()),
            "health",
            "  status  ok",
            "props",
            "  model_alias                   qwen3-8b",
            "  model_path                    /models/qwen3-8b-q4_k_m.gguf",
            "  build_info                    b13129-79fb30779",
            "  n_ctx                         16384 tokens",
            "  total_slots                   2",
            "  supports_tools                yes",
            "  supports_parallel_tool_calls  yes",
            "  vision                        no",
            "  is_sleeping                   no",
            "slots",
            "  slot 0  processing · n_ctx 16384 tokens · n_decoded 57",
            "  slot 1  idle · n_ctx 16384 tokens · n_decoded —",
            "metrics",
            "  prompt throughput            480 tokens/s",
            "  generation throughput        61.5 tokens/s",
            "  prompt tokens processed      1536 tokens",
            "  generation tokens processed  412 tokens",
            "  requests processing          1",
            "  requests deferred            0",
            "  context size high watermark  2048 tokens",
            "  other metrics                2 series not shown",
            "cache",
            "  not offered",
            "cache_files",
            "  not offered",
            "ollama",
            "  not offered",
        ])
    );
    assert_eq!(
        asked(&fake),
        [
            "/cache",
            "/cache/files",
            "/health",
            "/metrics",
            "/props",
            "/slots"
        ],
        "a server that answered /props is not asked for the Ollama routes"
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn json_is_one_object_with_a_state_and_the_data_of_every_section() -> Res<()> {
    let fake = llama().start().await?;
    let ran = server(&fake.url(), &["--json"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout.lines().count(), 1, "one line: {}", ran.stdout);
    let doc: Value = serde_json::from_str(&ran.stdout)?;
    assert_eq!(
        doc,
        json!({
            "endpoint": fake.url(),
            "health": {"state": "answered", "data": {"status": "ok"}},
            "props": {"state": "answered", "data": {
                "model_alias": "qwen3-8b",
                "model_path": "/models/qwen3-8b-q4_k_m.gguf",
                "build_info": "b13129-79fb30779",
                "n_ctx": 16384,
                "total_slots": 2,
                "supports_tools": true,
                "supports_parallel_tool_calls": true,
                "vision": false,
                "is_sleeping": false,
            }},
            "slots": {"state": "answered", "data": {
                "slots": [
                    {"id": 0, "is_processing": true, "n_ctx": 16384, "n_decoded": 57},
                    {"id": 1, "is_processing": false, "n_ctx": 16384, "n_decoded": null},
                ],
                "unreadable": 0,
            }},
            "metrics": {"state": "answered", "data": {
                "series": {
                    "llamacpp:kv_cache_usage_ratio": 0.13,
                    "llamacpp:n_tokens_max": 2048.0,
                    "llamacpp:predicted_tokens_seconds": 61.5,
                    "llamacpp:prompt_seconds_total": 3.2,
                    "llamacpp:prompt_tokens_seconds": 480.0,
                    "llamacpp:prompt_tokens_total": 1536.0,
                    "llamacpp:requests_deferred": 0.0,
                    "llamacpp:requests_processing": 1.0,
                    "llamacpp:tokens_predicted_total": 412.0,
                },
                "unreadable_lines": 0,
                "cut_at_lines": null,
            }},
            "cache": {"state": "not_offered"},
            "cache_files": {"state": "not_offered"},
            "ollama_version": {"state": "not_offered"},
            "ollama_ps": {"state": "not_offered"},
        })
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_bloomery_style_server_shows_its_cache_entries_and_files() -> Res<()> {
    let fake = FakeServer::builder(Profile::Bloomery)
        .page("/health", Page::json(pages::LLAMA_HEALTH))
        .page("/cache", Page::json(pages::BLOOMERY_CACHE))
        .page("/cache/files", Page::json(pages::BLOOMERY_CACHE_FILES))
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    assert_eq!(
        ran.stdout,
        rows(&[
            &format!("endpoint  {}", fake.url()),
            "health",
            "  status  ok",
            "props",
            "  not offered",
            "slots",
            "  not offered",
            "metrics",
            "  not offered",
            "cache",
            "  ram  56 B of 1 MiB",
            "  ttl  10m00s",
            "  s0   slot · 10 tokens · idle · 2ms old · 10m00s left",
            "  p0   prompt · 10 tokens · — · 3ms old · 10m00s left",
            "cache_files",
            "  warm.bcache  loadable · 2 entries · 3912 tokens",
            "  old.bcache   not loadable: mismatch · 1 entry · 50 tokens",
            "ollama",
            "  not offered",
        ])
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_ollama_style_server_is_asked_once_for_its_version_and_then_for_its_models() -> Res<()> {
    let fake = FakeServer::builder(Profile::Plain)
        .page("/api/version", Page::json(pages::OLLAMA_VERSION))
        .page("/api/ps", Page::json(pages::OLLAMA_PS))
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    fits(&ran.stdout);
    assert_eq!(
        ran.stdout,
        rows(&[
            &format!("endpoint  {}", fake.url()),
            "health",
            "  not offered",
            "props",
            "  not offered",
            "slots",
            "  not offered",
            "metrics",
            "  not offered",
            "cache",
            "  not offered",
            "cache_files",
            "  not offered",
            "ollama",
            "  version         0.12.6",
            "  model           gemma4",
            "  size            6286.45 MiB",
            "  size_vram       5086.45 MiB",
            "  context_length  4096 tokens",
            "  expires_at      2025-10-17 16:47:07 -07:00",
        ])
    );
    let paths = asked(&fake);
    assert_eq!(
        paths.iter().filter(|path| *path == "/api/version").count(),
        1,
        "the probe: {paths:?}"
    );
    assert_eq!(
        paths.iter().filter(|path| *path == "/api/ps").count(),
        1,
        "the models: {paths:?}"
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_offers_none_of_the_sections_says_so_in_every_row_and_exits_ok() -> Res<()> {
    let fake = FakeServer::builder(Profile::Plain).start().await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stdout,
        rows(&[
            &format!("endpoint  {}", fake.url()),
            "health",
            "  not offered",
            "props",
            "  not offered",
            "slots",
            "  not offered",
            "metrics",
            "  not offered",
            "cache",
            "  not offered",
            "cache_files",
            "  not offered",
            "ollama",
            "  not offered",
        ])
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_refused_key_names_every_refusal_and_exits_with_the_permission_code() -> Res<()> {
    let fake = llama().requires_key("the-accepted-key").start().await?;
    let ran = tongs(
        DEADLINE,
        &[
            OsStr::new("server"),
            OsStr::new("--endpoint"),
            OsStr::new(&fake.url()),
            OsStr::new("--key-env"),
            OsStr::new("TONGS_TEST_KEY"),
        ],
        &[("TONGS_TEST_KEY", "a-wrong-key")],
    )
    .await?;
    assert_eq!(ran.code, Some(77), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stdout,
        rows(&[
            &format!("endpoint  {}", fake.url()),
            "health",
            "  refused (401)",
            "props",
            "  refused (401)",
            "slots",
            "  refused (401)",
            "metrics",
            "  refused (401)",
            "cache",
            "  refused (401)",
            "cache_files",
            "  refused (401)",
            "ollama",
            "  refused (401)",
        ])
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_model_still_loading_reads_loading_and_exits_with_try_again() -> Res<()> {
    let fake = FakeServer::builder(Profile::Slot)
        .page(
            "/health",
            Page::status(StatusCode::SERVICE_UNAVAILABLE, pages::LOADING_MODEL),
        )
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(75), "stderr: {}", ran.stderr);
    let lines = ran.lines();
    assert_eq!(
        lines.get(1..3),
        Some(&["health", "  loading"][..]),
        "the health row says what the server said:\n{}",
        ran.stdout
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_server_that_is_not_there_names_each_section_unreachable_and_exits_unavailable() -> Res<()>
{
    let dead = DeadPort::bind()?;
    let ran = server(&dead.url(), &[]).await?;
    assert_eq!(ran.code, Some(69), "stderr: {}", ran.stderr);
    let lines = ran.lines();
    for (at, name) in [
        (1, "health"),
        (3, "props"),
        (5, "slots"),
        (7, "metrics"),
        (9, "cache"),
        (11, "cache_files"),
        (13, "ollama"),
    ] {
        assert_eq!(lines.get(at), Some(&name), "{}", ran.stdout);
        assert!(
            lines
                .get(at + 1)
                .is_some_and(|row| row.starts_with("  unreachable: ")),
            "the row under {name}:\n{}",
            ran.stdout
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_metrics_page_keeps_labelled_series_apart_ignores_timestamps_and_counts_what_it_could_not_read()
-> Res<()> {
    let body = "\
# a comment
llamacpp:predicted_tokens_seconds 61.5 1700000000000
llamacpp:prompt_tokens_seconds NaN
llamacpp:requests_processing{slot=\"0\",note=\"a } brace\"} 1
llamacpp:requests_processing{slot=\"1\"} 2
llamacpp:requests_deferred +Inf
llamacpp:requests_deferred 3
this line is not a metric
llamacpp:n_tokens_max abc
";
    let fake = FakeServer::builder(Profile::Plain)
        .page("/metrics", Page::text(body))
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let text = ran.stdout;
    let block: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != "metrics")
        .take_while(|line| *line != "cache")
        .collect();
    assert_eq!(
        block,
        [
            "metrics",
            "  prompt throughput      NaN",
            "  generation throughput  61.5 tokens/s",
            "  requests deferred      +Inf",
            "  other metrics          2 series not shown",
            "  3 lines unreadable",
        ]
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_metrics_value_is_read_in_every_form_a_server_prints_up_to_seventeen_digits_and_ten_to_the_twenty_second()
-> Res<()> {
    let body = "\
m_exponent 1.23457e+06
m_leading_point .5
m_trailing_point 5.
m_plus +3
m_negative -2.5e-3
m_small 0.000001
m_digits 123456789012345
m_rate 61.508333333333326
m_sum 0.30000000000000004
m_wide 123456789012345678
m_long_fraction 0.1234567890123456789012
m_long_whole 123456789012345678901234567890
m_minus_inf -inf
m_nan nan
m_past_22 1e23
m_too_small 1e-30
m_exact_small 5.9604644775390625e-08
m_huge 1e400
m_too_large 1e30
m_bare_point .
m_bare_e 1e
m_two_points 1.2.3
";
    let fake = FakeServer::builder(Profile::Plain)
        .page("/metrics", Page::text(body))
        .start()
        .await?;
    let ran = server(&fake.url(), &["--json"]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let document: Value = serde_json::from_str(&ran.stdout)?;
    let data = &document["metrics"]["data"];
    assert_eq!(
        data["series"],
        json!({
            "m_digits": 123_456_789_012_345.0,
            "m_exact_small": "5.9604644775390625e-08",
            "m_exponent": 1_234_570.0,
            "m_huge": "1e400",
            "m_leading_point": 0.5,
            "m_long_fraction": 0.123_456_789_012_345_68,
            "m_long_whole": 1.234_567_890_123_456_8e29,
            "m_minus_inf": "-Inf",
            "m_nan": "NaN",
            "m_negative": -0.0025,
            "m_past_22": "1e23",
            "m_plus": 3.0,
            "m_rate": 61.508_333_333_333_326,
            "m_small": 0.000_001,
            "m_sum": 0.300_000_000_000_000_04,
            "m_too_large": "1e30",
            "m_too_small": "1e-30",
            "m_trailing_point": 5.0,
            "m_wide": 1.234_567_890_123_456_8e17,
        }),
        "{data}"
    );
    assert_eq!(
        data["unreadable_lines"], 3,
        "only lines that are not metric values at all count as unreadable: {data}"
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn known_metrics_whose_power_of_ten_is_past_twenty_two_stay_in_the_view_as_the_server_wrote_them()
-> Res<()> {
    let body = "\
llamacpp:prompt_tokens_seconds 1e23
llamacpp:predicted_tokens_seconds 5.9604644775390625e-08
llamacpp:prompt_tokens_total 1e400
llamacpp:tokens_predicted_total 9007199254740993
llamacpp:requests_deferred 1e-30
";
    let fake = FakeServer::builder(Profile::Plain)
        .page("/metrics", Page::text(body))
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let block: Vec<&str> = ran
        .stdout
        .lines()
        .skip_while(|line| *line != "metrics")
        .take_while(|line| *line != "cache")
        .collect();
    assert_eq!(
        block,
        [
            "metrics",
            "  prompt throughput            1e23",
            "  generation throughput        5.9604644775390625e-08",
            "  prompt tokens processed      1e400",
            "  generation tokens processed  9007199254740993 tokens",
            "  requests deferred            1e-30",
        ]
    );
    let json_ran = server(&fake.url(), &["--json"]).await?;
    assert_eq!(json_ran.code, Some(0), "stderr: {}", json_ran.stderr);
    let doc: Value = serde_json::from_str(&json_ran.stdout)?;
    assert_eq!(
        doc["metrics"]["data"]["series"],
        json!({
            "llamacpp:prompt_tokens_seconds": "1e23",
            "llamacpp:predicted_tokens_seconds": "5.9604644775390625e-08",
            "llamacpp:prompt_tokens_total": "1e400",
            "llamacpp:tokens_predicted_total": 9_007_199_254_740_992.0,
            "llamacpp:requests_deferred": "1e-30",
        })
    );
    assert_eq!(doc["metrics"]["data"]["unreadable_lines"], 0);
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn a_metrics_page_longer_than_the_limit_says_how_much_of_it_was_read() -> Res<()> {
    let lines: Vec<String> = (0..4100).map(|n| format!("series_{n} 1")).collect();
    let body = lines.join("\n");
    let fake = FakeServer::builder(Profile::Plain)
        .page("/metrics", Page::text(body))
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let block: Vec<&str> = ran
        .stdout
        .lines()
        .skip_while(|line| *line != "metrics")
        .take_while(|line| *line != "cache")
        .collect();
    assert_eq!(
        block,
        [
            "metrics",
            "  other metrics  4096 series not shown",
            "  read the first 4096 lines only",
        ]
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn an_entry_without_an_id_is_counted_as_unreadable_never_given_one() -> Res<()> {
    let slots =
        r#"[{"id":0,"n_ctx":16384,"is_processing":false},{"n_ctx":1,"is_processing":true},"junk"]"#;
    let cache = r#"{"ram":{"limit_bytes":1048576,"used_bytes":56},"ttl_s":null,"entries":[{"kind":"slot","tokens":10,"state":"idle"}]}"#;
    let fake = FakeServer::builder(Profile::Plain)
        .page("/slots", Page::json(slots))
        .page("/cache", Page::json(cache))
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    let text = ran.stdout;
    let slot_block: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != "slots")
        .take_while(|line| *line != "metrics")
        .collect();
    assert_eq!(
        slot_block,
        [
            "slots",
            "  slot 0  idle · n_ctx 16384 tokens · n_decoded —",
            "  2 entries unreadable",
        ]
    );
    let cache_block: Vec<&str> = text
        .lines()
        .skip_while(|line| *line != "cache")
        .take_while(|line| *line != "cache_files")
        .collect();
    assert_eq!(
        cache_block,
        ["cache", "  ram  56 B of 1 MiB", "  1 entries unreadable"]
    );
    fake.shutdown().await?;
    Ok(())
}

#[tokio::test]
async fn what_the_server_sends_is_written_out_and_cut_to_the_width_of_the_screen() -> Res<()> {
    let alias = format!("\u{1b}[31mred\u{1b}[0m {}", "가".repeat(40));
    let props = json!({"model_alias": alias, "total_slots": 1}).to_string();
    let health = "{\"status\":\"ok\\u202e\"}";
    let fake = FakeServer::builder(Profile::Plain)
        .page("/props", Page::json(props))
        .page("/health", Page::json(health))
        .start()
        .await?;
    let ran = server(&fake.url(), &[]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        !ran.stdout
            .chars()
            .any(|c| c != '\n' && tongs_tui::is_terminal_hazard(c)),
        "no character that moves the terminal reaches the screen:\n{:?}",
        ran.stdout
    );
    fits(&ran.stdout);
    let lines = ran.lines();
    assert_eq!(lines.get(2), Some(&"  status  ok\\u{202e}"));
    let cut = format!(
        "  model_alias                   \\u{{1b}}[31mred\\u{{1b}}[0m {}…",
        "가".repeat(12)
    );
    assert_eq!(lines.get(4), Some(&cut.as_str()), "{}", ran.stdout);
    fake.shutdown().await?;
    Ok(())
}
