#![cfg(test)]
#![cfg(unix)]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use tongs_fake::{
    Answer, CountRoute, CountsMode, ErrorCode, ErrorObject, FakeServer, Finish, Page, Profile,
    PropsRoute, RecordedRequest, Reply, StatusCode, Tokens, ToolCallReply, WindowRoute,
};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

const OK: i32 = 0;
const FAILED: i32 = 65;
const SUMMARY: &str = "A summary of the talk: one turn was answered and nothing is open.";
const CHAT: &str = "/v1/chat/completions";
const COUNT: &str = "/v1/chat/completions/input_tokens";
const JSON: &[&str] = &["--json", "--no-tools"];
const CONTINUE: &[&str] = &["--json", "--no-tools", "-c"];
const CONTINUE_ONE_TURN: &[&str] = &["--json", "--no-tools", "-c", "--max-turns", "1"];

struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        fs::write(tmp.path().join("work").join("a.txt"), "alpha\n")?;
        Ok(Self { tmp })
    }

    fn config(&self, endpoint: &str, context: Option<u64>) -> Res<PathBuf> {
        let path = self.tmp.path().join("config.json");
        let mut entry = json!({"endpoint": endpoint});
        if let (Some(context), Some(fields)) = (context, entry.as_object_mut()) {
            fields.insert("context".to_owned(), json!(context));
        }
        fs::write(
            &path,
            json!({"default": "fake", "engines": {"fake": entry}}).to_string(),
        )?;
        Ok(path)
    }

    async fn tongs(&self, command: &str, config: &Path, flags: &[&str], last: &[&str]) -> Res<Ran> {
        let state = self.tmp.path().join("state").display().to_string();
        let config = config.display().to_string();
        let mut words = vec![command, "--state-dir", &state, "--config", &config];
        words.extend_from_slice(flags);
        words.extend_from_slice(last);
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let work = self.tmp.path().join("work");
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

    async fn run(&self, config: &Path, flags: &[&str], prompt: &str) -> Res<Ran> {
        self.tongs("run", config, flags, &[prompt]).await
    }

    async fn doctor(&self, config: &Path, flags: &[&str]) -> Res<Ran> {
        self.tongs("doctor", config, flags, &[]).await
    }
}

fn bulk(tokens: usize) -> String {
    "alpha beta gamma delta ".repeat(tokens / 5)
}

fn requests(server: &FakeServer, path: &str) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path == path)
        .collect()
}

fn statuses(server: &FakeServer) -> Vec<u16> {
    requests(server, CHAT)
        .iter()
        .map(|request| request.status.as_u16())
        .collect()
}

fn prompt_of(request: &RecordedRequest) -> usize {
    request.prompt_tokens.map_or(0, Tokens::get)
}

fn objects(text: &str) -> Res<Vec<Value>> {
    text.lines()
        .map(|line| Ok(serde_json::from_str::<Value>(line)?))
        .collect()
}

fn of_kind<'a>(lines: &'a [Value], kind: &str) -> Vec<&'a Value> {
    lines.iter().filter(|line| line["event"] == kind).collect()
}

fn flat(text: &str) -> String {
    text.replace("\n          ", " ")
}

async fn llama(window: usize, count: CountRoute, replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .window(WindowRoute::Props(Tokens::new(window)))
        .count_route(count)
        .replies(replies)
        .start()
        .await?)
}

struct Kind<'a> {
    route: fn(Tokens) -> WindowRoute,
    name: &'a str,
    fix: &'a str,
}

fn smaller_warning(file: u64, loaded: u64, route: &str, fix: &str) -> String {
    let (held, uses) = if route == "/api/show" {
        (
            format!(
                "declares {loaded} tokens for this model, which is not loaded (read at {route})"
            ),
            "declares",
        )
    } else {
        (
            format!("loaded {loaded} tokens for this model (read at {route})"),
            "uses",
        )
    };
    format!(
        "context_window_smaller: the config file names a context window of {file} tokens, but the server {held}; tongs plans against {loaded} tokens, the one the server {uses}. To use {file} tokens: {fix}, or lower `context` in the engine's entry"
    )
}

#[tokio::test]
async fn a_window_below_the_configured_one_is_one_warning_with_both_numbers_and_the_loaded_one_is_planned_against()
-> Res<()> {
    let ollama = "set `OLLAMA_CONTEXT_LENGTH` for the server, or `PARAMETER num_ctx N` in the model's Modelfile, and load the model again";
    let kinds = [
        Kind {
            route: WindowRoute::Props,
            name: "/props",
            fix: "start the server with a larger context (`--ctx-size`)",
        },
        Kind {
            route: WindowRoute::OllamaPs,
            name: "/api/ps",
            fix: ollama,
        },
        Kind {
            route: WindowRoute::OllamaShow,
            name: "/api/show",
            fix: ollama,
        },
        Kind {
            route: WindowRoute::LmStudio,
            name: "/api/v1/models",
            fix: "load the model in LM Studio with a larger context length",
        },
    ];
    for Kind { route, name, fix } in kinds {
        let props = if name == "/props" {
            PropsRoute::Sees
        } else {
            PropsRoute::Absent
        };
        let server = FakeServer::builder(Profile::Slot)
            .props(props)
            .window(route(Tokens::new(16_384)))
            .replies([
                Reply::text("First."),
                Reply::text(SUMMARY),
                Reply::text("Second."),
            ])
            .start()
            .await?;
        let rig = Rig::new()?;
        let config = rig.config(&server.url(), Some(32_000))?;
        let first = rig.run(&config, JSON, &bulk(11_000)).await?;
        assert_eq!(
            first.code,
            Some(OK),
            "{name}: {}\n{}",
            first.stdout,
            first.stderr
        );
        let ran = rig.run(&config, CONTINUE, "two").await?;
        assert_eq!(ran.code, Some(OK), "{name}: {}\n{}", ran.stdout, ran.stderr);
        assert_eq!(
            ran.stderr.matches("context_window_").count(),
            1,
            "{name}: one warning, said once:\n{}",
            ran.stderr
        );
        assert!(
            ran.stderr
                .contains(&smaller_warning(32_000, 16_384, name, fix)),
            "{name}: both numbers, where the loaded one was read, and the fix:\n{}",
            ran.stderr
        );
        let turn = requests(&server, CHAT);
        let prompt = prompt_of(&turn[0]);
        assert!(
            prompt > 16_384 * 75 / 100 && prompt < 16_384,
            "{name}: the turn ({prompt}) is over the loaded window's line and under the configured one's"
        );
        assert_eq!(
            statuses(&server),
            [200, 200, 200],
            "{name}: the first turn, the summary, the second turn"
        );
        assert!(
            ran.stdout.contains("\"event\":\"compacted\""),
            "{name}: the first turn left the context over 75 % of the loaded 16384, so the second run compacted first (the configured 32000 would have left it):\n{}",
            ran.stdout
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_request_over_the_loaded_window_is_counted_and_compacted_before_it_is_sent() -> Res<()> {
    let server = llama(
        16_384,
        CountRoute::InputTokens,
        vec![
            Reply::text("First."),
            Reply::text(SUMMARY),
            Reply::text("Second."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(32_000))?;
    let first = rig.run(&config, JSON, &bulk(6_000)).await?;
    assert_eq!(first.code, Some(OK), "{}\n{}", first.stdout, first.stderr);
    assert_eq!(
        requests(&server, COUNT).len(),
        0,
        "the first turn of a session has no earlier prompt to be near the line with"
    );
    let second = rig.run(&config, CONTINUE, &bulk(9_000)).await?;
    assert_eq!(
        second.code,
        Some(OK),
        "{}\n{}",
        second.stdout,
        second.stderr
    );
    let counted = requests(&server, COUNT);
    assert_eq!(
        counted.len(),
        1,
        "one count, for the one request near the line"
    );
    assert!(
        prompt_of(&counted[0]) > 16_384,
        "the request counted ({}) was over the loaded window",
        prompt_of(&counted[0])
    );
    assert_eq!(
        statuses(&server),
        [200, 200, 200],
        "the first turn, the summary, the second turn: nothing over the window was sent"
    );
    assert!(
        requests(&server, CHAT)
            .iter()
            .all(|request| prompt_of(request) <= 16_384),
        "no request over the loaded window reached the server"
    );
    assert!(
        second.stdout.contains("\"event\":\"compacted\""),
        "the count was over the line, so the run compacted first:\n{}",
        second.stdout
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_names_no_loaded_window_is_said_unknown_once_and_the_configured_one_is_planned_against()
-> Res<()> {
    let server = FakeServer::builder(Profile::Plain)
        .replies([Reply::text("First.")])
        .start()
        .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(12_000))?;
    let ran = rig.run(&config, JSON, "one").await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.stderr.matches("context_window_unknown").count(),
        1,
        "said once:\n{}",
        ran.stderr
    );
    assert!(
        ran.stderr.contains(
            "context_window_unknown: the server named no context window it loaded for this model (/props, /api/ps and /api/v1/models gave none), so tongs plans against the 12000 tokens the config file names, which the server may not hold"
        ),
        "{}",
        ran.stderr
    );
    let paths: Vec<String> = server
        .requests()
        .into_iter()
        .map(|request| request.path)
        .collect();
    let mut reads = paths[..4].to_vec();
    reads.sort();
    assert_eq!(
        (reads.as_slice(), &paths[4..]),
        (
            ["/api/ps", "/api/v1/models", "/props", "/v1/models"]
                .map(str::to_owned)
                .as_slice(),
            [CHAT.to_owned()].as_slice()
        ),
        "each route that may name the window is asked once before the chat, and nothing is asked of the count route"
    );
    Ok(())
}

#[tokio::test]
async fn a_model_files_num_ctx_is_not_a_window_the_server_names_so_it_is_said_unknown() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Absent)
        .window(WindowRoute::OllamaModelfile(Tokens::new(8_192)))
        .replies([Reply::text("First.")])
        .start()
        .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(12_000))?;
    let ran = rig.run(&config, JSON, "one").await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        ran.stderr.matches("context_window_unknown").count(),
        1,
        "`PARAMETER num_ctx` in a model's file is no document's window the server names, so it is not read:\n{}",
        ran.stderr
    );
    assert!(
        !ran.stderr.contains("8192"),
        "the model file's number is not planned against:\n{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn the_count_route_is_asked_only_near_the_line() -> Res<()> {
    let server = llama(
        32_768,
        CountRoute::InputTokens,
        vec![
            Reply::text("One."),
            Reply::text("Two."),
            Reply::text("Three."),
            Reply::text("Four."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(32_768))?;
    let mut counted = Vec::new();
    for (flags, prompt) in [
        (JSON, "one".to_owned()),
        (CONTINUE, "two".to_owned()),
        (CONTINUE, bulk(18_000)),
        (CONTINUE, "four".to_owned()),
    ] {
        let ran = rig.run(&config, flags, &prompt).await?;
        assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
        counted.push(requests(&server, COUNT).len());
    }
    assert_eq!(
        counted,
        [0, 0, 0, 1],
        "no count while the last prompt is far under the line, one when it is within {} tokens of it",
        tongs_core::run::COUNT_MARGIN.get()
    );
    Ok(())
}

fn listing() -> Reply {
    Reply::tool_call(ToolCallReply::new("c1", "list", "{}"))
}

#[tokio::test]
async fn a_count_is_at_most_one_request_a_turn_and_a_route_that_is_not_there_is_said_once()
-> Res<()> {
    for (route, counts, said) in [(CountRoute::InputTokens, 2, 0), (CountRoute::Absent, 1, 1)] {
        let server = llama(
            32_768,
            route.clone(),
            vec![listing(), listing(), Reply::text("Done.")],
        )
        .await?;
        let rig = Rig::new()?;
        let config = rig.config(&server.url(), Some(32_768))?;
        let ran = rig.run(&config, &["--json"], &bulk(18_000)).await?;
        assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
        assert_eq!(requests(&server, CHAT).len(), 3, "three turns");
        assert_eq!(
            requests(&server, COUNT).len(),
            counts,
            "{route:?}: the first turn has no estimate; of the two after it a working route is asked each, a missing one once"
        );
        let lines = objects(&ran.stdout)?;
        assert_eq!(
            of_kind(&lines, "context_counted").len(),
            counts,
            "{route:?}: each count that was asked is one event: {lines:?}"
        );
        let refused = of_kind(&lines, "context_counted")
            .iter()
            .filter(|line| line["tokens"].is_null())
            .count();
        assert_eq!(refused, said, "{route:?}: {lines:?}");
    }
    Ok(())
}

fn too_long() -> Reply {
    Reply::Error {
        status: StatusCode::BAD_REQUEST,
        error: ErrorObject::new(
            "exceed_context_size_error",
            "request (17000 tokens) exceeds the available context size (16384 tokens), try increasing it",
        )
        .with_code(ErrorCode::Number(400))
        .with_number("n_prompt_tokens", 17_000)
        .with_number("n_ctx", 16_384),
        retry_after: None,
    }
}

#[tokio::test]
async fn a_count_route_that_is_not_there_or_counts_nothing_is_named_once_on_stderr_and_asked_no_more()
-> Res<()> {
    let refused = r#"{"error":{"code":405,"message":"POST is not allowed here, use GET","type":"invalid_request_error"}}"#;
    let cases = [
        ("404", CountRoute::Absent, "http_404"),
        (
            "405",
            CountRoute::Page(Page::status(StatusCode::METHOD_NOT_ALLOWED, refused)),
            "http_405",
        ),
        (
            "501",
            CountRoute::Page(Page::status(
                StatusCode::NOT_IMPLEMENTED,
                r#"{"error":{"code":501,"message":"This server does not support the count endpoint.","type":"not_supported_error"}}"#,
            )),
            "http_501",
        ),
        (
            "a 200 that is HTML",
            CountRoute::Page(Page::Body {
                content_type: "text/html; charset=utf-8".to_owned(),
                body: "<html><body><h1>It works!</h1></body></html>".to_owned(),
            }),
            "count_malformed",
        ),
        (
            "a 200 with no number",
            CountRoute::Page(Page::json(r#"{"object":"response.input_tokens"}"#)),
            "no_count",
        ),
        (
            "a 200 that counts 0",
            CountRoute::Page(Page::json(
                r#"{"object":"response.input_tokens","input_tokens":0}"#,
            )),
            "count_malformed",
        ),
    ];
    let mut report = Vec::new();
    for (name, route, said) in cases {
        let server = llama(
            32_768,
            route,
            vec![listing(), listing(), Reply::text("Done.")],
        )
        .await?;
        let rig = Rig::new()?;
        let config = rig.config(&server.url(), Some(32_768))?;
        let ran = rig.run(&config, &[], &bulk(18_000)).await?;
        let mut problems = Vec::new();
        if ran.code != Some(OK) {
            problems.push(format!("the run exited with {:?}", ran.code));
        }
        let turns = requests(&server, CHAT).len();
        if turns != 3 {
            problems.push(format!("{turns} turns reached the server, not three"));
        }
        let asked = requests(&server, COUNT).len();
        if asked != 1 {
            problems.push(format!(
                "the route was asked {asked} times, not once at the first turn near the line"
            ));
        }
        let lines = ran.stderr.matches("context_count_absent").count();
        if lines != 1 {
            problems.push(format!("{lines} stderr lines named it, not one"));
        }
        if !ran.stderr.contains(&format!(
            "context_count_absent: the server counted nothing ({said}"
        )) {
            problems.push(format!("no line names {said}"));
        }
        if !ran.stdout.contains("Done.") {
            problems.push("the turn did not go on by the estimate".to_owned());
        }
        if !problems.is_empty() {
            report.push(format!("{name}: {problems:?}"));
        }
    }
    assert!(report.is_empty(), "{report:#?}");
    Ok(())
}

#[tokio::test]
async fn a_count_route_that_answers_5xx_is_asked_again_at_the_next_near_line_turn_and_named_each_time()
-> Res<()> {
    let loading = r#"{"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#;
    let server = llama(
        32_768,
        CountRoute::Page(Page::status(StatusCode::SERVICE_UNAVAILABLE, loading)),
        vec![listing(), listing(), Reply::text("Done.")],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(32_768))?;
    let ran = rig.run(&config, &[], &bulk(18_000)).await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        requests(&server, COUNT).len(),
        2,
        "a 503 may pass, so each turn near the line asks again"
    );
    assert_eq!(
        ran.stderr.matches("context_count_unavailable").count(),
        2,
        "each turn that counted nothing says so:\n{}",
        ran.stderr
    );
    assert_eq!(
        ran.stderr.matches("http_503").count(),
        2,
        "each line names the status:\n{}",
        ran.stderr
    );
    assert_eq!(
        ran.stderr.matches("context_count_absent").count(),
        0,
        "a 5xx is not a route that is not there:\n{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_count_whose_body_is_cut_is_asked_again_at_the_next_near_line_turn() -> Res<()> {
    let server = llama(
        32_768,
        CountRoute::Page(Page::Cut {
            body: r#"{"object":"response.input_tokens","input_tokens":17000}"#.to_owned(),
        }),
        vec![listing(), listing(), Reply::text("Done.")],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(32_768))?;
    let ran = rig.run(&config, &[], &bulk(18_000)).await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        requests(&server, COUNT).len(),
        2,
        "a connection cut mid-body may not happen again, so each turn near the line asks again"
    );
    assert_eq!(
        ran.stderr.matches("context_count_absent").count(),
        0,
        "a cut body is not a route that is not there:\n{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_retry_after_a_compaction_inside_the_turn_is_not_counted_again() -> Res<()> {
    let server = llama(
        16_384,
        CountRoute::InputTokens,
        vec![
            Reply::text("First."),
            too_long(),
            Reply::text(SUMMARY),
            Reply::text("Second."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let first = rig.run(&config, JSON, &bulk(4_500)).await?;
    assert_eq!(first.code, Some(OK), "{}\n{}", first.stdout, first.stderr);
    let second = rig.run(&config, CONTINUE, "again").await?;
    assert_eq!(
        second.code,
        Some(OK),
        "{}\n{}",
        second.stdout,
        second.stderr
    );
    assert_eq!(
        statuses(&server),
        [200, 400, 200, 200],
        "the first turn; the second counted under the line and sent, and refused by the server; the summary; the second again"
    );
    assert_eq!(
        requests(&server, COUNT).len(),
        1,
        "one count for the one turn: the ask after the compaction is that turn's own and is not counted"
    );
    let lines = objects(&second.stdout)?;
    let counted = of_kind(&lines, "context_counted");
    assert_eq!(counted.len(), 1, "{lines:?}");
    assert!(
        counted[0]["tokens"]
            .as_u64()
            .is_some_and(|tokens| tokens < 12_288),
        "the count was under the line, so the request went out: {lines:?}"
    );
    assert_eq!(of_kind(&lines, "turn_started").len(), 1, "{lines:?}");
    Ok(())
}

#[tokio::test]
async fn an_overflow_asked_again_inside_its_turn_does_not_make_a_later_turn_s_overflow_a_second_one()
-> Res<()> {
    let server = llama(
        16_384,
        CountRoute::Absent,
        vec![
            Reply::text("First."),
            Reply::text("Second."),
            too_long(),
            Reply::text(SUMMARY),
            listing(),
            listing(),
            too_long(),
            Reply::text(SUMMARY),
            Reply::text("Done."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(16_384))?;
    for prompt in ["one", "two"] {
        let ran = rig.run(&config, &["--json"], prompt).await?;
        assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    }
    let third = rig.run(&config, &["--json", "-c"], "three").await?;
    assert_eq!(third.code, Some(OK), "{}\n{}", third.stdout, third.stderr);
    assert_eq!(
        statuses(&server),
        [200, 200, 400, 200, 200, 200, 400, 200, 200],
        "two runs; then refused, the summary, the ask again, a turn, a turn, refused, a summary, the ask again"
    );
    let lines = objects(&third.stdout)?;
    let remedies: Vec<&str> = of_kind(&lines, "context_overflow")
        .iter()
        .filter_map(|line| line["remedy"].as_str())
        .collect();
    assert_eq!(
        remedies,
        ["compacts", "compacts"],
        "the turn after the retried one answered, so its overflow is the first of its own: {lines:?}"
    );
    assert_eq!(of_kind(&lines, "turn_started").len(), 3, "{lines:?}");
    assert_eq!(
        of_kind(&lines, "run_ended")[0]["stop"],
        "end_turn",
        "{lines:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_request_the_server_refuses_as_too_long_is_named_with_its_numbers_compacted_once_and_asked_again()
-> Res<()> {
    let server = llama(
        16_384,
        CountRoute::Absent,
        vec![
            Reply::text("First."),
            Reply::text(SUMMARY),
            Reply::text("Second."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let first = rig.run(&config, JSON, &bulk(6_000)).await?;
    assert_eq!(first.code, Some(OK), "{}\n{}", first.stdout, first.stderr);
    let second = rig.run(&config, CONTINUE, &bulk(9_000)).await?;
    assert_eq!(
        second.code,
        Some(OK),
        "{}\n{}",
        second.stdout,
        second.stderr
    );
    assert_eq!(
        statuses(&server),
        [200, 400, 200, 200],
        "the first turn, the second refused, the summary, the second again"
    );
    let lines = objects(&second.stdout)?;
    let overflows = of_kind(&lines, "context_overflow");
    assert_eq!(overflows.len(), 1, "{lines:?}");
    let said = &overflows[0];
    assert_eq!(
        (
            said["cause"].as_str(),
            said["request_tokens"].as_u64(),
            said["request_from"].as_str(),
            said["window_tokens"].as_u64(),
            said["window_from"].as_str(),
            said["remedy"].as_str(),
        ),
        (
            Some("refused"),
            said["request_tokens"].as_u64(),
            Some("reported"),
            Some(16_384),
            Some("reported"),
            Some("compacts")
        ),
        "the server's own two numbers, and that one compaction and one more ask follow: {said}"
    );
    let request = said["request_tokens"].as_u64().unwrap_or(0);
    assert!(
        request > 16_384,
        "the server's number for the request is over its window: {said}"
    );
    assert!(
        said["refusal"].as_str().is_some_and(|text| text.contains(&format!(
            "the request is {request} tokens (the server's number), the window is 16384 tokens (the server's number); compacting once, then asking again"
        ))),
        "{said}"
    );
    Ok(())
}

#[tokio::test]
async fn an_overflow_that_compacts_is_asked_again_inside_the_turn_it_refused_so_one_turn_is_enough()
-> Res<()> {
    let server = llama(
        16_384,
        CountRoute::Absent,
        vec![
            Reply::text("First."),
            Reply::text(SUMMARY),
            Reply::text("Second."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let first = rig.run(&config, JSON, &bulk(6_000)).await?;
    assert_eq!(first.code, Some(OK), "{}\n{}", first.stdout, first.stderr);
    let second = rig.run(&config, CONTINUE_ONE_TURN, &bulk(9_000)).await?;
    assert_eq!(
        second.code,
        Some(OK),
        "{}\n{}",
        second.stdout,
        second.stderr
    );
    assert_eq!(
        statuses(&server),
        [200, 400, 200, 200],
        "the first turn, the second refused, the summary, the second again: the one turn the run was given"
    );
    let lines = objects(&second.stdout)?;
    assert_eq!(
        of_kind(&lines, "turn_started").len(),
        1,
        "the ask after the compaction is the same turn: {lines:?}"
    );
    let ended = of_kind(&lines, "run_ended");
    assert_eq!(ended.len(), 1, "{lines:?}");
    assert_eq!(
        (ended[0]["stop"].as_str(), ended[0]["turns"].as_u64()),
        (Some("end_turn"), Some(1)),
        "{lines:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_second_refusal_ends_the_turn_with_the_named_error_and_nothing_is_asked_a_third_time()
-> Res<()> {
    let server = llama(
        16_384,
        CountRoute::Absent,
        vec![Reply::text("First."), Reply::text(SUMMARY)],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let first = rig.run(&config, JSON, &bulk(6_000)).await?;
    assert_eq!(first.code, Some(OK), "{}\n{}", first.stdout, first.stderr);
    let second = rig.run(&config, CONTINUE, &bulk(16_000)).await?;
    assert_eq!(
        second.code,
        Some(FAILED),
        "{}\n{}",
        second.stdout,
        second.stderr
    );
    assert_eq!(
        statuses(&server),
        [200, 400, 200, 400],
        "refused, compacted, refused again, and the turn ends"
    );
    let lines = objects(&second.stdout)?;
    let remedies: Vec<&str> = of_kind(&lines, "context_overflow")
        .iter()
        .filter_map(|line| line["remedy"].as_str())
        .collect();
    assert_eq!(remedies, ["compacts", "spent"], "{lines:?}");
    assert!(
        second.stderr.contains("context_full:"),
        "the end is the named error: {}",
        second.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_session_with_nothing_to_compact_names_the_refusal_and_ends_without_asking_again()
-> Res<()> {
    let server = llama(16_384, CountRoute::Absent, vec![]).await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let ran = rig.run(&config, JSON, &bulk(16_000)).await?;
    assert_eq!(ran.code, Some(FAILED), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        statuses(&server),
        [400],
        "asked once: there was nothing to cut"
    );
    let lines = objects(&ran.stdout)?;
    let overflows = of_kind(&lines, "context_overflow");
    assert_eq!(overflows.len(), 1, "{lines:?}");
    assert_eq!(overflows[0]["remedy"], "nothing", "{}", overflows[0]);
    Ok(())
}

fn empty_at_length() -> Reply {
    Reply::Answer(Answer::default().with_finish(Finish::Length))
}

#[tokio::test]
async fn an_empty_answer_cut_at_length_near_the_window_is_named_compacted_once_and_the_second_ends_the_turn()
-> Res<()> {
    for (replies, (before, again), code, remedies) in [
        (
            vec![
                Reply::text("First."),
                empty_at_length(),
                Reply::text(SUMMARY),
                Reply::text("Second."),
            ],
            (7_000, "again".to_owned()),
            OK,
            vec!["compacts"],
        ),
        (
            vec![
                Reply::text("First."),
                empty_at_length(),
                Reply::text(SUMMARY),
                empty_at_length(),
            ],
            (6_000, bulk(7_200)),
            FAILED,
            vec!["compacts", "spent"],
        ),
    ] {
        let server = llama(16_384, CountRoute::Absent, replies).await?;
        let rig = Rig::new()?;
        let config = rig.config(&server.url(), Some(16_384))?;
        let first = rig.run(&config, JSON, &bulk(before)).await?;
        assert_eq!(first.code, Some(OK), "{}\n{}", first.stdout, first.stderr);
        let second = rig.run(&config, CONTINUE, &again).await?;
        assert_eq!(
            second.code,
            Some(code),
            "{}\n{}",
            second.stdout,
            second.stderr
        );
        let lines = objects(&second.stdout)?;
        let overflows = of_kind(&lines, "context_overflow");
        assert_eq!(
            overflows
                .iter()
                .filter_map(|line| line["remedy"].as_str())
                .collect::<Vec<_>>(),
            remedies,
            "{lines:?}"
        );
        assert!(
            overflows
                .iter()
                .all(|line| line["cause"] == "empty_at_length"),
            "{overflows:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_empty_answer_cut_at_length_near_the_window_is_asked_again_inside_the_turn_so_one_turn_is_enough()
-> Res<()> {
    let server = llama(
        16_384,
        CountRoute::Absent,
        vec![
            Reply::text("First."),
            empty_at_length(),
            Reply::text(SUMMARY),
            Reply::text("Second."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let first = rig.run(&config, JSON, &bulk(7_000)).await?;
    assert_eq!(first.code, Some(OK), "{}\n{}", first.stdout, first.stderr);
    let second = rig.run(&config, CONTINUE_ONE_TURN, "again").await?;
    assert_eq!(
        statuses(&server),
        [200, 200, 200, 200],
        "the first run; then the empty cut, the summary, and the ask after the compaction, inside the one turn the run was \
         given"
    );
    assert_eq!(
        second.code,
        Some(OK),
        "{}\n{}",
        second.stdout,
        second.stderr
    );
    let lines = objects(&second.stdout)?;
    assert_eq!(
        (
            of_kind(&lines, "turn_started").len(),
            of_kind(&lines, "turn_ended").len()
        ),
        (1, 2),
        "the ask after the compaction is the same turn; the empty cut and the answer each end a request: {lines:?}"
    );
    let overflows = of_kind(&lines, "context_overflow");
    assert_eq!(overflows.len(), 1, "{lines:?}");
    assert_eq!(overflows[0]["remedy"], "compacts", "{lines:?}");
    assert!(
        second.stdout.contains("Second."),
        "the answer after the compaction arrived: {}",
        second.stdout
    );
    let ended = of_kind(&lines, "run_ended");
    assert_eq!(
        (ended[0]["stop"].as_str(), ended[0]["turns"].as_u64()),
        (Some("end_turn"), Some(1)),
        "the turn ended with the answer, not as cut at length: {lines:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_empty_answer_cut_at_length_far_from_the_window_is_the_ordinary_cut_and_no_overflow_is_named()
-> Res<()> {
    let server = llama(
        32_768,
        CountRoute::Absent,
        vec![empty_at_length(), Reply::text("Done.")],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), Some(32_768))?;
    let ran = rig.run(&config, JSON, "one").await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    assert!(
        !ran.stdout.contains("context_overflow"),
        "no overflow far from the window: {}",
        ran.stdout
    );
    Ok(())
}

async fn doctored(
    window: Option<WindowRoute>,
    count: CountRoute,
    context: Option<u64>,
    flags: &[&str],
) -> Res<Ran> {
    let props = if matches!(window, Some(WindowRoute::Props(_))) {
        PropsRoute::Sees
    } else {
        PropsRoute::Absent
    };
    let mut builder = FakeServer::builder(Profile::Slot)
        .props(props)
        .count_route(count)
        .replies([
            Reply::text("A keeper tends a lighthouse."),
            Reply::text("A keeper tends a lighthouse."),
            Reply::text("Keeper, lighthouse."),
            Reply::tool_call(ToolCallReply::new(
                "call_1",
                "get_weather",
                r#"{"city":"Paris"}"#,
            )),
        ]);
    if let Some(window) = window {
        builder = builder.window(window);
    }
    let server = builder.start().await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), context)?;
    rig.doctor(&config, flags).await
}

struct Case<'a> {
    window: Option<WindowRoute>,
    count: CountRoute,
    context: Option<u64>,
    row: &'a str,
    verdict: &'a str,
    declared: Option<bool>,
    count_row: &'a str,
}

async fn doctored_behind_a_prefix(flags: &[&str]) -> Res<(Ran, Vec<RecordedRequest>)> {
    let server = FakeServer::builder(Profile::Slot)
        .mounted("/proxy")
        .count_route(CountRoute::InputTokens)
        .replies([
            Reply::text("A keeper tends a lighthouse."),
            Reply::text("A keeper tends a lighthouse."),
            Reply::text("Keeper, lighthouse."),
            Reply::tool_call(ToolCallReply::new(
                "call_1",
                "get_weather",
                r#"{"city":"Paris"}"#,
            )),
        ])
        .start()
        .await?;
    let rig = Rig::new()?;
    let config = rig.config(&format!("{}/proxy/v1", server.url()), None)?;
    let ran = rig.doctor(&config, flags).await?;
    let asked = requests(&server, "/proxy/v1/chat/completions/input_tokens");
    Ok((ran, asked))
}

#[tokio::test]
async fn doctor_prints_the_count_path_it_asked_of_a_server_behind_a_prefix() -> Res<()> {
    let path = "/proxy/v1/chat/completions/input_tokens";
    let (text, asked) = doctored_behind_a_prefix(&[]).await?;
    assert_eq!(text.code, Some(0), "{}\n{}", text.stdout, text.stderr);
    assert_eq!(asked.len(), 1, "the count was asked once, at {path}");
    assert_eq!(asked[0].status.as_u16(), 200, "and the server answered it");
    let shown = flat(&text.stdout);
    assert!(
        shown.contains(&format!("✓ count   POST {path} · ")),
        "{shown}"
    );
    let (object, _) = doctored_behind_a_prefix(&["--json"]).await?;
    let document: Value = serde_json::from_str(&object.stdout)?;
    assert_eq!(document["count"]["route"], path, "{document}");
    Ok(())
}

#[tokio::test]
async fn doctor_prints_the_loaded_window_with_its_route_the_verdict_and_the_count_route() -> Res<()>
{
    let tokens = Tokens::new;
    let missing = "– count   POST /v1/chat/completions/input_tokens · not available: http_404";
    let cases = [
        Case {
            window: Some(WindowRoute::Props(tokens(16_384))),
            count: CountRoute::InputTokens,
            context: Some(32_000),
            row: "✗ window  16384 tokens, read at /props · smaller than the 32000 tokens the config file names",
            verdict: "smaller",
            declared: Some(false),
            count_row: "✓ count   POST /v1/chat/completions/input_tokens · ",
        },
        Case {
            window: Some(WindowRoute::OllamaPs(tokens(4_096))),
            count: CountRoute::Absent,
            context: None,
            row: "✓ window  4096 tokens, read at /api/ps · the config file names none",
            verdict: "loaded",
            declared: Some(false),
            count_row: missing,
        },
        Case {
            window: Some(WindowRoute::OllamaShow(tokens(4_096))),
            count: CountRoute::Absent,
            context: Some(4_096),
            row: "✓ window  4096 tokens, declared at /api/show, the model is not loaded · the config file names the same number",
            verdict: "match",
            declared: Some(true),
            count_row: missing,
        },
        Case {
            window: Some(WindowRoute::LmStudio(tokens(8_192))),
            count: CountRoute::Absent,
            context: Some(4_096),
            row: "✓ window  8192 tokens, read at /api/v1/models · larger than the 4096 tokens the config file names",
            verdict: "larger",
            declared: Some(false),
            count_row: missing,
        },
        Case {
            window: None,
            count: CountRoute::Absent,
            context: Some(12_000),
            row: "– window  unknown: none of /props, /api/ps and /api/v1/models named it · the config file names 12000 tokens",
            verdict: "unknown",
            declared: None,
            count_row: missing,
        },
    ];
    for Case {
        window,
        count,
        context,
        row,
        verdict,
        declared,
        count_row,
    } in cases
    {
        let text = doctored(window, count.clone(), context, &[]).await?;
        assert_eq!(text.code, Some(0), "{}\n{}", text.stdout, text.stderr);
        let shown = flat(&text.stdout);
        assert!(shown.contains(row), "{row}\n{shown}");
        assert!(shown.contains(count_row), "{count_row}\n{shown}");
        let object = doctored(window, count, context, &["--json"]).await?;
        let document: Value = serde_json::from_str(&object.stdout)?;
        assert_eq!(document["window"]["verdict"], verdict, "{document}");
        assert_eq!(
            document["window"]["declared"],
            json!(declared),
            "only /api/show names a window the server declares for a model it has not loaded: {document}"
        );
    }
    Ok(())
}

fn reading(id: &str, path: &str) -> ToolCallReply {
    ToolCallReply::new(id, "read", format!(r#"{{"path":"{path}"}}"#))
}

fn reading_all(calls: &[(&str, &str)]) -> Reply {
    let mut answer = Answer::text("");
    for (id, path) in calls {
        answer = answer.with_call(reading(id, path));
    }
    Reply::Answer(answer)
}

impl Rig {
    fn files(&self, names: &[&str]) -> Res<()> {
        for name in names {
            fs::write(self.tmp.path().join("work").join(name), bulk(4_800))?;
        }
        Ok(())
    }

    fn effort_config(&self, endpoint: &str, context: u64) -> Res<PathBuf> {
        let path = self.tmp.path().join("config.json");
        fs::write(
            &path,
            json!({
                "default": "fake",
                "engines": {"fake": {
                    "endpoint": endpoint,
                    "context": context,
                    "effort_field": "reasoning_effort",
                    "effort_levels": ["low", "high"],
                    "effort": "high",
                }},
            })
            .to_string(),
        )?;
        Ok(path)
    }
}

fn prompts_of(server: &FakeServer) -> Vec<usize> {
    requests(server, CHAT).iter().map(prompt_of).collect()
}

fn summary_at(server: &FakeServer) -> Res<usize> {
    requests(server, CHAT)
        .iter()
        .position(|request| request.body.contains("Summarize the conversation so far"))
        .ok_or("no summary request reached the server".into())
}

#[tokio::test]
async fn a_tool_loop_that_crosses_the_line_sends_after_its_summary_a_request_shorter_than_the_one_before()
-> Res<()> {
    let server = llama(
        16_384,
        CountRoute::InputTokens,
        vec![
            reading_all(&[("c1", "one.txt"), ("c2", "two.txt"), ("c3", "three.txt")]),
            reading_all(&[("c4", "four.txt"), ("c5", "five.txt"), ("c6", "six.txt")]),
            Reply::text(SUMMARY),
            Reply::text("Done."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    rig.files(&[
        "one.txt",
        "two.txt",
        "three.txt",
        "four.txt",
        "five.txt",
        "six.txt",
    ])?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let ran = rig
        .run(
            &config,
            &["--json"],
            "Read one.txt with two.txt and three.txt, then four.txt with five.txt and six.txt, then answer.",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    let chats = requests(&server, CHAT);
    let at = summary_at(&server)?;
    let counted = requests(&server, COUNT);
    assert_eq!(
        counted.len(),
        1,
        "one count, of the request the summary replaced"
    );
    let (replaced, after) = (prompt_of(&counted[0]), prompt_of(&chats[at + 1]));
    assert!(
        after < replaced,
        "the request after the summary ({after} tokens) is shorter than the {replaced} the server counted for the \
         request the summary replaced: {:?}",
        prompts_of(&server)
    );
    assert_eq!(
        of_kind(&objects(&ran.stdout)?, "compacted").len(),
        1,
        "{}",
        ran.stdout
    );
    assert!(
        chats.iter().all(|request| prompt_of(request) <= 16_384),
        "nothing over the window was sent: {:?}",
        prompts_of(&server)
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_names_no_cached_count_is_compacted_before_its_window_is_full() -> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .props(PropsRoute::Sees)
        .window(WindowRoute::Props(Tokens::new(16_384)))
        .counts(CountsMode::UsageWithoutCached)
        .replies(vec![
            reading_all(&[("c1", "one.txt"), ("c2", "two.txt"), ("c3", "three.txt")]),
            reading_all(&[("c4", "four.txt")]),
            reading_all(&[("c5", "five.txt")]),
            reading_all(&[("c6", "six.txt")]),
            Reply::text(SUMMARY),
            Reply::text("Done."),
        ])
        .start()
        .await?;
    let rig = Rig::new()?;
    rig.files(&[
        "one.txt",
        "two.txt",
        "three.txt",
        "four.txt",
        "five.txt",
        "six.txt",
    ])?;
    let config = rig.config(&server.url(), None)?;
    let ran = rig
        .run(&config, &["--json"], "Read the six files, then answer.")
        .await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        of_kind(&objects(&ran.stdout)?, "compacted").len(),
        1,
        "the prompt's size alone says when to compact: {:?}\n{}",
        prompts_of(&server),
        ran.stdout
    );
    assert!(
        prompts_of(&server).iter().all(|prompt| *prompt <= 16_384),
        "nothing over the window was sent: {:?}",
        prompts_of(&server)
    );
    Ok(())
}

const ROUND_READS: usize = 5;

fn round_files(round: usize) -> Vec<String> {
    (1..=ROUND_READS)
        .map(|n| format!("r{round}f{n}.txt"))
        .collect()
}

fn round(round: usize) -> Reply {
    let files = round_files(round);
    let calls: Vec<(String, &str)> = files
        .iter()
        .enumerate()
        .map(|(n, file)| (format!("r{round}c{n}"), file.as_str()))
        .collect();
    let calls: Vec<(&str, &str)> = calls
        .iter()
        .map(|(id, file)| (id.as_str(), *file))
        .collect();
    reading_all(&calls)
}

async fn twice_past_the_window(flags: &[&str]) -> Res<(Ran, FakeServer)> {
    let server = llama(
        16_384,
        CountRoute::InputTokens,
        vec![
            round(1),
            round(2),
            Reply::text(SUMMARY),
            round(3),
            Reply::text(SUMMARY),
            Reply::text("Done."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    rig.files(
        &(1..=3)
            .flat_map(round_files)
            .collect::<Vec<_>>()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    )?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let ran = rig
        .run(
            &config,
            flags,
            "Read the five files of round 1, then the five of round 2, then the five of round 3, then answer.",
        )
        .await?;
    Ok((ran, server))
}

#[tokio::test]
async fn a_tool_loop_that_grows_past_the_window_twice_in_a_turn_is_compacted_twice_and_nothing_over_the_window_is_sent()
-> Res<()> {
    let (ran, server) = twice_past_the_window(&["--json"]).await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        statuses(&server),
        [200; 6],
        "two rounds, a summary, the round after it, a second summary, the answer: {:?}",
        prompts_of(&server)
    );
    assert!(
        requests(&server, CHAT)
            .iter()
            .all(|request| prompt_of(request) <= 16_384),
        "no request over the window reached the server: {:?}",
        prompts_of(&server)
    );
    let lines = objects(&ran.stdout)?;
    assert_eq!(of_kind(&lines, "compacted").len(), 2, "{lines:?}");
    let stopped = of_kind(&lines, "compaction_stopped");
    assert_eq!(
        (
            stopped.len(),
            stopped.first().and_then(|line| line["name"].as_str()),
        ),
        (1, Some("compaction_short")),
        "the first compaction left the next request at the line, and the run says so once: {lines:?}"
    );
    let overflows = of_kind(&lines, "context_overflow");
    assert_eq!(
        (
            overflows.len(),
            overflows.first().and_then(|line| line["cause"].as_str()),
            overflows.first().and_then(|line| line["remedy"].as_str()),
        ),
        (1, Some("counted"), Some("compacts")),
        "the second time the loop was over the window the run counted it, said so and compacted once more: {lines:?}"
    );
    assert_eq!(
        of_kind(&lines, "run_ended")[0]["stop"],
        "end_turn",
        "{lines:?}"
    );
    let (seen, _) = twice_past_the_window(&[]).await?;
    assert_eq!(seen.code, Some(OK), "{}", seen.stderr);
    assert!(
        seen.stderr.contains("compaction_short:"),
        "a run without --json says it on screen:\n{}",
        seen.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_run_whose_summary_failed_still_compacts_when_the_next_request_is_over_the_window()
-> Res<()> {
    let server = llama(
        16_384,
        CountRoute::InputTokens,
        vec![
            round(1),
            round(2),
            empty_at_length(),
            empty_at_length(),
            Reply::text(SUMMARY),
            Reply::text("Done."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let files: Vec<String> = (1..=2).flat_map(round_files).collect();
    rig.files(&files.iter().map(String::as_str).collect::<Vec<_>>())?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let ran = rig
        .run(&config, &["--json"], "Read the files of both rounds.")
        .await?;
    let lines = objects(&ran.stdout)?;
    assert_eq!(ran.code, Some(OK), "{lines:?}\n{}", ran.stderr);
    assert_eq!(
        (
            of_kind(&lines, "compaction_stopped").len(),
            of_kind(&lines, "compacted").len(),
        ),
        (1, 1),
        "{lines:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_request_counted_over_the_window_with_nothing_to_compact_ends_the_turn_unsent() -> Res<()>
{
    let server = llama(
        16_384,
        CountRoute::InputTokens,
        vec![
            Reply::tool_call(reading("c1", "one.txt")),
            Reply::text("Done."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    rig.files(&["one.txt"])?;
    let config = rig.config(&server.url(), Some(16_384))?;
    let ran = rig
        .run(
            &config,
            &["--json"],
            &format!("{} Read one.txt, then answer.", bulk(12_000)),
        )
        .await?;
    assert_eq!(ran.code, Some(FAILED), "{}\n{}", ran.stdout, ran.stderr);
    assert_eq!(
        statuses(&server),
        [200],
        "the request counted over the window was not sent for the engine to refuse: {:?}",
        prompts_of(&server)
    );
    let lines = objects(&ran.stdout)?;
    let overflows = of_kind(&lines, "context_overflow");
    assert_eq!(
        (
            overflows.len(),
            overflows.first().and_then(|line| line["cause"].as_str()),
            overflows
                .first()
                .and_then(|line| line["request_from"].as_str()),
            overflows.first().and_then(|line| line["remedy"].as_str()),
        ),
        (1, Some("counted"), Some("counted"), Some("nothing")),
        "the count, its two numbers and that nothing is left to compact: {lines:?}"
    );
    assert!(
        overflows[0]["request_tokens"]
            .as_u64()
            .is_some_and(|tokens| tokens > 16_384),
        "{lines:?}"
    );
    assert_eq!(
        of_kind(&lines, "run_failed")[0]["name"],
        "context_not_sent",
        "{lines:?}"
    );
    assert!(
        ran.stderr.contains("context_not_sent:"),
        "the end is the named error: {}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_summary_request_keeps_the_sessions_effort_level_and_its_length_limit() -> Res<()> {
    let server = llama(
        16_384,
        CountRoute::InputTokens,
        vec![
            reading_all(&[("c1", "one.txt"), ("c2", "two.txt"), ("c3", "three.txt")]),
            reading_all(&[("c4", "four.txt"), ("c5", "five.txt"), ("c6", "six.txt")]),
            Reply::text(SUMMARY),
            Reply::text("Done."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    rig.files(&[
        "one.txt",
        "two.txt",
        "three.txt",
        "four.txt",
        "five.txt",
        "six.txt",
    ])?;
    let config = rig.effort_config(&server.url(), 16_384)?;
    let ran = rig
        .run(
            &config,
            &["--json"],
            "Read one.txt with two.txt and three.txt, then four.txt with five.txt and six.txt, then answer.",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}\n{}", ran.stdout, ran.stderr);
    let chats = requests(&server, CHAT);
    let at = summary_at(&server)?;
    let effort = |request: &RecordedRequest| -> Res<Value> {
        let body: Value = serde_json::from_str(&request.body)?;
        Ok(body["reasoning_effort"].clone())
    };
    // WHY: an effort level can sit in the chat template's head; a summary that changed it would make the engine read the whole conversation again.
    for (index, request) in chats.iter().enumerate() {
        assert_eq!(
            effort(request)?,
            json!("high"),
            "request {index} (the summary is {at}) keeps the session's effort"
        );
    }
    let body: Value = serde_json::from_str(&chats[at].body)?;
    assert!(
        body["max_tokens"].as_u64().is_some_and(|tokens| tokens > 0),
        "the summary keeps its length limit: {}",
        body["max_tokens"]
    );
    Ok(())
}

fn shell_logs(dir: &Path, found: &mut Vec<PathBuf>) -> Res<()> {
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            shell_logs(&path, found)?;
        } else if path
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|name| name.starts_with("shell-") && name.contains(".log"))
        {
            found.push(path);
        }
    }
    Ok(())
}

async fn cut_shell_result(window: usize) -> Res<(String, String)> {
    let server = llama(
        window,
        CountRoute::Absent,
        vec![
            Reply::tool_call(ToolCallReply::new(
                "c1",
                "shell",
                json!({"command": "seq 1 20000"}).to_string(),
            )),
            Reply::text("Done."),
        ],
    )
    .await?;
    let rig = Rig::new()?;
    let config = rig.tmp.path().join("config.json");
    fs::write(
        &config,
        json!({
            "default": "fake",
            "engines": {"fake": {"endpoint": server.url()}},
            "permissions": {"allow": ["shell(seq 1 20000)"]}
        })
        .to_string(),
    )?;
    let ran = rig.tongs("run", &config, &["--json"], &["count"]).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let chats = requests(&server, CHAT);
    let body: Value = serde_json::from_str(&chats.get(1).ok_or("no second request")?.body)?;
    let result = body["messages"]
        .as_array()
        .ok_or("no messages")?
        .iter()
        .rev()
        .find(|message| message["role"] == "tool")
        .and_then(|message| message["content"].as_str())
        .ok_or("no tool result")?
        .to_owned();
    let mut logs = Vec::new();
    shell_logs(&rig.tmp.path().join("state"), &mut logs)?;
    let log = fs::read_to_string(logs.first().ok_or("no shell log")?)?;
    Ok((result, log))
}

#[tokio::test]
async fn a_shell_result_is_cut_at_an_eighth_of_a_small_window_in_bytes_and_the_log_keeps_all()
-> Res<()> {
    let mut whole = String::new();
    for n in 1..=20_000 {
        whole.push_str(&n.to_string());
        whole.push('\n');
    }
    let (small, small_log) = cut_shell_result(16_384).await?;
    let (large, large_log) = cut_shell_result(262_144).await?;
    assert_eq!(small_log, whole, "the log holds all of it");
    assert_eq!(large_log, whole, "the log holds all of it");
    assert!(
        small.len() < 9_500,
        "a 16,384-token window cuts at 8,192 bytes, so the result is near that: {} bytes",
        small.len()
    );
    assert!(
        (30_000..31_500).contains(&large.len()),
        "a 262,144-token window keeps today's 30,000 bytes: {} bytes",
        large.len()
    );
    assert!(
        small.contains("shell-1.log"),
        "the note names the log: {small}"
    );
    Ok(())
}
