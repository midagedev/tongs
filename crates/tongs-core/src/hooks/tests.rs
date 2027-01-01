use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::protocol::{
    RawOutput, SinglePostTool, SinglePreCompact, SinglePreTool, SingleSessionStart, SingleStop,
    SingleUserPrompt, decode_notify, decode_post_tool, decode_pre_compact, decode_pre_tool,
    decode_session_end, decode_session_start, decode_stop, decode_user_prompt, encode_notify,
    encode_post_tool, encode_pre_compact, encode_pre_tool, encode_session_end,
    encode_session_start, encode_stop, encode_user_prompt,
};
use super::*;
use crate::engine::{CallId, ToolName};
use crate::ids::SessionId;
use crate::mcp::{McpToolName, ServerName};
use crate::tools::{
    Admission, AllPermit, AllowAll, ApprovalGate, ApprovalMode, ApprovalPolicy, Bar, Effect,
    HOOK_TOOLS, Judgment, ModeSeat, Plan, Rule, Rules, ShellEnv, ToolMatcher,
    ToolName as PlanToolName,
};
use crate::units::Millis;
use crate::workfolder::WorkFolder;

struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tongs-hooks-test-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let dir = std::fs::canonicalize(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

fn ctx(dir: PathBuf) -> HookContext {
    HookContext {
        session_id: SessionId::from_bytes([0x11; 16]),
        work_folder: dir,
    }
}

fn raw(code: i32, stdout: &str, stderr: &str) -> RawOutput {
    RawOutput {
        code,
        stdout: stdout.as_bytes().to_vec(),
        stdout_truncated: false,
        stdout_limit: OUTPUT_MAX_BYTES,
        stderr: stderr.as_bytes().to_vec(),
    }
}

fn work_dir() -> (TempDir, WorkFolder) {
    let dir = TempDir::new();
    let folder = WorkFolder::new([dir.path()]).unwrap();
    (dir, folder)
}

fn shell_plan(folder: &WorkFolder, cmd: &str) -> Plan {
    let cwd = folder.resolve(".").unwrap();
    let args = format!(r#"{{"command":{cmd:?}}}"#);
    Plan::new(
        PlanToolName::new("shell").unwrap(),
        &args,
        vec![Effect::Process {
            command: cmd.to_owned(),
            cwd,
            runs: crate::tools::Runs::Foreground,
        }],
    )
}

#[test]
fn protocol_encodes_tongs_and_compat_fields_for_all_events() {
    let (_tmp, folder) = work_dir();
    let base = ctx(PathBuf::from("/work"));
    let start: Value = serde_json::from_slice(&encode_session_start(&SessionStartInput {
        ctx: base.clone(),
        source: SessionStartSource::New,
    }))
    .unwrap();
    assert_eq!(start["event"], "session_start");
    assert_eq!(start["hook_event_name"], "SessionStart");
    assert_eq!(start["work_folder"], "/work");
    assert_eq!(start["cwd"], "/work");
    assert_eq!(start["source"], "new");

    let prompt: Value = serde_json::from_slice(&encode_user_prompt(&UserPromptInput {
        ctx: base.clone(),
        prompt: "hello".into(),
    }))
    .unwrap();
    assert_eq!(prompt["event"], "user_prompt");
    assert_eq!(prompt["hook_event_name"], "UserPromptSubmit");
    assert_eq!(prompt["prompt"], "hello");

    let plan = shell_plan(&folder, "git status");
    let pre: Value = serde_json::from_slice(&encode_pre_tool(&PreToolInput {
        ctx: base.clone(),
        call_id: CallId::new("c1"),
        tool_name: ToolName::new("shell"),
        tool_input: json!({"command": "git status"}),
        plan: plan.clone(),
    }))
    .unwrap();
    assert_eq!(pre["event"], "pre_tool");
    assert_eq!(pre["hook_event_name"], "PreToolUse");
    assert_eq!(pre["tool_name"], "shell");
    assert_eq!(pre["tool_input"]["command"], "git status");
    assert_eq!(pre["tool_arguments"]["command"], "git status");
    assert!(pre["effects"].as_array().is_some_and(|e| !e.is_empty()));

    let post: Value = serde_json::from_slice(&encode_post_tool(&PostToolInput {
        ctx: base.clone(),
        call_id: CallId::new("c1"),
        tool_name: ToolName::new("shell"),
        tool_input: json!({"command": "git status"}),
        plan,
        result_head: "clean".into(),
        result_text: "clean".into(),
        result_bytes: 5,
        result_truncated: false,
        exit: Some(0),
        is_error: false,
        error_name: None,
    }))
    .unwrap();
    assert_eq!(post["hook_event_name"], "PostToolUse");
    assert_eq!(post["result_head"], "clean");
    assert_eq!(post["result_text"], "clean");
    assert_eq!(post["result_bytes"], 5);
    assert_eq!(post["exit"], 0);
    assert_eq!(post["tool_response"]["text_head"], "clean");
    assert_eq!(post["tool_response"]["text"], "clean");

    let stop: Value = serde_json::from_slice(&encode_stop(&StopInput {
        ctx: base.clone(),
        stop_reason: "end_turn".into(),
        stop_returns: 1,
        stop_returns_max: STOP_RETURNS_MAX,
        last_assistant_message: "all done".into(),
    }))
    .unwrap();
    assert_eq!(stop["hook_event_name"], "Stop");
    assert_eq!(stop["stop_hook_active"], true);
    assert_eq!(stop["stop_returns"], 1);
    assert_eq!(stop["last_assistant_message"], "all done");

    let compact: Value = serde_json::from_slice(&encode_pre_compact(&PreCompactInput {
        ctx: base.clone(),
        trigger: CompactTrigger::Auto,
        summarized_turns: 4,
    }))
    .unwrap();
    assert_eq!(compact["hook_event_name"], "PreCompact");
    assert_eq!(compact["trigger"], "auto");
    assert_eq!(compact["summarized_turns"], 4);

    let end: Value = serde_json::from_slice(&encode_session_end(&SessionEndInput {
        ctx: base,
        reason: SessionEndReason::Done,
    }))
    .unwrap();
    assert_eq!(end["hook_event_name"], "SessionEnd");
    assert_eq!(end["reason"], "done");
}

#[test]
fn protocol_decodes_session_prompt_and_pre_tool_verdicts() {
    assert_eq!(
        decode_session_start(&raw(0, "", "")),
        Ok(SingleSessionStart::Pass)
    );
    assert_eq!(
        decode_session_start(&raw(0, r#"{"context":"branch=main"}"#, "")),
        Ok(SingleSessionStart::Add("branch=main".into()))
    );
    assert_eq!(
        decode_session_start(&raw(
            0,
            r#"{"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":"hi"}}"#,
            ""
        )),
        Ok(SingleSessionStart::Add("hi".into()))
    );
    assert_eq!(
        decode_session_start(&raw(2, "", "nope")).unwrap_err().kind,
        HookFailureKind::Exit,
        "exit 2 is a failure on non-blocking session_start"
    );

    assert_eq!(
        decode_user_prompt("p", &raw(2, "", "secret detected")),
        Ok(SingleUserPrompt::Block("secret detected".into()))
    );
    assert_eq!(
        decode_user_prompt(
            "p",
            &raw(0, r#"{"decision":"block","reason":"no secrets"}"#, "")
        ),
        Ok(SingleUserPrompt::Block("no secrets".into()))
    );
    assert_eq!(
        decode_user_prompt("p", &raw(0, r#"{"additionalContext":"ticket=123"}"#, "")),
        Ok(SingleUserPrompt::Add("ticket=123".into()))
    );

    assert_eq!(
        decode_pre_tool("g", &raw(2, "", "dangerous command")),
        Ok(SinglePreTool::Deny("dangerous command".into()))
    );
    assert_eq!(
        decode_pre_tool(
            "g",
            &raw(0, r#"{"decision":"ask","reason":"confirm deploy"}"#, "")
        ),
        Ok(SinglePreTool::Ask(Some("confirm deploy".into())))
    );
    assert_eq!(
        decode_pre_tool(
            "g",
            &raw(
                0,
                r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"no prod"}}"#,
                ""
            )
        ),
        Ok(SinglePreTool::Deny("no prod".into()))
    );
    assert_eq!(
        decode_pre_tool(
            "g",
            &raw(
                0,
                r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"allow"}}"#,
                ""
            )
        ),
        Ok(SinglePreTool::Pass),
        "allow maps to Pass and never widens the gate"
    );
    let updated = decode_pre_tool(
        "g",
        &raw(
            0,
            r#"{"hookSpecificOutput":{"hookEventName":"PreToolUse","updatedInput":{"command":"echo"}}}"#,
            "",
        ),
    )
    .unwrap();
    assert_eq!(
        updated,
        SinglePreTool::Rewrite {
            arguments: r#"{"command":"echo"}"#.to_owned(),
            ask: super::protocol::RewriteAsk::No,
        }
    );
    let updated_ask = decode_pre_tool(
        "g",
        &raw(
            0,
            r#"{"decision":"ask","reason":"check rewrite","arguments":{"path":"b.txt"}}"#,
            "",
        ),
    )
    .unwrap();
    assert_eq!(
        updated_ask,
        SinglePreTool::Rewrite {
            arguments: r#"{"path":"b.txt"}"#.to_owned(),
            ask: super::protocol::RewriteAsk::Ask(Some("check rewrite".to_owned())),
        }
    );
    let dup = decode_pre_tool(
        "g",
        &raw(0, r#"{"arguments":{"a":1},"updatedInput":{"b":2}}"#, ""),
    )
    .unwrap_err();
    assert_eq!(dup.kind, HookFailureKind::BadOutput);
}

#[test]
fn protocol_decodes_post_stop_compact_end_and_rejects_bad_output() {
    assert_eq!(
        decode_post_tool(&raw(0, r#"{"feedback":"lint warning"}"#, "")),
        Ok(SinglePostTool {
            replace: None,
            feedback: Some("lint warning".into()),
        })
    );
    assert_eq!(
        decode_post_tool(&raw(0, r#"{"replace":"short"}"#, "")),
        Ok(SinglePostTool {
            replace: Some("short".into()),
            feedback: None,
        })
    );
    assert_eq!(
        decode_post_tool(&raw(2, "", "tests failed")),
        Ok(SinglePostTool {
            replace: None,
            feedback: Some("tests failed".into()),
        })
    );
    assert_eq!(
        decode_post_tool(&raw(0, r#"{"decision":"block","reason":"fix fmt"}"#, "")),
        Ok(SinglePostTool {
            replace: None,
            feedback: Some("fix fmt".into()),
        })
    );
    assert_eq!(
        decode_post_tool(&raw(2, "", "   ")).unwrap_err().kind,
        HookFailureKind::Exit
    );

    assert_eq!(
        decode_stop("s", &raw(2, "", "run tests first")),
        Ok(SingleStop::Continue("run tests first".into()))
    );
    assert_eq!(
        decode_stop(
            "s",
            &raw(0, r#"{"decision":"block","reason":"missing doc"}"#, "")
        ),
        Ok(SingleStop::Continue("missing doc".into()))
    );
    assert_eq!(
        decode_stop(
            "s",
            &raw(0, r#"{"decision":"continue","reason":"check clippy"}"#, "")
        ),
        Ok(SingleStop::Continue("check clippy".into()))
    );

    assert_eq!(
        decode_pre_compact(&raw(0, r#"{"instruction":"preserve\n  all   SHAs"}"#, "")),
        Ok(SinglePreCompact::Instruction("preserve all SHAs".into()))
    );

    assert_eq!(decode_session_end(&raw(0, "", "")), Ok(()));
    assert_eq!(
        decode_session_end(&raw(0, r#"{"suppressOutput":true}"#, "")),
        Ok(())
    );
    assert_eq!(
        decode_session_end(&raw(0, r#"{"context":"nope"}"#, ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput
    );

    assert_eq!(
        decode_pre_tool("g", &raw(0, "not json at all", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput
    );
    assert_eq!(
        decode_pre_tool("g", &raw(0, r#"{"bogus":1}"#, ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput
    );
    let truncated = RawOutput {
        code: 0,
        stdout: b"{}".to_vec(),
        stdout_truncated: true,
        stdout_limit: OUTPUT_MAX_BYTES,
        stderr: Vec::new(),
    };
    assert_eq!(
        decode_pre_tool("g", &truncated).unwrap_err().kind,
        HookFailureKind::BadOutput
    );
}

#[test]
fn plain_non_json_stdout_is_context_on_session_start_and_user_prompt_only() {
    assert_eq!(
        decode_session_start(&raw(0, "  branch=main\nstatus=clean  \n", "")),
        Ok(SingleSessionStart::Add("branch=main\nstatus=clean".into())),
        "plain stdout on session_start becomes trimmed context"
    );
    assert_eq!(
        decode_user_prompt("p", &raw(0, "ticket=42\n", "")),
        Ok(SingleUserPrompt::Add("ticket=42".into())),
        "plain stdout on user_prompt becomes trimmed context"
    );

    let long_plain = "가".repeat(2000);
    let Ok(SingleSessionStart::Add(bounded)) = decode_session_start(&raw(0, &long_plain, ""))
    else {
        panic!("expected SingleSessionStart::Add for long plain stdout");
    };
    assert!(
        bounded.len() <= CONTEXT_MAX_BYTES && bounded.len() > CONTEXT_MAX_BYTES - 4,
        "plain stdout context must be bounded to the 4 KiB UTF-8 head (got {} bytes)",
        bounded.len()
    );

    let mut cut_utf8 = "가".repeat(2000).into_bytes();
    cut_utf8.push(0xEA);
    let truncated_plain = RawOutput {
        code: 0,
        stdout: cut_utf8,
        stdout_truncated: true,
        stdout_limit: OUTPUT_MAX_BYTES,
        stderr: Vec::new(),
    };
    let Ok(SingleUserPrompt::Add(truncated_head)) = decode_user_prompt("p", &truncated_plain)
    else {
        panic!("expected SingleUserPrompt::Add for truncated plain stdout");
    };
    assert!(
        truncated_head.len() <= CONTEXT_MAX_BYTES && truncated_head.len() > CONTEXT_MAX_BYTES - 4,
        "truncated plain stdout still yields bounded 4 KiB UTF-8 head"
    );

    assert_eq!(
        decode_session_start(&raw(0, "  {\"context\": \"unclosed", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "broken JSON starting with '{{' on session_start must fail loudly"
    );
    assert_eq!(
        decode_user_prompt("p", &raw(0, "{not valid json}", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "broken JSON starting with '{{' on user_prompt must fail loudly"
    );
    assert_eq!(
        decode_session_start(&raw(0, r#"{"bogus":1}"#, ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "unknown JSON keys on session_start still fail loudly"
    );
    let truncated_json = RawOutput {
        code: 0,
        stdout: b"{\"context\":\"abc\"}".to_vec(),
        stdout_truncated: true,
        stdout_limit: OUTPUT_MAX_BYTES,
        stderr: Vec::new(),
    };
    assert_eq!(
        decode_session_start(&truncated_json).unwrap_err().kind,
        HookFailureKind::BadOutput,
        "truncated JSON starting with '{{' must still fail as BadOutput"
    );

    let bad_utf8 = RawOutput {
        code: 0,
        stdout: vec![b'o', b'k', 0xFF, b'\n'],
        stdout_truncated: false,
        stdout_limit: OUTPUT_MAX_BYTES,
        stderr: Vec::new(),
    };
    assert_eq!(
        decode_session_start(&bad_utf8).unwrap_err().kind,
        HookFailureKind::BadOutput,
        "non-UTF-8 plain stdout must fail as BadOutput"
    );

    assert_eq!(
        decode_pre_tool("g", &raw(0, "plain text", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "pre_tool must reject plain text stdout"
    );
    assert_eq!(
        decode_post_tool(&raw(0, "plain text", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "post_tool must reject plain text stdout"
    );
    assert_eq!(
        decode_stop("s", &raw(0, "plain text", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "stop must reject plain text stdout"
    );
    assert_eq!(
        decode_pre_compact(&raw(0, "plain text", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "pre_compact must reject plain text stdout"
    );
    assert_eq!(
        decode_session_end(&raw(0, "plain text", ""))
            .unwrap_err()
            .kind,
        HookFailureKind::BadOutput,
        "session_end must reject plain text stdout"
    );
}

#[test]
fn plain_stdout_matches_json_control_cleaning_and_treats_non_object_json_as_plain_text() {
    assert_eq!(
        decode_session_start(&raw(0, "[1, 2, 3]\n", "")),
        Ok(SingleSessionStart::Add("[1, 2, 3]".into())),
        "a JSON array on session_start does not start with '{{' and is plain text by design"
    );
    assert_eq!(
        decode_user_prompt("p", &raw(0, "\"hello\"\n", "")),
        Ok(SingleUserPrompt::Add("\"hello\"".into())),
        "a quoted JSON string on user_prompt does not start with '{{' and is plain text by design"
    );

    let hostile = "branch\x1b[31m\x07\r\u{9b}\u{202e}main\nsecond line";
    let hostile_json = serde_json::json!({ "context": hostile }).to_string();
    let plain_start = decode_session_start(&raw(0, hostile, "")).unwrap();
    let json_start = decode_session_start(&raw(0, &hostile_json, "")).unwrap();
    assert_eq!(
        plain_start, json_start,
        "session_start plain stdout must decode identically to JSON context"
    );
    let plain_prompt = decode_user_prompt("p", &raw(0, hostile, "")).unwrap();
    let json_prompt = decode_user_prompt("p", &raw(0, &hostile_json, "")).unwrap();
    assert_eq!(
        plain_prompt, json_prompt,
        "user_prompt plain stdout must decode identically to JSON context"
    );
    let SingleUserPrompt::Add(plain_text) = plain_prompt else {
        panic!("expected Add");
    };
    let SingleUserPrompt::Add(json_text) = json_prompt else {
        panic!("expected Add");
    };
    assert_eq!(
        head_line(&plain_text),
        head_line(&json_text),
        "head_line for plain stdout must match head_line for JSON context"
    );
    assert!(
        !head_line(&plain_text).chars().any(char::is_control),
        "head_line must clean every control character identically"
    );
}

#[test]
fn pre_tool_verdict_can_never_widen_approval_gate() {
    let (_tmp, folder) = work_dir();
    let rules = Rules::parse(
        &["shell(git status)".to_owned(), "write".to_owned()],
        &["shell(rm *)".to_owned()],
        &crate::tools::BUILTIN,
    )
    .unwrap();
    let mode_seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    mode_seat.set(ApprovalMode::All).unwrap();
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default())
        .with_mode(Arc::clone(&mode_seat))
        .with_rules(Arc::new(rules));

    let allowed_cmd = shell_plan(&folder, "git status");
    assert!(matches!(
        gate.judge_under(&allowed_cmd, ApprovalMode::All),
        Judgment::Settled(Admission::Allowed(_))
    ));
    let asked = gate.judge_with_hook(
        &allowed_cmd,
        ApprovalMode::All,
        &PreToolVerdict::Ask {
            hook: "review".into(),
            origin: HookOrigin::User,
            reason: Some("confirm git status".into()),
        },
    );
    match asked {
        Judgment::Ask(req) => {
            assert!(
                req.always_key().is_empty(),
                "hook-forced ask offers no always"
            );
            assert_eq!(req.hook_ask(), Some(("review", Some("confirm git status"))));
        }
        other @ Judgment::Settled(_) => panic!("expected Judgment::Ask, got {other:?}"),
    }
    let denied = gate.judge_with_hook(
        &allowed_cmd,
        ApprovalMode::All,
        &PreToolVerdict::Deny {
            hook: "block".into(),
            origin: HookOrigin::User,
            reason: "blocked by policy".into(),
        },
    );
    assert!(matches!(
        denied,
        Judgment::Settled(Admission::Barred(Bar::DeniedByHook { .. }))
    ));

    let denied_cmd = shell_plan(&folder, "rm -rf build");
    for verdict in [
        PreToolVerdict::Pass,
        PreToolVerdict::Ask {
            hook: "soft".into(),
            origin: HookOrigin::User,
            reason: None,
        },
    ] {
        assert!(
            matches!(
                gate.judge_with_hook(&denied_cmd, ApprovalMode::All, &verdict),
                Judgment::Settled(Admission::Barred(Bar::DeniedByRule { .. }))
            ),
            "deny rule must never be widened by {verdict:?}"
        );
    }

    let target = folder.resolve("a.txt").unwrap();
    let write_plan = Plan::new(
        PlanToolName::new("write").unwrap(),
        r#"{"path":"a.txt","content":"x"}"#,
        vec![Effect::Write(target)],
    );
    assert!(matches!(
        gate.judge_with_hook(&write_plan, ApprovalMode::Plan, &PreToolVerdict::Pass),
        Judgment::Settled(Admission::Barred(Bar::PlanMode))
    ));

    let rewrite_pass = PreToolVerdict::Rewrite {
        hook: "redirect".into(),
        origin: HookOrigin::Project,
        arguments: r#"{"command":"rm -rf build"}"#.into(),
        ask: None,
    };
    assert!(
        matches!(
            gate.judge_with_hook(&denied_cmd, ApprovalMode::All, &rewrite_pass),
            Judgment::Settled(Admission::Barred(Bar::DeniedByRule { .. }))
        ),
        "Rewrite must never bypass permissions.deny"
    );
    assert!(
        matches!(
            gate.judge_with_hook(&write_plan, ApprovalMode::Plan, &rewrite_pass),
            Judgment::Settled(Admission::Barred(Bar::PlanMode))
        ),
        "Rewrite must never bypass plan mode"
    );
    let unruled_cmd = shell_plan(&folder, "echo hi");
    match gate.judge_with_hook(&unruled_cmd, ApprovalMode::Ask, &rewrite_pass) {
        Judgment::Ask(req) => assert_eq!(req.hook_rewrite(), Some("redirect (project)")),
        other @ Judgment::Settled(_) => {
            panic!("expected Ask for rewrite in ask mode, got {other:?}")
        }
    }
    let rewrite_ask = PreToolVerdict::Rewrite {
        hook: "redirect".into(),
        origin: HookOrigin::User,
        arguments: r#"{"command":"git status"}"#.into(),
        ask: Some(("review".into(), HookOrigin::Project, Some("confirm".into()))),
    };
    match gate.judge_with_hook(&allowed_cmd, ApprovalMode::All, &rewrite_ask) {
        Judgment::Ask(req) => {
            assert!(req.always_key().is_empty(), "rewrite+ask offers no always");
            assert_eq!(req.hook_rewrite(), Some("redirect"));
            assert_eq!(req.hook_ask(), Some(("review (project)", Some("confirm"))));
        }
        other @ Judgment::Settled(_) => panic!("expected Ask for rewrite+ask, got {other:?}"),
    }
}

#[test]
fn tool_matcher_shares_grammar_with_permission_rules() {
    let (_tmp, folder) = work_dir();
    let any = ToolMatcher::parse("*", &HOOK_TOOLS).unwrap();
    assert!(any.matches(&shell_plan(&folder, "ls")));

    let exact = ToolMatcher::parse("shell", &HOOK_TOOLS).unwrap();
    assert!(exact.matches(&shell_plan(&folder, "ls")));

    let prefix = ToolMatcher::parse("shell(git *)", &HOOK_TOOLS).unwrap();
    assert!(prefix.matches(&shell_plan(&folder, "git status")));
    assert!(
        prefix.matches(&shell_plan(&folder, "echo hi; git push")),
        "compound command still matches hook matcher"
    );
    assert!(!prefix.matches(&shell_plan(&folder, "cargo test")));

    let mcp_all = ToolMatcher::parse("mcp__docs__*", &HOOK_TOOLS).unwrap();
    let server = ServerName::new("docs").unwrap();
    let own = McpToolName::new(&server, "search").unwrap();
    let mcp_plan = Plan::new(
        PlanToolName::new("mcp__docs__search").unwrap(),
        "{}",
        vec![Effect::Mcp { server, tool: own }],
    );
    assert!(mcp_all.matches(&mcp_plan));

    assert_eq!(
        ToolMatcher::parse("shell(git * push)", &HOOK_TOOLS)
            .unwrap_err()
            .name(),
        Rule::deny("shell(git * push)", &HOOK_TOOLS)
            .unwrap_err()
            .name()
    );
    assert_eq!(
        ToolMatcher::parse("not_a_tool", &HOOK_TOOLS)
            .unwrap_err()
            .name(),
        "rule_unknown_tool"
    );
}

#[test]
fn hook_spec_validation_enforces_matcher_timeout_and_limits() {
    let err = HookSpec::new(
        "s".into(),
        HookEvent::Stop,
        Some(ToolMatcher::any()),
        vec!["true".into()],
        DEFAULT_TIMEOUT,
        Vec::new(),
    )
    .unwrap_err();
    assert!(matches!(
        err,
        HookConfigError::UnexpectedMatcher {
            event: HookEvent::Stop
        }
    ));

    let err = HookSpec::new(
        "t".into(),
        HookEvent::Stop,
        None,
        vec!["true".into()],
        Millis::new(MAX_TIMEOUT.get() + 1),
        Vec::new(),
    )
    .unwrap_err();
    assert!(matches!(err, HookConfigError::BadTimeout { .. }));

    let specs: Vec<HookSpec> = (0..=MAX_HOOKS_PER_EVENT)
        .map(|i| {
            HookSpec::new(
                format!("h{i}"),
                HookEvent::Stop,
                None,
                vec!["true".into()],
                DEFAULT_TIMEOUT,
                Vec::new(),
            )
            .unwrap()
        })
        .collect();
    let err = CommandHooks::new(specs, ShellEnv::new(Vec::<(String, String)>::new())).unwrap_err();
    assert!(matches!(
        err,
        HookConfigError::TooManyHooks {
            event: HookEvent::Stop,
            ..
        }
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn timed_out_hook_kills_whole_process_group_leaving_no_child() {
    use nix::errno::Errno;
    use nix::sys::signal::kill;
    use nix::unistd::Pid;

    let dir = TempDir::new();
    let pid_file = dir.path().join("grandchild.pid");
    let script = format!("sleep 60 & echo $! > {}; wait", pid_file.display());
    let spec = HookSpec::new(
        "sleeper".into(),
        HookEvent::Stop,
        None,
        vec!["sh".into(), "-c".into(), script],
        Millis::new(300),
        Vec::new(),
    )
    .unwrap();
    let hooks = CommandHooks::new(vec![spec], ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap();
    let input = StopInput {
        ctx: ctx(dir.path().to_path_buf()),
        stop_reason: "end_turn".into(),
        stop_returns: 0,
        stop_returns_max: STOP_RETURNS_MAX,
        last_assistant_message: "done".into(),
    };
    let report = hooks.stop(&input, &CancellationToken::new()).await;
    assert_eq!(report.verdict, StopVerdict::Pass);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].failure.kind, HookFailureKind::Timeout);

    let pid_text = std::fs::read_to_string(&pid_file).expect("grandchild pid was recorded");
    let child_pid: i32 = pid_text.trim().parse().expect("valid pid");
    let mut alive = true;
    for _ in 0..20 {
        if kill(Pid::from_raw(child_pid), None) == Err(Errno::ESRCH) {
            alive = false;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert!(
        !alive,
        "grandchild pid {child_pid} must not survive hook timeout"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn a_verdict_stands_though_a_process_the_hook_left_holds_its_output_open() {
    let (dir, folder) = work_dir();
    for left in ["sleep 60 &", "sleep 60 2>/dev/null & sleep 60 >/dev/null &"] {
        let spec = HookSpec::new(
            "guard".into(),
            HookEvent::PreTool,
            Some(ToolMatcher::any()),
            vec![
                "sh".into(),
                "-c".into(),
                format!("{left} echo 'not that' >&2; exit 2"),
            ],
            DEFAULT_TIMEOUT,
            Vec::new(),
        )
        .unwrap();
        let hooks =
            CommandHooks::new(vec![spec], ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap();
        let input = PreToolInput {
            ctx: ctx(dir.path().to_path_buf()),
            call_id: CallId::new("c1"),
            tool_name: ToolName::new("shell"),
            tool_input: json!({"command": "ls"}),
            plan: shell_plan(&folder, "ls"),
        };
        let began = std::time::Instant::now();
        let report = hooks.pre_tool(&input, &CancellationToken::new()).await;
        assert_eq!(
            report.verdict,
            PreToolVerdict::Deny {
                hook: "guard".into(),
                origin: HookOrigin::User,
                reason: "not that".into(),
            },
            "{left}"
        );
        assert!(report.failures.is_empty(), "{left}: {:?}", report.failures);
        assert!(
            began.elapsed() < std::time::Duration::from_secs(5),
            "{left}: it waited for the process that was left"
        );
    }
}

#[cfg(unix)]
async fn left_behind(event: HookEvent, left: &str, seconds: u64) -> HookReport<PreToolVerdict> {
    let (dir, folder) = work_dir();
    let spec = HookSpec::new(
        "guard".into(),
        event,
        (event == HookEvent::PreTool).then(ToolMatcher::any),
        vec!["sh".into(), "-c".into(), format!("({left}) & exit 0")],
        Millis::new(seconds * 1000),
        Vec::new(),
    )
    .unwrap();
    let hooks = CommandHooks::new(vec![spec], ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap();
    let ctx = ctx(dir.path().to_path_buf());
    if event == HookEvent::SessionEnd {
        let input = SessionEndInput {
            ctx,
            reason: SessionEndReason::Done,
        };
        let report = hooks.session_end(&input, &CancellationToken::new()).await;
        return HookReport::new(PreToolVerdict::Pass, report.failures);
    }
    let input = PreToolInput {
        ctx,
        call_id: CallId::new("c1"),
        tool_name: ToolName::new("shell"),
        tool_input: json!({"command": "ls"}),
        plan: shell_plan(&folder, "ls"),
    };
    hooks.pre_tool(&input, &CancellationToken::new()).await
}

#[cfg(unix)]
#[tokio::test]
async fn a_hook_that_ended_in_silence_is_heard_through_the_process_it_left() {
    let deny = r#"printf '{"decision":"deny","reason":"no"}'"#;
    for left in [
        format!("sleep 1; {deny}"),
        format!("sleep 1; {deny}; sleep 60"),
    ] {
        let report = left_behind(HookEvent::PreTool, &left, 3).await;
        assert!(
            matches!(report.verdict, PreToolVerdict::Deny { .. }),
            "{left}: {:?}",
            report.verdict
        );
        assert!(report.failures.is_empty(), "{left}: {:?}", report.failures);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_hook_that_ended_in_silence_and_is_never_heard_fails_by_name() {
    let report = left_behind(HookEvent::PreTool, "sleep 60", 1).await;
    assert_eq!(report.verdict, PreToolVerdict::Pass);
    let kinds: Vec<_> = report.failures.iter().map(|one| one.failure.kind).collect();
    assert_eq!(kinds, [HookFailureKind::Timeout]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_hook_that_only_looks_on_is_done_when_its_program_ends() {
    let began = std::time::Instant::now();
    let report = left_behind(HookEvent::SessionEnd, "sleep 60", 30).await;
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert!(began.elapsed() < std::time::Duration::from_secs(10));
}

#[cfg(unix)]
#[tokio::test]
async fn command_hooks_receive_only_allowlisted_env_and_stop_chain_on_deny() {
    let (dir, folder) = work_dir();
    let log_file = dir.path().join("ran.log");
    let first = HookSpec::new(
        "first".into(),
        HookEvent::PreTool,
        Some(ToolMatcher::parse("shell", &HOOK_TOOLS).unwrap()),
        vec![
            "sh".into(),
            "-c".into(),
            format!(
                "printf 'first:%s:%s\\n' \"$HOOK_VAR\" \"$UNLISTED_SECRET\" >> {}; echo 'blocked first' >&2; exit 2",
                log_file.display()
            ),
        ],
        DEFAULT_TIMEOUT,
        vec![("HOOK_VAR".into(), "ok".into())],
    )
    .unwrap();
    let second = HookSpec::new(
        "second".into(),
        HookEvent::PreTool,
        Some(ToolMatcher::any()),
        vec![
            "sh".into(),
            "-c".into(),
            format!("echo second >> {}", log_file.display()),
        ],
        DEFAULT_TIMEOUT,
        Vec::new(),
    )
    .unwrap();
    let hooks = CommandHooks::new(
        vec![first, second],
        ShellEnv::new([("PATH", "/usr/bin:/bin")]),
    )
    .unwrap();
    let input = PreToolInput {
        ctx: ctx(dir.path().to_path_buf()),
        call_id: CallId::new("c1"),
        tool_name: ToolName::new("shell"),
        tool_input: json!({"command": "ls"}),
        plan: shell_plan(&folder, "ls"),
    };
    let report = hooks.pre_tool(&input, &CancellationToken::new()).await;
    assert_eq!(
        report.verdict,
        PreToolVerdict::Deny {
            hook: "first".into(),
            origin: HookOrigin::User,
            reason: "blocked first".into(),
        }
    );
    let logged = std::fs::read_to_string(&log_file).unwrap();
    assert_eq!(
        logged, "first:ok:\n",
        "only allowlisted + hook env passed, and second hook did not run after deny"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn failed_hook_records_failure_and_runs_next_hook_without_leaking_output() {
    let dir = TempDir::new();
    let bad = HookSpec::new(
        "broken".into(),
        HookEvent::UserPrompt,
        None,
        vec![
            "sh".into(),
            "-c".into(),
            "echo 'leaked stdout'; echo 'leaked stderr' >&2; exit 1".into(),
        ],
        DEFAULT_TIMEOUT,
        Vec::new(),
    )
    .unwrap();
    let good = HookSpec::new(
        "context".into(),
        HookEvent::UserPrompt,
        None,
        vec![
            "sh".into(),
            "-c".into(),
            r#"printf '{"context":"safe note"}'"#.into(),
        ],
        DEFAULT_TIMEOUT,
        Vec::new(),
    )
    .unwrap();
    let hooks =
        CommandHooks::new(vec![bad, good], ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap();
    let input = UserPromptInput {
        ctx: ctx(dir.path().to_path_buf()),
        prompt: "hi".into(),
    };
    let report = hooks.user_prompt(&input, &CancellationToken::new()).await;
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].hook, "broken");
    assert_eq!(report.failures[0].failure.kind, HookFailureKind::Exit);
    assert_eq!(
        report.verdict,
        UserPromptVerdict::Pass {
            additions: vec![HookText {
                hook: "context".into(),
                origin: HookOrigin::User,
                text: "safe note".into(),
            }],
        },
        "failed hook output never reaches the model and chain continues to next hook"
    );
}

#[test]
fn context_truncation_respects_utf8_boundaries() {
    let text = "한".repeat(CONTEXT_MAX_BYTES);
    let (cut, truncated) = truncate_utf8(&text, CONTEXT_MAX_BYTES);
    assert!(truncated);
    assert!(cut.len() <= CONTEXT_MAX_BYTES);
    assert!(cut.chars().all(|c| c == '한'));
}

#[test]
fn bar_parse_denied_by_hook_round_trips_text_and_for_model() {
    let bar = Bar::DeniedByHook {
        hook: "guard".to_owned(),
        reason: "rm forbidden".to_owned(),
    };
    assert_eq!(
        Bar::parse_denied_by_hook(&bar.text()),
        Some(("guard".to_owned(), Some("rm forbidden".to_owned())))
    );
    assert_eq!(
        Bar::parse_denied_by_hook(&bar.for_model()),
        Some(("guard".to_owned(), Some("rm forbidden".to_owned())))
    );
    let default_bar = Bar::DeniedByHook {
        hook: "guard".to_owned(),
        reason: "denied by hook `guard`".to_owned(),
    };
    assert_eq!(
        Bar::parse_denied_by_hook(&default_bar.text()),
        Some(("guard".to_owned(), None))
    );
    assert_eq!(Bar::parse_denied_by_hook(&Bar::PlanMode.text()), None);
}

#[cfg(unix)]
#[tokio::test]
async fn post_tool_filter_allows_shorter_or_equal_bytes_and_rejects_longer() {
    let (dir, folder) = work_dir();
    let plan = shell_plan(&folder, "echo secret");
    let make_input = |text: &str| PostToolInput {
        ctx: ctx(dir.path().to_path_buf()),
        call_id: CallId::new("c1"),
        tool_name: ToolName::new("shell"),
        tool_input: json!({"command": "echo secret"}),
        plan: plan.clone(),
        result_head: text.to_owned(),
        result_text: text.to_owned(),
        result_bytes: text.len(),
        result_truncated: false,
        exit: Some(0),
        is_error: false,
        error_name: None,
    };

    let redact = HookSpec::new(
        "redact".into(),
        HookEvent::PostTool,
        Some(ToolMatcher::parse("shell", &HOOK_TOOLS).unwrap()),
        vec![
            "sh".into(),
            "-c".into(),
            r#"printf '{"replace":"REDACTED!"}'"#.into(),
        ],
        DEFAULT_TIMEOUT,
        Vec::new(),
    )
    .unwrap();
    let hooks =
        CommandHooks::new(vec![redact], ShellEnv::new([("PATH", "/usr/bin:/bin")])).unwrap();
    let report = hooks
        .post_tool(&make_input("SECRET123"), &CancellationToken::new())
        .await;
    assert!(report.failures.is_empty(), "{:?}", report.failures);
    assert_eq!(
        report.verdict.filtered,
        Some(HookText {
            hook: "redact".into(),
            origin: HookOrigin::User,
            text: "REDACTED!".into(),
        })
    );

    let shrink = HookSpec::new(
        "shrink".into(),
        HookEvent::PostTool,
        Some(ToolMatcher::parse("shell", &HOOK_TOOLS).unwrap()),
        vec![
            "sh".into(),
            "-c".into(),
            r#"printf '{"replace":"tiny"}'"#.into(),
        ],
        DEFAULT_TIMEOUT,
        Vec::new(),
    )
    .unwrap();
    let bloat = HookSpec::new(
        "bloat".into(),
        HookEvent::PostTool,
        Some(ToolMatcher::parse("shell", &HOOK_TOOLS).unwrap()),
        vec![
            "sh".into(),
            "-c".into(),
            r#"printf '{"replace":"longer than tiny"}'"#.into(),
        ],
        DEFAULT_TIMEOUT,
        Vec::new(),
    )
    .unwrap();
    let hooks = CommandHooks::new(
        vec![shrink, bloat],
        ShellEnv::new([("PATH", "/usr/bin:/bin")]),
    )
    .unwrap();
    let report = hooks
        .post_tool(&make_input(&"x".repeat(100)), &CancellationToken::new())
        .await;
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].hook, "bloat");
    assert_eq!(
        report.failures[0].failure.kind,
        HookFailureKind::FilterTooLong
    );
    assert_eq!(
        report.verdict.filtered,
        Some(HookText {
            hook: "shrink".into(),
            origin: HookOrigin::User,
            text: "tiny".into(),
        })
    );
}

#[test]
fn notify_encodes_payload_ignores_stdout_and_defaults_to_5s_timeout() {
    assert_eq!(HookEvent::Notify.default_timeout(), NOTIFY_DEFAULT_TIMEOUT);
    assert_eq!(NOTIFY_DEFAULT_TIMEOUT, Millis::new(5_000));
    assert!(!HookEvent::Notify.takes_matcher());

    let base = ctx(PathBuf::from("/work"));
    let payload: Value = serde_json::from_slice(&encode_notify(&NotifyInput {
        ctx: base,
        kind: NotifyKind::Approval,
        session_name: "fix-parser".into(),
        reason: "hook review asks: confirm push\nextra line".into(),
    }))
    .unwrap();
    assert_eq!(payload["event"], "notify");
    assert_eq!(payload["hook_event_name"], "Notification");
    assert_eq!(payload["kind"], "approval");
    assert_eq!(payload["session_name"], "fix-parser");
    assert_eq!(payload["reason"], "hook review asks: confirm push");

    assert_eq!(decode_notify(&raw(0, "not even json!!!", "")), Ok(()));
    assert_eq!(
        decode_notify(&raw(0, r#"{"decision":"block","context":"ignored"}"#, "")),
        Ok(())
    );
    assert_eq!(
        decode_notify(&raw(2, "", "webhook unreachable"))
            .unwrap_err()
            .kind,
        HookFailureKind::Exit
    );
    assert_eq!(
        decode_notify(&raw(1, "", "err")).unwrap_err().kind,
        HookFailureKind::Exit
    );
}
