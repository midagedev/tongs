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
use tongs_fake::{Answer, FakeServer, Reply, ToolCallReply};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

const OK: i32 = 0;
const INCOMPLETE: i32 = 79;
const CHAT: &str = "/chat/completions";

struct Rig {
    tmp: Tmp,
}

impl Rig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        fs::create_dir(tmp.path().join("work"))?;
        for (name, text) in [("a.txt", "alpha\n"), ("b.txt", "beta\n")] {
            fs::write(tmp.path().join("work").join(name), text)?;
        }
        Ok(Self { tmp })
    }

    fn config(&self, url: &str, entry: &Value) -> Res<PathBuf> {
        let mut entry = entry.clone();
        entry["endpoint"] = json!(url);
        let path = self.tmp.path().join("config.json");
        fs::write(
            &path,
            json!({"engines": {"e": entry}, "default": "e"}).to_string(),
        )?;
        Ok(path)
    }

    async fn run(&self, config: &Path, flags: &[&str], prompt: &str) -> Res<Ran> {
        let state = self.tmp.path().join("state").display().to_string();
        let config = config.display().to_string();
        let mut words = vec!["run", "--state-dir", &state, "--config", &config];
        words.extend_from_slice(flags);
        words.push(prompt);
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

    fn journal(&self) -> Res<Vec<Value>> {
        let mut entries = Vec::new();
        for session in fs::read_dir(self.tmp.path().join("state").join("sessions"))? {
            let journal = session?.path().join("journal.jsonl");
            for line in fs::read_to_string(&journal)?.lines() {
                entries.push(serde_json::from_str(line)?);
            }
        }
        Ok(entries)
    }
}

fn budget_entry() -> Value {
    json!({"effort_field": "reasoning_budget"})
}

fn thought_of(tokens: usize) -> String {
    "weigh the next step. ".repeat((tokens * 4).div_ceil(21))
}

fn calling(thought: usize, id: &str, tool: &str, arguments: &Value) -> Reply {
    Reply::Answer(
        Answer::text("")
            .with_reasoning(thought_of(thought))
            .with_call(ToolCallReply::new(id, tool, arguments.to_string())),
    )
}

fn reads(thought: usize, id: &str, path: &str) -> Reply {
    calling(thought, id, "read", &json!({"path": path}))
}

fn chats(server: &FakeServer) -> Vec<Value> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.path.ends_with(CHAT))
        .filter_map(|request| serde_json::from_str(&request.body).ok())
        .collect()
}

fn budgets(server: &FakeServer) -> Vec<Option<i64>> {
    chats(server)
        .iter()
        .map(|body| body.get("reasoning_budget").and_then(Value::as_i64))
        .collect()
}

fn lifted(ran: &Ran) -> Res<Vec<Value>> {
    let mut found = Vec::new();
    for line in ran.stdout.lines() {
        let event: Value = serde_json::from_str(line)?;
        if event["event"] == "budget_lifted" {
            found.push(event);
        }
    }
    Ok(found)
}

fn recorded(rig: &Rig) -> Res<Vec<Option<i64>>> {
    Ok(rig
        .journal()?
        .iter()
        .filter(|entry| entry["kind"] == "assistant")
        .map(|entry| entry["request"]["fields"]["reasoning_budget"].as_i64())
        .collect())
}

#[tokio::test]
async fn a_thought_that_reached_the_budget_is_finished_by_one_request_with_no_cap_and_the_next_has_the_budget_again()
-> Res<()> {
    let server = FakeServer::start(vec![
        reads(4096, "c1", "a.txt"),
        reads(4096, "c2", "b.txt"),
        Reply::text("Done."),
    ])
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), &budget_entry())?;
    let ran = rig
        .run(&config, &["--mode", "all", "--json"], "look")
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        budgets(&server),
        [Some(4096), Some(-1), Some(4096)],
        "the request after a cut thought carries no cap, the one after it the budget"
    );
    assert_eq!(
        recorded(&rig)?,
        [Some(4096), Some(-1), Some(4096)],
        "the journal records the budget each request was sent with"
    );
    let lifted = lifted(&ran)?;
    assert_eq!(lifted.len(), 1, "one request was sent uncapped: {lifted:?}");
    let event = &lifted[0];
    assert_eq!(event["turn"], 2, "the second request is the uncapped one");
    assert_eq!(event["cap"], 4096, "the budget the cut thought met");
    let thought = event["thought"].as_u64().ok_or("no thought count")?;
    assert!(
        (3840..=4300).contains(&thought),
        "the thought counted about the budget's tokens: {event}"
    );
    Ok(())
}

#[tokio::test]
async fn an_explicit_effort_sets_the_budget_a_cut_thought_is_measured_against_and_returns_to()
-> Res<()> {
    let server = FakeServer::start(vec![
        reads(1024, "c1", "a.txt"),
        reads(1024, "c2", "b.txt"),
        Reply::text("Done."),
    ])
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), &budget_entry())?;
    let ran = rig
        .run(
            &config,
            &["--mode", "all", "--json", "--effort", "low"],
            "look",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        budgets(&server),
        [Some(1024), Some(-1), Some(1024)],
        "low is 1024 tokens for every request but the uncapped one"
    );
    assert_eq!(lifted(&ran)?.len(), 1, "one uncapped request");
    Ok(())
}

#[tokio::test]
async fn a_thought_short_of_the_budget_and_a_long_call_after_a_short_thought_leave_every_request_capped()
-> Res<()> {
    let write = json!({"path": "w.txt", "content": "line of the page\n".repeat(1250)});
    let server = FakeServer::start(vec![
        reads(1000, "c1", "a.txt"),
        calling(50, "c2", "write", &write),
        Reply::text("Done."),
    ])
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), &budget_entry())?;
    let ran = rig
        .run(&config, &["--mode", "all", "--json"], "write it")
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        budgets(&server),
        [Some(4096), Some(4096), Some(4096)],
        "a thought of 1,000 tokens did not meet 4,096, and a 20 KB call is not a thought"
    );
    assert!(
        lifted(&ran)?.is_empty(),
        "nothing was sent uncapped: {}",
        ran.stdout
    );
    Ok(())
}

#[tokio::test]
async fn an_engine_that_takes_a_named_level_is_not_sent_a_budget_after_a_long_thought() -> Res<()> {
    let server = FakeServer::start(vec![
        reads(4096, "c1", "a.txt"),
        reads(4096, "c2", "b.txt"),
        Reply::text("Done."),
    ])
    .await?;
    let rig = Rig::new()?;
    let entry = json!({"effort_field": "reasoning_effort", "effort_levels": ["low", "high"]});
    let config = rig.config(&server.url(), &entry)?;
    let ran = rig
        .run(
            &config,
            &["--mode", "all", "--json", "--effort", "high"],
            "look",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        budgets(&server),
        [None, None, None],
        "a named level has no budget to lift"
    );
    let bodies = chats(&server);
    let efforts: Vec<&str> = bodies
        .iter()
        .filter_map(|body| body["reasoning_effort"].as_str())
        .collect();
    assert_eq!(
        efforts,
        ["high", "high", "high"],
        "the level is the same on every request"
    );
    assert!(
        lifted(&ran)?.is_empty(),
        "no uncapped request: {}",
        ran.stdout
    );
    Ok(())
}

#[tokio::test]
async fn an_effort_with_no_cap_has_no_cut_thought_to_finish() -> Res<()> {
    let server = FakeServer::start(vec![
        reads(4096, "c1", "a.txt"),
        reads(4096, "c2", "b.txt"),
        Reply::text("Done."),
    ])
    .await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), &budget_entry())?;
    let ran = rig
        .run(
            &config,
            &["--mode", "all", "--json", "--effort", "max"],
            "look",
        )
        .await?;
    assert_eq!(ran.code, Some(OK), "{}", ran.stderr);
    assert_eq!(
        budgets(&server),
        [Some(-1), Some(-1), Some(-1)],
        "max is no cap on every request"
    );
    assert!(lifted(&ran)?.is_empty(), "nothing to lift: {}", ran.stdout);
    Ok(())
}

async fn repeated(command: &str) -> Res<(Ran, Vec<String>)> {
    let nothing = json!({"command": command});
    let replies: Vec<Reply> = (1..=4)
        .map(|n| {
            Reply::tool_call(ToolCallReply::new(
                format!("c{n}"),
                "shell",
                nothing.to_string(),
            ))
        })
        .collect();
    let server = FakeServer::start(replies).await?;
    let rig = Rig::new()?;
    let config = rig.config(&server.url(), &json!({}))?;
    let ran = rig.run(&config, &["--mode", "all", "--json"], "go").await?;
    let results = chats(&server)
        .iter()
        .filter_map(|body| {
            body["messages"]
                .as_array()?
                .iter()
                .rev()
                .find(|message| message["role"] == "tool")
                .and_then(|message| message["content"].as_str().map(str::to_owned))
        })
        .collect();
    Ok((ran, results))
}

#[tokio::test]
async fn a_repeated_command_that_does_nothing_is_told_to_act_on_the_plan_it_has() -> Res<()> {
    for command in ["true", ":", "  true "] {
        let (ran, results) = repeated(command).await?;
        assert_eq!(
            ran.code,
            Some(INCOMPLETE),
            "{command:?} ends the run at the repeat limit: {}",
            ran.stderr
        );
        let blocked = results.get(2).ok_or("no request carries the block")?;
        assert!(
            blocked.contains("repeat_blocked") || blocked.contains("was not run again"),
            "{command:?}: the third call is the one the rule answers: {blocked}"
        );
        assert!(
            blocked.contains("act on the plan you already have"),
            "{command:?}: the model is told what to do instead: {blocked}"
        );
        assert!(
            !blocked.contains("use the result you have"),
            "{command:?}: the advice for a call that gave a result does not fit: {blocked}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_repeated_command_that_does_something_keeps_the_text_it_had() -> Res<()> {
    let (ran, results) = repeated("echo ready").await?;
    assert_eq!(
        ran.code,
        Some(INCOMPLETE),
        "the limit trips where it did: {}",
        ran.stderr
    );
    let blocked = results.get(2).ok_or("no request carries the block")?;
    assert!(
        blocked.contains("use the result you have or change the call"),
        "{blocked}"
    );
    assert!(
        !blocked.contains("act on the plan you already have"),
        "{blocked}"
    );
    Ok(())
}
