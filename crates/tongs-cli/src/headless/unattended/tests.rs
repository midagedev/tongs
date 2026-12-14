//! The refusal a headless run gives a call that would have asked.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tongs_core::hooks::{HookOrigin, PreToolVerdict};
use tongs_core::mcp::{McpToolName, ServerName};
use tongs_core::tools::{
    ApprovalGate, ApprovalMode, ApprovalPolicy, ApprovalRequest, Approver, Decision, Effect,
    Judgment, Plan, Protected, ToolName,
};
use tongs_core::workfolder::{WorkFolder, WorkPath};

use super::{NEEDS_APPROVAL, Unattended, joined_with_or, refusal};

/// Unique temporary directory removed on drop so unit tests never collide or leave files behind.
struct TestDir(PathBuf);

impl TestDir {
    fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("tongs-{label}-{}-{id}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap_or_else(|error| panic!("create {path:?}: {error}"));
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// The request the gate makes for a call of `tool` with `effects`, in mode ask (the gate's own order decides it asks).
fn asked(tool: &str, effects: Vec<Effect>) -> ApprovalRequest {
    let gate = ApprovalGate::new(Arc::new(Unattended), ApprovalPolicy::default());
    let plan = Plan::new(
        ToolName::new(tool).unwrap_or_else(|error| panic!("{tool}: {error}")),
        "{}",
        effects,
    );
    match gate.judge(&plan) {
        Judgment::Ask(request) => request,
        Judgment::Settled(admission) => panic!("{tool}: the gate settled it: {admission:?}"),
    }
}

/// A path under a work folder granted at the temporary directory, shown as `name`.
fn work_path(name: &str) -> WorkPath {
    WorkFolder::new([std::env::temp_dir()])
        .unwrap()
        .resolve(name)
        .unwrap()
}

fn shell(command: &str) -> ApprovalRequest {
    asked(
        "shell",
        vec![Effect::Process {
            command: command.to_owned(),
            cwd: work_path("."),
        }],
    )
}

fn mcp_call() -> ApprovalRequest {
    let server = ServerName::new("srv").unwrap_or_else(|error| panic!("{error}"));
    let tool = McpToolName::new(&server, "lookup").unwrap_or_else(|error| panic!("{error}"));
    asked("mcp__srv__lookup", vec![Effect::Mcp { server, tool }])
}

#[test]
fn the_ways_are_listed_in_the_words_of_the_flag_and_of_the_config_file() {
    assert_eq!(joined_with_or(&[]), "");
    assert_eq!(joined_with_or(&["a".to_owned()]), "a");
    assert_eq!(joined_with_or(&["a".to_owned(), "b".to_owned()]), "a or b");
    assert_eq!(
        joined_with_or(&["a".to_owned(), "b".to_owned(), "c".to_owned()]),
        "a, b, or c"
    );
}

#[test]
fn an_mcp_call_is_told_all_or_a_rule_for_its_tool_and_never_edits_which_would_not_let_it_run() {
    let text = refusal(&mcp_call());
    assert!(
        text.starts_with(&format!(
            "{NEEDS_APPROVAL}: call lookup on MCP server srv asks"
        )),
        "{text}"
    );
    assert!(
        text.ends_with("run with --mode all or an allow rule for mcp__srv__lookup"),
        "{text}"
    );
    assert!(!text.contains("--mode edits"), "{text}");
}

#[test]
fn a_call_with_no_rule_that_can_cover_it_is_told_the_mode_alone() {
    // A host action's tool name is not a built-in, an MCP tool or a name a rule may use, so no allow rule is offered.
    let request = asked(
        "host_act",
        vec![Effect::Host {
            class: "open".to_owned(),
        }],
    );
    let text = refusal(&request);
    assert!(
        text.ends_with("run with --mode all"),
        "no rule is named where none could be written: {text}"
    );
}

#[tokio::test]
async fn the_approver_rejects_once_with_the_refusal_and_never_allows_or_remembers() {
    let request = mcp_call();
    let decided = Unattended.decide(&request).await;
    assert_eq!(
        decided,
        Ok(Decision::RejectOnce {
            why: refusal(&request)
        }),
        "a refusal that does not outlive the call: the next call is judged again"
    );
    assert_eq!(Unattended.label(), "unattended");
}

#[test]
fn a_write_is_told_edits_all_or_a_rule_for_write() {
    let text = refusal(&asked("write", vec![Effect::Write(work_path("notes.txt"))]));
    assert!(
        text.starts_with(&format!("{NEEDS_APPROVAL}: write ")) && text.contains("notes.txt asks"),
        "{text}"
    );
    assert!(
        text.ends_with("run with --mode edits, --mode all, or an allow rule for write"),
        "the three ways the spec names: {text}"
    );
}

#[test]
fn a_command_is_told_all_or_a_rule_for_that_exact_command_and_never_edits() {
    let text = refusal(&shell("git status"));
    assert!(
        text.ends_with("run with --mode all or an allow rule for shell(git status)"),
        "{text}"
    );
    assert!(!text.contains("--mode edits"), "{text}");
}

#[test]
fn a_command_with_an_operator_gets_no_rule_because_no_allow_rule_matches_one() {
    let text = refusal(&shell("make && make test"));
    assert!(
        text.ends_with("run with --mode all"),
        "an allow rule never matches a command with an operator, so none is offered: {text}"
    );
}

#[test]
fn a_protected_place_is_told_mode_all_alone_and_says_which_place() {
    let text = refusal(&asked(
        "write",
        vec![Effect::Write(work_path(".git/config"))],
    ));
    assert!(
        text.contains("(protected: .git)") && text.ends_with("run with --mode all"),
        "only mode all skips a protected place, so no rule and no edits: {text}"
    );
}

#[test]
fn a_long_command_is_cut_in_the_refusal() {
    let text = refusal(&shell(&"x".repeat(1_000)));
    assert!(text.contains('…') && text.len() < 600, "{}", text.len());
}

#[test]
fn a_frozen_path_refusal_names_the_path_read_only_even_in_mode_all_or_with_hook_ask() {
    let dir = TestDir::new("unattended-frozen");
    let root = dir.path();
    std::fs::create_dir_all(root.join("tests")).unwrap();
    std::fs::create_dir_all(root.join("src")).unwrap();
    let folder = WorkFolder::new([root]).unwrap();
    let protected = Protected::new(&folder, None, None)
        .unwrap()
        .with_frozen_globs(["tests/**"])
        .unwrap();
    let gate = ApprovalGate::new(Arc::new(Unattended), ApprovalPolicy::default())
        .with_protected(Arc::new(protected));
    let plan = Plan::new(
        ToolName::new("write").unwrap(),
        "{}",
        vec![Effect::Write(folder.resolve("tests/spec.rs").unwrap())],
    );
    let Judgment::Ask(request) = gate.judge_under(&plan, ApprovalMode::All) else {
        panic!("frozen write must ask even in mode all");
    };
    assert_eq!(
        refusal(&request),
        "frozen: tests/spec.rs is read-only in this run",
        "unattended frozen write names the relative path"
    );

    // A hook Ask combined with Guard::Frozen produces the exact same frozen refusal (hook cannot change it).
    let hook_ask = PreToolVerdict::Ask {
        hook: "review".to_owned(),
        origin: HookOrigin::User,
        reason: Some("check".to_owned()),
    };
    let Judgment::Ask(combined) = gate.judge_with_hook(&plan, ApprovalMode::All, &hook_ask) else {
        panic!("frozen write with hook Ask must produce one Ask request");
    };
    assert_eq!(
        refusal(&combined),
        "frozen: tests/spec.rs is read-only in this run",
        "frozen refusal takes precedence over hook ask in unattended runs"
    );

    let move_plan = Plan::new(
        ToolName::new("move").unwrap(),
        "{}",
        vec![Effect::Move {
            from: folder.resolve("src/a.rs").unwrap(),
            to: folder.resolve("tests/moved.rs").unwrap(),
        }],
    );
    let Judgment::Ask(move_req) = gate.judge_under(&move_plan, ApprovalMode::All) else {
        panic!("move into frozen glob must ask even in mode all");
    };
    assert_eq!(
        refusal(&move_req),
        "frozen: src/a.rs -> tests/moved.rs is read-only in this run",
        "unattended frozen move names both ends"
    );
}
