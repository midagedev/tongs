//! `remember` and `forget` as the loop meets them (design §7.7): the specs the model reads, the plan each call makes, the
//! approval modes that judge it as a write, and the text each call answers with. The files they change are covered in
//! `notebook.rs`.
//!
//! The expected texts are written out here, never read from the code under test.

use std::fs;
use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::memory::{Day, Notebook, Places, Scope};
use tongs_core::store::HistoryKey;
use tongs_core::tools::{
    Admission, AllPermit, Allowance, ApprovalGate, ApprovalMode, ApprovalPolicy, Approver,
    Decision, DenyAll, Effect, ForgetTool, Judgment, MemoryAct, ModeSeat, RememberTool,
    SchemaSubset, Scripted, ToolError, Toolbox,
};

use crate::support::{TempDir, cx_over};

const REMEMBER: &str = "Save one fact a later session in this folder (or, with scope user, in every folder) will need and could not learn by reading the files: a decision and its reason, a preference of the user, a command that must be used, a trap. One line. Not progress on the current task, not what the code or the project file already says. It is seen from the next session on.";

const FORGET: &str = "Remove one saved note by its exact text, when it is wrong or out of date.";

fn places(dir: &TempDir) -> Places {
    Places::of(
        &dir.join("state/memory"),
        &HistoryKey::of_folder("/work/app"),
    )
}

fn notebook(dir: &TempDir) -> Arc<Notebook> {
    Arc::new(Notebook::new(
        places(dir),
        Arc::new(|| Day::new(2026, 12, 12)),
    ))
}

/// A toolbox over a work folder in `dir` with the built-in tools and the two memory ones, a gate over `approver` in the
/// mode of the returned seat.
fn toolbox(dir: &TempDir, approver: Arc<dyn Approver>) -> (Toolbox, Arc<ModeSeat>) {
    let work = dir.dir("work");
    let mut registry = Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-ins");
    let book = notebook(dir);
    registry
        .register(Arc::new(
            RememberTool::new(Arc::clone(&book)).expect("remember"),
        ))
        .expect("registers");
    registry
        .register(Arc::new(ForgetTool::new(book).expect("forget")))
        .expect("registers");
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    let gate = ApprovalGate::new(approver, ApprovalPolicy::default()).with_mode(Arc::clone(&seat));
    (
        Toolbox::new(registry, cx_over(&[work.as_path()]), gate),
        seat,
    )
}

async fn execute(
    toolbox: &Toolbox,
    tool: &str,
    args: serde_json::Value,
) -> Result<String, ToolError> {
    toolbox
        .execute(tool, &args.to_string(), &CancellationToken::new())
        .await
        .map(|done| done.output.into_text())
}

#[test]
fn the_two_tools_follow_the_built_in_ones_with_the_descriptions_the_model_reads() {
    let dir = TempDir::new("memory_specs");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let specs: Vec<(String, String)> = toolbox
        .registry()
        .specs()
        .map(|spec| (spec.name().to_string(), spec.description().to_owned()))
        .collect();
    let names: Vec<&str> = specs.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "read", "list", "grep", "write", "edit", "move", "shell", "page", "remember", "forget"
        ]
    );
    assert_eq!(specs[8].1, REMEMBER);
    assert_eq!(specs[9].1, FORGET);
    for spec in toolbox.registry().specs().skip(8) {
        let schema: serde_json::Value =
            serde_json::from_str(spec.schema().text()).expect("a schema is JSON");
        assert_eq!(schema["required"], json!(["text"]), "{}", spec.name());
        assert_eq!(
            schema["properties"]["scope"]["enum"],
            json!(["folder", "user"]),
            "{}",
            spec.name()
        );
        assert_eq!(schema["additionalProperties"], json!(false));
    }
}

#[test]
fn a_call_plans_one_memory_effect_naming_the_act_the_scope_the_file_and_the_line() {
    let dir = TempDir::new("memory_plan");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let plan = |tool: &str, args: serde_json::Value| {
        toolbox
            .prepare(tool, &args.to_string())
            .expect("the call plans")
            .plan()
            .clone()
    };
    let folder_file = places(&dir).shown(Scope::Folder);
    let user_file = places(&dir).shown(Scope::User);
    assert_eq!(
        plan("remember", json!({"text": "use just"})).effects(),
        [Effect::Memory {
            act: MemoryAct::Save,
            scope: Scope::Folder,
            file: folder_file.clone(),
            text: "use just".to_owned(),
        }],
        "the scope is the folder's when none is given"
    );
    let user = plan(
        "remember",
        json!({"text": "short answers", "scope": "user"}),
    );
    assert_eq!(
        user.effects(),
        [Effect::Memory {
            act: MemoryAct::Save,
            scope: Scope::User,
            file: user_file,
            text: "short answers".to_owned(),
        }]
    );
    assert_eq!(
        user.effects()[0].describe(),
        format!(
            "save the note \"short answers\" in the notes for every folder ({})",
            places(&dir).shown(Scope::User)
        )
    );
    let forget = plan("forget", json!({"text": "use just", "scope": "folder"}));
    assert_eq!(
        forget.effects()[0].describe(),
        format!("remove the note \"use just\" from the notes for this folder ({folder_file})")
    );
}

#[test]
fn a_text_that_breaks_the_rule_is_refused_when_the_call_is_planned_before_any_card() {
    let dir = TempDir::new("memory_plan_refused");
    let (toolbox, _) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let refused = |tool: &str, args: serde_json::Value| {
        toolbox
            .prepare(tool, &args.to_string())
            .err()
            .expect("a refusal")
    };
    for tool in ["remember", "forget"] {
        let long = refused(tool, json!({"text": "t".repeat(401)}));
        assert_eq!(long.name(), "memory_line_too_long", "{tool}");
        assert!(
            long.for_model()
                .starts_with("memory_line_too_long: the text is 401 bytes"),
            "{}",
            long.for_model()
        );
        let broken = refused(tool, json!({"text": "one\ntwo"}));
        assert_eq!(broken.name(), "memory_line_break", "{tool}");
        let bad_scope = refused(tool, json!({"text": "x", "scope": "all"}));
        assert!(
            matches!(bad_scope, ToolError::BadArguments { .. }),
            "a scope that is neither word: {bad_scope:?}"
        );
        let extra = refused(tool, json!({"text": "x", "path": "/etc/passwd"}));
        assert!(
            matches!(extra, ToolError::BadArguments { .. }),
            "no argument names a path: {extra:?}"
        );
    }
}

#[test]
fn the_modes_judge_a_note_as_a_write_ask_asks_edits_and_all_let_it_through_plan_bars_it() {
    let dir = TempDir::new("memory_modes");
    let (toolbox, _seat) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    let gate = ApprovalGate::new(Arc::new(DenyAll::new("no")), ApprovalPolicy::default());
    for (tool, args) in [
        ("remember", json!({"text": "use just"})),
        ("forget", json!({"text": "use just"})),
    ] {
        let prepared = toolbox.prepare(tool, &args.to_string()).expect("plans");
        let plan = prepared.plan();
        let Judgment::Ask(request) = gate.judge_under(plan, ApprovalMode::Ask) else {
            panic!("{tool} asks in ask mode");
        };
        assert!(
            request.always_key().is_empty(),
            "{tool}: no \"always\" is offered for a note: {}",
            request.always_key()
        );
        let card = request.describe();
        assert!(
            card.contains("\"use just\""),
            "the card shows the line: {card}"
        );
        assert!(
            card.contains(&places(&dir).shown(Scope::Folder)),
            "and the file: {card}"
        );
        assert_eq!(
            gate.judge_under(plan, ApprovalMode::Edits),
            Judgment::Settled(Admission::Allowed(Allowance::ByMode(ApprovalMode::Edits))),
            "{tool}: allowed without asking where a file edit is"
        );
        assert_eq!(
            gate.judge_under(plan, ApprovalMode::All),
            Judgment::Settled(Admission::Allowed(Allowance::ByMode(ApprovalMode::All))),
            "{tool}"
        );
        assert!(
            matches!(
                gate.judge_under(plan, ApprovalMode::Plan),
                Judgment::Settled(Admission::Barred(_))
            ),
            "{tool}: plan mode refuses before anything is written"
        );
    }
}

#[tokio::test]
async fn under_ask_the_person_is_asked_a_rejection_writes_nothing_and_an_allow_writes_the_line() {
    let dir = TempDir::new("memory_ask");
    let approver = Arc::new(Scripted::new(vec![
        Ok(Decision::RejectOnce {
            why: "not this".to_owned(),
        }),
        Ok(Decision::AllowOnce),
    ]));
    let (toolbox, _) = toolbox(&dir, Arc::clone(&approver) as Arc<dyn Approver>);
    let file = places(&dir).file(Scope::Folder).to_path_buf();
    let refused = execute(&toolbox, "remember", json!({"text": "use just"}))
        .await
        .expect_err("the person said no");
    assert_eq!(refused.name(), "rejected");
    assert!(
        !file.exists(),
        "a rejection writes nothing, not even the folder's file"
    );
    let said = execute(&toolbox, "remember", json!({"text": "use just"}))
        .await
        .expect("allowed");
    assert_eq!(
        said,
        "saved in the notes for this folder. A session started from now on reads it; this session does not."
    );
    assert_eq!(
        fs::read_to_string(&file).expect("written"),
        "- 2026-12-12 use just\n"
    );
    let asked = approver.asked();
    assert_eq!(asked.len(), 2, "each call asked");
    assert_eq!(asked[0].tool().as_str(), "remember");
}

#[tokio::test]
async fn under_edits_a_note_is_written_without_asking_and_under_plan_nothing_is() {
    let dir = TempDir::new("memory_edits");
    let approver = Arc::new(Scripted::new(Vec::new()));
    let (toolbox, seat) = toolbox(&dir, Arc::clone(&approver) as Arc<dyn Approver>);
    let file = places(&dir).file(Scope::User).to_path_buf();
    seat.set(ApprovalMode::Plan).expect("plan");
    let barred = execute(&toolbox, "remember", json!({"text": "x", "scope": "user"}))
        .await
        .expect_err("plan mode");
    assert_eq!(barred.name(), "plan_mode");
    assert!(!file.exists());
    seat.set(ApprovalMode::Edits).expect("edits");
    execute(&toolbox, "remember", json!({"text": "x", "scope": "user"}))
        .await
        .expect("edits lets it through");
    seat.set(ApprovalMode::All).expect("all");
    execute(&toolbox, "remember", json!({"text": "y", "scope": "user"}))
        .await
        .expect("all lets it through");
    assert_eq!(
        fs::read_to_string(&file).expect("written"),
        "- 2026-12-12 x\n- 2026-12-12 y\n"
    );
    assert!(approver.asked().is_empty(), "nobody was asked");
}

#[tokio::test]
async fn each_answer_says_what_happened_and_when_the_next_session_reads_it() {
    let dir = TempDir::new("memory_answers");
    let (toolbox, seat) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    seat.set(ApprovalMode::Edits).expect("edits");
    assert_eq!(
        execute(&toolbox, "remember", json!({"text": "a", "scope": "user"}))
            .await
            .expect("saved"),
        "saved in the notes for every folder. A session started from now on reads it; this session does not."
    );
    assert_eq!(
        execute(&toolbox, "remember", json!({"text": "a", "scope": "user"}))
            .await
            .expect("not an error"),
        "already_saved: the notes for every folder already hold this note; nothing was written.",
        "the same text again is not an error and writes nothing"
    );
    assert_eq!(
        execute(&toolbox, "forget", json!({"text": "a", "scope": "user"}))
            .await
            .expect("forgotten"),
        "forgot: removed the note from the notes for every folder. A session started from now on does not read it; this session still does."
    );
    assert_eq!(
        fs::read_to_string(places(&dir).file(Scope::User)).expect("a file"),
        "",
        "the file is empty, not gone"
    );
}

#[tokio::test]
async fn a_full_file_a_missing_note_and_two_equal_ones_are_refused_in_the_words_the_model_reads() {
    let dir = TempDir::new("memory_refusals");
    let (toolbox, seat) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    seat.set(ApprovalMode::Edits).expect("edits");
    let texts: Vec<String> = (0..20)
        .map(|n| format!("{:x<395}", format!("note {n:02} ")))
        .collect();
    for each in &texts {
        execute(&toolbox, "remember", json!({"text": each}))
            .await
            .expect("fits");
    }
    let full = execute(&toolbox, "remember", json!({"text": "one more"}))
        .await
        .expect_err("the file is full");
    assert_eq!(full.name(), "memory_full");
    let said = full.for_model();
    assert!(
        said.starts_with("memory_full: the notes for this folder hold 8180 of 8192 bytes"),
        "{said}"
    );
    for oldest in &texts[..3] {
        assert!(said.contains(oldest), "{said}");
    }
    assert!(!said.contains(&texts[3]), "{said}");
    let none = execute(&toolbox, "forget", json!({"text": "no such note"}))
        .await
        .expect_err("nothing says it");
    assert_eq!(none.name(), "memory_no_such_note");
    for oldest in &texts[..3] {
        assert!(none.for_model().contains(oldest), "{}", none.for_model());
    }
    let file = places(&dir).file(Scope::User).to_path_buf();
    fs::create_dir_all(file.parent().expect("a parent")).expect("folder");
    fs::write(&file, "- 2026-01-01 twice\n- 2026-01-02 twice\n").expect("write");
    let several = execute(
        &toolbox,
        "forget",
        json!({"text": "twice", "scope": "user"}),
    )
    .await
    .expect_err("two say it");
    assert_eq!(several.name(), "memory_several_notes");
    assert_eq!(
        fs::read_to_string(&file).expect("kept"),
        "- 2026-01-01 twice\n- 2026-01-02 twice\n"
    );
}

#[tokio::test]
async fn a_call_cancelled_before_its_file_work_writes_nothing() {
    let dir = TempDir::new("memory_cancelled");
    let (toolbox, seat) = toolbox(&dir, Arc::new(DenyAll::new("no")));
    seat.set(ApprovalMode::Edits).expect("edits");
    let prepared = toolbox
        .prepare("remember", &json!({"text": "never"}).to_string())
        .expect("plans");
    let admitted = toolbox
        .admit(prepared, &CancellationToken::new())
        .await
        .expect("the edits mode lets the call through");
    let cancel = CancellationToken::new();
    cancel.cancel();
    let stopped = toolbox.run(admitted, &cancel).await.expect_err("cancelled");
    assert!(
        matches!(stopped, ToolError::Cancelled { .. }),
        "{stopped:?}"
    );
    assert!(!places(&dir).file(Scope::Folder).exists());
}
