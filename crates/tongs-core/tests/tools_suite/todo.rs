//! `todo` as the loop meets it: the definition the model reads (its size measured), a plan that lists no effect so no
//! mode asks (plan mode included), the counts one call answers, and the bounds that refuse a call by name.
//!
//! The expected texts are written out here, never read from the code under test.

use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::tools::{
    Admission, AllPermit, Allowance, ApprovalGate, ApprovalMode, ApprovalPolicy, Approver, DenyAll,
    Judgment, ModeSeat, SchemaSubset, TodoTool, ToolError, Toolbox,
};

use crate::support::{TempDir, cx_over};

const DESCRIPTION: &str = "Keep a short checklist for work of three or more steps, or when the user asks; not for one step or a question. Use a few checkable, outcome-sized steps, not one per file, command or error. Send the whole list each call, one item doing. Mark an item done only when done and checked. Drop items that no longer apply. Send an empty list when the task changes.";

/// The most words the description may hold.
const WORDS_MAX: usize = 70;

/// A toolbox over a work folder in `dir` with the built-in tools and `todo` after them.
fn toolbox(dir: &TempDir, approver: Arc<dyn Approver>) -> Toolbox {
    let work = dir.dir("work");
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-ins");
    registry
        .register(Arc::new(TodoTool::new().expect("todo")))
        .expect("registers");
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    let gate = ApprovalGate::new(approver, ApprovalPolicy::default()).with_mode(seat);
    Toolbox::new(registry, cx_over(&[work.as_path()]), gate)
}

async fn todo(toolbox: &Toolbox, args: &serde_json::Value) -> Result<String, ToolError> {
    let prepared = toolbox.prepare("todo", &args.to_string())?;
    let cancel = CancellationToken::new();
    let admitted = toolbox.admit(prepared, &cancel).await?;
    toolbox
        .run(admitted, &cancel)
        .await
        .map(tongs_core::tools::ToolOutput::into_text)
}

#[test]
fn todo_has_one_argument_and_a_description_under_the_word_bound() {
    let dir = TempDir::new("todo_spec");
    let toolbox = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let tool = toolbox.registry().get("todo").expect("registered");
    assert_eq!(tool.spec().description(), DESCRIPTION);
    let words = DESCRIPTION.split_whitespace().count();
    assert!(words <= WORDS_MAX, "{words} words, at most {WORDS_MAX}");
    let schema: serde_json::Value =
        serde_json::from_str(tool.spec().schema().text()).expect("a schema is JSON");
    assert_eq!(
        schema["required"],
        json!(["items"]),
        "one argument: the whole list"
    );
    assert_eq!(schema["additionalProperties"], json!(false));
    assert_eq!(
        schema["properties"]["items"]["items"]["properties"]["state"]["enum"],
        json!(["pending", "doing", "done"])
    );
}

#[test]
fn a_call_plans_no_effect_so_no_mode_asks_about_it_plan_mode_included() {
    let dir = TempDir::new("todo_modes");
    // An approver that refuses everything: a call that reached it would be rejected, and none does.
    let toolbox = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let prepared = toolbox
        .prepare(
            "todo",
            &json!({"items": [{"text": "a", "state": "doing"}]}).to_string(),
        )
        .expect("the call plans");
    assert_eq!(
        prepared.plan().effects(),
        [],
        "the list is the journal's, nothing else"
    );
    for mode in [
        ApprovalMode::Ask,
        ApprovalMode::Edits,
        ApprovalMode::Plan,
        ApprovalMode::All,
    ] {
        let judged = toolbox.gate().judge_under(prepared.plan(), mode);
        assert!(
            matches!(
                judged,
                Judgment::Settled(Admission::Allowed(Allowance::ByPolicy))
            ),
            "in mode {mode:?} the call is let through without asking: {judged:?}"
        );
    }
}

#[tokio::test]
async fn a_call_answers_the_counts_and_a_list_over_a_bound_is_refused_by_name() {
    let dir = TempDir::new("todo_run");
    let toolbox = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let said = todo(
        &toolbox,
        &json!({"items": [
            {"text": "read", "state": "done"},
            {"text": "fix", "state": "doing"},
            {"text": "test", "state": "pending"}
        ]}),
    )
    .await
    .expect("the call runs");
    assert_eq!(said, "3 items: 1 done, 1 doing, 1 pending");
    let two = todo(
        &toolbox,
        &json!({"items": [{"text": "a", "state": "doing"}, {"text": "b", "state": "doing"}]}),
    )
    .await
    .expect_err("two doing items are refused");
    assert_eq!(two.name(), "todo_two_doing");
    assert!(
        two.for_model().contains("items 1 and 2"),
        "{}",
        two.for_model()
    );
    let shape = todo(&toolbox, &json!({"items": "a, b"}))
        .await
        .expect_err("not the schema's shape");
    assert_eq!(shape.name(), "bad_arguments");
}

/// The definition's size, measured: the bytes the tool adds to a request's `tools` array, and
/// the tokens estimated at four bytes a token. Printed (`--nocapture`) and bounded, so a description that grows is seen.
#[test]
fn the_definitions_bytes_are_measured() {
    let dir = TempDir::new("todo_size");
    let toolbox = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let spec = toolbox.registry().get("todo").expect("registered").spec();
    let schema: serde_json::Value = serde_json::from_str(spec.schema().text()).expect("JSON");
    let definition = json!({
        "type": "function",
        "function": {"name": "todo", "description": spec.description(), "parameters": schema}
    })
    .to_string();
    let bytes = definition.len();
    println!(
        "todo definition: {bytes} bytes, about {} tokens",
        bytes.div_ceil(4)
    );
    // PIN(2026-12-13): 723 bytes when the tool was added (68 words); the bound leaves room for a few words, no more.
    assert!(bytes <= 800, "the definition is {bytes} bytes");
}
