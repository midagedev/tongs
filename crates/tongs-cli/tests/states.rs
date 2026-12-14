#![cfg(test)]

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::time::{Duration, Instant};

use serde_json::Value;
use tongs_fake::{ErrorObject, FakeServer, Profile, Reply, StatusCode};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

const OK: i32 = 0;

async fn run_json(url: &str) -> Res<Ran> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir(&work)?;
    let state = tmp.path().join("state").display().to_string();
    let words = [
        "run",
        "--endpoint",
        url,
        "--state-dir",
        &state,
        "--json",
        "Hi.",
    ];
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

fn objects(ran: &Ran) -> Res<Vec<Value>> {
    ran.stdout
        .lines()
        .map(|line| Ok(serde_json::from_str::<Value>(line)?))
        .collect()
}

fn result_of(ran: &Ran) -> Res<Value> {
    let lines = objects(ran)?;
    let last = lines.last().ok_or("no lines")?;
    assert_eq!(last["event"], "result", "the result is the last line");
    Ok(last.clone())
}

fn retries_of(ran: &Ran) -> Res<Vec<(u64, u64, u64)>> {
    Ok(objects(ran)?
        .iter()
        .filter(|line| line["event"] == "waiting" && line["wait"]["kind"] == "retry")
        .map(|line| {
            let wait = &line["wait"];
            (
                wait["attempt"].as_u64().unwrap_or(0),
                wait["status"].as_u64().unwrap_or(0),
                wait["after_ms"].as_u64().unwrap_or(u64::MAX),
            )
        })
        .collect())
}

fn answers(server: &FakeServer, path: &str) -> Vec<StatusCode> {
    server
        .requests()
        .into_iter()
        .filter(|request| {
            request
                .path
                .strip_suffix(path)
                .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with("/v1"))
        })
        .map(|request| request.status)
        .collect()
}

#[tokio::test]
async fn a_server_loading_at_the_start_is_the_loading_waits_and_the_retry_policy_is_never_asked()
-> Res<()> {
    let server = FakeServer::builder(Profile::Slot)
        .loading(2)
        .replies([Reply::text("Hello.")])
        .start()
        .await?;
    let began = Instant::now();
    let ran = run_json(&server.url()).await?;
    let took = began.elapsed();
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert!(
        took >= Duration::from_secs(2),
        "two refusals of the list are two waits of the start's poll, one second each: {took:?}"
    );
    assert_eq!(
        answers(&server, "/v1/models"),
        [
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::OK
        ],
        "the loading refusals were the start's: it asked the list again until it was answered"
    );
    assert_eq!(
        answers(&server, "/chat/completions"),
        [StatusCode::OK],
        "and the request was sent once, when the server was ready"
    );
    let result = result_of(&ran)?;
    assert_eq!(
        (&result["retries"], &result["retry_wait_ms"]),
        (&Value::from(0), &Value::from(0)),
        "no retry: the retry policy had nothing to wait for"
    );
    assert!(
        retries_of(&ran)?.is_empty(),
        "no retry wait event: {}",
        ran.stdout
    );
    let first_token = result["speed"]["first_token_ms"]
        .as_u64()
        .ok_or("the result says the time to the first token")?;
    assert!(
        first_token < 1_000,
        "the loading wait is not part of the first-token time: {first_token} ms after a run of {took:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_503_that_comes_back_to_a_request_is_the_retry_policys_and_the_start_does_not_wait_again()
-> Res<()> {
    let loading = Reply::Error {
        status: StatusCode::SERVICE_UNAVAILABLE,
        error: ErrorObject::new("unavailable_error", "Loading model"),
        retry_after: None,
    };
    let server = FakeServer::start([loading, Reply::text("Hello.")]).await?;
    let ran = run_json(&server.url()).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        answers(&server, "/v1/models"),
        [StatusCode::OK],
        "the start asked the list once and was answered: it waited for nothing"
    );
    assert_eq!(
        answers(&server, "/chat/completions"),
        [StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK],
        "the refused request was sent again by the retry policy"
    );
    let waits = retries_of(&ran)?;
    let [(1, 503, after)] = waits.as_slice() else {
        panic!("one retry wait on the 503, not {waits:?}");
    };
    assert!(
        (800..=1_200).contains(after),
        "the schedule's first wait, 1 s with its spread: {after} ms"
    );
    let result = result_of(&ran)?;
    assert_eq!(result["retries"], 1, "{result}");
    assert_eq!(
        ran.stderr, "",
        "--json leaves stderr empty on a run that got through"
    );
    Ok(())
}
