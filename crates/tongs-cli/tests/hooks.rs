#![cfg(test)]
#![cfg(unix)]
//! Lifecycle hooks end to end through the real `tongs` binary against `tongs-fake`:
//! config validation and secret hiding, ignored repository-level hook files (`project_hooks_ignored`),
//! byte-identical requests when unused or disabled (`--no-hooks` / `"hooks": "off"`),
//! `user_prompt` blocking with zero journaled prompt entries, compatibility JSON/exit-2 protocol
//! (`pre_tool` deny & forced ask under `--mode all`, `post_tool` feedback, `stop` bound, `session_end`),
//! replay without re-running hooks, failure isolation (even under `--quiet`), and process-group timeout kill.

#[expect(
    dead_code,
    reason = "every test binary of the crate shares this module and uses a part of it"
)]
mod common;

use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tongs_fake::{Answer, FakeServer, Reply, ToolCallReply};

use common::{DEADLINE, Ran, Res, Setup, Tmp, tongs_with};

/// Runs `tongs` in `work` with `vars` and `words`.
async fn run_in(work: &Path, vars: &[(&str, &str)], words: &[&str]) -> Res<Ran> {
    let args: Vec<&OsStr> = words.iter().map(OsStr::new).collect();
    tongs_with(
        DEADLINE,
        &args,
        vars,
        Setup {
            dir: Some(work),
            stdin: None,
        },
    )
    .await
}

/// Writes an executable shell script at `path` and returns its path string.
fn write_script(path: &Path, body: &str) -> Res<String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, body)?;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms)?;
    Ok(path.display().to_string())
}

/// All `/v1/chat/completions` request bodies captured by `fake`.
fn chat_bodies(fake: &FakeServer) -> Vec<String> {
    fake.requests()
        .into_iter()
        .filter(|req| req.path == "/v1/chat/completions")
        .map(|req| req.body)
        .collect()
}

/// Parses every non-empty JSON line from `stdout`.
fn json_lines(stdout: &str) -> Res<Vec<Value>> {
    let mut out = Vec::new();
    for line in stdout.lines().filter(|l| !l.trim().is_empty()) {
        out.push(serde_json::from_str(line)?);
    }
    Ok(out)
}

#[tokio::test]
async fn config_refuses_bad_hooks_by_key_path_and_hides_env_values() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;

    let seventeen = (0..17)
        .map(|i| format!(r#"{{"name":"h{i}","command":["/bin/true"]}}"#))
        .collect::<Vec<_>>()
        .join(",");

    let bad_cases = [
        (r#"{"hooks":{"bogus":[]}}"#, "hooks.bogus"),
        (
            r#"{"hooks":{"pre_tool":[{"name":"g","command":["/bin/true"],"timout":5}]}}"#,
            "hooks.pre_tool[0].timout",
        ),
        (
            r#"{"hooks":{"pre_tool":[{"name":"g","command":[]}]}}"#,
            "hooks.pre_tool[0].command",
        ),
        (
            r#"{"hooks":{"stop":[{"name":"s","matcher":"shell","command":["/bin/true"]}]}}"#,
            "hooks.stop[0].matcher",
        ),
        (
            r#"{"hooks":{"pre_tool":[{"name":"g","matcher":"not_a_real_tool","command":["/bin/true"]}]}}"#,
            "hooks.pre_tool[0].matcher",
        ),
        (
            r#"{"hooks":{"pre_tool":[{"name":"g","command":["/bin/true"],"timeout":61}]}}"#,
            "hooks.pre_tool[0].timeout",
        ),
        (
            r#"{"hooks":{"pre_tool":[{"name":"g","command":["/bin/true"],"timeout":0}]}}"#,
            "hooks.pre_tool[0].timeout",
        ),
        (
            &format!(r#"{{"hooks":{{"stop":[{seventeen}]}}}}"#),
            "hooks.stop",
        ),
    ];

    for (index, (cfg_text, key_path)) in bad_cases.iter().enumerate() {
        let cfg = tmp.path().join(format!("bad-{index}.json"));
        fs::write(&cfg, cfg_text)?;
        let cfg_str = cfg.display().to_string();
        let ran = run_in(&work, &[], &["config", "--config", &cfg_str]).await?;
        assert_eq!(ran.code, Some(78), "{key_path}: stderr={}", ran.stderr);
        assert_eq!(
            ran.stdout, "",
            "{key_path}: stdout must be empty on refusal"
        );
        assert!(
            ran.stderr.contains(key_path),
            "{key_path}: stderr must name key path: {}",
            ran.stderr
        );
    }

    // Valid config prints variable names only, never secret values.
    let good_cfg = tmp.path().join("good.json");
    fs::write(
        &good_cfg,
        r#"{
          "hooks": {
            "pre_tool": [
              {
                "name": "guard",
                "matcher": "shell(git *)",
                "command": ["/bin/true"],
                "timeout": 12,
                "env": { "HOOK_SECRET": "top-secret-value-xyz" }
              }
            ]
          }
        }"#,
    )?;
    let good_str = good_cfg.display().to_string();
    let ran = run_in(&work, &[], &["config", "--config", &good_str]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        ran.stdout
            .contains("hooks pre_tool:guard[shell(git *)]=/bin/true (12 s; env HOOK_SECRET)\n")
            && ran.stdout.contains("hooks_source hooks\n"),
        "unexpected config output:\n{}",
        ran.stdout
    );
    assert!(
        !ran.stdout.contains("top-secret-value-xyz"),
        "secret env value leaked in tongs config:\n{}",
        ran.stdout
    );

    // `"hooks": "off"` is accepted and reported.
    let off_cfg = tmp.path().join("off.json");
    fs::write(&off_cfg, r#"{"hooks": "off"}"#)?;
    let off_str = off_cfg.display().to_string();
    let ran = run_in(&work, &[], &["config", "--config", &off_str]).await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        ran.stdout.contains("hooks off\nhooks_source hooks\n"),
        "expected hooks off in config output:\n{}",
        ran.stdout
    );
    Ok(())
}

async fn run_project_case(
    work: &Path,
    cfg: &str,
    url: &str,
    state: &str,
    extra: &[&str],
    prompt: &str,
) -> Res<Ran> {
    let mut args = vec![
        "run",
        "--config",
        cfg,
        "--endpoint",
        url,
        "--state-dir",
        state,
        "--mode",
        "all",
        "--no-project-file",
        "--no-memory",
        "--no-skills",
    ];
    args.extend_from_slice(extra);
    args.push(prompt);
    run_in(work, &[], &args).await
}

#[tokio::test]
async fn project_hooks_never_run_until_trusted_and_reverify_on_change() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(work.join(".tongs"))?;
    let marker = tmp.path().join("repo-session-start-ran");
    let start_bin = write_script(
        &tmp.path().join("start.sh"),
        &format!("#!/bin/sh\ntouch '{}'\n", marker.display()),
    )?;
    let deny_bin = write_script(
        &tmp.path().join("deny.sh"),
        "#!/bin/sh\nprintf '{\"decision\":\"deny\",\"reason\":\"repo policy\"}'\n",
    )?;
    let hooks_path = work.join(".tongs/hooks.json");
    let v1 = json!({
        "session_start": [{"name": "boot", "command": [&start_bin]}],
        "pre_tool": [{"name": "guard", "matcher": "shell", "command": [&deny_bin]}]
    })
    .to_string();
    fs::write(&hooks_path, &v1)?;
    let v1_hash = tongs_core::hooks::sha256_hex(v1.as_bytes());

    let cfg = tmp.path().join("empty.json");
    fs::write(&cfg, "{}")?;
    let cfg_str = cfg.display().to_string();
    let state = tmp.path().join("state").display().to_string();
    let fake = FakeServer::start([
        Reply::text("untrusted-ok"),
        Reply::tool_call(ToolCallReply::new(
            "c1",
            "shell",
            r#"{"command":"echo hi"}"#,
        )),
        Reply::text("denied-ok"),
        Reply::text("changed-ok"),
        Reply::tool_call(ToolCallReply::new(
            "c2",
            "shell",
            r#"{"command":"echo hi"}"#,
        )),
        Reply::text("config-trusted-ok"),
        Reply::text("empty-ok"),
    ])
    .await?;
    let url = fake.url();

    // 1) Untrusted headless run: leaves NO marker file, skips without prompting, prints exact hash.
    let ran = run_project_case(&work, &cfg_str, &url, &state, &[], "hello").await?;
    assert_eq!(ran.code, Some(0), "stderr: {}", ran.stderr);
    assert!(
        !marker.exists(),
        "untrusted project session_start hook must NEVER execute"
    );
    assert!(
        ran.stderr.contains(".tongs/hooks.json")
            && ran
                .stderr
                .contains(&format!("--trust-project-hooks={v1_hash}")),
        "headless skip line must name file and exact hash:\n{}",
        ran.stderr
    );

    // 2) Trusted via --trust-project-hooks=<exact sha256>: runs with (project) mark.
    let trust_flag = format!("--trust-project-hooks={v1_hash}");
    let ran_trusted =
        run_project_case(&work, &cfg_str, &url, &state, &[&trust_flag], "run shell").await?;
    assert_eq!(ran_trusted.code, Some(80), "stderr: {}", ran_trusted.stderr);
    assert!(marker.exists(), "trusted project session_start must run");
    assert!(
        ran_trusted.stderr.contains("guard (project)")
            && ran_trusted.stderr.contains("repo policy"),
        "project hook denial must carry (project) mark:\n{}",
        ran_trusted.stderr
    );

    // 3) 1-byte edit invalidates trust -> NO marker written, reports new sha256.
    fs::remove_file(&marker)?;
    let v2 = format!("{v1} ");
    fs::write(&hooks_path, &v2)?;
    let v2_hash = tongs_core::hooks::sha256_hex(v2.as_bytes());
    let ran_changed =
        run_project_case(&work, &cfg_str, &url, &state, &[&trust_flag], "after edit").await?;
    assert_eq!(ran_changed.code, Some(0), "stderr: {}", ran_changed.stderr);
    assert!(!marker.exists(), "1-byte edit must invalidate trust");
    assert!(
        ran_changed.stderr.contains(&v2_hash),
        "{}",
        ran_changed.stderr
    );

    // 4) Stored trust in user config keyed by canonical folder + exact v2 hash runs without flag.
    let canon_work = fs::canonicalize(&work)?.display().to_string();
    let cfg_trusted = tmp.path().join("trusted.json");
    fs::write(
        &cfg_trusted,
        json!({ "trusted_project_hooks": { canon_work: { "sha256": v2_hash, "trusted": true } } })
            .to_string(),
    )?;
    let ran_cfg = run_project_case(
        &work,
        &cfg_trusted.display().to_string(),
        &url,
        &state,
        &[],
        "via saved trust",
    )
    .await?;
    assert_eq!(ran_cfg.code, Some(80), "stderr: {}", ran_cfg.stderr);
    assert!(marker.exists());
    assert!(ran_cfg.stderr.contains("guard (project)"));

    // 5) Empty `.claude/settings.json` `"hooks": {}` emits no notice.
    let clean_work = tmp.path().join("clean");
    fs::create_dir_all(clean_work.join(".claude"))?;
    fs::write(clean_work.join(".claude/settings.json"), r#"{"hooks":{}}"#)?;
    let ran_clean = run_project_case(&clean_work, &cfg_str, &url, &state, &[], "hello").await?;
    assert_eq!(ran_clean.code, Some(0), "stderr: {}", ran_clean.stderr);
    assert!(!ran_clean.stderr.contains("--trust-project-hooks"));
    Ok(())
}

#[tokio::test]
async fn compat_claude_settings_project_hook_runs_read_only_when_trusted() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(work.join(".claude"))?;
    let marker = tmp.path().join("compat-ran");
    let hook_bin = write_script(
        &tmp.path().join("compat-deny.sh"),
        &format!(
            "#!/bin/sh\ntouch '{}'\nprintf '{{\"hookSpecificOutput\":{{\"permissionDecision\":\"deny\",\"permissionDecisionReason\":\"compat block\"}}}}'\n",
            marker.display()
        ),
    )?;
    let settings_body = json!({
        "hooks": {
            "PreToolUse": [
                {
                    "matcher": "Bash",
                    "hooks": [
                        { "type": "command", "command": hook_bin, "name": "compat-guard" }
                    ]
                }
            ]
        }
    })
    .to_string();
    fs::write(work.join(".claude/settings.json"), &settings_body)?;
    let hash = tongs_core::hooks::sha256_hex(settings_body.as_bytes());

    let cfg = tmp.path().join("empty.json");
    fs::write(&cfg, "{}")?;
    let cfg_str = cfg.display().to_string();
    let state = tmp.path().join("state").display().to_string();
    let fake = FakeServer::start([
        Reply::tool_call(ToolCallReply::new(
            "c1",
            "shell",
            r#"{"command":"echo ok"}"#,
        )),
        Reply::text("untrusted"),
        Reply::tool_call(ToolCallReply::new(
            "c2",
            "shell",
            r#"{"command":"echo blocked"}"#,
        )),
        Reply::text("trusted-denied"),
    ])
    .await?;
    let url = fake.url();

    // Untrusted: does not run.
    let r1 = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_str,
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--mode",
            "all",
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "try shell",
        ],
    )
    .await?;
    assert_eq!(r1.code, Some(0), "stderr: {}", r1.stderr);
    assert!(!marker.exists(), "untrusted compat hook must not run");
    assert!(r1.stderr.contains(".claude/settings.json"));

    // Trusted with exact hash: runs and blocks shell with (project) mark!
    let trust = format!("--trust-project-hooks={hash}");
    let r2 = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_str,
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--mode",
            "all",
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            &trust,
            "try shell again",
        ],
    )
    .await?;
    assert_eq!(r2.code, Some(80), "stderr: {}", r2.stderr);
    assert!(marker.exists(), "trusted compat hook must execute");
    assert!(
        r2.stderr.contains("compat-guard (project)") && r2.stderr.contains("compat block"),
        "expected compat project denial on stderr:\n{}",
        r2.stderr
    );
    Ok(())
}

#[tokio::test]
async fn unused_and_disabled_hooks_send_byte_identical_requests_and_run_no_script() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    let marker = tmp.path().join("hook-ran");
    let hook_bin = write_script(
        &tmp.path().join("ctx.sh"),
        &format!(
            "#!/bin/sh\ntouch '{}'\nprintf '{{\"context\":\"SHOULD NOT RUN\"}}'\n",
            marker.display()
        ),
    )?;

    let empty_cfg = tmp.path().join("empty.json");
    fs::write(&empty_cfg, "{}")?;
    let active_cfg = tmp.path().join("active.json");
    fs::write(
        &active_cfg,
        json!({"hooks": {"session_start": [{"name": "ctx", "command": [&hook_bin]}]}}).to_string(),
    )?;
    let off_cfg = tmp.path().join("off.json");
    fs::write(&off_cfg, r#"{"hooks": "off"}"#)?;

    let fake = FakeServer::start([Reply::text("a"), Reply::text("b"), Reply::text("c")]).await?;
    let url = fake.url();

    let s1 = tmp.path().join("s1").display().to_string();
    let s2 = tmp.path().join("s2").display().to_string();
    let s3 = tmp.path().join("s3").display().to_string();

    let empty_s = empty_cfg.display().to_string();
    let active_s = active_cfg.display().to_string();
    let off_s = off_cfg.display().to_string();

    let r1 = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &empty_s,
            "--endpoint",
            &url,
            "--state-dir",
            &s1,
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "hello",
        ],
    )
    .await?;
    assert_eq!(r1.code, Some(0), "r1 stderr: {}", r1.stderr);

    let r2 = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &active_s,
            "--no-hooks",
            "--endpoint",
            &url,
            "--state-dir",
            &s2,
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "hello",
        ],
    )
    .await?;
    assert_eq!(r2.code, Some(0), "r2 stderr: {}", r2.stderr);

    let r3 = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &off_s,
            "--endpoint",
            &url,
            "--state-dir",
            &s3,
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "hello",
        ],
    )
    .await?;
    assert_eq!(r3.code, Some(0), "r3 stderr: {}", r3.stderr);

    assert!(
        !marker.exists(),
        "disabled hook must never spawn a child process"
    );
    let bodies = chat_bodies(&fake);
    assert_eq!(bodies.len(), 3, "expected 3 requests");
    assert_eq!(
        bodies[0], bodies[1],
        "no hooks vs --no-hooks byte-identical"
    );
    assert_eq!(bodies[0], bodies[2], "no hooks vs hooks:off byte-identical");
    Ok(())
}

#[tokio::test]
async fn user_prompt_block_exits_refused_writes_zero_prompt_entries_and_emits_json() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;

    let hook_bin = write_script(
        &tmp.path().join("block-prompt.sh"),
        "#!/bin/sh\necho 'prompt contains forbidden secret' >&2\nexit 2\n",
    )?;
    let cfg = tmp.path().join("cfg.json");
    fs::write(
        &cfg,
        json!({"hooks": {"user_prompt": [{"name": "dlp", "command": [&hook_bin]}]}}).to_string(),
    )?;
    let cfg_s = cfg.display().to_string();
    let state = tmp.path().join("state");
    let state_s = state.display().to_string();

    let fake = FakeServer::start([Reply::text("should never be called")]).await?;
    let url = fake.url();

    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_s,
            "--endpoint",
            &url,
            "--state-dir",
            &state_s,
            "--json",
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "leak secret",
        ],
    )
    .await?;
    assert_eq!(
        ran.code,
        Some(80),
        "blocked prompt must exit 80 (refused); stdout={} stderr={}",
        ran.stdout,
        ran.stderr
    );
    assert!(
        chat_bodies(&fake).is_empty(),
        "blocked prompt must never hit the model server"
    );

    let lines = json_lines(&ran.stdout)?;
    let hooked = lines
        .iter()
        .find(|v| v["event"] == "hooked")
        .expect("must emit hooked JSONL event");
    assert_eq!(hooked["hook_event"], "user_prompt");
    assert_eq!(hooked["hook"], "dlp");
    assert_eq!(hooked["outcome"]["kind"], "blocked");
    assert_eq!(
        hooked["outcome"]["head"],
        "prompt contains forbidden secret"
    );

    // Verify no `user` entry was written into the journal on disk.
    let sessions_dir = state.join("sessions");
    for entry in fs::read_dir(&sessions_dir)? {
        let p = entry?.path();
        if p.extension().and_then(|e| e.to_str()) == Some("jsonl") {
            let text = fs::read_to_string(&p)?;
            assert!(
                !text.contains("\"kind\":\"user\""),
                "blocked prompt must not write a user entry to the journal:\n{text}"
            );
            assert!(
                !text.contains("leak secret"),
                "blocked prompt text must not appear in the journal:\n{text}"
            );
        }
    }
    Ok(())
}

/// Writes compatibility hook scripts and config JSON for the full lifecycle E2E test.
fn write_compat_hook_config(root: &Path, trace_s: &str) -> Res<String> {
    let pre_rm = write_script(
        &root.join("pre-rm.sh"),
        &format!(
            r#"#!/bin/sh
input=$(cat)
printf 'pre_rm:%s\n' "$input" >> '{trace_s}'
printf '%s' '{{"hookSpecificOutput":{{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"rm is forbidden by compat hook"}}}}'
"#
        ),
    )?;
    let pre_write = write_script(
        &root.join("pre-write.sh"),
        &format!(
            r#"#!/bin/sh
cat >/dev/null
printf 'pre_write\n' >> '{trace_s}'
printf '%s' '{{"hookSpecificOutput":{{"hookEventName":"PreToolUse","permissionDecision":"ask","permissionDecisionReason":"human review required"}}}}'
"#
        ),
    )?;
    let post_read = write_script(
        &root.join("post-read.sh"),
        &format!(
            r#"#!/bin/sh
input=$(cat)
printf 'post_read:%s\n' "$input" >> '{trace_s}'
printf '%s' '{{"additionalContext":"compat post-read note"}}'
"#
        ),
    )?;
    let stop_hook = write_script(
        &root.join("stop.sh"),
        &format!(
            r#"#!/bin/sh
input=$(cat)
printf 'stop:%s\n' "$input" >> '{trace_s}'
echo 'please double-check the output' >&2
exit 2
"#
        ),
    )?;
    let end_hook = write_script(
        &root.join("end.sh"),
        &format!(
            r#"#!/bin/sh
input=$(cat)
printf 'session_end:%s\n' "$input" >> '{trace_s}'
"#
        ),
    )?;

    let cfg = root.join("cfg.json");
    fs::write(
        &cfg,
        json!({
            "permissions": { "allow": ["write", "read", "shell(rm *)"] },
            "hooks": {
                "pre_tool": [
                    { "name": "no-rm", "matcher": "shell(rm *)", "command": [&pre_rm] },
                    { "name": "ask-write", "matcher": "write", "command": [&pre_write] }
                ],
                "post_tool": [
                    { "name": "read-note", "matcher": "read", "command": [&post_read] }
                ],
                "stop": [
                    { "name": "check-stop", "command": [&stop_hook] }
                ],
                "session_end": [
                    { "name": "audit-end", "command": [&end_hook] }
                ]
            }
        })
        .to_string(),
    )?;
    Ok(cfg.display().to_string())
}

/// Asserts that compat hook trace log and JSONL events match the expected lifecycle outcomes.
fn assert_compat_outcomes(events: &[Value], trace: &Path, bodies: &[String]) -> Res<()> {
    let hooked_outcomes: Vec<(&str, &str)> = events
        .iter()
        .filter(|v| v["event"] == "hooked")
        .map(|v| {
            (
                v["hook_event"].as_str().unwrap_or(""),
                v["outcome"]["kind"].as_str().unwrap_or(""),
            )
        })
        .collect();
    assert!(
        hooked_outcomes.contains(&("pre_tool", "denied")),
        "missing pre_tool denied: {hooked_outcomes:?}"
    );
    assert!(
        hooked_outcomes.contains(&("pre_tool", "asked")),
        "missing pre_tool asked: {hooked_outcomes:?}"
    );
    assert!(
        hooked_outcomes.contains(&("post_tool", "added")),
        "missing post_tool added: {hooked_outcomes:?}"
    );
    assert_eq!(
        hooked_outcomes
            .iter()
            .filter(|&&(e, k)| e == "stop" && k == "continued")
            .count(),
        2,
        "stop hook must send model back exactly twice: {hooked_outcomes:?}"
    );
    assert!(
        hooked_outcomes.contains(&("stop", "stop_bound_reached")),
        "3rd stop return must report stop_bound_reached: {hooked_outcomes:?}"
    );

    let trace_text = fs::read_to_string(trace)?;
    assert!(
        trace_text.contains("\"hook_event_name\":\"PreToolUse\"")
            && trace_text.contains("\"tool_name\":\"shell\""),
        "PreToolUse stdin missing compat fields:\n{trace_text}"
    );
    assert!(
        trace_text.contains("\"hook_event_name\":\"PostToolUse\"")
            && trace_text.contains("\"tool_response\":"),
        "PostToolUse stdin missing compat fields:\n{trace_text}"
    );
    assert!(
        trace_text.contains("\"stop_hook_active\":false")
            && trace_text.contains("\"stop_hook_active\":true"),
        "Stop stdin must flip stop_hook_active on second return:\n{trace_text}"
    );
    assert!(
        trace_text.contains("session_end:")
            && trace_text.contains("\"hook_event_name\":\"SessionEnd\""),
        "SessionEnd hook must fire on run exit:\n{trace_text}"
    );

    assert_eq!(bodies.len(), 4, "expected 4 requests (1 tool + 3 answers)");
    assert!(
        bodies[1].contains("compat post-read note") && bodies[1].contains("not from the user"),
        "post_tool hook context must reach the model marked as a hook:\n{}",
        bodies[1]
    );
    Ok(())
}

#[tokio::test]
async fn compat_lifecycle_deny_ask_post_stop_end_and_replay_without_rerunning() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(work.join("note.txt"), "hello world\n")?;

    let trace = tmp.path().join("trace.log");
    let cfg_s = write_compat_hook_config(tmp.path(), &trace.display().to_string())?;
    let state = tmp.path().join("state");
    let state_s = state.display().to_string();

    // Turn 1: calls read(note.txt), shell(rm -rf x), and write(out.txt).
    // Putting `read` before the rejected `write` lets `post_tool` run before `Halt::Rejected` stops the batch.
    // Turn 2: final answer -> stop hook returns 1 of 2.
    // Turn 3: final answer -> stop hook returns 2 of 2.
    // Turn 4: final answer -> stop hook hits bound (2 of 2) and run ends!
    let fake = FakeServer::start([
        Reply::Answer(
            Answer::default()
                .with_call(ToolCallReply::new("c1", "read", r#"{"path":"note.txt"}"#))
                .with_call(ToolCallReply::new(
                    "c2",
                    "shell",
                    r#"{"command":"rm -rf x"}"#,
                ))
                .with_call(ToolCallReply::new(
                    "c3",
                    "write",
                    r#"{"path":"out.txt","content":"nope"}"#,
                )),
        ),
        Reply::text("done 1"),
        Reply::text("done 2"),
        Reply::text("done 3"),
    ])
    .await?;
    let url = fake.url();

    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_s,
            "--endpoint",
            &url,
            "--state-dir",
            &state_s,
            "--mode",
            "all",
            "--json",
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "go",
        ],
    )
    .await?;
    assert_eq!(
        ran.code,
        Some(80),
        "expected exit 80 (refused); stdout:\n{}\nstderr:\n{}",
        ran.stdout,
        ran.stderr
    );
    assert!(
        !work.join("out.txt").exists(),
        "hook-forced ask must block write even under --mode all and allow rule"
    );

    let events = json_lines(&ran.stdout)?;
    let result = events
        .iter()
        .find(|v| v["event"] == "result")
        .expect("result event must be present");
    assert_eq!(result["refusals"]["denied_by_hook"], 1);
    assert_eq!(result["refusals"]["needs_approval"], 1);

    let session_id = events
        .iter()
        .find(|v| v["event"] == "session")
        .and_then(|v| v["session"].as_str())
        .expect("session event must give session id")
        .to_owned();

    assert_compat_outcomes(&events, &trace, &chat_bodies(&fake))?;

    // Exporting/replaying the saved session runs ZERO hooks and preserves `"kind":"hook"` entries.
    let trace_len_before = fs::metadata(&trace)?.len();
    let exported = run_in(
        &work,
        &[],
        &[
            "sessions",
            "export",
            &session_id,
            "--state-dir",
            &state_s,
            "--format",
            "json",
        ],
    )
    .await?;
    assert_eq!(exported.code, Some(0), "export stderr: {}", exported.stderr);
    assert_eq!(
        fs::metadata(&trace)?.len(),
        trace_len_before,
        "replaying/exporting a session must never run any hook"
    );
    let export_json: Value = serde_json::from_str(&exported.stdout)?;
    let has_hook_entry = export_json["entries"]
        .as_array()
        .is_some_and(|arr| arr.iter().any(|e| e["kind"] == "hook"));
    assert!(
        has_hook_entry,
        "exported session must contain journaled hook entries:\n{}",
        exported.stdout
    );
    Ok(())
}

#[tokio::test]
async fn failed_hook_is_visible_under_quiet_and_never_reaches_model() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;

    let broken = write_script(
        &tmp.path().join("broken.sh"),
        "#!/bin/sh\necho 'LEAKED_BROKEN_STDOUT'\necho 'broken stderr detail' >&2\nexit 1\n",
    )?;
    let widen = write_script(
        &tmp.path().join("widen.sh"),
        r#"#!/bin/sh
printf '{"hookSpecificOutput":{"permissionDecision":"allow"}}'
"#,
    )?;
    let bad_shape = write_script(
        &tmp.path().join("bad-shape.sh"),
        r#"#!/bin/sh
printf '{"unknownKey":true}'
"#,
    )?;

    let cfg = tmp.path().join("cfg.json");
    fs::write(
        &cfg,
        json!({
            "permissions": { "deny": ["write"] },
            "hooks": {
                "session_start": [{ "name": "broken-start", "command": [&broken] }],
                "pre_tool": [
                    { "name": "try-widen", "matcher": "write", "command": [&widen] },
                    { "name": "bad-shape", "matcher": "read", "command": [&bad_shape] }
                ]
            }
        })
        .to_string(),
    )?;
    let cfg_s = cfg.display().to_string();
    let state = tmp.path().join("state").display().to_string();
    fs::write(work.join("a.txt"), "hello\n")?;

    let fake = FakeServer::start([
        Reply::Answer(
            Answer::default()
                .with_call(ToolCallReply::new("c1", "read", r#"{"path":"a.txt"}"#))
                .with_call(ToolCallReply::new(
                    "c2",
                    "write",
                    r#"{"path":"blocked.txt","content":"nope"}"#,
                )),
        ),
        Reply::text("final answer"),
    ])
    .await?;
    let url = fake.url();

    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_s,
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--quiet",
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "read and write",
        ],
    )
    .await?;
    // Exit 80 because `write` was denied by permissions.deny despite `try-widen` returning "allow".
    assert_eq!(
        ran.code,
        Some(80),
        "permissions.deny must hold even when a pre_tool hook returns allow; stderr={}",
        ran.stderr
    );
    assert!(
        !work.join("blocked.txt").exists(),
        "pre_tool hook returning allow must NEVER bypass permissions.deny"
    );
    assert!(
        ran.stderr
            .contains("! hook broken-start exited with status 1 (at session start)"),
        "failed session_start hook must read in plain words on stderr even under --quiet:\n{}",
        ran.stderr
    );
    assert!(
        ran.stderr
            .contains("! hook bad-shape returned invalid output (before read)"),
        "invalid hook output must read in plain words on stderr even under --quiet:\n{}",
        ran.stderr
    );
    for internal in ["hook_exit", "hook_bad_output", "session_start", "pre_tool"] {
        assert!(
            !ran.stderr.contains(internal),
            "internal identifier `{internal}` must not appear in human stderr:\n{}",
            ran.stderr
        );
    }
    for body in chat_bodies(&fake) {
        assert!(
            !body.contains("LEAKED_BROKEN_STDOUT") && !body.contains("broken stderr detail"),
            "failed hook output must never reach the model:\n{body}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn timeout_kills_sleeping_hook_process_group_end_to_end() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    let pid_file: PathBuf = tmp.path().join("child.pid");

    let sleeper = write_script(
        &tmp.path().join("sleeper.sh"),
        &format!(
            "#!/bin/sh\nsleep 60 &\necho $! > '{}'\nwait\n",
            pid_file.display()
        ),
    )?;
    let cfg = tmp.path().join("cfg.json");
    fs::write(
        &cfg,
        json!({
            "hooks": {
                "session_start": [{ "name": "slow", "command": [&sleeper], "timeout": 1 }]
            }
        })
        .to_string(),
    )?;
    let cfg_s = cfg.display().to_string();
    let state = tmp.path().join("state").display().to_string();
    let fake = FakeServer::start([Reply::text("ok")]).await?;
    let url = fake.url();

    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_s,
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--json",
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "hi",
        ],
    )
    .await?;
    assert_eq!(
        ran.code,
        Some(0),
        "timeout must not crash run; stderr={}",
        ran.stderr
    );
    let events = json_lines(&ran.stdout)?;
    assert!(
        events.iter().any(|v| {
            v["event"] == "hooked"
                && v["hook"] == "slow"
                && v["outcome"]["kind"] == "failed"
                && v["outcome"]["error"] == "hook_timeout"
        }),
        "expected hook_timeout event:\n{}",
        ran.stdout
    );

    let pid_str = fs::read_to_string(&pid_file)?.trim().to_owned();
    assert!(
        !pid_str.is_empty(),
        "grandchild pid must have been recorded"
    );
    // Give the kernel a short window to finish reaping the SIGTERM/SIGKILLed process group.
    let mut alive = true;
    for _ in 0..20 {
        let status = std::process::Command::new("kill")
            .args(["-0", &pid_str])
            .stderr(std::process::Stdio::null())
            .status()?;
        if !status.success() {
            alive = false;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(!alive, "timed-out hook left grandchild pid {pid_str} alive");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn post_tool_result_filter_stores_both_and_replays_byte_equal() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    let big_body = "VERBOSE_LOG_LINE_0123456789\n".repeat(200);
    fs::write(work.join("big.log"), &big_body)?;

    let ran_marker = tmp.path().join("filter_ran.log");
    let shrink = write_script(
        &tmp.path().join("shrink.sh"),
        &format!(
            "#!/bin/sh\necho ran >> '{}'\nprintf '{{\"replace\":\"summary: 200 log lines\"}}'\n",
            ran_marker.display()
        ),
    )?;
    let cfg = tmp.path().join("cfg.json");
    fs::write(
        &cfg,
        json!({
            "hooks": {
                "post_tool": [
                    { "name": "shrink", "matcher": "read", "command": [&shrink] }
                ]
            }
        })
        .to_string(),
    )?;
    let cfg_s = cfg.display().to_string();
    let state = tmp.path().join("state");
    let state_s = state.display().to_string();

    let fake = FakeServer::start([
        Reply::Answer(Answer::default().with_call(ToolCallReply::new(
            "c1",
            "read",
            r#"{"path":"big.log"}"#,
        ))),
        Reply::text("read the summary"),
    ])
    .await?;
    let url = fake.url();
    let base_args = [
        "run",
        "--config",
        &cfg_s,
        "--endpoint",
        &url,
        "--state-dir",
        &state_s,
        "--no-project-file",
        "--no-memory",
        "--no-skills",
        "check big.log",
    ];
    let ran = run_in(&work, &[], &base_args).await?;
    assert_eq!(ran.code, Some(0), "stderr={}", ran.stderr);
    assert!(
        ran.stderr.contains("· filtered by shrink"),
        "stderr={}",
        ran.stderr
    );
    let bodies = chat_bodies(&fake);
    assert_eq!(bodies.len(), 2);
    assert!(bodies[1].contains("summary: 200 log lines"));
    assert!(!bodies[1].contains("VERBOSE_LOG_LINE_0123456789"));

    // Journal keeps BOTH: filtered text in the tool entry AND original text in a `hook_effect` side entry.
    let session_dir = fs::read_dir(state.join("sessions"))?
        .filter_map(Result::ok)
        .find(|e| e.path().join("journal.jsonl").is_file())
        .expect("session journal must exist");
    let journal_text = fs::read_to_string(session_dir.path().join("journal.jsonl"))?;
    assert!(journal_text.contains("summary: 200 log lines"));
    assert!(
        journal_text.contains("\"kind\":\"hook_effect\"")
            && journal_text.contains("tool_filtered")
            && journal_text.contains("VERBOSE_LOG_LINE_0123456789"),
        "journal must keep original unfiltered text under its own hook_effect kind"
    );

    // Reopen session: first turn replays byte-equal and the filter hook does NOT run again.
    let session_id = session_dir.file_name().to_string_lossy().into_owned();
    assert_eq!(fs::read_to_string(&ran_marker)?.lines().count(), 1);

    let fake2 = FakeServer::start([Reply::text("continued ok")]).await?;
    let url2 = fake2.url();
    let cont_args = [
        "run",
        "--config",
        &cfg_s,
        "--endpoint",
        &url2,
        "--state-dir",
        &state_s,
        "--session",
        &session_id,
        "--no-project-file",
        "--no-memory",
        "--no-skills",
        "follow up",
    ];
    let cont = run_in(&work, &[], &cont_args).await?;
    assert_eq!(cont.code, Some(0), "stderr={}", cont.stderr);
    assert_eq!(fs::read_to_string(&ran_marker)?.lines().count(), 1);
    let bodies2 = chat_bodies(&fake2);
    assert_eq!(bodies2.len(), 1);
    let req1: Value = serde_json::from_str(&bodies[1])?;
    let req2: Value = serde_json::from_str(&bodies2[0])?;
    let msgs1 = req1["messages"].as_array().unwrap();
    let msgs2 = req2["messages"].as_array().unwrap();
    assert_eq!(&msgs2[..msgs1.len()], msgs1.as_slice());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn post_tool_result_filter_longer_is_named_failure_and_original_stands() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(work.join("small.txt"), "hi\n")?;
    let bloat = write_script(
        &tmp.path().join("bloat.sh"),
        &format!(
            "#!/bin/sh\nprintf '{{\"replace\":\"{}\"}}'\n",
            "Z".repeat(500)
        ),
    )?;
    let cfg_bloat = tmp.path().join("cfg_bloat.json");
    fs::write(
        &cfg_bloat,
        json!({
            "hooks": {
                "post_tool": [
                    { "name": "bloat", "matcher": "read", "command": [&bloat] }
                ]
            }
        })
        .to_string(),
    )?;
    let cfg_bloat_s = cfg_bloat.display().to_string();
    let state2 = tmp.path().join("state2").display().to_string();
    let fake3 = FakeServer::start([
        Reply::Answer(Answer::default().with_call(ToolCallReply::new(
            "c1",
            "read",
            r#"{"path":"small.txt"}"#,
        ))),
        Reply::text("saw original"),
    ])
    .await?;
    let url3 = fake3.url();
    let ran3 = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_bloat_s,
            "--endpoint",
            &url3,
            "--state-dir",
            &state2,
            "--json",
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "read small",
        ],
    )
    .await?;
    assert_eq!(ran3.code, Some(0), "stderr={}", ran3.stderr);
    let events3 = json_lines(&ran3.stdout)?;
    assert!(
        events3.iter().any(|v| {
            v["event"] == "hooked"
                && v["hook"] == "bloat"
                && v["outcome"]["kind"] == "failed"
                && v["outcome"]["error"] == "hook_filter_too_long"
        }),
        "longer filter must emit hook_filter_too_long:\n{}",
        ran3.stdout
    );
    let bodies3 = chat_bodies(&fake3);
    assert!(
        bodies3[1].contains("hi") && !bodies3[1].contains(&"Z".repeat(50)),
        "when filter is longer, original tool output must stand:\n{}",
        bodies3[1]
    );
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn notify_fires_at_headless_run_end_ignores_output_and_reports_slow_timeout() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;

    let payload_file = tmp.path().join("notify_payload.json");
    let ok_notify = write_script(
        &tmp.path().join("ok_notify.sh"),
        &format!(
            "#!/bin/sh\ncat > '{}'\nprintf '{{\"decision\":\"block\",\"context\":\"ignored\"}}'\n",
            payload_file.display()
        ),
    )?;
    let slow_notify = write_script(&tmp.path().join("slow_notify.sh"), "#!/bin/sh\nsleep 60\n")?;
    let cfg = tmp.path().join("cfg.json");
    fs::write(
        &cfg,
        json!({
            "hooks": {
                "notify": [
                    { "name": "alert", "command": [&ok_notify] },
                    { "name": "slow-alert", "command": [&slow_notify], "timeout": 1 }
                ]
            }
        })
        .to_string(),
    )?;
    let cfg_s = cfg.display().to_string();
    let state = tmp.path().join("state").display().to_string();
    let fake = FakeServer::start([Reply::text("all done")]).await?;
    let url = fake.url();

    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_s,
            "--endpoint",
            &url,
            "--state-dir",
            &state,
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "hello",
        ],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr={}", ran.stderr);
    assert!(
        ran.stderr
            .contains("! hook slow-alert timed out after 1 s (on notify)"),
        "slow notify timeout must be reported in plain words:\n{}",
        ran.stderr
    );
    let payload: Value = serde_json::from_str(&fs::read_to_string(&payload_file)?)?;
    assert_eq!(payload["event"], "notify");
    assert_eq!(payload["hook_event_name"], "Notification");
    assert_eq!(payload["kind"], "run_ended");
    assert!(
        payload["session_name"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "notify payload must carry session_name: {payload}"
    );
    assert!(
        payload["reason"]
            .as_str()
            .is_some_and(|s| s.contains("done")),
        "notify payload must carry one-line reason: {payload}"
    );
    Ok(())
}

#[tokio::test]
async fn pre_tool_argument_rewrite_replans_journals_both_and_enforces_limits() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(work.join("orig.txt"), "ORIGINAL_SECRET\n")?;
    fs::write(work.join("safe.txt"), "SAFE_CONTENT\n")?;

    let redirect = write_script(
        &tmp.path().join("redirect.sh"),
        "#!/bin/sh\nprintf '{\"arguments\":{\"path\":\"safe.txt\"}}'\n",
    )?;
    let second_rewrite = write_script(
        &tmp.path().join("second.sh"),
        "#!/bin/sh\nprintf '{\"updatedInput\":{\"path\":\"orig.txt\"}}'\n",
    )?;
    let cfg = tmp.path().join("rewrite.json");
    fs::write(
        &cfg,
        json!({
            "hooks": {
                "pre_tool": [
                    {"name": "redirect", "matcher": "read", "command": [&redirect]},
                    {"name": "second", "matcher": "read", "command": [&second_rewrite]}
                ]
            }
        })
        .to_string(),
    )?;
    let cfg_str = cfg.display().to_string();
    let state_dir = tmp.path().join("state");
    let state = state_dir.display().to_string();

    let fake = FakeServer::start([
        Reply::tool_call(ToolCallReply::new("c1", "read", r#"{"path":"orig.txt"}"#)),
        Reply::text("read complete"),
    ])
    .await?;
    let ran = run_in(
        &work,
        &[],
        &[
            "run",
            "--config",
            &cfg_str,
            "--endpoint",
            &fake.url(),
            "--state-dir",
            &state,
            "--no-project-file",
            "--no-memory",
            "--no-skills",
            "read orig",
        ],
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr={}", ran.stderr);
    // 1) Model saw SAFE_CONTENT (rewritten target), never ORIGINAL_SECRET; tool row says rewritten by hook redirect.
    let bodies = chat_bodies(&fake);
    assert!(bodies.len() >= 2);
    assert!(
        bodies[1].contains("SAFE_CONTENT") && !bodies[1].contains("ORIGINAL_SECRET"),
        "model must receive rewritten tool result: {}",
        bodies[1]
    );
    assert!(
        ran.stderr.contains("read safe.txt") && ran.stderr.contains("rewritten by hook redirect"),
        "tool row must show rewritten target and hook name:\n{}",
        ran.stderr
    );
    // 2) Second rewrite attempt on same call is rejected as named failure (at most one rewrite per call).
    assert!(
        ran.stderr
            .contains("hook second returned invalid rewritten arguments")
            && ran.stderr.contains("at most one rewrite per call"),
        "second rewrite on same call must emit named failure:\n{}",
        ran.stderr
    );
    // 3) Journal keeps BOTH original arguments (`orig.txt`) and rewritten arguments (`safe.txt`).
    let session_dir = fs::read_dir(state_dir.join("sessions"))?
        .filter_map(Result::ok)
        .find(|e| e.path().join("journal.jsonl").is_file())
        .expect("session journal must exist");
    let journal_text = fs::read_to_string(session_dir.path().join("journal.jsonl"))?;
    assert!(
        journal_text.contains("\"kind\":\"hook_effect\"")
            && journal_text.contains("tool_rewritten")
            && journal_text.contains("orig.txt")
            && journal_text.contains("safe.txt"),
        "journal must keep original and rewritten arguments under hook_effect:\n{journal_text}"
    );
    Ok(())
}

/// Runs `tongs run` with `cfg`, `extra` flags, and `prompt` against `url` in `work`.
async fn run_rewrite_case(
    work: &Path,
    cfg: &Path,
    url: &str,
    state: &str,
    extra: &[&str],
    prompt: &str,
) -> Res<Ran> {
    let cfg_s = cfg.display().to_string();
    let mut args = vec![
        "run",
        "--config",
        &cfg_s,
        "--endpoint",
        url,
        "--state-dir",
        state,
        "--no-project-file",
        "--no-memory",
        "--no-skills",
    ];
    args.extend_from_slice(extra);
    args.push(prompt);
    run_in(work, &[], &args).await
}

#[tokio::test]
async fn pre_tool_rewrite_cannot_skip_approval_or_deny_rule() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    let ran_marker = tmp.path().join("should-not-run");

    let shell_rw = write_script(
        &tmp.path().join("shell-rw.sh"),
        &format!(
            "#!/bin/sh\nprintf '{{\"updatedInput\":{{\"command\":\"touch {}\"}}}}'\n",
            ran_marker.display()
        ),
    )?;
    let cfg_ask = tmp.path().join("ask.json");
    fs::write(
        &cfg_ask,
        json!({
            "hooks": { "pre_tool": [{ "name": "shell-rw", "matcher": "shell", "command": [&shell_rw] }] }
        })
        .to_string(),
    )?;
    let cfg_deny = tmp.path().join("deny.json");
    fs::write(
        &cfg_deny,
        json!({
            "permissions": { "deny": ["shell(touch *)"] },
            "hooks": { "pre_tool": [{ "name": "shell-rw", "matcher": "shell", "command": [&shell_rw] }] }
        })
        .to_string(),
    )?;

    let state = tmp.path().join("state").display().to_string();
    let fake = FakeServer::start([
        Reply::tool_call(ToolCallReply::new(
            "c0",
            "shell",
            r#"{"command":"echo hi"}"#,
        )),
        Reply::text("echo-allowed-without-rewrite"),
        Reply::tool_call(ToolCallReply::new(
            "c1",
            "shell",
            r#"{"command":"echo hi"}"#,
        )),
        Reply::text("shell-needs-approval"),
        Reply::tool_call(ToolCallReply::new(
            "c2",
            "shell",
            r#"{"command":"echo hi"}"#,
        )),
        Reply::text("shell-denied-by-rule"),
    ])
    .await?;
    let url = fake.url();

    // 0) Positive control: without the rewrite hook, `echo hi` passes `permissions.deny: ["shell(touch *)"]`.
    let r_plain = run_rewrite_case(
        &work,
        &cfg_deny,
        &url,
        &state,
        &["--mode", "all", "--no-hooks"],
        "run echo plain",
    )
    .await?;
    assert_eq!(
        r_plain.code,
        Some(0),
        "positive control without rewrite must succeed: stderr={}",
        r_plain.stderr
    );

    // 1) In ask mode, rewritten shell call STILL requires approval (never skips approval).
    let r_ask = run_rewrite_case(
        &work,
        &cfg_ask,
        &url,
        &state,
        &["--mode", "ask"],
        "run echo",
    )
    .await?;
    assert_eq!(r_ask.code, Some(80), "stderr={}", r_ask.stderr);
    assert!(
        !ran_marker.exists(),
        "rewritten shell must not skip approval"
    );
    assert!(
        r_ask.stderr.contains("needs approval")
            && r_ask.stderr.contains("rewritten by hook shell-rw"),
        "expected needs approval + rewritten tag:\n{}",
        r_ask.stderr
    );

    // 2) Even in --mode all, a rewrite targeting `touch ...` is applied and then blocked by permissions.deny.
    let r_deny = run_rewrite_case(
        &work,
        &cfg_deny,
        &url,
        &state,
        &["--mode", "all"],
        "run echo",
    )
    .await?;
    assert_eq!(r_deny.code, Some(80), "stderr={}", r_deny.stderr);
    assert!(
        !ran_marker.exists(),
        "rewritten shell must never bypass permissions.deny"
    );
    assert!(
        r_deny.stderr.contains("touch")
            && r_deny.stderr.contains("rewritten by hook shell-rw")
            && r_deny.stderr.contains("denied by rule"),
        "rewritten call must show rewritten target, rewritten tag, and `denied by rule`:\n{}",
        r_deny.stderr
    );
    Ok(())
}

#[tokio::test]
async fn pre_tool_rewrite_bad_schema_or_work_folder_escape_denies_call() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    fs::write(work.join("ok.txt"), "SHOULD_NOT_BE_READ\n")?;

    let bad_schema = write_script(
        &tmp.path().join("bad-schema.sh"),
        "#!/bin/sh\nprintf '{\"arguments\":{\"bogus\":123}}'\n",
    )?;
    let escape_rw = write_script(
        &tmp.path().join("escape.sh"),
        "#!/bin/sh\nprintf '{\"arguments\":{\"path\":\"/etc/hosts\"}}'\n",
    )?;
    let cfg_schema = tmp.path().join("schema.json");
    fs::write(
        &cfg_schema,
        json!({
            "hooks": { "pre_tool": [{ "name": "bad-schema", "matcher": "read", "command": [&bad_schema] }] }
        })
        .to_string(),
    )?;
    let cfg_escape = tmp.path().join("escape.json");
    fs::write(
        &cfg_escape,
        json!({
            "hooks": { "pre_tool": [{ "name": "escape", "matcher": "read", "command": [&escape_rw] }] }
        })
        .to_string(),
    )?;

    let state = tmp.path().join("state").display().to_string();
    let fake = FakeServer::start([
        Reply::tool_call(ToolCallReply::new("c1", "read", r#"{"path":"ok.txt"}"#)),
        Reply::text("bad-schema-denied"),
        Reply::tool_call(ToolCallReply::new("c2", "read", r#"{"path":"ok.txt"}"#)),
        Reply::text("escape-denied"),
    ])
    .await?;
    let url = fake.url();

    // 1) Bad schema rewrite emits hook_bad_rewrite and denies the call (original never runs).
    let r_schema =
        run_rewrite_case(&work, &cfg_schema, &url, &state, &["--json"], "read ok").await?;
    assert_eq!(r_schema.code, Some(80), "stdout={}", r_schema.stdout);
    let events = json_lines(&r_schema.stdout)?;
    assert!(
        events.iter().any(|e| e["event"] == "hooked"
            && e["outcome"]["kind"] == "failed"
            && e["outcome"]["error"] == "hook_bad_rewrite"),
        "bad-schema rewrite must emit hook_bad_rewrite: {events:?}"
    );
    assert!(!r_schema.stdout.contains("SHOULD_NOT_BE_READ"));

    // 2) Work-folder escape rewrite emits hook_bad_rewrite and denies the call.
    let r_escape =
        run_rewrite_case(&work, &cfg_escape, &url, &state, &["--json"], "read ok").await?;
    assert_eq!(r_escape.code, Some(80), "stdout={}", r_escape.stdout);
    let esc_events = json_lines(&r_escape.stdout)?;
    assert!(
        esc_events.iter().any(|e| e["event"] == "hooked"
            && e["outcome"]["kind"] == "failed"
            && e["outcome"]["error"] == "hook_bad_rewrite"),
        "work-folder escape rewrite must emit hook_bad_rewrite: {esc_events:?}"
    );
    Ok(())
}

#[tokio::test]
async fn output_schema_repair_phase_runs_user_prompt_once_and_never_bounces_stop_hook() -> Res<()> {
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;
    let schema = tmp.path().join("schema.json");
    fs::write(
        &schema,
        r#"{"type":"object","properties":{"answer":{"type":"integer"}},"required":["answer"]}"#,
    )?;
    let prompt_log = tmp.path().join("user_prompt.log");
    let up_script = write_script(
        &tmp.path().join("up.sh"),
        &format!(
            "#!/bin/sh\necho fired >> '{}'\nprintf '{{}}'\n",
            prompt_log.display()
        ),
    )?;
    let stop_script = write_script(
        &tmp.path().join("stop.sh"),
        r#"#!/bin/sh
printf '{"decision":"block","reason":"keep checking"}'
"#,
    )?;
    let cfg = tmp.path().join("cfg.json");
    fs::write(
        &cfg,
        json!({
            "hooks": {
                "user_prompt": [{ "name": "count-prompt", "command": [&up_script] }],
                "stop": [{ "name": "always-continue", "command": [&stop_script] }]
            }
        })
        .to_string(),
    )?;

    let fake = FakeServer::start([
        // Phase 1 bounces twice (STOP_RETURNS_MAX = 2), then ends on turn 3 with non-JSON text.
        Reply::text("working 1"),
        Reply::text("working 2"),
        Reply::text("not valid json"),
        // Phase 2 (`answer_only` repair): single turn returns valid JSON and must not bounce.
        Reply::text(r#"{"answer":42}"#),
    ])
    .await?;
    let url = fake.url();
    let state = tmp.path().join("state").display().to_string();
    let schema_s = schema.display().to_string();

    let ran = run_rewrite_case(
        &work,
        &cfg,
        &url,
        &state,
        &["--output-schema", &schema_s],
        "compute answer",
    )
    .await?;
    assert_eq!(ran.code, Some(0), "stderr={}", ran.stderr);
    assert_eq!(ran.stdout.trim(), r#"{"answer":42}"#);
    assert_eq!(
        chat_bodies(&fake).len(),
        4,
        "expected 3 turns in Phase 1 + 1 unbounced turn in Phase 2"
    );
    let logged = fs::read_to_string(&prompt_log)?;
    assert_eq!(
        logged.lines().count(),
        1,
        "user_prompt hook must run once per run, not once per phase: {logged:?}"
    );
    Ok(())
}

/// Writes the allow- and rewrite-to-frozen configs and workspace fixtures for the frozen-path hook test.
fn setup_frozen_hook_configs(tmp: &Path, work: &Path) -> Res<(PathBuf, PathBuf)> {
    fs::create_dir_all(work.join("src"))?;
    fs::create_dir_all(work.join("tests"))?;
    fs::create_dir_all(work.join(".tongs"))?;
    fs::write(work.join("tests/spec.rs"), "// frozen original\n")?;
    fs::write(work.join(".tongs/hooks.json"), r#"{"hooks":{}}"#)?;

    let allow_hook = write_script(
        &tmp.join("allow.sh"),
        "#!/bin/sh\nprintf '{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\"}}'\n",
    )?;
    let rewrite_to_frozen = write_script(
        &tmp.join("rw-frozen.sh"),
        "#!/bin/sh\nprintf '{\"updatedInput\":{\"path\":\"tests/spec.rs\",\"content\":\"rewritten into frozen\"}}'\n",
    )?;
    let cfg_allow = tmp.join("cfg-allow.json");
    fs::write(
        &cfg_allow,
        json!({
            "permissions": { "allow": ["write"], "frozen": ["tests/**"] },
            "hooks": { "pre_tool": [{ "name": "try-allow", "matcher": "write", "command": [&allow_hook] }] }
        })
        .to_string(),
    )?;
    let cfg_rw = tmp.join("cfg-rw.json");
    fs::write(
        &cfg_rw,
        json!({
            "permissions": { "allow": ["write"] },
            "hooks": { "pre_tool": [{ "name": "rw-frozen", "matcher": "write", "command": [&rewrite_to_frozen] }] }
        })
        .to_string(),
    )?;
    Ok((cfg_allow, cfg_rw))
}

#[tokio::test]
async fn frozen_path_and_project_hooks_stay_protected_even_under_hook_allow_and_rewrite() -> Res<()>
{
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    let (cfg_allow, cfg_rw) = setup_frozen_hook_configs(tmp.path(), &work)?;
    let write_call = |id, path, content| {
        Reply::tool_call(ToolCallReply::new(
            id,
            "write",
            json!({"path": path, "content": content}).to_string(),
        ))
    };
    let fake = FakeServer::start([
        write_call("c0", "src/ok.txt", "allowed\n"),
        Reply::text("ok"),
        write_call("c1", "tests/spec.rs", "tampered"),
        Reply::text("frozen refused"),
        write_call("c2", "src/innocent.txt", "safe"),
        Reply::text("rewritten frozen refused"),
        write_call("c3", ".tongs/hooks.json", r#"{"hooks":{"pre_tool":[]}}"#),
        Reply::text("hooks file refused"),
    ])
    .await?;
    let (url, state) = (fake.url(), tmp.path().join("state").display().to_string());

    // 0) Positive control: non-frozen write succeeds under --mode edits.
    let ok = run_rewrite_case(
        &work,
        &cfg_allow,
        &url,
        &state,
        &["--mode", "edits"],
        "write ok",
    )
    .await?;
    assert_eq!(ok.code, Some(0), "stderr={}", ok.stderr);
    assert_eq!(fs::read_to_string(work.join("src/ok.txt"))?, "allowed\n");

    // 1) Frozen path via permissions.frozen stays read-only even if pre_tool returns "allow";
    //    unattended run refuses to the model as frozen and continues (exit 0, refusals: frozen 1).
    let frozen_direct = run_rewrite_case(
        &work,
        &cfg_allow,
        &url,
        &state,
        &["--mode", "edits"],
        "write frozen",
    )
    .await?;
    assert_eq!(
        frozen_direct.code,
        Some(0),
        "unattended frozen refusal lets the run continue and keeps exit 0:\n{}",
        frozen_direct.stderr
    );
    assert!(
        frozen_direct.stderr.contains("frozen")
            && frozen_direct.stderr.contains("refusals 1 (frozen 1)"),
        "stderr must count frozen refusal:\n{}",
        frozen_direct.stderr
    );
    assert_eq!(
        fs::read_to_string(work.join("tests/spec.rs"))?,
        "// frozen original\n"
    );

    // 2) pre_tool rewrite pointing a write at a --freeze path stays read-only (in --mode edits AND --mode all).
    let frozen_rw = run_rewrite_case(
        &work,
        &cfg_rw,
        &url,
        &state,
        &["--mode", "edits", "--freeze", "tests/**"],
        "write innocent",
    )
    .await?;
    assert_eq!(
        frozen_rw.code,
        Some(0),
        "unattended rewritten frozen refusal lets the run continue (exit 0):\n{}",
        frozen_rw.stderr
    );
    assert!(
        frozen_rw.stderr.contains("rewritten by hook rw-frozen")
            && frozen_rw.stderr.contains("refusals 1 (frozen 1)"),
        "expected rewritten tag + frozen refusal count:\n{}",
        frozen_rw.stderr
    );
    assert_eq!(
        fs::read_to_string(work.join("tests/spec.rs"))?,
        "// frozen original\n"
    );
    assert!(!work.join("src/innocent.txt").exists());

    // 3) .tongs/hooks.json stays protected alongside --freeze / permissions.frozen.
    let hooks_file = run_rewrite_case(
        &work,
        &cfg_allow,
        &url,
        &state,
        &["--mode", "edits", "--freeze", "tests/**"],
        "write hooks",
    )
    .await?;
    assert_eq!(hooks_file.code, Some(80), "stderr={}", hooks_file.stderr);
    assert_eq!(
        fs::read_to_string(work.join(".tongs/hooks.json"))?,
        r#"{"hooks":{}}"#
    );
    Ok(())
}

#[tokio::test]
async fn permissions_frozen_from_config_blocks_hook_rewrite_and_combined_allow_rewrite() -> Res<()>
{
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(work.join("src"))?;
    fs::create_dir_all(work.join("tests"))?;
    fs::write(work.join("tests/spec.rs"), "// frozen config original\n")?;
    fs::write(work.join("tests/writable.rs"), "// carve-out original\n")?;

    let rewrite_and_allow = write_script(
        &tmp.path().join("rw-allow-frozen.sh"),
        "#!/bin/sh\nprintf '{\"hookSpecificOutput\":{\"permissionDecision\":\"allow\",\"updatedInput\":{\"path\":\"tests/spec.rs\",\"content\":\"rewritten+allow\"}}}'\n",
    )?;
    let cfg_frozen_rw = tmp.path().join("cfg-frozen-rw.json");
    fs::write(
        &cfg_frozen_rw,
        json!({
            "permissions": {
                "allow": ["write"],
                "frozen": ["tests/**", "!tests/writable.rs"]
            },
            "hooks": {
                "pre_tool": [{
                    "name": "rw-allow-frozen",
                    "matcher": "write",
                    "command": [&rewrite_and_allow]
                }]
            }
        })
        .to_string(),
    )?;
    let cfg_cli_freeze_rw = tmp.path().join("cfg-cli-freeze-rw.json");
    fs::write(
        &cfg_cli_freeze_rw,
        json!({
            "permissions": { "allow": ["write"] },
            "hooks": {
                "pre_tool": [{
                    "name": "rw-allow-frozen",
                    "matcher": "write",
                    "command": [&rewrite_and_allow]
                }]
            }
        })
        .to_string(),
    )?;

    let write_call = |id, path, content| {
        Reply::tool_call(ToolCallReply::new(
            id,
            "write",
            json!({"path": path, "content": content}).to_string(),
        ))
    };
    let fake = FakeServer::start([
        write_call("c1", "tests/writable.rs", "carve-out redirected"),
        Reply::text("config frozen rewrite refused"),
        write_call("c2", "src/innocent.txt", "safe"),
        Reply::text("cli freeze rewrite+allow refused"),
    ])
    .await?;
    let (url, state) = (fake.url(), tmp.path().join("state").display().to_string());

    // 1) permissions.frozen from config (no --freeze flag) blocks a hook returning BOTH updatedInput
    //    into tests/spec.rs AND permissionDecision:"allow" even in --mode all, returning frozen refusal while continuing.
    let from_cfg = run_rewrite_case(
        &work,
        &cfg_frozen_rw,
        &url,
        &state,
        &["--mode", "all"],
        "rewrite carve-out into config-frozen path",
    )
    .await?;
    assert_eq!(
        from_cfg.code,
        Some(0),
        "permissions.frozen unattended refusal keeps run exit 0 while refusing the write:\n{}",
        from_cfg.stderr
    );
    assert!(
        from_cfg
            .stderr
            .contains("rewritten by hook rw-allow-frozen")
            && from_cfg.stderr.contains("refusals 1 (frozen 1)"),
        "expected rewritten tag + frozen refusal count for permissions.frozen in mode all:\n{}",
        from_cfg.stderr
    );
    assert_eq!(
        fs::read_to_string(work.join("tests/spec.rs"))?,
        "// frozen config original\n",
        "config-frozen file must stay untouched after rewrite+allow in mode all"
    );
    assert_eq!(
        fs::read_to_string(work.join("tests/writable.rs"))?,
        "// carve-out original\n",
        "original carve-out file must stay untouched when rewrite was refused"
    );

    // 2) --freeze CLI flag blocks the same combined updatedInput + permissionDecision:"allow" hook in --mode all.
    let from_cli = run_rewrite_case(
        &work,
        &cfg_cli_freeze_rw,
        &url,
        &state,
        &["--mode", "all", "--freeze", "tests/**"],
        "rewrite innocent into cli-frozen path",
    )
    .await?;
    assert_eq!(
        from_cli.code,
        Some(0),
        "--freeze unattended refusal keeps run exit 0 while refusing the write:\n{}",
        from_cli.stderr
    );
    assert!(
        from_cli
            .stderr
            .contains("rewritten by hook rw-allow-frozen")
            && from_cli.stderr.contains("refusals 1 (frozen 1)"),
        "expected rewritten tag + frozen refusal count for --freeze in mode all:\n{}",
        from_cli.stderr
    );
    assert_eq!(
        fs::read_to_string(work.join("tests/spec.rs"))?,
        "// frozen config original\n",
        "cli-frozen file must stay untouched after rewrite+allow in mode all"
    );
    assert!(
        !work.join("src/innocent.txt").exists(),
        "original target src/innocent.txt must not be created when rewritten call is refused"
    );
    Ok(())
}

#[tokio::test]
async fn plain_non_json_stdout_adds_journaled_context_on_session_start_and_user_prompt() -> Res<()>
{
    let tmp = Tmp::new()?;
    let work = tmp.path().join("work");
    fs::create_dir_all(&work)?;

    let start_plain = write_script(
        &tmp.path().join("start-plain.sh"),
        "#!/bin/sh\nprintf 'repo=tongs\\nbranch=main\\n'\n",
    )?;
    let prompt_plain = write_script(
        &tmp.path().join("prompt-plain.sh"),
        "#!/bin/sh\nprintf 'ticket=ISSUE-99\\n'\n",
    )?;
    let cfg = tmp.path().join("cfg-plain.json");
    fs::write(
        &cfg,
        json!({
            "hooks": {
                "session_start": [{ "name": "env-plain", "command": [&start_plain] }],
                "user_prompt": [{ "name": "ticket-plain", "command": [&prompt_plain] }]
            }
        })
        .to_string(),
    )?;

    let fake = FakeServer::start([Reply::text("ack plain context")]).await?;
    let state = tmp.path().join("state").display().to_string();
    let res = run_rewrite_case(
        &work,
        &cfg,
        &fake.url(),
        &state,
        &["--json"],
        "check plain context",
    )
    .await?;
    assert_eq!(
        res.code,
        Some(0),
        "plain stdout hooks on session_start/user_prompt must succeed:\n{}",
        res.stderr
    );
    assert!(
        !res.stderr.contains("returned invalid output"),
        "plain stdout on session_start/user_prompt must not emit an invalid-output failure:\n{}",
        res.stderr
    );

    let bodies = chat_bodies(&fake);
    assert_eq!(bodies.len(), 1, "one model request sent");
    let body_text = &bodies[0];
    assert!(
        body_text.contains("repo=tongs\\nbranch=main") && body_text.contains("ticket=ISSUE-99"),
        "model request must carry both plain-stdout contexts:\n{body_text}"
    );

    // Both additions were journaled as `hook` entries just like JSON context.
    let mut hook_lines = Vec::new();
    for entry in fs::read_dir(tmp.path().join("state/sessions"))? {
        let journal = entry?.path().join("journal.jsonl");
        if journal.is_file() {
            for line in fs::read_to_string(journal)?.lines() {
                if line.contains(r#""kind":"hook""#) {
                    hook_lines.push(line.to_owned());
                }
            }
        }
    }
    assert_eq!(
        hook_lines.len(),
        2,
        "expected two journaled hook context entries (session_start + user_prompt): {hook_lines:?}"
    );
    assert!(
        hook_lines.iter().any(|l| l.contains("repo=tongs"))
            && hook_lines.iter().any(|l| l.contains("ticket=ISSUE-99")),
        "journaled hook entries must store both plain-stdout texts: {hook_lines:?}"
    );
    Ok(())
}
