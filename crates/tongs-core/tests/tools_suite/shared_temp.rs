use std::path::Path;
use std::sync::Arc;

use serde_json::{Value, json};
use tongs_core::tools::{
    Admission, AllPermit, Allowance, ApprovalGate, ApprovalMode, ApprovalPolicy, BUILTIN, Bar,
    DenyAll, Guard, Judgment, ModeSeat, Plan, Protected, Rules, ToolError, Toolbox,
};
use tongs_core::workfolder::{OutsideReads, WorkFolder};

use crate::support::{TempDir, call, cx_of, toolbox};

struct Rig {
    dir: TempDir,
    work: WorkFolder,
}

impl Rig {
    fn new(test: &str) -> Self {
        let dir = TempDir::new(test);
        dir.dir("proj");
        dir.dir("temp");
        dir.file("beside.txt", "beside\n");
        let work = WorkFolder::new([dir.join("proj")])
            .expect("grant the work folder")
            .with_outside_reads(OutsideReads::Judged)
            .with_shared_temp(&dir.join("temp"));
        Self { dir, work }
    }

    fn text(&self, rel: &str) -> String {
        text(&self.dir.join(rel))
    }

    fn open(&self) -> Toolbox {
        toolbox(cx_of(self.work.clone()))
    }

    fn plan(&self, tool: &str, args: &Value) -> Plan {
        self.open()
            .prepare(tool, &args.to_string())
            .expect("a temp file plans")
            .plan()
            .clone()
    }

    fn write(&self, rel: &str) -> Plan {
        self.plan("write", &json!({"path": self.text(rel), "content": "x"}))
    }
}

fn text(path: &Path) -> String {
    path.to_str().expect("utf-8").to_owned()
}

fn gate(allow: &[&str], protected: Protected) -> ApprovalGate {
    let allow: Vec<String> = allow.iter().map(|text| (*text).to_owned()).collect();
    let rules = Rules::parse(&allow, &[], &BUILTIN).expect("the rules parse");
    ApprovalGate::new(Arc::new(DenyAll::new("no")), ApprovalPolicy::default())
        .with_mode(Arc::new(ModeSeat::new(AllPermit::Granted)))
        .with_rules(Arc::new(rules))
        .with_protected(Arc::new(protected))
}

fn refusal(error: &ToolError) -> (&str, String) {
    let ToolError::WorkFolder(inner) = error else {
        panic!("a work folder refusal: {error:?}");
    };
    (inner.name(), inner.for_model())
}

#[tokio::test]
async fn write_and_edit_reach_the_shared_temp_folder_and_nothing_else_outside() {
    let rig = Rig::new("temp_reach");
    let toolbox = rig.open();
    let file = rig.text("temp/sub/check.py");
    call(
        &toolbox,
        "write",
        &json!({"path": file, "content": "one\n"}),
    )
    .await
    .expect("write lands");
    call(
        &toolbox,
        "edit",
        &json!({"path": file, "old_text": "one", "new_text": "two"}),
    )
    .await
    .expect("edit lands");
    assert_eq!(
        std::fs::read_to_string(&file).expect("the file is there"),
        "two\n"
    );
    let beside = rig.text("beside.txt");
    let error = call(&toolbox, "write", &json!({"path": beside, "content": "x"}))
        .await
        .expect_err("a file beside the temp folder");
    let (name, said) = refusal(&error);
    assert_eq!(name, "outside_work_folder");
    assert!(
        said.contains(&format!(
            "write a temporary file below {}",
            rig.text("temp")
        )),
        "{said}"
    );
}

#[test]
fn a_shared_temp_write_asks_in_ask_and_edits_runs_in_all_and_is_barred_in_plan() {
    let rig = Rig::new("temp_modes");
    let plan = rig.write("temp/check.py");
    let gate = gate(&["write"], Protected::git_only());
    for mode in [ApprovalMode::Ask, ApprovalMode::Edits] {
        assert!(
            matches!(gate.judge_under(&plan, mode), Judgment::Ask(_)),
            "{mode:?} asks, though an allow rule names write"
        );
    }
    assert_eq!(
        gate.judge_under(&plan, ApprovalMode::All),
        Judgment::Settled(Admission::Allowed(Allowance::ByMode(ApprovalMode::All)))
    );
    assert_eq!(
        gate.judge_under(&plan, ApprovalMode::Plan),
        Judgment::Settled(Admission::Barred(Bar::PlanMode))
    );
}

#[tokio::test]
async fn reading_the_shared_temp_folder_is_judged_as_any_read_outside() {
    let rig = Rig::new("temp_read");
    rig.dir.file("temp/other.txt", "other\n");
    let read = rig.plan("read", &json!({"path": rig.text("temp/other.txt")}));
    assert!(matches!(
        gate(&[], Protected::git_only()).judge_under(&read, ApprovalMode::Edits),
        Judgment::Ask(_)
    ));
    let error = call(&rig.open(), "list", &json!({"path": rig.text("temp")}))
        .await
        .expect_err("list stays in the work folder");
    assert_eq!(refusal(&error).0, "outside_work_folder");
}

#[test]
fn a_state_folder_or_a_config_file_in_the_shared_temp_folder_stays_protected() {
    let rig = Rig::new("temp_protected");
    let state = rig.dir.join("temp/not/made/state");
    let config = rig.dir.join("temp/config.json");
    let protected = Protected::new(&rig.work, Some(&config), Some(&state)).expect("placed");
    assert!(
        protected.state().is_none() && protected.config().is_none(),
        "what the sandbox keeps is still only what the work folder holds"
    );
    let gate = gate(&[], protected);
    for (rel, guard) in [
        ("temp/not/made/state/sessions/a.jsonl", Guard::State),
        ("temp/config.json", Guard::Config),
    ] {
        let plan = rig.write(rel);
        for mode in [ApprovalMode::Ask, ApprovalMode::Edits] {
            let Judgment::Ask(request) = gate.judge_under(&plan, mode) else {
                panic!("{rel} asks in {mode:?}");
            };
            assert_eq!(request.guard(), Some(guard), "{rel}");
        }
        assert_eq!(
            gate.judge_under(&plan, ApprovalMode::All),
            Judgment::Settled(Admission::Allowed(Allowance::ByMode(ApprovalMode::All))),
            "{rel}: all lets it through, as in the work folder"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_in_the_shared_temp_folder_that_leads_out_is_refused() {
    let rig = Rig::new("temp_link");
    rig.dir.link("temp/out", rig.dir.join("beside.txt"));
    let args = json!({"path": rig.text("temp/out"), "content": "x"});
    let error = call(&rig.open(), "write", &args)
        .await
        .expect_err("the link leads out");
    assert_eq!(refusal(&error).0, "outside_work_folder");
}

#[cfg(unix)]
#[test]
fn a_temp_folder_swapped_for_a_link_after_the_approval_is_refused() {
    let rig = Rig::new("temp_swap");
    rig.dir.dir("temp/sub");
    let planned = rig
        .work
        .resolve_for_write(&rig.text("temp/sub/a.txt"))
        .expect("in the temp folder");
    std::fs::remove_dir(rig.dir.join("temp/sub")).expect("remove the folder");
    rig.dir.link("temp/sub", rig.dir.path());
    assert!(rig.work.recheck(&planned).is_err());
}

#[tokio::test]
async fn a_work_folder_inside_the_shared_temp_folder_keeps_its_own_rules() {
    let rig = Rig::new("temp_around");
    rig.dir.dir("temp/proj");
    let work = WorkFolder::new([rig.dir.join("temp/proj")])
        .expect("grant")
        .with_shared_temp(&rig.dir.join("temp"));
    let inside = work.resolve_for_write("a.txt").expect("inside");
    assert!(!inside.is_shared_temp());
    let above = work
        .resolve_for_write(&rig.text("temp/b.txt"))
        .expect("in the temp folder around it");
    assert!(above.is_shared_temp());
}

#[cfg(unix)]
#[test]
fn a_state_folder_named_by_a_link_and_a_git_folder_a_work_tree_names_are_protected_there_too() {
    let rig = Rig::new("temp_protected_link");
    rig.dir.dir("temp/state");
    rig.dir.dir("temp/repo/worktrees/w");
    rig.dir.link("st", rig.dir.join("temp/state"));
    rig.dir.file(
        "proj/.git",
        &format!("gitdir: {}\n", rig.text("temp/repo/worktrees/w")),
    );
    let protected = Protected::new(&rig.work, None, Some(&rig.dir.join("st"))).expect("placed");
    let gate = gate(&[], protected);
    for (rel, guard) in [
        ("temp/state/a.jsonl", Guard::State),
        ("temp/repo/worktrees/w/config", Guard::Git),
    ] {
        let Judgment::Ask(request) = gate.judge_under(&rig.write(rel), ApprovalMode::Edits) else {
            panic!("{rel} asks");
        };
        assert_eq!(request.guard(), Some(guard), "{rel}");
    }
}

#[test]
fn a_frozen_pattern_of_the_work_folder_does_not_hold_in_the_temp_folder() {
    let rig = Rig::new("temp_frozen");
    let protected = Protected::git_only()
        .with_frozen_globs(["tests/**"])
        .expect("the pattern parses");
    let gate = gate(&[], protected);
    assert_eq!(
        gate.judge_under(&rig.write("temp/tests/a.py"), ApprovalMode::All),
        Judgment::Settled(Admission::Allowed(Allowance::ByMode(ApprovalMode::All)))
    );
    assert!(matches!(
        gate.judge_under(&rig.write("proj/tests/a.py"), ApprovalMode::All),
        Judgment::Ask(_)
    ));
}
