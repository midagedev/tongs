#![cfg(test)]
#![cfg(unix)]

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
use tongs_fake::{Answer, ErrorCode, ErrorObject, FakeServer, Reply, RetryAfter, StatusCode};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

// PIN(2026-12-12): the bound headless.rs gives a process asked to end (`GONE`).
const GONE: Duration = Duration::from_secs(20);

const OK: i32 = 0;
const UNAVAILABLE: i32 = 69;
const TRY_AGAIN: i32 = 75;
const TIMED_OUT: i32 = 81;
const TERMINATED: i32 = 143;

const USAGE: i32 = 64;
const ASKS: (&str, &str) = ("TONGS_ASK_BUDGET", "on");

fn refusal(status: StatusCode, after: Option<Duration>) -> Reply {
    Reply::Error {
        status,
        error: ErrorObject::new("rate_limit_error", "slow down: too many requests"),
        retry_after: after.map(RetryAfter::from),
    }
}

fn limited_now() -> Reply {
    refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::ZERO))
}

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

    async fn run(&self, url: &str, flags: &[&str]) -> Res<Ran> {
        self.run_with(url, flags, &[]).await
    }

    async fn asking(&self, url: &str, flags: &[&str]) -> Res<Ran> {
        self.run_with(url, flags, &[ASKS]).await
    }

    async fn run_with(&self, url: &str, flags: &[&str], vars: &[(&str, &str)]) -> Res<Ran> {
        let state = self.state();
        let words = Self::words(url, &state, flags);
        let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
        let work = self.work();
        tongs_with(
            DEADLINE,
            &args,
            vars,
            Setup {
                dir: Some(&work),
                stdin: None,
            },
        )
        .await
    }

    fn kept_facts(&self) -> Res<Vec<String>> {
        let dir = self.tmp.path().join("state/sessions/facts");
        if !dir.exists() {
            return Ok(Vec::new());
        }
        fs::read_dir(&dir)?
            .map(|file| Ok(fs::read_to_string(file?.path())?))
            .collect()
    }

    fn spawn(
        &self,
        url: &str,
        flags: &[&str],
        (asks, asking): (&str, &str),
    ) -> Res<tokio::process::Child> {
        let state = self.state();
        let words = Self::words(url, &state, flags);
        let mut command = Command::new(common::binary());
        command
            .args(&words)
            .env_remove("HOME")
            .env_remove("TONGS_ENDPOINT")
            .env_remove("TONGS_CONFIG")
            .env(asks, asking)
            .current_dir(self.work())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(command.spawn()?)
    }
}

fn chats(server: &FakeServer) -> Vec<tongs_fake::RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect()
}

fn objects(text: &str) -> Res<Vec<Value>> {
    text.lines()
        .map(|line| Ok(serde_json::from_str::<Value>(line)?))
        .collect()
}

fn result_of(ran: &Ran) -> Res<Value> {
    let lines = objects(&ran.stdout)?;
    let last = lines.last().ok_or("no lines")?;
    assert_eq!(last["event"], "result", "the result is the last line");
    Ok(last.clone())
}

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
        [(1, 15, 0, json!(429)), (2, 15, 0, json!(429))],
        "each wait is an event: the retry's number, of fifteen, how long, and the status"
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
        Some("rate limited · retry 1 of 15 in 0s"),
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

// WHY: a 429 waits 30 s past its fifth retry, so its 15-retry give-up is in the core's run_api tests, on the timer seat.
#[tokio::test]
async fn six_refusals_end_the_run_rate_limited_with_its_exit_and_the_next_step() -> Res<()> {
    let rig = Rig::new()?;
    let status = StatusCode::from_u16(529)?;
    let overloaded = || refusal(status, Some(Duration::ZERO));
    let server = FakeServer::start((0..7).map(|n| {
        if n < 6 {
            overloaded()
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
        error.starts_with("rate_limited: the server answered 529")
            && error.contains("slow down: too many requests")
            && error.contains("after 5 retries")
            && error.contains("lower the number of requests"),
        "the named failure says what the server said, what was spent and the next step: {error}"
    );
    let again = FakeServer::start((0..6).map(|_| overloaded())).await?;
    let plain = rig.run(&again.url(), &[]).await?;
    assert_eq!(plain.code, Some(TRY_AGAIN), "stderr: {}", plain.stderr);
    let summary = plain.stderr.lines().last().ok_or("no summary")?;
    assert!(summary.contains("retries 5 (waited 0 s)"), "{summary}");
    Ok(())
}

#[tokio::test]
async fn a_429_past_the_fifth_retry_waits_the_step_even_when_the_server_says_0() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start(
        (0..6)
            .map(|_| limited_now())
            .chain([Reply::text("never sent")]),
    )
    .await?;
    let began = Instant::now();
    let ran = rig
        .run(&server.url(), &["--timeout", "1", "--json"])
        .await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "stderr: {}", ran.stderr);
    assert!(
        began.elapsed() < Duration::from_secs(15),
        "the step was cut at the 1 s bound: {:?}",
        began.elapsed()
    );
    assert_eq!(
        chats(&server).len(),
        6,
        "the first request and five retries; the sixth retry was waiting"
    );
    let waits = waits_of(&ran)?;
    assert_eq!(waits.len(), 6, "{waits:?}");
    assert!(
        waits[..5].iter().all(|wait| wait.2 == 0),
        "the schedule's five keep the server's 0: {waits:?}"
    );
    let (attempt, of, after, status) = &waits[5];
    assert_eq!((*attempt, *of, status), (6, 15, &json!(429)), "{waits:?}");
    assert!(
        (24_000..=36_000).contains(after),
        "the 30 s step moved up to 20 % either way: {after} ms"
    );
    Ok(())
}

#[tokio::test]
async fn a_quota_spent_429_ends_at_once_quota_spent() -> Res<()> {
    let rig = Rig::new()?;
    let expired = || {
        ErrorObject::new(
            "rate_limit_error",
            "Your GLM Coding Plan package has expired and is temporarily unavailable.",
        )
        .with_code(ErrorCode::Text("1309".to_owned()))
    };
    let server = FakeServer::start([
        Reply::Error {
            status: StatusCode::TOO_MANY_REQUESTS,
            error: expired(),
            retry_after: Some(RetryAfter::from(Duration::ZERO)),
        },
        Reply::text("never sent"),
    ])
    .await?;
    let ran = rig.run(&server.url(), &["--json"]).await?;
    assert_eq!(ran.code, Some(UNAVAILABLE), "stderr: {}", ran.stderr);
    assert_eq!(chats(&server).len(), 1, "a spent quota is not retried");
    let result = result_of(&ran)?;
    assert_eq!(
        (&result["exit"], &result["retries"], &result["stop"]),
        (&json!("unavailable"), &json!(0), &json!("failed"))
    );
    let error = result["error"].as_str().ok_or("no error line")?;
    assert!(
        error.starts_with("quota_spent: ")
            && error.contains("the quota or balance is spent")
            && !error.contains("wait a while"),
        "a spent quota has its own name and next step: {error}"
    );
    Ok(())
}

// PIN(2026-12-19): the codes https://docs.z.ai/api-reference/api-code lists with HTTP 429 for a balance or package that
// is gone, and for a usage limit that resets at a time the message names (read 2026-12-19) [u: no body observed].
const ZAI_SPENT: [&str; 2] = ["1113", "1314"];
const ZAI_RESETS: [&str; 8] = [
    "1308", "1310", "1316", "1317", "1318", "1319", "1320", "1321",
];

#[tokio::test]
async fn each_zai_429_that_retrying_cannot_help_ends_at_once_quota_spent_with_its_next_step()
-> Res<()> {
    let cases = ZAI_SPENT
        .into_iter()
        .map(|code| (code, "renew or top up the plan"))
        .chain(
            ZAI_RESETS
                .into_iter()
                .map(|code| (code, "run again after the time the server names")),
        );
    for (code, step) in cases {
        let rig = Rig::new()?;
        let server = FakeServer::start([
            Reply::Error {
                status: StatusCode::TOO_MANY_REQUESTS,
                error: ErrorObject::new(
                    "rate_limit_error",
                    "Usage limit reached. Resets at 2026-12-19 18:00:00.",
                )
                .with_code(ErrorCode::Text(code.to_owned())),
                retry_after: Some(RetryAfter::from(Duration::ZERO)),
            },
            Reply::text("never sent"),
        ])
        .await?;
        let ran = rig.run(&server.url(), &["--json"]).await?;
        assert_eq!(
            ran.code,
            Some(UNAVAILABLE),
            "{code}: stderr: {}",
            ran.stderr
        );
        assert_eq!(chats(&server).len(), 1, "{code} is not retried");
        let result = result_of(&ran)?;
        assert_eq!(
            (&result["exit"], &result["retries"], &result["stop"]),
            (&json!("unavailable"), &json!(0), &json!("failed")),
            "{code}"
        );
        let error = result["error"].as_str().ok_or("no error line")?;
        assert!(
            error.starts_with("quota_spent: ")
                && error.contains("Resets at 2026-12-19 18:00:00.")
                && error.contains(step)
                && !error.contains("wait a while"),
            "{code}: its own name, the server's reset time and its next step: {error}"
        );
    }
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
async fn other_failures_are_not_sent_again() -> Res<()> {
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
    Ok(())
}

#[tokio::test]
async fn a_cut_stream_is_sent_again_and_its_half_answer_is_not_in_the_result() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([Reply::cut("Par"), Reply::text("Whole.")]).await?;
    let ran = rig.run(&server.url(), &["--json"]).await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    let sent = chats(&server);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].body, sent[1].body, "the same bytes");
    assert_eq!(waits_of(&ran)?.len(), 1);
    assert_eq!(result_of(&ran)?["text"], json!("Whole."));
    Ok(())
}

#[tokio::test]
async fn a_server_that_is_not_there_fails_at_once_and_is_not_waited_for() -> Res<()> {
    let rig = Rig::new()?;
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

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_during_a_wait_ends_the_run_at_once() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([
        refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(30))),
        Reply::text("never sent"),
    ])
    .await?;
    let child = rig.spawn(&server.url(), &["--json"], ("TONGS_ASK_BUDGET", "off"))?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let until = Instant::now() + GONE;
    while chats(&server).is_empty() {
        assert!(
            Instant::now() < until,
            "the request never reached the server"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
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

fn budgets(server: &FakeServer) -> Res<Vec<Option<i64>>> {
    chats(server)
        .iter()
        .map(|request| {
            let body: Value = serde_json::from_str(&request.body)?;
            Ok(body["reasoning_budget"].as_i64())
        })
        .collect()
}

#[tokio::test]
async fn a_budget_question_met_by_a_429_is_asked_again_and_the_run_goes_on_with_the_effort()
-> Res<()> {
    for refusals in [1, 2] {
        let rig = Rig::new()?;
        let server = FakeServer::start(
            (0..refusals)
                .map(|_| limited_now())
                .chain([Reply::text("ok"), Reply::text("Hello.")]),
        )
        .await?;
        let ran = rig.asking(&server.url(), &["--effort", "high"]).await?;
        assert_eq!(ran.code, Some(OK), "{refusals}: stderr: {}", ran.stderr);
        assert_eq!(ran.stdout, "Hello.\n", "{refusals}");
        let mut sent = vec![Some(4_096); refusals + 1];
        sent.push(Some(16_384));
        assert_eq!(
            budgets(&server)?,
            sent,
            "{refusals}: the question again, then the turn with the budget of `high`"
        );
        let rows: Vec<&str> = ran
            .stderr
            .lines()
            .filter(|line| line.starts_with("rate limited · retry "))
            .collect();
        assert_eq!(rows.len(), refusals, "each wait is a row: {}", ran.stderr);
        assert_eq!(
            rows.first().copied(),
            Some("rate limited · retry 1 of 6 in 0s")
        );
        assert_eq!(
            rig.kept_facts()?.len(),
            1,
            "{refusals}: what the last answer settled is kept"
        );
    }
    Ok(())
}

#[tokio::test]
async fn an_effort_of_the_engines_entry_is_asked_about_again_as_the_flag_is() -> Res<()> {
    let rig = Rig::new()?;
    let server =
        FakeServer::start([limited_now(), Reply::text("ok"), Reply::text("Hello.")]).await?;
    let config = rig.tmp.path().join("c.json");
    let url = server.url();
    fs::write(
        &config,
        format!(r#"{{"engines":{{"e":{{"endpoint":"{url}","effort":"high"}}}}}}"#),
    )?;
    let config = config.display().to_string();
    let state = rig.state();
    let args = [
        "run",
        "--config",
        &config,
        "--engine",
        "e",
        "--state-dir",
        &state,
        "Hi.",
    ]
    .map(OsStr::new);
    let work = rig.work();
    let setup = Setup {
        dir: Some(&work),
        stdin: None,
    };
    let ran = tongs_with(DEADLINE, &args, &[ASKS], setup).await?;
    assert_eq!(ran.code, Some(OK), "stderr: {}", ran.stderr);
    assert_eq!(ran.stdout, "Hello.\n");
    assert_eq!(budgets(&server)?, [Some(4_096), Some(4_096), Some(16_384)]);
    assert!(
        ran.stderr.contains("rate limited · retry 1 of 6 in 0s"),
        "{}",
        ran.stderr
    );
    Ok(())
}

#[tokio::test]
async fn a_server_busy_to_every_budget_question_ends_a_start_with_an_effort_try_again_and_keeps_nothing()
-> Res<()> {
    let busy = || refusal(StatusCode::SERVICE_UNAVAILABLE, Some(Duration::ZERO));
    let far = || refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(61)));
    for (name, replies, asks, said) in [
        (
            "503",
            (0..8).map(|_| busy()).collect::<Vec<_>>(),
            6,
            "the server answered 503",
        ),
        (
            "a 429 that asks for more than a wait may take",
            vec![far(), Reply::text("never sent")],
            1,
            "the server answered 429",
        ),
    ] {
        let rig = Rig::new()?;
        let server = FakeServer::start(replies).await?;
        let began = Instant::now();
        let ran = rig.asking(&server.url(), &["--effort", "high"]).await?;
        assert_eq!(ran.code, Some(TRY_AGAIN), "{name}: {}", ran.stderr);
        assert!(began.elapsed() < Duration::from_secs(30), "{name}");
        assert_eq!(chats(&server).len(), asks, "{name}: no turn was sent");
        assert!(
            ran.stderr.contains("effort_unsettled: ")
                && ran.stderr.contains("`high`")
                && ran.stderr.contains(said)
                && ran.stderr.contains("`effort_field`")
                && !ran.stderr.contains("bad_value"),
            "{name}: the server's state is named, not a wrong word: {}",
            ran.stderr
        );
        assert_eq!(rig.kept_facts()?, Vec::<String>::new(), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn a_start_with_no_effort_asks_once_waits_for_nothing_and_leaves_the_question_out_of_timeout()
-> Res<()> {
    for (name, first, timeout, least, why) in [
        (
            "a 429 that asks for 6 s",
            refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(6))),
            "5",
            Duration::ZERO,
            "the server answered 429",
        ),
        (
            "a server silent for the question's whole 10 s",
            Reply::Stall(Answer::text("ok")),
            "8",
            Duration::from_secs(10),
            "no answer in 10 s",
        ),
    ] {
        let rig = Rig::new()?;
        let server = FakeServer::start([first, Reply::text("Hello.")]).await?;
        let began = Instant::now();
        let ran = rig.asking(&server.url(), &["--timeout", timeout]).await?;
        let took = began.elapsed();
        assert_eq!(ran.code, Some(OK), "{name}: stderr: {}", ran.stderr);
        assert_eq!(ran.stdout, "Hello.\n", "{name}");
        assert_eq!(budgets(&server)?, [Some(4_096), None], "{name}");
        assert!(
            took >= least && took < least + Duration::from_secs(5),
            "{name}: {took:?}"
        );
        assert!(
            ran.stderr.contains(&format!(
                "one probe asked for a budget via reasoning_budget and settled nothing ({why})"
            )) && !ran.stderr.contains("retry "),
            "{name}: {}",
            ran.stderr
        );
        assert_eq!(rig.kept_facts()?, Vec::<String>::new(), "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn a_spent_quota_met_by_the_budget_question_is_not_asked_again_and_is_not_called_busy()
-> Res<()> {
    for error in [
        ErrorObject::new("insufficient_quota", "You exceeded your current quota."),
        ErrorObject::new(
            "rate_limit_error",
            "Usage limit reached for the past 5 hours. Insufficient balance for extra usage. Resets at \
             2026-12-19 18:00:00.",
        )
        .with_code(ErrorCode::Text("1316".to_owned())),
    ] {
        let rig = Rig::new()?;
        let server = FakeServer::start([
            Reply::Error {
                status: StatusCode::TOO_MANY_REQUESTS,
                error,
                retry_after: Some(RetryAfter::from(Duration::ZERO)),
            },
            Reply::text("never sent"),
        ])
        .await?;
        let ran = rig.asking(&server.url(), &["--effort", "high"]).await?;
        assert_eq!(ran.code, Some(UNAVAILABLE), "stderr: {}", ran.stderr);
        assert_eq!(chats(&server).len(), 1, "asked once");
        assert!(
            ran.stderr.contains("the quota or balance is spent"),
            "{}",
            ran.stderr
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_400_to_the_budget_question_is_a_refusal_asked_once_kept_and_a_usage_error_for_an_effort()
-> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([
        refusal(StatusCode::BAD_REQUEST, Some(Duration::ZERO)),
        Reply::text("never sent"),
    ])
    .await?;
    for start in ["the first start", "the next, on the kept refusal"] {
        let ran = rig.asking(&server.url(), &["--effort", "high"]).await?;
        assert_eq!(ran.code, Some(USAGE), "{start}: {}", ran.stderr);
        assert!(
            ran.stderr
                .contains("the server refused a request that carried a thinking budget"),
            "{start}: {}",
            ran.stderr
        );
        assert_eq!(chats(&server).len(), 1, "{start}");
        let kept = rig.kept_facts()?;
        assert!(
            kept.len() == 1 && kept[0].contains("refused"),
            "{start}: {kept:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn with_an_effort_a_wait_timeout_cannot_hold_is_not_begun_and_a_silent_server_ends_81()
-> Res<()> {
    for (name, first, code, said) in [
        (
            "busy for longer than is left",
            refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(30))),
            TRY_AGAIN,
            ["effort_unsettled: ", "the server answered 429"],
        ),
        (
            "silent",
            Reply::Stall(Answer::text("ok")),
            TIMED_OUT,
            ["timed_out: ", "the run did not start"],
        ),
    ] {
        let rig = Rig::new()?;
        let server = FakeServer::start([first, Reply::text("never sent")]).await?;
        let began = Instant::now();
        let ran = rig
            .asking(&server.url(), &["--effort", "high", "--timeout", "3"])
            .await?;
        assert_eq!(ran.code, Some(code), "{name}: stderr: {}", ran.stderr);
        assert!(
            began.elapsed() < Duration::from_secs(9),
            "{name}: {:?}",
            began.elapsed()
        );
        assert_eq!(chats(&server).len(), 1, "{name}");
        assert!(
            said.iter().all(|said| ran.stderr.contains(said)),
            "{name}: {}",
            ran.stderr
        );
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_during_the_wait_of_a_budget_question_ends_the_start_at_once() -> Res<()> {
    let rig = Rig::new()?;
    let server = FakeServer::start([
        refusal(StatusCode::TOO_MANY_REQUESTS, Some(Duration::from_secs(30))),
        Reply::text("never sent"),
    ])
    .await?;
    let child = rig.spawn(&server.url(), &["--effort", "high", "--json"], ASKS)?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let until = Instant::now() + GONE;
    while chats(&server).is_empty() {
        assert!(Instant::now() < until, "the question never went");
        std::thread::sleep(Duration::from_millis(5));
    }
    let signalled = Instant::now();
    kill_process(tongs, Signal::TERM)?;
    let out = timeout(GONE, child.wait_with_output()).await??;
    assert_eq!(
        out.status.code(),
        Some(TERMINATED),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        signalled.elapsed() < Duration::from_secs(10),
        "{:?}",
        signalled.elapsed()
    );
    let result = objects(&String::from_utf8_lossy(&out.stdout))?
        .last()
        .cloned()
        .ok_or("no lines")?;
    assert_eq!(
        (&result["event"], &result["cause"]),
        (&json!("result"), &json!("signal")),
        "{result}"
    );
    Ok(())
}
