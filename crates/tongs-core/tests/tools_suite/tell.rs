//! `tell` as the loop meets it (design §7.9): the spec the model reads, a plan that lists no effect so no mode asks, the
//! line one call writes to the outbox, and the bounds that refuse a call by name.
//!
//! The expected texts and lines are written out here, never read from the code under test.

use std::fs;
use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::ids::SessionId;
use tongs_core::outbox::{Outbox, PER_RUN, TEXT_MAX};
use tongs_core::tools::{
    Admission, AllPermit, Allowance, ApprovalGate, ApprovalMode, ApprovalPolicy, Approver,
    CallSite, DenyAll, Judgment, ModeSeat, SchemaSubset, TellTool, ToolError, Toolbox,
};
use tongs_core::units::UnixMillis;

use crate::support::{TempDir, cx_over};

const DESCRIPTION: &str = "Tell the program or person that started this run something now, before the run ends: progress they must know, a question that blocks you, or your final report line. It is one line to them, never an answer to the user in this conversation. Say it in a few plain sentences.";

/// The host's stamp: the instant as text, so the test reads a fixed line.
fn stamp(at: UnixMillis) -> String {
    format!("t{}", at.get())
}

fn session() -> SessionId {
    SessionId::from_bytes([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7])
}

fn site(turn: u32, earlier: u32) -> CallSite {
    CallSite {
        session: session(),
        turn,
        at: UnixMillis::new(1_700_000_000_000),
        earlier,
    }
}

/// A toolbox over a work folder in `dir` with the built-in tools and `tell` writing to `dir/out.jsonl`.
fn toolbox(dir: &TempDir, approver: Arc<dyn Approver>) -> (Toolbox, Arc<ModeSeat>) {
    let work = dir.dir("work");
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-ins");
    let outbox = Arc::new(Outbox::new(&dir.join("out.jsonl"), stamp).expect("an absolute path"));
    registry
        .register(Arc::new(TellTool::new(outbox).expect("tell")))
        .expect("registers");
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    let gate = ApprovalGate::new(approver, ApprovalPolicy::default()).with_mode(Arc::clone(&seat));
    (
        Toolbox::new(registry, cx_over(&[work.as_path()]), gate),
        seat,
    )
}

async fn tell_at(
    toolbox: &Toolbox,
    site: CallSite,
    args: serde_json::Value,
) -> Result<String, ToolError> {
    let prepared = toolbox.prepare("tell", &args.to_string())?;
    let cancel = CancellationToken::new();
    let admitted = toolbox.admit(prepared, &cancel).await?;
    toolbox
        .run_at(admitted, site, &cancel)
        .await
        .map(tongs_core::tools::ToolOutput::into_text)
}

#[test]
fn tell_follows_the_built_in_tools_with_the_description_the_model_reads() {
    let dir = TempDir::new("tell_spec");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let specs: Vec<(String, String)> = toolbox
        .registry()
        .specs()
        .map(|spec| (spec.name().to_string(), spec.description().to_owned()))
        .collect();
    assert_eq!(
        specs.last().expect("a tool").0,
        "tell",
        "it comes last here"
    );
    assert_eq!(specs.last().expect("a tool").1, DESCRIPTION);
    let schema: serde_json::Value = serde_json::from_str(
        toolbox
            .registry()
            .get("tell")
            .expect("registered")
            .spec()
            .schema()
            .text(),
    )
    .expect("a schema is JSON");
    assert_eq!(schema["required"], json!(["text"]));
    assert_eq!(schema["additionalProperties"], json!(false));
}

#[test]
fn a_call_plans_no_effect_so_no_mode_asks_about_it() {
    let dir = TempDir::new("tell_modes");
    // An approver that refuses everything: a call that reached it would be rejected, and none does.
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let prepared = toolbox
        .prepare("tell", &json!({"text": "halfway"}).to_string())
        .expect("the call plans");
    assert_eq!(
        prepared.plan().effects(),
        [],
        "the file is the launcher's, not the work folder's"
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
async fn a_call_appends_one_line_with_the_session_the_turn_and_the_instant() {
    let dir = TempDir::new("tell_line");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let said = tell_at(
        &toolbox,
        site(3, 0),
        json!({"text": "tests pass, writing up"}),
    )
    .await
    .expect("the call runs");
    assert_eq!(
        said, "told: your message was written to the outbox of whoever started this run.",
        "the model reads a fixed confirmation"
    );
    tell_at(
        &toolbox,
        site(4, 1),
        json!({"text": "done \"now\"\nreally"}),
    )
    .await
    .expect("the second call runs");
    let file = fs::read_to_string(dir.join("out.jsonl")).expect("the outbox was created");
    assert_eq!(
        file,
        concat!(
            "{\"at\":\"t1700000000000\",\"session\":\"00000000000000000000000000000007\",\"turn\":3,\"text\":\"tests pass, writing up\"}\n",
            "{\"at\":\"t1700000000000\",\"session\":\"00000000000000000000000000000007\",\"turn\":4,\"text\":\"done \\\"now\\\"\\nreally\"}\n"
        ),
        "one line a call, in the order made, and a text with a quote or a line break stays one line"
    );
}

#[tokio::test]
async fn a_call_over_a_bound_is_refused_by_name_and_writes_nothing() {
    let dir = TempDir::new("tell_bounds");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let too_long = "x".repeat(TEXT_MAX + 1);
    let refused = toolbox
        .prepare("tell", &json!({"text": too_long}).to_string())
        .err()
        .expect("a text over the bound does not plan");
    assert_eq!(refused.name(), "outbox_text_too_long");
    let blank = toolbox
        .prepare("tell", &json!({"text": "  "}).to_string())
        .err()
        .expect("a blank text does not plan");
    assert_eq!(blank.name(), "outbox_text_empty");
    let full = tell_at(&toolbox, site(2, PER_RUN), json!({"text": "once more"}))
        .await
        .expect_err("the run already wrote its lines");
    assert_eq!(full.name(), "outbox_full");
    assert!(
        full.for_model().contains("final answer"),
        "the model is told where the rest goes: {}",
        full.for_model()
    );
    let last = tell_at(
        &toolbox,
        site(2, PER_RUN - 1),
        json!({"text": "the last one"}),
    )
    .await;
    assert!(
        last.is_ok(),
        "the line before the bound is written: {last:?}"
    );
    let file = fs::read_to_string(dir.join("out.jsonl")).expect("the outbox exists");
    assert_eq!(
        file.lines().count(),
        1,
        "only the last one was written: {file}"
    );
}

#[tokio::test]
async fn a_call_made_outside_a_run_is_refused_by_name() {
    let dir = TempDir::new("tell_outside");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let prepared = toolbox
        .prepare("tell", &json!({"text": "hello"}).to_string())
        .expect("plans");
    let cancel = CancellationToken::new();
    let admitted = toolbox
        .admit(prepared, &cancel)
        .await
        .expect("a call with no effect is let through by the policy");
    let refused = toolbox
        .run(admitted, &cancel)
        .await
        .expect_err("no run stands behind the call");
    assert_eq!(refused.name(), "outbox_outside_run");
    assert!(
        fs::read_to_string(dir.join("out.jsonl")).ok().is_none(),
        "nothing was written"
    );
}

#[tokio::test]
async fn an_outbox_that_cannot_be_appended_to_is_a_named_refusal() {
    let dir = TempDir::new("tell_unwritable");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    fs::create_dir(dir.join("out.jsonl")).expect("a folder where the file should be");
    let refused = tell_at(&toolbox, site(1, 0), json!({"text": "hello"}))
        .await
        .expect_err("a folder cannot be appended to");
    assert_eq!(refused.name(), "outbox_unwritable");
    assert!(
        !refused.for_model().contains("out.jsonl"),
        "the model's text names no path: {}",
        refused.for_model()
    );
}

#[test]
fn an_outbox_path_that_is_not_absolute_is_refused_when_it_is_made() {
    let refused = Outbox::new(std::path::Path::new("out.jsonl"), stamp)
        .expect_err("a relative path names another file from every folder");
    assert_eq!(refused.name(), "outbox_path_not_absolute");
}
