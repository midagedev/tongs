#![cfg(test)]

use std::ffi::OsStr;
use std::fs;
#[cfg(unix)]
use std::io::{BufRead as _, BufReader};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::process::{Child as StdChild, Command as StdCommand, Stdio};
use std::sync::Arc;

#[cfg(unix)]
use rustix::process::{Pid, Signal, kill_process};
use serde_json::{Value, json};
#[cfg(unix)]
use tokio::sync::oneshot;
use tongs_core::clock::{Clock as _, SystemClock};
use tongs_core::engine::openai::{Endpoint, OpenAi, OpenAiConfig};
use tongs_core::engine::{CancellationToken, Engine as _};
use tongs_core::entry::{Entry, EntryBody, Folder, HeadName, HeaderEntry, Origin, UserEntry, Why};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{Ids as _, RandomIds};
use tongs_core::image::{CheckedImage, ImageLimits};
use tongs_core::journal::Journal;
use tongs_core::run::{Harness, HarnessConfig, SessionSpec, Stop, Toolset, UserInput};
use tongs_core::store::{BlobStore, DirStore, Durability, Holder, Store};
use tongs_core::tools::{AllowAll, LocalExecutor, SchemaSubset, ShellConfig, ShellEnv, Toolbox};
use tongs_core::wire::WireProfile;
use tongs_core::workfolder::WorkFolder;
use tongs_fake::{
    Answer, CountsMode, Echo, FakeServer, Finish, ImageInput, Profile, RecordedRequest, Reply,
    ReuseModel, StatusCode, Tokens, ToolCallReply,
};

use super::common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};
use super::m0_fixture::CHAT;

const OK: i32 = 0;

fn verdict_name(value: &Value) -> Option<String> {
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_object().and_then(|map| map.keys().next().cloned()))
}

fn first_diff_byte(left: &[u8], right: &[u8]) -> Option<usize> {
    left.iter()
        .zip(right.iter())
        .position(|(a, b)| a != b)
        .or_else(|| (left.len() != right.len()).then_some(left.len().min(right.len())))
}

fn assert_http_prefix_extends(prev: &str, next: &str, label: &str) {
    let prefix = prev
        .strip_suffix("]}")
        .unwrap_or_else(|| panic!("{label}: previous body did not end with `]}}`: {prev}"));
    assert!(
        next.starts_with(prefix),
        "{label}: request broke byte-for-byte prefix extension at byte {:?}\nprev: {prev}\nnext: {next}",
        first_diff_byte(prefix.as_bytes(), next.as_bytes())
    );
    let tail = &next[prefix.len()..];
    assert!(
        tail.starts_with(',') || tail == "]}",
        "{label}: expected `,` or `]}}` immediately after previous messages, got: {tail}"
    );
}

fn assert_all_requests_extend(chats: &[RecordedRequest], label: &str) {
    assert!(
        chats.len() >= 2,
        "{label}: expected at least 2 chat requests, got {}",
        chats.len()
    );
    for (index, pair) in chats.windows(2).enumerate() {
        let [prev, next] = pair else { continue };
        assert_http_prefix_extends(
            &prev.body,
            &next.body,
            &format!("{label} (request {} -> {})", index + 1, index + 2),
        );
    }
}

fn chat_requests(server: &FakeServer) -> Vec<RecordedRequest> {
    server
        .requests()
        .into_iter()
        .filter(|request| request.method == "POST" && request.path == CHAT)
        .collect()
}

fn events_of(stdout: &str) -> Res<Vec<Value>> {
    stdout
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str::<Value>(line).map_err(Into::into))
        .collect()
}

fn verdicts_of(stdout: &str) -> Res<Vec<String>> {
    let events = events_of(stdout)?;
    Ok(events
        .into_iter()
        .filter(|event| event["event"] == "turn_ended")
        .filter_map(|event| verdict_name(&event["verdict"]))
        .collect())
}

fn read_call(id: &str, path: &str) -> ToolCallReply {
    ToolCallReply::new(id, "read", json!({"path": path}).to_string())
}

fn fixture_image() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/images/px_red_8x6.png")
}

struct CliRig {
    tmp: Tmp,
}

impl CliRig {
    fn new() -> Res<Self> {
        let tmp = Tmp::new()?;
        let work = tmp.path().join("work");
        fs::create_dir_all(&work)?;
        fs::write(work.join("a.txt"), "alpha line\n")?;
        fs::write(work.join("b.txt"), "beta line\n")?;
        Ok(Self { tmp })
    }

    fn work(&self) -> PathBuf {
        self.tmp.path().join("work")
    }

    fn state(&self) -> PathBuf {
        self.tmp.path().join("state")
    }

    fn write_config(&self, name: &str, value: &Value) -> Res<PathBuf> {
        let path = self.tmp.path().join(name);
        fs::write(&path, value.to_string())?;
        Ok(path)
    }

    async fn run(
        &self,
        config: &Path,
        flags: &[&str],
        vars: &[(&str, &str)],
        prompt: &str,
    ) -> Res<Ran> {
        let state = self.state().display().to_string();
        let config_s = config.display().to_string();
        let mut words = vec!["run", "--state-dir", &state, "--config", &config_s];
        words.extend_from_slice(flags);
        words.push(prompt);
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

    async fn run_endpoint(
        &self,
        url: &str,
        flags: &[&str],
        vars: &[(&str, &str)],
        prompt: &str,
    ) -> Res<Ran> {
        let state = self.state().display().to_string();
        let mut words = vec!["run", "--endpoint", url, "--state-dir", &state];
        words.extend_from_slice(flags);
        words.push(prompt);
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
}

async fn live_append_fake(replies: Vec<Reply>) -> Res<FakeServer> {
    Ok(FakeServer::builder(Profile::Bloomery)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .echo(Echo::default())
        .replies(replies)
        .start()
        .await?)
}

fn reasoning_config(url: &str, reasoning: &str) -> Value {
    json!({
        "default": "e",
        "engines": {
            "e": {
                "endpoint": url,
                "reuse": "live-append:1",
                "reasoning": reasoning
            }
        }
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn reasoning_send_rule_across_shapes_length_cut_and_c_reopen_preserves_request_prefix()
-> Res<()> {
    let rig = CliRig::new()?;
    let send_server = live_append_fake(vec![
        Reply::Answer(
            Answer::tool_call(read_call("c1", "a.txt")).with_reasoning("think before read"),
        ),
        Reply::Answer(
            Answer::text("checking more")
                .with_reasoning("think with text and tool")
                .with_call(read_call("c2", "b.txt")),
        ),
        Reply::Answer(Answer::text("done reading").with_reasoning("think final answer")),
        Reply::text("<think>inline thought</think>inline answer"),
        Reply::Answer(
            Answer::default()
                .with_reasoning("length cut thought")
                .with_finish(Finish::Length),
        ),
        Reply::text("continued after length"),
        Reply::text("reopened after length"),
    ])
    .await?;
    let cfg_send = rig.write_config("send.json", &reasoning_config(&send_server.url(), "send"))?;
    let cfg_drop = rig.write_config("drop.json", &reasoning_config(&send_server.url(), "drop"))?;

    let turn1 = rig.run(&cfg_send, &["--json"], &[], "first").await?;
    assert_eq!(turn1.code, Some(OK), "send turn1 failed: {}", turn1.stderr);
    let turn2 = rig.run(&cfg_drop, &["-c", "--json"], &[], "second").await?;
    assert_eq!(turn2.code, Some(OK), "send turn2 failed: {}", turn2.stderr);
    let turn3 = rig.run(&cfg_drop, &["-c", "--json"], &[], "third").await?;
    assert_eq!(
        turn3.code,
        Some(OK),
        "length cut turn3 continues cleanly: {}",
        turn3.stderr
    );
    let turn4 = rig.run(&cfg_drop, &["-c", "--json"], &[], "fourth").await?;
    assert_eq!(turn4.code, Some(OK), "send turn4 failed: {}", turn4.stderr);

    let sent = chat_requests(&send_server);
    assert_eq!(sent.len(), 7, "expected 7 requests in send flow");
    assert_all_requests_extend(&sent, "reasoning send + flip to drop on -c");
    assert!(
        sent[1]
            .body
            .contains(r#""reasoning_content":"think before read""#),
        "request 2 must replay reasoning alongside tool call: {}",
        sent[1].body
    );
    assert!(
        sent[2]
            .body
            .contains(r#""reasoning_content":"think with text and tool""#)
            && sent[2].body.contains(r#""content":"checking more""#),
        "request 3 must replay reasoning + text + tool call: {}",
        sent[2].body
    );
    assert!(
        sent[3]
            .body
            .contains(r#""reasoning_content":"think final answer""#),
        "header freezes Send across -c even when config flipped to drop: {}",
        sent[3].body
    );
    assert!(
        sent[4]
            .body
            .contains("<think>inline thought</think>inline answer"),
        "inline <think> replays verbatim in content: {}",
        sent[4].body
    );
    assert!(
        sent[5]
            .body
            .contains(r#""reasoning_content":"length cut thought""#)
            && sent[6]
                .body
                .contains(r#""reasoning_content":"length cut thought""#),
        "reasoning-only Finish::Length turn replays cleanly across continuation and -c: {}",
        sent[5].body
    );
    let mut verdicts = verdicts_of(&turn1.stdout)?;
    verdicts.extend(verdicts_of(&turn2.stdout)?);
    verdicts.extend(verdicts_of(&turn3.stdout)?);
    verdicts.extend(verdicts_of(&turn4.stdout)?);
    assert_eq!(verdicts.len(), 7, "seven turn verdicts expected");
    assert!(
        verdicts[1..].iter().all(|v| v == "met"),
        "every turn after the first must meet live-append:1: {verdicts:?}"
    );
    send_server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reasoning_drop_rule_across_inline_think_and_c_reopen_preserves_request_prefix() -> Res<()>
{
    let drop_rig = CliRig::new()?;
    let drop_server = live_append_fake(vec![
        Reply::Answer(Answer::tool_call(read_call("d1", "a.txt")).with_reasoning("hidden step")),
        Reply::Answer(
            Answer::text("<think>inline kept</think>answer").with_reasoning("hidden final"),
        ),
        Reply::text("after drop reopen"),
    ])
    .await?;
    let d_drop =
        drop_rig.write_config("d-drop.json", &reasoning_config(&drop_server.url(), "drop"))?;
    let d_send =
        drop_rig.write_config("d-send.json", &reasoning_config(&drop_server.url(), "send"))?;
    let dt1 = drop_rig.run(&d_drop, &["--json"], &[], "drop one").await?;
    assert_eq!(dt1.code, Some(OK), "drop turn1 failed: {}", dt1.stderr);
    let dt2 = drop_rig
        .run(&d_send, &["-c", "--json"], &[], "drop two")
        .await?;
    assert_eq!(dt2.code, Some(OK), "drop turn2 failed: {}", dt2.stderr);

    let dropped = chat_requests(&drop_server);
    assert_eq!(dropped.len(), 3, "expected 3 requests in drop flow");
    assert_all_requests_extend(&dropped, "reasoning drop + flip to send on -c");
    assert!(
        dropped
            .iter()
            .all(|req| !req.body.contains("reasoning_content")
                && !req.body.contains("hidden step")
                && !req.body.contains("hidden final")),
        "header freezes Drop across -c and never replays reasoning_content"
    );
    assert!(
        dropped[2].body.contains("<think>inline kept</think>answer"),
        "inline <think> stays verbatim under Drop: {}",
        dropped[2].body
    );
    drop_server.shutdown().await?;
    Ok(())
}

#[cfg(unix)]
fn write_executable(path: &Path, body: &str) -> Res<String> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))?;
    Ok(path.display().to_string())
}

#[cfg(unix)]
fn write_skill(root: &Path, name: &str, desc: &str) -> Res<()> {
    let dir = root.join(name);
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {name}\ndescription: {desc}\n---\nSkill {name} instructions.\n"),
    )?;
    Ok(())
}

#[cfg(unix)]
fn fake_mcp_path() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/mcp/fake-server.sh")
        .display()
        .to_string()
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn system_place_skills_memory_and_tools_stay_byte_identical_across_mutations_and_reopen()
-> Res<()> {
    let rig = CliRig::new()?;
    let work = rig.work();
    fs::write(work.join("AGENTS.md"), "initial project rules\n")?;
    fs::create_dir_all(work.join(".git"))?;
    fs::write(work.join(".git/HEAD"), "ref: refs/heads/main\n")?;
    write_skill(&work.join(".tongs/skills"), "alpha", "Alpha skill.")?;
    write_skill(&work.join(".tongs/skills"), "beta", "Beta skill.")?;
    fs::create_dir_all(rig.state().join("memory"))?;
    fs::write(
        rig.state().join("memory/user.md"),
        "- 2026-12-01 seeded user note\n",
    )?;

    let mcp = fake_mcp_path();
    let log_a = rig.tmp.path().join("alpha.log").display().to_string();
    let log_b = rig.tmp.path().join("beta.log").display().to_string();
    let log_g = rig.tmp.path().join("gamma.log").display().to_string();

    let server = live_append_fake(vec![
        Reply::tool_call(ToolCallReply::new(
            "m1",
            "remember",
            json!({"text": "mid-session fact", "scope": "user"}).to_string(),
        )),
        Reply::tool_call(read_call("r1", "a.txt")),
        Reply::text("turn one complete"),
        Reply::tool_call(ToolCallReply::new(
            "m2",
            "forget",
            json!({"text": "mid-session fact", "scope": "user"}).to_string(),
        )),
        Reply::text("turn two complete"),
    ])
    .await?;

    let cfg1 = rig.write_config(
        "cfg1.json",
        &json!({
            "default": "e",
            "engines": {"e": {"endpoint": server.url(), "reuse": "live-append:1"}},
            "mcpServers": {
                "beta_srv": {"command": "/bin/sh", "args": [&mcp, &log_b]},
                "alpha_srv": {"command": "/bin/sh", "args": [&mcp, &log_a]}
            }
        }),
    )?;
    let t1 = rig
        .run(&cfg1, &["--mode", "all", "--json"], &[], "first turn")
        .await?;
    assert_eq!(t1.code, Some(OK), "turn 1 failed: {}", t1.stderr);

    fs::write(work.join("AGENTS.md"), "MUTATED project rules\n")?;
    fs::write(work.join("a.txt"), "changed file content\n")?;
    fs::write(work.join("z_new.txt"), "brand new file\n")?;
    fs::write(work.join(".git/HEAD"), "ref: refs/heads/mutated\n")?;
    write_skill(&work.join(".tongs/skills"), "gamma", "Gamma skill.")?;
    fs::write(
        rig.state().join("memory/user.md"),
        "- 2026-12-01 seeded user note\n- 2026-12-14 external edit\n",
    )?;

    let cfg2 = rig.write_config(
        "cfg2.json",
        &json!({
            "default": "e",
            "engines": {"e": {"endpoint": server.url(), "reuse": "live-append:1"}},
            "mcpServers": {
                "gamma_srv": {"command": "/bin/sh", "args": [&mcp, &log_g]},
                "beta_srv": {"command": "/bin/sh", "args": [&mcp, &log_b]}
            }
        }),
    )?;
    let t2 = rig
        .run(
            &cfg2,
            &["--mode", "all", "-c", "--json"],
            &[],
            "second turn",
        )
        .await?;
    assert_eq!(t2.code, Some(OK), "turn 2 failed: {}", t2.stderr);

    let sent = chat_requests(&server);
    assert_eq!(sent.len(), 5, "expected 5 chat requests across both runs");
    assert_all_requests_extend(&sent, "frozen system/place/skills/memory/tools across -c");
    assert!(
        sent[0].body.contains("initial project rules")
            && sent[0].body.contains("seeded user note")
            && sent[0].body.contains("alpha_srv__")
            && sent[0].body.contains("beta_srv__"),
        "request 1 must include AGENTS.md, user memory, and both MCP servers"
    );
    assert!(
        !sent[3].body.contains("MUTATED project rules")
            && !sent[3].body.contains("Gamma skill")
            && !sent[3].body.contains("external edit")
            && !sent[3].body.contains("gamma_srv__"),
        "reopened request must keep frozen header instead of disk mutations: {}",
        sent[3].body
    );
    server.shutdown().await?;
    Ok(())
}

#[cfg(unix)]
struct KillOnDrop(Option<StdChild>);

#[cfg(unix)]
impl Drop for KillOnDrop {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            // WHY: best-effort cleanup when a test exits early before reaping the child.
            child.kill().ok();
            child.wait().ok();
        }
    }
}

#[cfg(unix)]
async fn cancel_after_partial_text(
    rig: &CliRig,
    url: &str,
    cfg: &Path,
    expected_prefix: &str,
) -> Res<()> {
    let mut cmd = StdCommand::new(super::common::binary());
    cmd.args([
        "run",
        "--endpoint",
        url,
        "--state-dir",
        &rig.state().display().to_string(),
        "--config",
        &cfg.display().to_string(),
        "--json",
        "first question",
    ])
    .current_dir(rig.work())
    .env("TONGS_ASK_BUDGET", "off")
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null());
    let mut child = KillOnDrop(Some(cmd.spawn()?));
    let raw_id = child.0.as_ref().ok_or("missing spawned child")?.id();
    let pid = Pid::from_raw(i32::try_from(raw_id)?).ok_or("invalid child pid")?;
    let stdout = child
        .0
        .as_mut()
        .ok_or("missing spawned child")?
        .stdout
        .take()
        .ok_or("missing child stdout")?;
    let (seen_tx, seen_rx) = oneshot::channel::<()>();
    let target = expected_prefix.to_owned();
    let reader = std::thread::spawn(move || {
        let mut seen = Some(seen_tx);
        let mut streamed = String::new();
        let mut out = String::new();
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(event) = serde_json::from_str::<Value>(&line)
                && event["event"] == "text_delta"
                && let Some(piece) = event["text"].as_str()
            {
                streamed.push_str(piece);
                if streamed.contains(&target)
                    && let Some(tx) = seen.take()
                {
                    tx.send(()).ok();
                }
            }
            out.push_str(&line);
            out.push('\n');
        }
        out
    });

    tokio::time::timeout(DEADLINE, seen_rx)
        .await
        .map_err(|_| "timed out waiting for streamed partial text")?
        .map_err(|_| "stdout reader ended before streamed partial text arrived")?;
    kill_process(pid, Signal::TERM)?;
    let mut running = child.0.take().ok_or("missing running child")?;
    let Ok(waited) = tokio::time::timeout(
        DEADLINE,
        tokio::task::spawn_blocking(move || running.wait()),
    )
    .await
    else {
        // WHY: force-kill the child if SIGTERM did not terminate it within DEADLINE.
        kill_process(pid, Signal::KILL).ok();
        return Err("timed out waiting for child after SIGTERM".into());
    };
    let status = waited??;
    let first_stdout =
        tokio::time::timeout(DEADLINE, tokio::task::spawn_blocking(move || reader.join()))
            .await
            .map_err(|_| "timed out joining stdout reader")??
            .map_err(|_| "stdout reader panicked")?;
    assert_eq!(
        status.code(),
        Some(143),
        "SIGTERM must exit 143; stdout={first_stdout}"
    );
    Ok(())
}

#[cfg(unix)]
async fn run_cancelled_partial_then_reopen_with_session_start_hook() -> Res<()> {
    let rig = CliRig::new()?;
    let start_hook = write_executable(
        &rig.tmp.path().join("reopen-start.sh"),
        "#!/bin/sh\nprintf 'reopen-hook-context\\n'\n",
    )?;
    let cfg = rig.write_config(
        "cancel-hook.json",
        &json!({
            "hooks": {
                "session_start": [{"name": "reopen-ctx", "command": [&start_hook]}]
            }
        }),
    )?;

    let server = live_append_fake(vec![
        Reply::stall(
            Answer::text("partial answer streamed before cancel")
                .with_reasoning("partial thought before cancel"),
        ),
        Reply::text("continued after cancel"),
    ])
    .await?;

    cancel_after_partial_text(&rig, &server.url(), &cfg, "partial answer").await?;

    let second = rig
        .run_endpoint(
            &server.url(),
            &["--config", &cfg.display().to_string(), "-c", "--json"],
            &[],
            "second question",
        )
        .await?;
    assert_eq!(second.code, Some(OK), "reopen failed: {}", second.stderr);

    let sent = chat_requests(&server);
    assert_eq!(sent.len(), 2, "cancelled run + reopened run");
    assert_http_prefix_extends(
        &sent[0].body,
        &sent[1].body,
        "cancelled partial + SessionStart(Continue) hook on -c",
    );
    let body0: Value = serde_json::from_str(&sent[0].body)?;
    let body1: Value = serde_json::from_str(&sent[1].body)?;
    assert_eq!(
        body0["messages"][1], body1["messages"][1],
        "messages[1] must stay unchanged instead of coalescing the SessionStart hook"
    );
    assert_eq!(
        body1["messages"][2]["role"], "assistant",
        "CutEntry must close the partial turn as messages[2]: {}",
        body1["messages"]
    );
    assert!(
        body1["messages"][2]["content"]
            .as_str()
            .is_some_and(|text| text.contains("partial answer")),
        "CutEntry must retain the streamed partial text: {}",
        body1["messages"][2]
    );
    assert_eq!(
        body1["messages"][3]["role"], "user",
        "reopened hook and second prompt start messages[3]"
    );
    let user2 = body1["messages"][3]["content"]
        .as_str()
        .ok_or("messages[3] content must be string")?;
    assert!(
        user2.contains("reopen-hook-context") && user2.contains("second question"),
        "messages[3] must contain SessionStart(Continue) addition and second prompt: {user2}"
    );
    server.shutdown().await?;
    Ok(())
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn hooks_and_session_start_after_cancelled_partial_preserve_prefix_and_cut_entry() -> Res<()>
{
    let rig = CliRig::new()?;
    let start_h = write_executable(
        &rig.tmp.path().join("start.sh"),
        "#!/bin/sh\nprintf 'start-ctx\\n'\n",
    )?;
    let prompt_h = write_executable(
        &rig.tmp.path().join("prompt.sh"),
        "#!/bin/sh\nprintf 'prompt-ctx\\n'\n",
    )?;
    let pre_h = write_executable(
        &rig.tmp.path().join("pre.sh"),
        "#!/bin/sh\nprintf '{\"arguments\":{\"path\":\"a.txt\"}}'\n",
    )?;
    let post_h = write_executable(
        &rig.tmp.path().join("post.sh"),
        "#!/bin/sh\nprintf '{\"additionalContext\":\"post-ctx\"}'\n",
    )?;
    let stop_flag = rig.tmp.path().join("stopped.once");
    let stop_h = write_executable(
        &rig.tmp.path().join("stop.sh"),
        &format!(
            "#!/bin/sh\nif [ ! -f '{}' ]; then touch '{}'; printf '{{\"decision\":\"block\",\"reason\":\"verify once\"}}'; fi\n",
            stop_flag.display(),
            stop_flag.display()
        ),
    )?;
    let cfg = rig.write_config(
        "hooks.json",
        &json!({
            "hooks": {
                "session_start": [{"name": "s", "command": [&start_h]}],
                "user_prompt": [{"name": "p", "command": [&prompt_h]}],
                "pre_tool": [{"name": "rw", "matcher": "read", "command": [&pre_h]}],
                "post_tool": [{"name": "pt", "matcher": "read", "command": [&post_h]}],
                "stop": [{"name": "st", "command": [&stop_h]}]
            }
        }),
    )?;

    let server = live_append_fake(vec![
        Reply::tool_call(read_call("h1", "wrong.txt")),
        Reply::text("almost done"),
        Reply::text("all done"),
        Reply::text("followed up"),
    ])
    .await?;
    let cfg_s = cfg.display().to_string();
    let t1 = rig
        .run_endpoint(&server.url(), &["--config", &cfg_s, "--json"], &[], "do it")
        .await?;
    assert_eq!(t1.code, Some(OK), "hook turn 1 failed: {}", t1.stderr);
    let t2 = rig
        .run_endpoint(
            &server.url(),
            &["--config", &cfg_s, "-c", "--json"],
            &[],
            "follow up",
        )
        .await?;
    assert_eq!(t2.code, Some(OK), "hook turn 2 failed: {}", t2.stderr);
    let sent = chat_requests(&server);
    assert_eq!(sent.len(), 4, "read + stop-continue + final + reopen");
    assert_all_requests_extend(&sent, "full hook lifecycle across turns and -c");
    assert!(
        sent[1].body.contains("alpha line") && sent[1].body.contains("post-ctx"),
        "pre_tool rewrite and post_tool feedback must reach the model"
    );
    server.shutdown().await?;

    run_cancelled_partial_then_reopen_with_session_start_hook().await
}

#[tokio::test(flavor = "multi_thread")]
async fn tool_output_images_stay_byte_identical_across_turns_and_c_reopen() -> Res<()> {
    let rig = CliRig::new()?;
    let png_bytes = fs::read(fixture_image())?;
    fs::write(rig.work().join("shot.png"), &png_bytes)?;

    let server = FakeServer::builder(Profile::Bloomery)
        .images(ImageInput::Read)
        .reuse(ReuseModel::LiveAppend {
            slack: Tokens::new(1),
        })
        .counts(CountsMode::UsageAndTimings)
        .echo(Echo::default())
        .replies([
            Reply::tool_call(read_call("img1", "shot.png")),
            Reply::text("red 8x6 square"),
            Reply::tool_call(read_call("r2", "a.txt")),
            Reply::text("both checked"),
        ])
        .start()
        .await?;
    let cfg = rig.write_config(
        "vision.json",
        &json!({
            "default": "v",
            "engines": {
                "v": {
                    "endpoint": server.url(),
                    "vision": true,
                    "reuse": "live-append:1"
                }
            }
        }),
    )?;
    let t1 = rig.run(&cfg, &["--json"], &[], "inspect shot.png").await?;
    assert_eq!(t1.code, Some(OK), "image turn 1 failed: {}", t1.stderr);
    let t2 = rig.run(&cfg, &["-c", "--json"], &[], "read a.txt").await?;
    assert_eq!(t2.code, Some(OK), "image turn 2 failed: {}", t2.stderr);

    let sent = chat_requests(&server);
    assert_eq!(sent.len(), 4, "4 requests across image read and -c");
    assert_all_requests_extend(&sent, "tool-output image across turns and -c");
    assert!(
        sent[1].body.contains("data:image/png;base64,iVBORw0KGgo")
            && sent[2].body.contains("data:image/png;base64,iVBORw0KGgo")
            && sent[3].body.contains("data:image/png;base64,iVBORw0KGgo"),
        "deterministic base64 image data URI must persist across turns and -c"
    );
    server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn user_attachment_images_stay_byte_identical_across_turns_and_c_reopen() -> Res<()> {
    let png_bytes = fs::read(fixture_image())?;
    let attach_rig = CliRig::new()?;
    let attach_server = FakeServer::builder(Profile::Bloomery)
        .images(ImageInput::Read)
        .replies([
            Reply::text("saw attachment"),
            Reply::text("second ok"),
            Reply::text("third after reopen"),
        ])
        .start()
        .await?;
    let sessions_dir = attach_rig.state().join("sessions");
    let store = Arc::new(DirStore::new(&sessions_dir, Holder::fixed(1)));
    let ids = RandomIds::new()?;
    let root = Entry {
        id: ids.entry(),
        parent: None,
        at: SystemClock.now(),
        body: EntryBody::Header(HeaderEntry {
            system: "see attached".to_owned(),
            tools: None,
            settings: None,
            wire: WireProfile::default(),
            why: Why::Start,
            folder: Folder::started_in(&WorkFolder::new([attach_rig.work()])?),
        }),
    };
    let mut journal = Journal::create(
        Arc::clone(&store) as Arc<dyn Store>,
        ids.session(),
        root.clone(),
    )
    .await?
    .with_blobs(Some(Arc::clone(&store) as Arc<dyn BlobStore>));
    let checked = CheckedImage::check(png_bytes, &ImageLimits::default())?;
    journal.put_image(&checked).await?;
    let image_ref = checked.image_ref();
    journal
        .append(
            Entry {
                id: ids.entry(),
                parent: Some(root.id),
                at: SystemClock.now(),
                body: EntryBody::User(UserEntry {
                    text: "attached shot".to_owned(),
                    origin: Origin::Attachment,
                    image: Some(image_ref),
                }),
            },
            Durability::Synced,
        )
        .await?;
    let session_id = journal.session().to_string();
    drop(journal);
    drop(store);

    let attach_cfg = attach_rig.write_config(
        "attach.json",
        &json!({
            "default": "v",
            "engines": {"v": {"endpoint": attach_server.url(), "vision": true}}
        }),
    )?;
    let a1 = attach_rig
        .run(
            &attach_cfg,
            &["--session", &session_id, "--json"],
            &[],
            "turn 1",
        )
        .await?;
    assert_eq!(a1.code, Some(OK), "attach turn 1 failed: {}", a1.stderr);
    let a2 = attach_rig
        .run(
            &attach_cfg,
            &["--session", &session_id, "--json"],
            &[],
            "turn 2",
        )
        .await?;
    assert_eq!(a2.code, Some(OK), "attach turn 2 failed: {}", a2.stderr);
    let a3 = attach_rig
        .run(&attach_cfg, &["-c", "--json"], &[], "turn 3")
        .await?;
    assert_eq!(a3.code, Some(OK), "attach turn 3 failed: {}", a3.stderr);

    let attach_sent = chat_requests(&attach_server);
    assert_eq!(attach_sent.len(), 3, "3 attachment requests expected");
    assert_all_requests_extend(&attach_sent, "user attachment image across turns and -c");
    assert!(
        attach_sent[0]
            .body
            .contains("data:image/png;base64,iVBORw0KGgo"),
        "attachment image must be present in every request"
    );
    attach_server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn reopen_sends_zero_requests_before_resumed_turn_even_without_budget_fact() -> Res<()> {
    let rig = CliRig::new()?;
    let server = live_append_fake(vec![Reply::text("first ok"), Reply::text("resumed ok")]).await?;
    let t1 = rig
        .run_endpoint(
            &server.url(),
            &["--reuse", "live-append:1", "--json"],
            &[("TONGS_ASK_BUDGET", "off")],
            "first turn",
        )
        .await?;
    assert_eq!(t1.code, Some(OK), "S1 failed: {}", t1.stderr);
    assert_eq!(
        chat_requests(&server).len(),
        1,
        "S1 with TONGS_ASK_BUDGET=off sends only the real turn"
    );

    let t2 = rig
        .run_endpoint(
            &server.url(),
            &["--reuse", "live-append:1", "-c", "--json"],
            &[("TONGS_ASK_BUDGET", "on")],
            "second turn",
        )
        .await?;
    assert_eq!(t2.code, Some(OK), "S2 reopen failed: {}", t2.stderr);
    let sent = chat_requests(&server);
    assert_eq!(
        sent.len(),
        2,
        "reopen with TONGS_ASK_BUDGET=on and no kept fact must send zero probe requests before the resumed turn"
    );
    assert_all_requests_extend(&sent, "reopen without saved budget fact");
    assert_eq!(
        verdicts_of(&t2.stdout)?,
        ["met"],
        "single-slot KV stays warm on reopen when no pre-probe evicts it"
    );
    server.shutdown().await?;

    let retry_rig = CliRig::new()?;
    let retry_server = live_append_fake(vec![
        Reply::error(StatusCode::SERVICE_UNAVAILABLE, "busy"),
        Reply::text("s1 after 503 probe"),
        Reply::text("s2 resumed directly"),
    ])
    .await?;
    let r1 = retry_rig
        .run_endpoint(
            &retry_server.url(),
            &["--reuse", "live-append:1", "--json"],
            &[("TONGS_ASK_BUDGET", "on")],
            "first",
        )
        .await?;
    assert_eq!(
        r1.code,
        Some(OK),
        "S1 after 503 probe failed: {}",
        r1.stderr
    );
    assert_eq!(
        chat_requests(&retry_server).len(),
        2,
        "S1 sent the 503 probe plus the first turn"
    );
    let r2 = retry_rig
        .run_endpoint(
            &retry_server.url(),
            &["--reuse", "live-append:1", "-c", "--json"],
            &[("TONGS_ASK_BUDGET", "on")],
            "second",
        )
        .await?;
    assert_eq!(r2.code, Some(OK), "S2 reopen failed: {}", r2.stderr);
    let retry_sent = chat_requests(&retry_server);
    assert_eq!(
        retry_sent.len(),
        3,
        "reopen after unsettled S1 probe must send zero requests before the resumed turn"
    );
    assert_http_prefix_extends(
        &retry_sent[1].body,
        &retry_sent[2].body,
        "reopen after unsettled S1 probe",
    );
    retry_server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn strata_budget_field_and_reasoning_preserve_prefix_across_reopens() -> Res<()> {
    let strata_rig = CliRig::new()?;
    let strata_server = live_append_fake(vec![
        Reply::Answer(Answer::tool_call(read_call("s1", "a.txt")).with_reasoning("strata think 1")),
        Reply::Answer(Answer::text("strata answer 1").with_reasoning("strata think 2")),
        Reply::Answer(Answer::text("strata answer 2").with_reasoning("strata think 3")),
        Reply::Answer(Answer::text("strata answer 3").with_reasoning("strata think 4")),
    ])
    .await?;
    let strata_cfg = strata_rig.write_config(
        "strata.json",
        &json!({
            "default": "strata",
            "engines": {
                "strata": {
                    "endpoint": strata_server.url(),
                    "reuse": "live-append:1",
                    "budget_field": "reasoning_budget_tokens"
                }
            }
        }),
    )?;
    let on = [("TONGS_ASK_BUDGET", "on")];
    let st1 = strata_rig.run(&strata_cfg, &["--json"], &on, "s1").await?;
    assert_eq!(st1.code, Some(OK), "strata turn 1 failed: {}", st1.stderr);
    let st2 = strata_rig
        .run(&strata_cfg, &["-c", "--json"], &on, "s2")
        .await?;
    assert_eq!(st2.code, Some(OK), "strata turn 2 failed: {}", st2.stderr);
    let st3 = strata_rig
        .run(&strata_cfg, &["-c", "--json"], &on, "s3")
        .await?;
    assert_eq!(st3.code, Some(OK), "strata turn 3 failed: {}", st3.stderr);

    let strata_sent = chat_requests(&strata_server);
    assert_eq!(strata_sent.len(), 4, "4 requests, zero extra probes");
    assert_all_requests_extend(
        &strata_sent,
        "strata budget_field + reasoning across two -c runs",
    );
    assert!(
        strata_sent
            .iter()
            .all(|req| req.body.contains(r#""reasoning_budget_tokens":4096"#)),
        "every request must carry reasoning_budget_tokens:4096"
    );
    let mut sv = verdicts_of(&st1.stdout)?;
    sv.extend(verdicts_of(&st2.stdout)?);
    sv.extend(verdicts_of(&st3.stdout)?);
    assert!(
        sv[1..].iter().all(|v| v == "met"),
        "strata-shaped turns must keep live-append:1 across -c: {sv:?}"
    );
    strata_server.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn compaction_shed_and_branch_reload_over_http_preserve_request_prefix() -> Res<()> {
    let rig = CliRig::new()?;
    let server = live_append_fake(vec![
        Reply::Answer(Answer::tool_call(read_call("c1", "a.txt")).with_reasoning("read thought")),
        Reply::Answer(Answer::text("read alpha").with_reasoning("answer thought")),
        Reply::Answer(Answer::text("turn two answer").with_reasoning("second thought")),
        Reply::text(
            "Summary of earlier turns: read a.txt which contained alpha line, recorded the file observation cleanly, and answered the second turn without error.",
        ),
        Reply::text("branch follow-up"),
    ])
    .await?;

    let store = Arc::new(DirStore::new(
        rig.state().join("sessions"),
        Holder::fixed(1),
    ));
    let engine = OpenAi::connect(OpenAiConfig::new(Endpoint::parse(&server.url())?)).await?;
    let engine_id = engine.id().clone();
    let tools = Toolset::new(
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY)?,
        Arc::new(AllowAll),
        Arc::new(LocalExecutor::default()),
    )
    .shell(ShellConfig {
        env: ShellEnv::new(vec![("PATH", "/usr/bin:/bin")]),
        ..ShellConfig::default()
    });
    let config = HarnessConfig::new(
        Arc::clone(&store) as Arc<dyn Store>,
        Arc::new(RandomIds::new()?),
    )
    .engine(Arc::new(engine))
    .facts(
        engine_id,
        EngineFacts::from_flags(Some("live-append:1"), None)?,
    )
    .tools(tools);
    let harness = Harness::new(config)?;
    let session = harness
        .new_session(
            SessionSpec::new()
                .system("compact prefix check")
                .tools(["read"])
                .work(WorkFolder::new([rig.work()])?),
        )
        .await?;

    let end1 = session
        .prompt(UserInput::typed("turn one"), CancellationToken::new())
        .await?;
    assert_eq!(end1.stop, Stop::EndTurn, "turn 1 must end cleanly");
    let branch_at = end1.last.id;

    let end2 = session
        .prompt(UserInput::typed("turn two"), CancellationToken::new())
        .await?;
    assert_eq!(end2.stop, Stop::EndTurn, "turn 2 must end cleanly");

    let compacted = session.compact(None, CancellationToken::new()).await?;
    assert_eq!(compacted.stop, Stop::Compacted, "compaction must complete");

    session.branch(branch_at, HeadName::new("revisit")?).await?;
    let end3 = session
        .prompt(UserInput::typed("from branch"), CancellationToken::new())
        .await?;
    assert_eq!(end3.stop, Stop::EndTurn, "branched turn must end cleanly");

    let sent = chat_requests(&server);
    assert_eq!(
        sent.len(),
        5,
        "2 requests for turn1 + 1 for turn2 + 1 for compact + 1 for branch"
    );
    assert_http_prefix_extends(&sent[0].body, &sent[1].body, "turn1 tool loop");
    assert_http_prefix_extends(&sent[1].body, &sent[2].body, "turn1 -> turn2");
    assert_http_prefix_extends(
        &sent[1].body,
        &sent[4].body,
        "reloaded pre-compaction branch must extend request 2 byte-for-byte",
    );
    let req3_msgs = super::messages_of(&sent[2].body)?;
    let req5_msgs = super::messages_of(&sent[4].body)?;
    assert_eq!(
        req3_msgs[..5],
        req5_msgs[..5],
        "shed-and-reloaded prefix through assistant 1 must be byte-for-byte identical"
    );
    server.shutdown().await?;
    Ok(())
}
