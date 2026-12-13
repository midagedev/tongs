#![cfg(test)]
#![cfg(unix)]
//! A refused request is waited out and sent again by `tongs run`, end to end through the real binary against the fake
//! server (design §6.3): the waits are announced on stderr and in the `--json` events, the result and the summary count
//! them, the request is sent byte for byte again, `--timeout` counts the waits, and a signal ends one at once.
//!
//! What decides each test is what the fake recorded of the requests and what the binary exited with. The fake answers a
//! refusal with `Retry-After: 0` wherever a test needs no wall time; the two tests that wait say how long and why.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::{Duration, Instant};

use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
use tokio::process::Command;
use tokio::time::timeout;
use tongs_fake::{ErrorObject, FakeServer, Reply, RetryAfter, StatusCode};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

/// How long a child may take to start its wait, or to end when told to: a hang's bound, never a speed.
// PIN(2026-12-12): the bound headless.rs gives a process asked to end (`GONE`).
const GONE: Duration = Duration::from_secs(20);

const OK: i32 = 0;
const UNAVAILABLE: i32 = 69;
const TRY_AGAIN: i32 = 75;
const TIMED_OUT: i32 = 81;
const TERMINATED: i32 = 143;

/// A refusal with `status`, the error type a hosted service gives it and a `Retry-After` of `after` (none: the run's own
/// schedule).
fn refusal(status: StatusCode, after: Option<Duration>) -> Reply {
    Reply::Error {
        status,
        error: ErrorObject::new("rate_limit_error", "slow down: too many requests"),
        retry_after: after.map(RetryAfter::from),
    }
}

/// A 429 that says it may be sent again now.
fn limited_now() -> Reply {
    refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::ZERO))
}

/// A work folder and a state directory.
struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        Ok(Self { tmp })
    }

    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }

    fn words<'a>(url: &'a str, state: &'a str, flags: &[&'a str]) -> Vec<&'a str> {
        let mut words = vec!["run", "--endpoint", url, "--state-dir", state];
        words.extend_from_slice(flags);
        words.push("Hi.");
        words
    }

    fn state(&self) -> String {
        self.tmp.path().join("state").display().to_string()
    }

    /// `tongs run FLAGS Hi.` against `url`.
    async fn run(&self, url: &str, flags: &[&str]) -> Res<Ran> {
        let state = self.state();
        let words = Self::words(url, &state, flags);
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let work = self.work();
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

    /// `tongs run FLAGS Hi.` started and left running.
    fn spawn(&self, url: &str, flags: &[&str]) -> Res<tokio::process::Child> {
        let state = self.state();
        let words = Self::words(url, &state, flags);
        let mut command = Command::new(env!("CARGO_BIN_EXE_tongs"));
        command
            .args(&words)
            .env_remove("HOME")
            .env_remove("TONGS_ENDPOINT")
            .env_remove("TONGS_CONFIG")
            .env("TONGS_ASK_BUDGET", "off")
            .current_dir(self.work())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(command.spawn()?)
    }
}

/// The chat requests the fake received, in order.
fn chats(server: &FakeServer) -> Vec<tongs_fake::RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect()
}

/// The lines of `text` as JSON objects.
fn objects(text: &str) -> Res<Vec<Value>> {
    text.lines()
        .map(|line| Ok(serde_json::from_str::<Value>(line)?))
        .collect()
}

/// The `result` object `--json` ended with.
fn result_of(ran: &Ran) -> Res<Value> {
    let lines = objects(&ran.stdout)?;
    let last = lines.last().ok_or("no lines")?;
    assert_eq!(last["event"], "result", "the result is the last line");
    Ok(last.clone())
}

/// The `retry` waits of the `--json` events: `(attempt, of, after_ms, status)`.
fn waits_of(ran: &Ran) -> Res<Vec<(u64, u64, u64, Value)>> {
    Ok(objects(&ran.stdout)?
        .iter()
        .filter(|line| line["event"] == "waiting" && line["wait"]["kind"] == "retry")
        .map(|line| {
            let wait = &line["wait"];
            (
                wait["attempt"].as_u64().unwrap_or(0),
                wait["of"].as_u64().unwrap_or(0),
                wait["after_ms"].as_u64().unwrap_or(u64::MAX),
                wait["status"].clone(),
            )
        })
        .collect())
}

#[tokio::test]
async fn two_429s_then_the_answer_the_run_goes_on_and_json_says_what_it_waited() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([limited_now(), limited_now(), Reply::text("Hello.")]).await?;
    let ran = rig.run(&server.url(), &["--json"]).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stderr, "",
        "--json leaves stderr empty on a run that got through"
    );
    assert_eq!(
        waits_of(&ran)?,
        [(1, 5, 0, json!(429)), (2, 5, 0, json!(429))],
        "each wait is an event: the retry's number, of five, how long, and the status"
    );
    let result = result_of(&ran)?;
    assert_eq!(
        (
            &result["retries"],
            &result["retry_wait_ms"],
            &result["exit"]
        ),
        (&json!(2), &json!(0), &json!("ok")),
        "the result counts the retries and the time they waited"
    );
    assert_eq!(result["text"], "Hello.");
    let bodies: Vec<String> = chats(&server)
        .into_iter()
        .map(|request| request.body)
        .collect();
    assert_eq!(bodies.len(), 3, "the request went three times");
    assert!(
        bodies.iter().all(|body| *body == bodies[0]),
        "and each time byte for byte the same"
    );
    Ok(())
}

#[tokio::test]
async fn a_retry_is_one_stderr_line_and_the_summary_counts_it_and_quiet_hides_both() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([limited_now(), Reply::text("Hello.")]).await?;
    let ran = rig.run(&server.url(), &[]).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(
        ran.stdout, "Hello.\n",
        "stdout is the answer and nothing else"
    );
    let lines: Vec<&str> = ran.stderr.lines().collect();
    assert_eq!(
        lines.first().copied(),
        Some("rate limited · retry 1 of 5 in 0s"),
        "the wait, in the chat's words: {}",
        ran.stderr
    );
    let summary = lines.last().copied().ok_or("no summary line")?;
    assert!(
        summary.starts_with("stop end_turn · ") && summary.contains(" · retries 1 (waited 0 s)"),
        "the summary counts the retry: {summary}"
    );

    let quiet = FakeServer::start([limited_now(), Reply::text("Hello.")]).await?;
    let ran = rig.run(&quiet.url(), &["--quiet"]).await?;
    assert_eq!(
        (ran.code, ran.stdout.as_str(), ran.stderr.as_str()),
        (Some(OK), "Hello.\n", ""),
        "quiet hides the wait: the run got through and says nothing else"
    );
    assert_eq!(chats(&quiet).len(), 2, "but it did retry");
    Ok(())
}

#[tokio::test]
async fn a_429_with_no_retry_after_waits_the_schedules_first_second() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([
        refusal(StatusCode::TOO_MANY_REQUESTS, None),
        Reply::text("Hello."),
    ])
    .await?;
    let began = Instant::now();
    let ran = rig.run(&server.url(), &["--json"]).await?;
    let took = began.elapsed();
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    let waits = waits_of(&ran)?;
    assert_eq!(waits.len(), 1);
    let after = waits[0].2;
    assert!(
        (800..=1_200).contains(&after),
        "1 s moved up to 20 % either way: {after} ms"
    );
    assert!(
        took >= Duration::from_millis(after),
        "the run waited what the event said: {took:?} for {after} ms"
    );
    Ok(())
}

#[tokio::test]
async fn six_refusals_end_the_run_rate_limited_with_its_exit_and_the_next_step() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start((0..7).map(|n| {
        if n < 6 {
            limited_now()
        } else {
            Reply::text("never sent")
        }
    }))
    .await?;
    let ran = rig.run(&server.url(), &["--json"]).await?;
    assert_eq!(ran.code, Some(TRY_AGAIN), "stderr: {}", ran.stderr);
    assert_eq!(
        chats(&server).len(),
        6,
        "the first request and five retries"
    );
    let result = result_of(&ran)?;
    assert_eq!(
        (&result["exit"], &result["retries"], &result["stop"]),
        (&json!("try_again"), &json!(5), &json!("failed"))
    );
    let error = result["error"].as_str().ok_or("no error line")?;
    assert!(
        error.starts_with("rate_limited: the server answered 429")
            && error.contains("slow down: too many requests")
            && error.contains("after 5 retries")
            && error.contains("lower the number of requests"),
        "the named failure says what the server said, what was spent and the next step: {error}"
    );
    let again = FakeServer::start((0..6).map(|_| limited_now())).await?;
    let plain = rig.run(&again.url(), &[]).await?;
    assert_eq!(plain.code, Some(TRY_AGAIN), "stderr: {}", plain.stderr);
    let summary = plain.stderr.lines().last().ok_or("no summary")?;
    assert!(summary.contains("retries 5 (waited 0 s)"), "{summary}");
    Ok(())
}

#[tokio::test]
async fn a_503_that_does_not_end_is_engine_unavailable_with_the_same_exit() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start(
        (0..6).map(|_| refusal(StatusCode::SERVICE_UNAVAILABLE, Some(Duration::ZERO))),
    )
    .await?;
    let ran = rig.run(&server.url(), &["--json"]).await?;
    assert_eq!(ran.code, Some(TRY_AGAIN), "stderr: {}", ran.stderr);
    let waits = waits_of(&ran)?;
    assert_eq!(waits.len(), 5);
    assert!(waits.iter().all(|wait| wait.3 == json!(503)), "{waits:?}");
    let result = result_of(&ran)?;
    let error = result["error"].as_str().ok_or("no error line")?;
    assert!(
        error.starts_with("engine_unavailable: the server answered 503"),
        "{error}"
    );
    Ok(())
}

#[tokio::test]
async fn a_retry_after_over_the_cap_is_not_waited_and_the_run_says_how_long_it_asked() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([
        refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(61))),
        Reply::text("never sent"),
    ])
    .await?;
    let began = Instant::now();
    let ran = rig.run(&server.url(), &[]).await?;
    assert_eq!(ran.code, Some(TRY_AGAIN), "stderr: {}", ran.stderr);
    assert!(
        began.elapsed() < Duration::from_secs(30),
        "no wait: {:?}",
        began.elapsed()
    );
    assert_eq!(chats(&server).len(), 1);
    assert!(
        ran.stderr
            .contains("it asked to wait 61 s, and a run waits at most 60 s"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn other_failures_and_a_cut_stream_are_not_sent_again() -> Res<()> {
    let rig = Rig::new()?;
    for status in [
        StatusCode::BAD_REQUEST,
        StatusCode::UNAUTHORIZED,
        StatusCode::NOT_FOUND,
    ] {
        let server = FakeServer::start([refusal(status, None), Reply::text("never sent")]).await?;
        let ran = rig.run(&server.url(), &[]).await?;
        assert_ne!(ran.code, Some(OK), "{status}: {}", ran.stderr);
        assert_eq!(chats(&server).len(), 1, "{status}: not sent again");
        assert!(
            !ran.stderr.contains(" of 5 in "),
            "{status}: {}",
            ran.stderr
        );
    }
    let server = FakeServer::start([Reply::cut("Par"), Reply::text("never sent")]).await?;
    let ran = rig.run(&server.url(), &[]).await?;
    assert_ne!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        chats(&server).len(),
        1,
        "a stream that began is not sent again"
    );
    Ok(())
}

#[tokio::test]
async fn a_server_that_is_not_there_fails_at_once_and_is_not_waited_for() -> Res<()> {
    let rig = Rig::new()?;
    // A port nothing listens on: bind one, note it, and let it go.
    let url = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
        format!("http://{}/v1", listener.local_addr()?)
    };
    let began = Instant::now();
    let ran = rig.run(&url, &[]).await?;
    assert_eq!(ran.code, Some(UNAVAILABLE), "stderr: {}", ran.stderr);
    assert!(
        began.elapsed() < Duration::from_secs(20),
        "no schedule was waited: {:?}",
        began.elapsed()
    );
    assert!(!ran.stderr.contains(" of 5 in "), "{}", ran.stderr);
    Ok(())
}

#[tokio::test]
async fn timeout_counts_the_waits_and_ends_a_run_that_is_waiting_81() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([
        refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(30))),
        Reply::text("never sent"),
    ])
    .await?;
    let began = Instant::now();
    let ran = rig
        .run(&server.url(), &["--timeout", "1", "--json"])
        .await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "stderr: {}", ran.stderr);
    assert!(
        began.elapsed() < Duration::from_secs(15),
        "the 30 s wait was cut at the 1 s bound: {:?}",
        began.elapsed()
    );
    assert_eq!(chats(&server).len(), 1, "the retry never went");
    let result = result_of(&ran)?;
    assert_eq!(
        (
            &result["cause"],
            &result["exit"],
            &result["code"],
            &result["retries"]
        ),
        (
            &json!("timeout"),
            &json!("timed_out"),
            &json!(81),
            &json!(1)
        )
    );
    assert_eq!(
        result["retry_wait_ms"], 30_000,
        "the wait it began counts whole, as the result's own help says"
    );
    Ok(())
}

// The test thread polls the fake's record, so the fake serves from other threads.
#[tokio::test(flavor = "multi_thread")]
async fn sigterm_during_a_wait_ends_the_run_at_once() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([
        refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(30))),
        Reply::text("never sent"),
    ])
    .await?;
    let child = rig.spawn(&server.url(), &["--json"])?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let until = Instant::now() + GONE;
    while chats(&server).is_empty() {
        assert!(
            Instant::now() < until,
            "the request never reached the server"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    // The refusal is answered and the run is in its wait as soon as the retry's event is out: give it a margin a hang's
    // bound would not need.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let signalled = Instant::now();
    kill_process(tongs, Signal::TERM)?;
    let out = timeout(GONE, child.wait_with_output()).await??;
    assert_eq!(out.status.code(), Some(TERMINATED));
    assert!(
        signalled.elapsed() < Duration::from_secs(10),
        "the 30 s wait did not outlast the signal: {:?}",
        signalled.elapsed()
    );
    assert_eq!(chats(&server).len(), 1, "no retry went after the signal");
    let result = objects(&String::from_utf8_lossy(&out.stdout))?
        .last()
        .cloned()
        .ok_or("no lines")?;
    assert_eq!(
        (&result["cause"], &result["stop"], &result["retries"]),
        (&json!("signal"), &json!("cancelled"), &json!(1)),
        "the run was in its first retry's wait when the signal came"
    );
    Ok(())
}
