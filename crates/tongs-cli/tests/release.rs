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
use tongs_fake::{
    Answer, FakeServer, Page, Profile, PropsRoute, RecordedRequest, Reply, StatusCode,
    ToolCallReply,
};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

const OK: i32 = 0;
const TIMED_OUT: i32 = 81;
const TERMINATED: i32 = 143;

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

    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }

    fn words(&self, url: &str, flags: &[&str], prompt: &str) -> Vec<String> {
        let state = self.tmp.path().join("state").display().to_string();
        let mut words: Vec<String> = ["run", "--endpoint", url, "--state-dir", &state, "--json"]
            .iter()
            .map(|word| (*word).to_owned())
            .collect();
        words.extend(flags.iter().map(|flag| (*flag).to_owned()));
        words.push(prompt.to_owned());
        words
    }

    async fn run(&self, url: &str, flags: &[&str], prompt: &str) -> Res<Ran> {
        let words = self.words(url, flags, prompt);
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

    fn spawn(&self, url: &str, prompt: &str, stdout: Stdio) -> Res<tokio::process::Child> {
        let mut command = Command::new(common::binary());
        command
            .args(self.words(url, &[], prompt))
            .env_remove("HOME")
            .env_remove("TONGS_ENDPOINT")
            .env_remove("TONGS_CONFIG")
            .env("TONGS_ASK_BUDGET", "off")
            .current_dir(self.work())
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        Ok(command.spawn()?)
    }
}

async fn releasing(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .replies(replies)
        .start()
        .await?)
}

fn chats(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with("/chat/completions"))
        .collect()
}

fn releases(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path == "/cache/release")
        .collect()
}

fn keys(server: &FakeServer) -> Res<Vec<Option<String>>> {
    chats(server)
        .iter()
        .map(|request| {
            let body: Value = serde_json::from_str(&request.body)?;
            Ok(body["cache_key"].as_str().map(str::to_owned))
        })
        .collect()
}

fn released_key(server: &FakeServer) -> Res<String> {
    let sent = releases(server);
    assert_eq!(sent.len(), 1, "one release, never asked again: {sent:?}");
    let body: Value = serde_json::from_str(&sent[0].body)?;
    assert_eq!(
        body.as_object().map(serde_json::Map::len),
        Some(1),
        "the key alone: {body}"
    );
    Ok(body["cache_key"].as_str().ok_or("a key")?.to_owned())
}

fn result(ran: &Ran) -> Res<Value> {
    let last = ran.stdout.lines().last().ok_or("no result line")?;
    Ok(serde_json::from_str(last)?)
}

fn session_of(ran: &Ran) -> Res<String> {
    let first = ran.stdout.lines().next().ok_or("no session line")?;
    let line: Value = serde_json::from_str(first)?;
    Ok(line["session"].as_str().ok_or("no session id")?.to_owned())
}

fn read_call() -> Reply {
    Reply::tool_call(ToolCallReply::new(
        "c1",
        "read",
        json!({"path": "a.txt"}).to_string(),
    ))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_on_a_server_that_declares_cache_release_keys_every_request_and_releases_the_key_at_its_end()
-> Res<()> {
    let rig = Rig::new()?;
    let server = releasing(vec![read_call(), Reply::text("alpha.")]).await?;
    let ran = rig.run(&server.url(), &[], "read a.txt").await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    let sent = keys(&server)?;
    assert_eq!(sent.len(), 2, "a call and an answer: {sent:?}");
    let key = sent[0].clone().ok_or("the first request carries a key")?;
    assert!(
        key.len() == 32
            && key
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
        "32 lowercase hex: {key}"
    );
    assert_eq!(sent[1].as_deref(), Some(key.as_str()), "one key a session");
    assert_eq!(released_key(&server)?, key, "the release names that key");
    let requests = server.requests();
    let last_chat = requests
        .iter()
        .rposition(|request| request.path.ends_with("/chat/completions"));
    let release = requests
        .iter()
        .position(|request| request.path == "/cache/release");
    assert!(release > last_chat, "after the last request: {requests:?}");
    let result = result(&ran)?;
    assert_eq!(
        result["released"],
        json!({"states": 2, "slots": 1, "host_bytes": 4096, "slot_positions": 64, "gave_back": null, "pending": 0}),
        "{result}"
    );
    assert_ne!(key, session_of(&ran)?, "the key is not the session id");

    let again = releasing(vec![Reply::text("back.")]).await?;
    let id = session_of(&ran)?;
    let reopened = rig
        .run(&again.url(), &["--session", &id], "and again")
        .await?;
    assert_eq!(reopened.code, Some(OK), "{}", reopened.stderr);
    assert_eq!(
        keys(&again)?,
        [Some(key.clone())],
        "a reopened session sends the key it had"
    );
    assert_eq!(released_key(&again)?, key);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_server_that_declares_no_cache_release_gets_no_key_and_no_release() -> Res<()> {
    for declared in [false, true] {
        let rig = Rig::new()?;
        let mut builder = FakeServer::builder(Profile::Bloomery);
        builder = if declared {
            builder.cache_release(0)
        } else {
            builder.props(PropsRoute::Silent)
        };
        let server = builder.replies([Reply::text("hi.")]).start().await?;
        let ran = rig.run(&server.url(), &[], "hello").await?;
        assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
        assert!(
            chats(&server)
                .iter()
                .all(|request| !request.body.contains("cache_key")),
            "version 0 declared: {declared}"
        );
        assert!(releases(&server).is_empty(), "never probed: {declared}");
        assert_eq!(result(&ran)?["released"], Value::Null);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_fails_or_times_out_still_releases_and_keeps_its_exit() -> Res<()> {
    let rig = Rig::new()?;
    let failing = releasing(vec![Reply::error(StatusCode::BAD_REQUEST, "no")]).await?;
    let ran = rig.run(&failing.url(), &[], "hello").await?;
    assert_ne!(ran.code, Some(OK), "the request is refused: {}", ran.stderr);
    let key = keys(&failing)?[0].clone().ok_or("a key")?;
    assert_eq!(released_key(&failing)?, key, "an error ends with a release");

    let stalled = releasing(vec![Reply::stall(Answer::text("never done"))]).await?;
    let ran = rig.run(&stalled.url(), &["--timeout", "1"], "talk").await?;
    assert_eq!(ran.code, Some(TIMED_OUT), "{}", ran.stderr);
    let key = keys(&stalled)?[0].clone().ok_or("a key")?;
    assert_eq!(
        released_key(&stalled)?,
        key,
        "a timeout ends with a release"
    );
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn sigterm_ends_a_run_with_a_release_after_the_request_is_cut() -> Res<()> {
    let rig = Rig::new()?;
    let server = releasing(vec![Reply::stall(Answer::text("a long answer"))]).await?;
    let child = rig.spawn(&server.url(), "talk", Stdio::piped())?;
    let tongs = Pid::from_raw(i32::try_from(child.id().ok_or("no pid")?)?).ok_or("a pid of 0")?;
    let until = Instant::now() + DEADLINE;
    while chats(&server)
        .iter()
        .all(|request| request.deltas_sent == 0)
    {
        assert!(
            Instant::now() < until,
            "the request never reached the server"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    kill_process(tongs, Signal::TERM)?;
    let out = timeout(DEADLINE, child.wait_with_output()).await??;
    assert_eq!(
        out.status.code(),
        Some(TERMINATED),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let key = keys(&server)?[0].clone().ok_or("a key")?;
    assert_eq!(released_key(&server)?, key, "a signal ends with a release");
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_release_that_hangs_or_is_refused_holds_the_exit_at_most_its_bound_and_says_nothing()
-> Res<()> {
    let rig = Rig::new()?;
    let held = FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .release_answer(Page::hold())
        .replies([Reply::text("hi.")])
        .start()
        .await?;
    let started = Instant::now();
    let ran = rig.run(&held.url(), &[], "hello").await?;
    let took = started.elapsed();
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(releases(&held).len(), 1, "asked once");
    assert!(took < Duration::from_secs(6), "bounded at 2 s: {took:?}");
    assert_eq!(result(&ran)?["released"], Value::Null);
    assert!(!ran.stderr.contains("cache_release"), "{}", ran.stderr);

    let refused = FakeServer::builder(Profile::Bloomery)
        .cache_release(1)
        .release_answer(Page::status(
            StatusCode::BAD_REQUEST,
            r#"{"error":{"message":"bad cache_key"}}"#,
        ))
        .replies([Reply::text("hi.")])
        .start()
        .await?;
    let ran = rig.run(&refused.url(), &[], "hello").await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(result(&ran)?["released"], Value::Null);
    assert!(!ran.stderr.contains("cache_release"), "{}", ran.stderr);
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_fails_after_its_session_is_open_still_releases_it() -> Res<()> {
    let rig = Rig::new()?;
    let server = releasing(vec![Reply::text("never read")]).await?;
    let (reader, writer) = std::io::pipe()?;
    drop(reader);
    let child = rig.spawn(&server.url(), "hello", Stdio::from(writer))?;
    let out = timeout(DEADLINE, child.wait_with_output()).await??;
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_ne!(
        out.status.code(),
        Some(OK),
        "standard output is closed: {stderr}"
    );
    let key = released_key(&server)?;
    assert_eq!(key.len(), 32, "the session's key: {stderr}");
    Ok(())
}
