//! The MCP client against a fake server: a POSIX `sh` script (`tests/mcp/fake-server.sh`, which the CLI's tests start as
//! well) that answers tongs's lines by pattern, keeps a transcript of every line it reads, and has one scripted behaviour
//! per tool name or per `FAKE_START` mode. No network and no package runner; the commands it runs are literals.
#![cfg(test)]
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use nix::sys::signal::kill;
use nix::unistd::Pid;
use tokio_util::sync::CancellationToken;
use tongs_core::mcp::{
    McpError, McpServer, McpToolName, Method, Revision, ServerExit, ServerName, ServerSpec,
    ServerState, Unspoken, connect,
};
use tongs_core::tools::{
    Admission, Allowance, ApprovalGate, ApprovalMode, ApprovalPolicy, BUILTIN, Bar, Decision,
    DenyAll, Effect, Judgment, KeyPart, LocalExecutor, Plan, Rules, Scripted, ShellEnv, Tool,
    ToolCx, ToolError, ToolOutput,
};
use tongs_core::units::{Bytes, Millis};
use tongs_core::workfolder::WorkFolder;

/// How a test reads the numbers the fake writes to files: whole, or waited for.
#[path = "../../../tests/mcp/numbers.rs"]
mod numbers;

/// The fake server. `$1` is the transcript's path; `$1.pid` gets its pid, `$1.child` a grandchild's.
const FAKE: &str = include_str!("../../../tests/mcp/fake-server.sh");

/// A test's directory: the transcript and the pid files live here.
struct Rig {
    dir: PathBuf,
}

impl Rig {
    fn new(test: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("mcp-{test}-{}", std::process::id()));
        fs::remove_dir_all(&dir).ok();
        fs::create_dir_all(&dir).expect("create the test directory");
        Self { dir }
    }

    fn log(&self) -> PathBuf {
        self.dir.join("transcript")
    }

    /// The lines the fake read, in order.
    fn transcript(&self) -> Vec<String> {
        fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    /// The pid the fake wrote to `$1.<suffix>`, waited for until it holds a whole number.
    fn pid(&self, suffix: &str) -> Pid {
        let file = self.dir.join(format!("transcript.{suffix}"));
        let number = numbers::number_in(&file, || std::thread::sleep(Duration::from_millis(5)))
            .expect("the fake wrote its pid");
        Pid::from_raw(number)
    }

    /// The pid the fake has written to `$1.<suffix>`, if it has, whole.
    fn written_pid(&self, suffix: &str) -> Option<Pid> {
        let number = numbers::try_number(&self.dir.join(format!("transcript.{suffix}")))?;
        Some(Pid::from_raw(number))
    }

    /// The fake with `env` set, the default limits shortened for a test.
    fn spec(&self, env: &[(&str, &str)]) -> ServerSpec {
        let env: BTreeMap<String, String> = env
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        ServerSpec::new(ServerName::new("fake").unwrap(), "/bin/sh")
            .with_args(["-c", FAKE, "fake", self.log().to_str().unwrap()])
            .with_env(env)
            .with_start_timeout(Millis::new(10_000))
            .with_call_timeout(Millis::new(10_000))
    }

    fn cx(&self) -> ToolCx {
        ToolCx::new(
            WorkFolder::new([&self.dir]).expect("grant the test directory"),
            Arc::new(LocalExecutor::default()),
        )
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).ok();
    }
}

/// The variables a test passes as the host's allow-list.
fn inherited() -> ShellEnv {
    ShellEnv::new([("KEEP", "yes")])
}

async fn start(rig: &Rig, env: &[(&str, &str)]) -> McpServer {
    connect(&rig.spec(env), &inherited(), &CancellationToken::new())
        .await
        .expect("the fake starts")
}

#[tokio::test]
async fn a_server_starts_in_the_folder_its_spec_names() {
    let rig = Rig::new("cwd");
    let folder = rig.dir.join("work");
    fs::create_dir_all(&folder).expect("create the folder the server starts in");
    let spec = rig.spec(&[]).with_cwd(folder.clone());
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake starts");
    let said = numbers::text_in(&rig.dir.join("transcript.cwd"), || {
        std::thread::sleep(Duration::from_millis(5));
    })
    .expect("the fake wrote the folder it was started in");
    let wanted = fs::canonicalize(&folder).expect("the folder is there");
    assert_eq!(
        PathBuf::from(said),
        wanted,
        "the fake's `pwd -P` is the folder the spec named, not the one this test runs in"
    );
    server.shutdown().await;
}

async fn start_failure(spec: &ServerSpec) -> McpError {
    match connect(spec, &inherited(), &CancellationToken::new()).await {
        Ok(_) => panic!("the start was expected to fail"),
        Err(error) => error,
    }
}

fn tool(server: &McpServer, name: &str) -> Arc<dyn Tool> {
    let full = format!("mcp__fake__{name}");
    server
        .tools()
        .into_iter()
        .find(|tool| tool.spec().name().as_str() == full)
        .unwrap_or_else(|| panic!("{full} is registered"))
}

/// Plans and runs one call the way the loop does.
async fn call_with(
    rig: &Rig,
    tool: &Arc<dyn Tool>,
    arguments: &str,
    cancel: &CancellationToken,
) -> Result<ToolOutput, ToolError> {
    let cx = rig.cx();
    let plan = tool.plan(arguments, &cx)?;
    tool.run(plan, &cx, cancel).await
}

async fn call(rig: &Rig, server: &McpServer, name: &str) -> Result<ToolOutput, ToolError> {
    call_with(rig, &tool(server, name), "{}", &CancellationToken::new()).await
}

/// The id of the `tools/call` the fake read for tool `name`, read from its transcript: a test never assumes how many
/// requests came before.
fn call_id(rig: &Rig, name: &str) -> u64 {
    read_call_id(rig, name)
        .unwrap_or_else(|| panic!("the fake read a call of {name}: {:?}", rig.transcript()))
}

/// The id of the call of `name` the fake has read, if it has read one.
fn read_call_id(rig: &Rig, name: &str) -> Option<u64> {
    rig.transcript().iter().find_map(|line| {
        let message: serde_json::Value = serde_json::from_str(line).ok()?;
        (message["method"] == "tools/call" && message["params"]["name"] == name)
            .then(|| message["id"].as_u64())?
    })
}

/// The longest a test waits for a thing another process does, named when it passes: a hang, never a speed.
const FAKE_GUARD: Duration = Duration::from_secs(60);

/// Resolves once the fake has written its pid to `$1.<suffix>`: it is running, whatever the load of the machine. A test
/// that cancels a start waits for it, so the cancel meets a start that is under way and not one that has not begun.
async fn fake_started(rig: &Rig, suffix: &str) {
    let seen = tokio::time::timeout(FAKE_GUARD, async {
        while rig.written_pid(suffix).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(seen.is_ok(), "the fake never wrote its {suffix} pid");
}

/// Resolves once the fake has read a call of `name`, which is the point a cancel or a drop is about: the server has the
/// call, whatever the load of the machine. The fake is another process, so its reading is seen in its transcript.
async fn fake_read(rig: &Rig, name: &str) {
    let seen = tokio::time::timeout(FAKE_GUARD, async {
        while read_call_id(rig, name).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(seen.is_ok(), "the fake never read a call of {name}");
}

/// The `notifications/cancelled` line for request `id` with `reason`.
fn cancelled(id: u64, reason: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{{"requestId":{id},"reason":"{reason}"}}}}"#
    )
}

/// Whether process `pid` is gone, waiting up to five seconds for it to be reaped.
async fn gone(pid: Pid) -> bool {
    for _ in 0..500 {
        if kill(pid, None).is_err() {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    false
}

fn mcp_error(result: Result<ToolOutput, ToolError>) -> McpError {
    match result {
        Err(ToolError::Mcp(error)) => error,
        other => panic!("expected an MCP error, got {other:?}"),
    }
}

#[tokio::test]
async fn the_handshake_and_both_list_pages_go_out_as_mcp_says() {
    let rig = Rig::new("handshake");
    let server = start(&rig, &[]).await;
    assert_eq!(
        server.revision(),
        Revision::V2025_11_25,
        "the server answered tongs's revision"
    );
    assert_eq!(server.state(), ServerState::Live, "a listed server serves");
    assert_eq!(
        server
            .info()
            .map(|info| (info.name.as_str(), info.version.as_str())),
        Some(("fake", "1.0")),
        "what the server said about itself is kept"
    );
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(
        rig.transcript(),
        [
            format!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-11-25","capabilities":{{}},"clientInfo":{{"name":"tongs","version":"{version}"}}}}}}"#
            ),
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_owned(),
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list","params":{}}"#.to_owned(),
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list","params":{"cursor":"two"}}"#
                .to_owned(),
        ],
        "initialize, initialized, then the list followed by its cursor"
    );
}

#[tokio::test]
async fn a_server_that_offers_no_tools_is_not_asked_for_them() {
    let rig = Rig::new("notools");
    let server = start(&rig, &[("FAKE_START", "notools")]).await;
    assert!(server.tools().is_empty(), "no tools capability, no tools");
    assert!(
        !rig.transcript()
            .iter()
            .any(|line| line.contains("tools/list")),
        "tools/list is never sent to a server that did not declare tools: {:?}",
        rig.transcript()
    );
}

#[tokio::test]
async fn tools_keep_the_server_order_and_bytes_and_misfits_are_skipped_by_name() {
    let rig = Rig::new("tools");
    let server = start(&rig, &[]).await;
    let names: Vec<String> = server
        .tools()
        .iter()
        .map(|tool| tool.spec().name().to_string())
        .collect();
    assert_eq!(
        names,
        [
            "echo",
            "fail",
            "pic",
            "slow",
            "hold",
            "release",
            "crash",
            "garbage",
            "ask",
            "env",
            "big",
            "refuse",
            "huge",
            "flood",
            "bigid",
            "refuse_big",
            "bad_big"
        ]
        .map(|name| format!("mcp__fake__{name}")),
        "every fitting tool, across both pages, in the server's order"
    );
    let echo = tool(&server, "echo");
    assert_eq!(
        echo.spec().description(),
        "Says ok.",
        "the description is the server's"
    );
    assert_eq!(
        echo.spec().schema().text(),
        r#"{"type":"object","properties":{"x":{"type":"integer"}}}"#,
        "the schema is the bytes the server sent"
    );
    let skipped: Vec<(&str, &str)> = server
        .skipped()
        .iter()
        .map(|skip| (skip.tool(), skip.error().name()))
        .collect();
    assert_eq!(
        skipped,
        [
            ("Bad.Name", "mcp_bad_tool_name"),
            ("echo", "duplicate_tool"),
            ("tuple", "bad_schema"),
        ],
        "a name that is not a tool name, a second tool of one name and an unusable schema are reported, not renamed"
    );
}

#[tokio::test]
async fn a_call_sends_the_arguments_on_one_line_and_returns_the_text() {
    let rig = Rig::new("call");
    let server = start(&rig, &[]).await;
    let output = call_with(
        &rig,
        &tool(&server, "echo"),
        "{\n  \"x\": 1\n}",
        &CancellationToken::new(),
    )
    .await
    .expect("echo answers");
    assert_eq!(output.text(), "echo ok", "the text item is the output");
    assert_eq!(
        rig.transcript().last().map(String::as_str),
        Some(
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"echo","arguments":{   "x": 1 }}}"#
        ),
        "the server's own tool name, and the model's arguments with its line breaks as spaces"
    );
}

#[tokio::test]
async fn every_call_asks_and_always_covers_that_one_tool() {
    let rig = Rig::new("approval");
    let server = start(&rig, &[]).await;
    let cx = rig.cx();
    let echo = tool(&server, "echo").plan("{}", &cx).expect("plan echo");
    let fail = tool(&server, "fail").plan("{}", &cx).expect("plan fail");
    let [effect] = echo.effects() else {
        panic!("one effect: {:?}", echo.effects())
    };
    let server_name = ServerName::new("fake").unwrap();
    let own = McpToolName::new(&server_name, "echo").unwrap();
    assert_eq!(
        effect,
        &Effect::Mcp {
            server: server_name.clone(),
            tool: own.clone()
        },
        "an MCP call is its own effect, naming the server and the tool"
    );
    assert_eq!(
        effect.describe(),
        "call echo on MCP server fake",
        "the person reads which tool of which server"
    );
    assert!(
        ApprovalPolicy::default().asks(effect),
        "the default policy asks about it"
    );
    let parts: Vec<String> = echo.always_key().parts().map(ToString::to_string).collect();
    assert_eq!(
        parts,
        ["mcp:fake:echo"],
        "an always covers this tool of this server and nothing wider"
    );
    assert_eq!(
        KeyPart::parse(&parts[0]),
        Some(KeyPart::Mcp {
            server: server_name,
            tool: own
        }),
        "the grant reads back from a policy entry"
    );
    for foreign in [
        "mcp:fake:Bad.Name",
        "mcp:fake:",
        "mcp:Fake:echo",
        "mcp:fake",
    ] {
        assert_eq!(
            KeyPart::parse(foreign),
            None,
            "{foreign:?} names no tool tongs could have registered"
        );
    }
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowAlways)]));
    let gate = ApprovalGate::new(approver, ApprovalPolicy::default());
    let cancel = CancellationToken::new();
    assert!(
        matches!(
            gate.admit(&echo, &cancel).await,
            Ok(Admission::Allowed(Allowance::Always(_)))
        ),
        "the first call asks and is allowed always"
    );
    assert!(
        matches!(
            gate.judge(&echo),
            Judgment::Settled(Admission::Allowed(Allowance::Granted))
        ),
        "the same tool is then let through"
    );
    assert!(
        matches!(gate.judge(&fail), Judgment::Ask(_)),
        "another tool of the same server still asks"
    );
}

/// What the gate said of a call, as the words of the decision table below.
fn said(judgment: Judgment) -> String {
    match judgment {
        Judgment::Ask(_) => "asks".to_owned(),
        Judgment::Settled(Admission::Barred(Bar::PlanMode)) => "plan mode".to_owned(),
        Judgment::Settled(Admission::Barred(Bar::DeniedByRule { rule })) => {
            format!("denied by {rule}")
        }
        Judgment::Settled(Admission::Allowed(Allowance::ByRule(rule))) => {
            format!("allowed by {rule}")
        }
        Judgment::Settled(Admission::Allowed(Allowance::ByMode(mode))) => {
            format!("allowed by mode {}", mode.word())
        }
        Judgment::Settled(Admission::Allowed(Allowance::Granted)) => "granted".to_owned(),
        other @ Judgment::Settled(_) => panic!("a verdict the table has no word for: {other:?}"),
    }
}

/// A gate over a refusing approver (the table never asks it) holding the rules `allow` and `deny` say.
fn gate_with(allow: &[&str], deny: &[&str]) -> ApprovalGate {
    let texts = |list: &[&str]| {
        list.iter()
            .map(|text| (*text).to_owned())
            .collect::<Vec<_>>()
    };
    let rules = Rules::parse(&texts(allow), &texts(deny), &BUILTIN).expect("the rules parse");
    ApprovalGate::new(Arc::new(DenyAll::new("no")), ApprovalPolicy::default())
        .with_rules(Arc::new(rules))
}

/// The words the gate says of `plan` under ask, edits, plan and all, in that order.
fn under_every_mode(gate: &ApprovalGate, plan: &Plan) -> Vec<String> {
    [
        ApprovalMode::Ask,
        ApprovalMode::Edits,
        ApprovalMode::Plan,
        ApprovalMode::All,
    ]
    .into_iter()
    .map(|mode| said(gate.judge_under(plan, mode)))
    .collect()
}

#[tokio::test]
async fn an_mcp_call_is_judged_by_the_one_gate_under_every_mode_and_every_rule() {
    // The plans are the real tools' own, made as the loop makes them: nothing here writes the effect by hand, so a tool
    // whose effect stopped counting as beyond a read (plan mode would let it through) or stopped asking (`edits` would
    // let it through) is caught on the tool the loop calls.
    let rig = Rig::new("modes");
    let server = start(&rig, &[]).await;
    let cx = rig.cx();
    let echo = tool(&server, "echo").plan("{}", &cx).expect("plan echo");
    let fail = tool(&server, "fail").plan("{}", &cx).expect("plan fail");
    assert!(
        echo.effects().iter().all(Effect::is_beyond_reading),
        "an MCP call is more than a read: what the server does with it is out of tongs's sight"
    );

    // No rule: the person is asked in `ask` and `edits` (a server's tool is no file write), plan mode refuses it before
    // anyone is asked, and `all` lets it through, saying it was the mode.
    let none = gate_with(&[], &[]);
    let table = ["asks", "asks", "plan mode", "allowed by mode all"];
    assert_eq!(under_every_mode(&none, &echo), table);
    assert_eq!(under_every_mode(&none, &fail), table);

    // A rule for another tool or another server decides nothing here.
    let other = gate_with(
        &["mcp__elsewhere__*", "mcp__fake__fail"],
        &["mcp__elsewhere__echo"],
    );
    assert_eq!(
        under_every_mode(&other, &echo),
        table,
        "rules for other tools"
    );

    // An allow rule by name, and by server: the rule answers in `ask`, `edits` and `all`, and plan mode, which is above
    // an allow rule, still refuses it.
    for rule in ["mcp__fake__echo", "mcp__fake__*"] {
        let allowing = gate_with(&[rule], &[]);
        let by_rule = format!("allowed by {rule}");
        assert_eq!(
            under_every_mode(&allowing, &echo),
            [
                by_rule.as_str(),
                by_rule.as_str(),
                "plan mode",
                by_rule.as_str()
            ],
            "allow {rule}"
        );
    }
    let by_name = gate_with(&["mcp__fake__echo"], &[]);
    assert_eq!(
        under_every_mode(&by_name, &fail),
        table,
        "a rule for one tool allows that tool and not its server's others"
    );
    let by_server = gate_with(&["mcp__fake__*"], &[]);
    assert_eq!(
        under_every_mode(&by_server, &fail)[0],
        "allowed by mcp__fake__*",
        "a rule for a server allows every tool of it"
    );

    // A deny rule, by name and by server: every mode, plan and all included, and nobody is asked.
    for rule in ["mcp__fake__echo", "mcp__fake__*"] {
        let denying = gate_with(&[], &[rule]);
        let denied = format!("denied by {rule}");
        assert_eq!(
            under_every_mode(&denying, &echo),
            [denied.as_str(); 4],
            "deny {rule}"
        );
    }
    let deny_name = gate_with(&[], &["mcp__fake__echo"]);
    assert_eq!(
        under_every_mode(&deny_name, &fail),
        table,
        "a rule that denies one tool leaves its server's others to the mode"
    );
    // Both an allow and a deny rule match: the deny rule is above.
    let both = gate_with(&["mcp__fake__*"], &["mcp__fake__echo"]);
    assert_eq!(
        under_every_mode(&both, &echo),
        ["denied by mcp__fake__echo"; 4]
    );
    assert_eq!(
        under_every_mode(&both, &fail),
        [
            "allowed by mcp__fake__*",
            "allowed by mcp__fake__*",
            "plan mode",
            "allowed by mcp__fake__*"
        ],
        "and the allow rule still answers for the tool the deny rule does not name"
    );
}

#[tokio::test]
async fn an_always_for_an_mcp_tool_answers_in_ask_and_edits_and_plan_mode_still_refuses_it() {
    let rig = Rig::new("modes-always");
    let server = start(&rig, &[]).await;
    let cx = rig.cx();
    let echo = tool(&server, "echo").plan("{}", &cx).expect("plan echo");
    let fail = tool(&server, "fail").plan("{}", &cx).expect("plan fail");
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowAlways)]));
    let gate = ApprovalGate::new(approver, ApprovalPolicy::default());
    let cancel = CancellationToken::new();
    assert!(
        matches!(
            gate.admit(&echo, &cancel).await,
            Ok(Admission::Allowed(Allowance::Always(_)))
        ),
        "the person allowed echo always"
    );
    // The grant covers that tool of that server (a call of the same tool with other arguments), under the modes that
    // leave the policy's question to it; plan mode is above a grant, and `all` never reaches it.
    assert_eq!(
        under_every_mode(&gate, &echo),
        ["granted", "granted", "plan mode", "allowed by mode all"]
    );
    assert_eq!(
        under_every_mode(&gate, &fail),
        ["asks", "asks", "plan mode", "allowed by mode all"],
        "another tool of the same server is not covered"
    );
}

#[tokio::test]
async fn is_error_is_a_named_error_carrying_the_server_text() {
    let rig = Rig::new("is_error");
    let server = start(&rig, &[]).await;
    let error = call(&rig, &server, "fail").await.unwrap_err();
    assert_eq!(error.name(), "mcp_tool_error", "named: {error}");
    assert_eq!(
        error.for_model(),
        "mcp_tool_error: mcp__fake__fail reported an error: no such repo",
        "the model reads the server's text"
    );
}

#[tokio::test]
async fn content_that_is_not_text_is_a_named_placeholder() {
    let rig = Rig::new("content");
    let server = start(&rig, &[]).await;
    let output = call(&rig, &server, "pic").await.expect("pic answers");
    assert_eq!(
        output.text(),
        "a chart\n[image content not shown]",
        "the text, then the image named"
    );
}

#[tokio::test]
async fn a_long_result_is_capped_with_the_dropped_bytes_named() {
    let rig = Rig::new("cap");
    let spec = rig.spec(&[]).with_output_cap(Bytes::new(20));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake starts");
    let output = call(&rig, &server, "big").await.expect("big answers");
    assert_eq!(
        output.text(),
        format!(
            "{}\n[... 180 of 200 output bytes not shown ...]\n{}",
            "0".repeat(10),
            "0".repeat(10)
        ),
        "head and tail under the cap, the middle counted"
    );
}

#[tokio::test]
async fn a_slow_start_times_out_by_name_and_leaves_nothing_running() {
    let rig = Rig::new("slow_start");
    let spec = rig
        .spec(&[("FAKE_START", "slow")])
        .with_start_timeout(Millis::new(500));
    let error = start_failure(&spec).await;
    assert!(
        matches!(&error, McpError::StartTimeout { after, .. } if *after == Millis::new(500)),
        "named with its limit: {error}"
    );
    assert!(
        gone(rig.pid("child")).await,
        "the server's whole process group was ended, its grandchild too"
    );
}

#[tokio::test]
async fn a_start_can_be_cancelled_and_leaves_nothing_running() {
    let rig = Rig::new("cancel_start");
    let spec = rig.spec(&[("FAKE_START", "slow")]);
    let cancel = CancellationToken::new();
    // The cancel comes once the fake is running its slow start, not after a time.
    let env = inherited();
    let (error, ()) = tokio::join!(connect(&spec, &env, &cancel), async {
        fake_started(&rig, "child").await;
        cancel.cancel();
    });
    let error = error.err();
    assert!(
        matches!(error, Some(McpError::StartCancelled { .. })),
        "named: {error:?}"
    );
    assert!(
        gone(rig.pid("child")).await,
        "nothing of it is left running"
    );
}

#[tokio::test]
async fn a_cancelled_call_is_cancelled_at_the_server_and_the_server_lives_on() {
    let rig = Rig::new("cancel_call");
    let server = start(&rig, &[]).await;
    let cancel = CancellationToken::new();
    // The cancel comes once the server has read the call, not after a time.
    let slow = tool(&server, "slow");
    let (result, ()) = tokio::join!(call_with(&rig, &slow, "{}", &cancel), async {
        fake_read(&rig, "slow").await;
        cancel.cancel();
    });
    assert!(
        matches!(result, Err(ToolError::Cancelled { partial: None })),
        "a cancelled call is ToolError::Cancelled: {result:?}"
    );
    call(&rig, &server, "echo")
        .await
        .expect("the server still answers");
    assert!(
        rig.transcript()
            .contains(&cancelled(call_id(&rig, "slow"), "cancelled")),
        "the server was told, with the id of the call it was sent: {:?}",
        rig.transcript()
    );
}

#[tokio::test]
async fn a_call_past_its_timeout_is_named_and_cancelled_at_the_server() {
    let rig = Rig::new("call_timeout");
    let spec = rig.spec(&[]).with_call_timeout(Millis::new(300));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake starts");
    let ended = tokio::time::timeout(Duration::from_secs(5), call(&rig, &server, "slow"))
        .await
        .expect("the call ends at its own deadline, not seconds later");
    let error = mcp_error(ended);
    assert!(
        matches!(&error, McpError::CallTimeout { tool, after } if tool.as_str() == "mcp__fake__slow" && *after == Millis::new(300)),
        "named with the tool and the limit: {error}"
    );
    call(&rig, &server, "echo")
        .await
        .expect("the server still answers");
    assert!(
        rig.transcript()
            .contains(&cancelled(call_id(&rig, "slow"), "timed out")),
        "the server was told, with the id of the call it was sent: {:?}",
        rig.transcript()
    );
}

#[tokio::test]
async fn a_reply_after_the_timeout_is_ignored_and_the_server_lives_on() {
    let rig = Rig::new("late");
    let spec = rig.spec(&[]).with_call_timeout(Millis::new(500));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake starts");
    // The fake answers `hold` only when `release` is called, so its reply comes after the timeout, however long the
    // timeout took to fire: the test says when, and it says so once the call has failed.
    // The guard only turns a call timeout that never fires into a red test instead of a hang; it decides nothing.
    let held = tokio::time::timeout(FAKE_GUARD, call(&rig, &server, "hold"))
        .await
        .expect("the call ends at its own timeout, which a regression that never fires it would hang past");
    let error = mcp_error(held);
    assert!(
        matches!(&error, McpError::CallTimeout { tool, .. } if tool.as_str() == "mcp__fake__hold"),
        "the call timed out first: {error}"
    );
    let released = call(&rig, &server, "release")
        .await
        .expect("release answers");
    assert_eq!(released.text(), "released", "the fake was told to answer");
    // The fake answered `release` and then the timed-out call, in that order on its one pipe; this call's reply comes
    // after both, so the late reply has been read when it returns.
    call(&rig, &server, "echo")
        .await
        .expect("the late reply, which comes first, did not end the connection");
    assert_eq!(
        server.stats().late_replies,
        1,
        "the late reply was counted and dropped"
    );
}

#[tokio::test]
async fn a_dropped_call_is_cancelled_at_the_server() {
    let rig = Rig::new("drop_call");
    let server = start(&rig, &[]).await;
    let slow = tool(&server, "slow");
    let cancel = CancellationToken::new();
    // The call is dropped once the server has read it, still running, and not after a time.
    let ended = tokio::select! {
        ended = call_with(&rig, &slow, "{}", &cancel) => Some(ended),
        () = fake_read(&rig, "slow") => None,
    };
    assert!(ended.is_none(), "the call was still running when dropped");
    call(&rig, &server, "echo")
        .await
        .expect("the server still answers");
    assert!(
        rig.transcript()
            .contains(&cancelled(call_id(&rig, "slow"), "dropped")),
        "the server was told, with the id of the call it was sent: {:?}",
        rig.transcript()
    );
    assert_eq!(server.stats().unsent_cancels, 0, "the notice was queued");
}

#[tokio::test]
async fn overlapping_calls_are_matched_to_their_replies_by_id() {
    let rig = Rig::new("overlap");
    let server = start(&rig, &[]).await;
    let (first, second) = (tool(&server, "hold"), tool(&server, "release"));
    let cancel = CancellationToken::new();
    let (held, released) = tokio::join!(
        call_with(&rig, &first, "{}", &cancel),
        call_with(&rig, &second, "{}", &cancel)
    );
    assert_eq!(
        (
            held.expect("hold answers").text(),
            released.expect("release answers").text()
        ),
        ("held", "released"),
        "the server answered the second call first; each reply reached its own call"
    );
}

#[tokio::test]
async fn a_server_that_exits_mid_call_fails_by_name_with_its_stderr_on_every_later_call() {
    let rig = Rig::new("crash");
    let server = start(&rig, &[]).await;
    let error = mcp_error(call(&rig, &server, "crash").await);
    assert!(
        matches!(&error, McpError::Exited { how: ServerExit::Code(3), stderr, .. } if stderr == "fatal: the fake fell over"),
        "the exit code and the stderr tail: {error}"
    );
    assert!(
        error.to_string().contains("fatal: the fake fell over"),
        "a person reads the stderr: {error}"
    );
    assert_eq!(
        error.for_model(),
        "mcp_server_exited: the MCP server fake has stopped; its tools cannot be used in this session.",
        "the model reads no stderr"
    );
    let later = mcp_error(call(&rig, &server, "echo").await);
    assert_eq!(
        later, error,
        "a later call fails with the same named reason"
    );
    assert_eq!(
        server.state(),
        ServerState::Dead(error),
        "the handle names it too"
    );
}

#[tokio::test]
async fn garbage_on_stdout_is_a_protocol_error_that_ends_the_server() {
    let rig = Rig::new("garbage");
    let server = start(&rig, &[]).await;
    let error = mcp_error(call(&rig, &server, "garbage").await);
    assert!(
        matches!(&error, McpError::Protocol { detail, .. } if detail.contains("\"this is not json\"")),
        "named, quoting the line: {error}"
    );
    assert!(
        gone(rig.pid("pid")).await,
        "a server that broke the protocol is ended"
    );
    assert_eq!(
        mcp_error(call(&rig, &server, "echo").await),
        error,
        "its tools keep failing by name"
    );
}

#[tokio::test]
async fn a_banner_on_stdout_fails_the_start_by_name() {
    let rig = Rig::new("banner");
    let error = start_failure(&rig.spec(&[("FAKE_START", "garbage")])).await;
    assert!(
        matches!(&error, McpError::Protocol { detail, .. } if detail.contains("Server running on stdio")),
        "named, quoting the banner: {error}"
    );
}

#[tokio::test]
async fn an_exit_while_starting_is_named_with_its_code_and_stderr() {
    let rig = Rig::new("start_exit");
    let error = start_failure(&rig.spec(&[("FAKE_START", "exit")])).await;
    assert!(
        matches!(&error, McpError::Exited { how: ServerExit::Code(7), stderr, .. } if stderr == "fatal: no config"),
        "named: {error}"
    );
}

#[tokio::test]
async fn list_changed_is_counted_and_never_applied() {
    let rig = Rig::new("list_changed");
    let server = start(&rig, &[("FAKE_START", "list_changed")]).await;
    let before = server.tools().len();
    call(&rig, &server, "echo")
        .await
        .expect("echo answers after the notices");
    assert_eq!(server.stats().list_changed, 2, "both notices are counted");
    assert_eq!(server.tools().len(), before, "the tool list did not move");
}

#[tokio::test]
async fn server_requests_get_method_not_found_and_ping_an_empty_result() {
    let rig = Rig::new("server_requests");
    let server = start(&rig, &[]).await;
    let output = call(&rig, &server, "ask").await.expect("ask answers");
    assert_eq!(
        output.text(),
        "asked",
        "the call completes after the requests"
    );
    let transcript = rig.transcript();
    assert_eq!(
        transcript.get(transcript.len() - 2..),
        Some(
            &[
                r#"{"jsonrpc":"2.0","id":"s1","error":{"code":-32601,"message":"Method not found"}}"#.to_owned(),
                r#"{"jsonrpc":"2.0","id":9,"result":{}}"#.to_owned(),
            ][..]
        ),
        "sampling is not offered; a ping is answered; each id echoed as the server wrote it"
    );
}

#[tokio::test]
async fn stderr_is_drained_so_a_noisy_server_never_blocks_and_its_tail_is_bounded() {
    let rig = Rig::new("noise");
    let server = start(&rig, &[("FAKE_START", "noise")]).await;
    let tail = server.stderr_tail();
    assert!(
        !tail.is_empty() && tail.len() <= 1024 && tail.bytes().all(|b| b == b'0' || b == b'\n'),
        "70 KB of stderr were read and the last kilobyte kept: {} bytes",
        tail.len()
    );
}

#[tokio::test]
async fn a_command_that_cannot_start_is_named() {
    let spec = ServerSpec::new(ServerName::new("ghost").unwrap(), "/nonexistent/mcp-server");
    let error = start_failure(&spec).await;
    assert!(
        matches!(&error, McpError::Spawn { command, kind: std::io::ErrorKind::NotFound, .. } if command == "/nonexistent/mcp-server"),
        "named with the command: {error}"
    );
}

#[tokio::test]
async fn an_older_revision_is_accepted_and_an_unknown_one_refused_by_name() {
    let rig = Rig::new("versions");
    let older = start(&rig, &[("FAKE_VERSION", "2024-11-05")]).await;
    assert_eq!(
        older.revision(),
        Revision::V2024_11_05,
        "a revision tongs speaks is kept"
    );
    let error = start_failure(&rig.spec(&[("FAKE_VERSION", "1999-01-01")])).await;
    assert!(
        matches!(&error, McpError::VersionRefused { version, .. } if version == "1999-01-01"),
        "named with the version: {error}"
    );
}

#[tokio::test]
async fn a_server_that_refuses_initialize_is_named_with_the_revisions_tongs_speaks() {
    let rig = Rig::new("refuse_start");
    let error = start_failure(&rig.spec(&[("FAKE_START", "refuse")])).await;
    assert!(
        matches!(
            &error,
            McpError::ServerError {
                method: Method::Initialize,
                code: -32603,
                ..
            }
        ),
        "named with the refused method: {error}"
    );
    assert!(
        error.to_string().contains(
            "check that the server speaks MCP 2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05"
        ),
        "the next step names the revisions tongs speaks: {error}"
    );
}

#[tokio::test]
async fn a_server_of_the_stateless_revision_only_is_named_with_it() {
    let rig = Rig::new("modern");
    let named = start_failure(&rig.spec(&[("FAKE_START", "modern_named")])).await;
    assert_eq!(
        named,
        McpError::RevisionUnspoken {
            server: ServerName::new("fake").unwrap(),
            why: Unspoken::Named(vec!["2026-07-28".to_owned()]),
        },
        "the revisions its error names, as received"
    );
    assert!(
        named.to_string().starts_with(
            "mcp_revision_unspoken: fake speaks only MCP 2026-07-28, and tongs does not speak that yet"
        ),
        "a person reads the revision and that tongs does not speak it: {named}"
    );
    let unnamed = start_failure(&rig.spec(&[("FAKE_START", "modern")])).await;
    assert!(
        matches!(
            &unnamed,
            McpError::RevisionUnspoken {
                why: Unspoken::NoHandshake,
                ..
            }
        ),
        "no initialize at all is the stateless revision: {unnamed}"
    );
    assert!(
        unnamed.to_string().contains("MCP 2026-07-28 or later")
            && unnamed
                .to_string()
                .contains("tongs does not speak that yet"),
        "named with the revision: {unnamed}"
    );
}

#[tokio::test]
async fn a_tool_list_that_never_ends_is_a_protocol_error_not_a_hang() {
    let rig = Rig::new("endless");
    let error = start_failure(&rig.spec(&[("FAKE_START", "endless")])).await;
    assert!(
        matches!(&error, McpError::Protocol { detail, .. } if detail == "sent the same tools/list cursor twice"),
        "named: {error}"
    );
}

#[tokio::test]
async fn a_reply_to_an_id_never_sent_is_a_protocol_error() {
    let rig = Rig::new("foreign_id");
    let error = start_failure(&rig.spec(&[("FAKE_START", "foreign_id")])).await;
    assert!(
        matches!(&error, McpError::Protocol { detail, .. } if detail.contains("id 99, which tongs never sent")),
        "named: {error}"
    );
}

#[tokio::test]
async fn a_json_rpc_error_on_a_call_is_named_with_its_code() {
    let rig = Rig::new("refuse");
    let server = start(&rig, &[]).await;
    let error = mcp_error(call(&rig, &server, "refuse").await);
    assert!(
        matches!(&error, McpError::ServerError { method: Method::ToolsCall, code: -32602, message, .. } if message.as_str() == "Unknown tool"),
        "named: {error}"
    );
}

#[tokio::test]
async fn the_child_gets_the_listed_variables_and_nothing_else() {
    let rig = Rig::new("env");
    let server = start(&rig, &[("FOO", "bar")]).await;
    let output = call(&rig, &server, "env").await.expect("env answers");
    assert_eq!(
        output.text(),
        "FOO=bar KEEP=yes CARGO=unset",
        "the spec's own variable, the host's allow-list, and none of the host's other variables"
    );
}

#[tokio::test]
async fn shutdown_closes_the_input_and_later_calls_fail_as_closed() {
    let rig = Rig::new("shutdown");
    let server = start(&rig, &[]).await;
    let pid = rig.pid("pid");
    let started = tokio::time::Instant::now();
    server.shutdown().await;
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "a server that exits at the end of its input is not waited on for the grace"
    );
    assert!(gone(pid).await, "the server exited");
    assert!(
        matches!(
            mcp_error(call(&rig, &server, "echo").await),
            McpError::Closed { .. }
        ),
        "its tools fail by name"
    );
}

#[tokio::test]
async fn dropping_the_server_and_its_tools_kills_the_whole_group() {
    let rig = Rig::new("drop_server");
    let server = start(&rig, &[("FAKE_START", "grandchild")]).await;
    let echo = tool(&server, "echo");
    let grandchild = rig.pid("child");
    drop(server);
    call_with(&rig, &echo, "{}", &CancellationToken::new())
        .await
        .expect("a tool keeps the server alive after the handle is dropped");
    drop(echo);
    assert!(gone(grandchild).await, "the last drop killed the group");
}

/// A spec whose only tool page is `tools`, a comma-joined list of tool objects the test wrote to a file.
fn listing(rig: &Rig, tools: &str) -> ServerSpec {
    let path = rig.dir.join("list");
    fs::write(&path, tools).expect("write the tool list");
    rig.spec(&[
        ("FAKE_START", "listfile"),
        ("FAKE_LIST", path.to_str().unwrap()),
    ])
}

/// A spec whose tool list is two pages, each a comma-joined list of tool objects the test wrote to a file.
fn listing_pages(rig: &Rig, first: &str, second: &str) -> ServerSpec {
    let (one, two) = (rig.dir.join("list"), rig.dir.join("list2"));
    fs::write(&one, first).expect("write the first page");
    fs::write(&two, second).expect("write the second page");
    rig.spec(&[
        ("FAKE_START", "listpages"),
        ("FAKE_LIST", one.to_str().unwrap()),
        ("FAKE_LIST2", two.to_str().unwrap()),
    ])
}

/// A tool object with the smallest usable schema.
fn plain_tool(name: &str) -> String {
    format!(r#"{{"name":"{name}","inputSchema":{{"type":"object"}}}}"#)
}

#[tokio::test]
async fn a_list_of_exactly_the_tool_bound_registers_and_one_more_fails_the_start_by_name() {
    // MAX_TOOLS (listing.rs) is 256 [PIN].
    let rig = Rig::new("tool_bound");
    let distinct = |count: usize| {
        (0..count)
            .map(|n| plain_tool(&format!("t{n}")))
            .collect::<Vec<_>>()
    };
    let at_bound = connect(
        &listing(&rig, &distinct(256).join(",")),
        &inherited(),
        &CancellationToken::new(),
    )
    .await
    .expect("256 tools register");
    assert_eq!(
        at_bound.tools().len(),
        256,
        "a list of exactly the bound is whole"
    );
    let error = start_failure(&listing(&rig, &distinct(257).join(","))).await;
    assert_eq!(
        error,
        McpError::TooManyTools {
            server: ServerName::new("fake").unwrap(),
            limit: 256
        },
        "one tool more fails the start by name; there is no shortened list"
    );
    let pid = rig.pid("pid");
    assert!(
        gone(pid).await,
        "the server of a refused list is ended, not left running"
    );
    let mut counted = distinct(255);
    counted.push(plain_tool("Bad.Name"));
    counted.push(plain_tool("t0"));
    assert!(
        matches!(
            start_failure(&listing(&rig, &counted.join(","))).await,
            McpError::TooManyTools { .. }
        ),
        "the bound counts every tool the server listed, those that would be skipped too"
    );
}

#[tokio::test]
async fn the_tool_bound_counts_across_pages_and_counts_the_tools_that_are_skipped() {
    let rig = Rig::new("tool_bound_pages");
    // The first page: 200 tools, half of them with a name that is not a tool name, so tongs skips them.
    let first: Vec<String> = (0..200)
        .map(|n| {
            plain_tool(&if n % 2 == 0 {
                format!("t{n}")
            } else {
                format!("Bad.{n}")
            })
        })
        .collect();
    let second = |count: usize| {
        (0..count)
            .map(|n| plain_tool(&format!("u{n}")))
            .collect::<Vec<_>>()
            .join(",")
    };
    let first = first.join(",");
    let server = connect(
        &listing_pages(&rig, &first, &second(56)),
        &inherited(),
        &CancellationToken::new(),
    )
    .await
    .expect("200 + 56 tools are exactly the bound");
    assert_eq!(
        (server.tools().len(), server.skipped().len()),
        (100 + 56, 100),
        "the skipped tools are listed, and the ones the second page adds register"
    );
    let error = start_failure(&listing_pages(&rig, &first, &second(57))).await;
    assert_eq!(
        error,
        McpError::TooManyTools {
            server: ServerName::new("fake").unwrap(),
            limit: 256
        },
        "the 257th tool of two pages fails the start, though 100 of the 257 would have been skipped"
    );
}

#[tokio::test]
async fn a_duplicate_among_the_most_tools_a_server_may_list_is_found() {
    let rig = Rig::new("duplicate_among_many");
    let mut list: Vec<String> = (0..255).map(|n| plain_tool(&format!("t{n}"))).collect();
    list.push(plain_tool("t0"));
    let server = connect(
        &listing(&rig, &list.join(",")),
        &inherited(),
        &CancellationToken::new(),
    )
    .await
    .expect("a list of 256 starts");
    let skipped: Vec<(&str, &str)> = server
        .skipped()
        .iter()
        .map(|skip| (skip.tool(), skip.error().name()))
        .collect();
    assert_eq!(
        (server.tools().len(), skipped),
        (255, vec![("t0", "duplicate_tool")]),
        "the last tool repeats the first one's name: it alone is skipped"
    );
}

#[tokio::test]
async fn a_description_or_schema_over_its_bound_skips_that_tool_by_name_and_the_rest_register() {
    // MAX_DESCRIPTION is 8 KiB and MAX_SCHEMA 32 KiB (listing.rs) [PIN].
    let rig = Rig::new("tool_sizes");
    let described = |name: &str, bytes: usize| {
        format!(
            r#"{{"name":"{name}","description":"{}","inputSchema":{{"type":"object"}}}}"#,
            "d".repeat(bytes)
        )
    };
    let frame = r#"{"type":"object","description":""}"#.len();
    let with_schema = |name: &str, bytes: usize| {
        format!(
            r#"{{"name":"{name}","inputSchema":{{"type":"object","description":"{}"}}}}"#,
            "s".repeat(bytes - frame)
        )
    };
    let list = [
        described("d_at", 8 * 1024),
        described("d_over", 8 * 1024 + 1),
        with_schema("s_at", 32 * 1024),
        with_schema("s_over", 32 * 1024 + 1),
        plain_tool("plain"),
    ]
    .join(",");
    let server = connect(
        &listing(&rig, &list),
        &inherited(),
        &CancellationToken::new(),
    )
    .await
    .expect("the list starts");
    let registered: Vec<String> = server
        .tools()
        .iter()
        .map(|tool| tool.spec().name().to_string())
        .collect();
    assert_eq!(
        registered,
        ["mcp__fake__d_at", "mcp__fake__s_at", "mcp__fake__plain"],
        "a part exactly at its bound registers, and the tools after a skipped one are not lost"
    );
    let skipped: Vec<(&str, String)> = server
        .skipped()
        .iter()
        .map(|skip| (skip.tool(), skip.error().to_string()))
        .collect();
    assert_eq!(
        skipped.iter().map(|(tool, _)| *tool).collect::<Vec<_>>(),
        ["d_over", "s_over"],
        "the two tools over a bound are named"
    );
    assert!(
        skipped[0].1.starts_with("mcp_tool_too_large:")
            && skipped[0]
                .1
                .contains("description of 8193 B, over the 8192 B"),
        "the reason names the part, its size and the bound: {}",
        skipped[0].1
    );
    assert!(
        skipped[1]
            .1
            .contains("input schema of 32769 B, over the 32768 B"),
        "the reason names the part, its size and the bound: {}",
        skipped[1].1
    );
}

#[tokio::test]
async fn a_tool_list_with_a_new_cursor_every_page_stops_at_the_page_bound_by_name() {
    // MAX_PAGES (protocol.rs) is 100 [PIN].
    let rig = Rig::new("pages");
    let error = start_failure(&rig.spec(&[("FAKE_START", "pages")])).await;
    assert!(
        matches!(&error, McpError::Protocol { detail, .. } if detail == "listed tools on more than 100 pages"),
        "named: {error}"
    );
    let asked = rig
        .transcript()
        .iter()
        .filter(|line| line.contains(r#""method":"tools/list""#))
        .count();
    assert_eq!(asked, 100, "tongs asked for 100 pages and not for a 101st");
}

/// Starts the fake, makes `tool` send a message over the line bound, and checks how it ended.
async fn an_over_long_message_ends_the_server(test: &str, tool_name: &str) {
    // MAX_MESSAGE (connection.rs) is 16 MiB [PIN].
    let rig = Rig::new(test);
    let server = start(&rig, &[]).await;
    let started = Instant::now();
    let error = mcp_error(call(&rig, &server, tool_name).await);
    assert!(
        matches!(&error, McpError::Protocol { detail, .. } if detail == "sent a message over 16777216 bytes"),
        "named with the bound: {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "the bound ends the read at once, it does not wait for the server to finish"
    );
    assert!(
        gone(rig.pid("pid")).await,
        "a server that broke the protocol is ended"
    );
    assert_eq!(
        mcp_error(call(&rig, &server, "echo").await),
        error,
        "its tools keep failing by name"
    );
}

#[tokio::test]
async fn a_line_over_the_message_bound_is_a_protocol_error_that_ends_the_server() {
    an_over_long_message_ends_the_server("huge_line", "huge").await;
}

#[tokio::test]
async fn output_with_no_newline_ends_at_the_message_bound_not_in_memory() {
    an_over_long_message_ends_the_server("flood", "flood").await;
}

#[tokio::test]
async fn a_server_request_with_an_id_over_the_bound_is_a_protocol_error() {
    // MAX_PEER_ID (rpc.rs) is 256 [PIN]; the fake's id is 300 characters and its quotes.
    let rig = Rig::new("big_id");
    let server = start(&rig, &[]).await;
    let error = mcp_error(call(&rig, &server, "bigid").await);
    assert!(
        matches!(&error, McpError::Protocol { detail, .. } if detail == "sent a request whose id is 302 bytes, over the 256 tongs echoes back"),
        "named with its size and the bound, and nothing of the id echoed: {error}"
    );
    assert!(
        gone(rig.pid("pid")).await,
        "a server that broke the protocol is ended"
    );
}

#[tokio::test]
async fn a_server_that_exits_when_its_input_closes_is_gone_and_leaves_no_second_step() {
    let rig = Rig::new("close-input-polite");
    let server = start(&rig, &[]).await;
    let pid = rig.pid("pid");
    assert!(
        server.close_input().await.is_none(),
        "the fake leaves its read loop at end of input, so the first step ended it"
    );
    assert!(gone(pid).await, "and it is gone");
}

#[tokio::test]
async fn a_server_that_reads_nothing_is_still_here_after_the_first_step_and_the_second_ends_it() {
    let rig = Rig::new("close-input-deaf");
    let spec = rig
        .spec(&[("FAKE_START", "deaf")])
        .with_shutdown_grace(Millis::new(50));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake reads until it has answered the tool list");
    let pid = rig.pid("pid");
    let lingering = server
        .close_input()
        .await
        .expect("the fake never reads its input again, so the first step does not end it");
    assert_eq!(
        lingering.name().as_str(),
        "fake",
        "the server that is left is named"
    );
    assert!(
        kill(pid, None).is_ok(),
        "the first step alone leaves the process running"
    );
    lingering.end().await;
    assert!(
        gone(pid).await,
        "the second step, SIGTERM then SIGKILL, ended it"
    );
}

#[tokio::test]
async fn a_shutdown_waits_the_spec_s_grace_at_each_step_and_two_seconds_is_the_default() {
    let rig = Rig::new("shutdown-grace");
    // A grace longer than the default's, so only a shutdown that reads it can take this long: a lower bound, which a
    // slow machine cannot break.
    let spec = rig
        .spec(&[("FAKE_START", "deaf")])
        .with_shutdown_grace(Millis::new(2_500));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake reads until it has answered the tool list");
    let pid = rig.pid("pid");
    let started = Instant::now();
    server.shutdown().await;
    assert!(
        started.elapsed() >= Duration::from_millis(4_800),
        "two graces of 2.5 s passed before the kill, so the spec's grace was read: {:?}",
        started.elapsed()
    );
    assert!(gone(pid).await, "the kill ended it");
    assert_eq!(
        ServerSpec::new(ServerName::new("x").unwrap(), "/bin/true").shutdown_grace(),
        Millis::new(2_000),
        "the host that sets nothing gets the protocol's two seconds"
    );
}

#[tokio::test]
async fn a_server_that_reads_nothing_leaves_a_call_to_its_deadline_and_a_shutdown_to_the_kill() {
    let rig = Rig::new("deaf");
    let spec = rig
        .spec(&[("FAKE_START", "deaf")])
        .with_call_timeout(Millis::new(500));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake reads until it has answered the tool list");
    let pid = rig.pid("pid");
    // A pipe holds tens of kilobytes; a megabyte of arguments cannot be written to a server that reads nothing.
    let arguments = format!(r#"{{"pad":"{}"}}"#, "p".repeat(1024 * 1024));
    let started = Instant::now();
    let error = mcp_error(
        call_with(
            &rig,
            &tool(&server, "echo"),
            &arguments,
            &CancellationToken::new(),
        )
        .await,
    );
    assert!(
        matches!(&error, McpError::CallTimeout { after, .. } if *after == Millis::new(500)),
        "the call ends by its deadline: {error}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "and not later: {:?}",
        started.elapsed()
    );
    // The fake ignores SIGTERM too, so shutdown waits out the grace for the closed input and the grace for the
    // terminate (two seconds each, server.rs) and then kills.
    let started = Instant::now();
    server.shutdown().await;
    assert!(
        started.elapsed() >= Duration::from_millis(3500),
        "both graces passed before the end, so the server was not asked out: {:?}",
        started.elapsed()
    );
    assert!(gone(pid).await, "the kill ended it");
}

#[tokio::test]
async fn a_refusal_message_is_capped_like_a_result_on_a_call_and_at_the_start() {
    let rig = Rig::new("refusal_cap");
    let spec = rig.spec(&[]).with_output_cap(Bytes::new(100));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake starts");
    let error = mcp_error(call(&rig, &server, "refuse_big").await);
    let McpError::ServerError { message, .. } = &error else {
        panic!("a refused call: {error}");
    };
    assert!(
        message.as_str().len() < 300 && message.as_str().contains("output bytes not shown"),
        "50,000 bytes of message are 100 and a count: {} bytes",
        message.as_str().len()
    );
    assert!(
        error.for_model().len() < 500,
        "the model reads the capped message: {} bytes",
        error.for_model().len()
    );
    let start = start_failure(
        &rig.spec(&[("FAKE_START", "refuse_big")])
            .with_output_cap(Bytes::new(100)),
    )
    .await;
    assert!(
        matches!(&start, McpError::ServerError { method: Method::Initialize, message, .. } if message.as_str().len() < 300),
        "a refused start is capped the same: {start}"
    );
}

#[tokio::test]
async fn a_tool_error_text_and_an_unreadable_result_are_capped_like_a_result() {
    let rig = Rig::new("error_cap");
    let spec = rig.spec(&[]).with_output_cap(Bytes::new(8));
    let server = connect(&spec, &inherited(), &CancellationToken::new())
        .await
        .expect("the fake starts");
    let failed = mcp_error(call(&rig, &server, "fail").await);
    assert_eq!(
        failed.for_model(),
        "mcp_tool_error: mcp__fake__fail reported an error: no s\n[... 4 of 12 output bytes not shown ...]\nrepo",
        "the text of `no such repo` is 4 bytes of head and 4 of tail with the 4 between counted"
    );
    let unreadable = mcp_error(call(&rig, &server, "bad_big").await);
    assert!(
        matches!(&unreadable, McpError::BadResult { detail, .. } if detail.as_str().len() < 200),
        "what the parser quoted of 50,000 bytes is capped: {unreadable}"
    );
    assert!(
        unreadable.to_string().len() < 600,
        "a person reads it capped: {} bytes",
        unreadable.to_string().len()
    );
}
