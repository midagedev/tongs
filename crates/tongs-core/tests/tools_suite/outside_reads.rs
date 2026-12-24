use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use tongs_core::tools::{
    Admission, AllPermit, Allowance, ApprovalGate, ApprovalMode, ApprovalPolicy, BUILTIN, Bar,
    DenyAll, Effect, Judgment, KeyPart, ModeSeat, Plan, Rules, ToolError, Toolbox,
};
use tongs_core::workfolder::{OutsideReads, WorkFolder};

use crate::support::{TempDir, call, cx_of, toolbox, toolbox_with};

struct Rig {
    dir: TempDir,
    work: WorkFolder,
}

impl Rig {
    fn new(test: &str) -> Self {
        let dir = TempDir::new(test);
        dir.dir("proj");
        dir.file("spec.txt", "the spec\n");
        let work = WorkFolder::new([dir.join("proj")])
            .expect("grant the work folder")
            .with_outside_reads(OutsideReads::Judged);
        Self { dir, work }
    }

    fn text(&self, rel: &str) -> String {
        text(&self.dir.join(rel))
    }

    fn open(&self) -> Toolbox {
        toolbox(cx_of(self.work.clone()))
    }

    fn plan(&self, rel: &str) -> Plan {
        self.open()
            .prepare("read", &json!({"path": self.text(rel)}).to_string())
            .expect("an outside file plans")
            .plan()
            .clone()
    }
}

fn text(path: &Path) -> String {
    path.to_str().expect("utf-8").to_owned()
}

fn gate(allow: &[&str], deny: &[&str]) -> ApprovalGate {
    let owned = |list: &[&str]| {
        list.iter()
            .map(|text| (*text).to_owned())
            .collect::<Vec<_>>()
    };
    let rules = Rules::parse(&owned(allow), &owned(deny), &BUILTIN).expect("the rules parse");
    ApprovalGate::new(Arc::new(DenyAll::new("no")), ApprovalPolicy::default())
        .with_mode(Arc::new(ModeSeat::new(AllPermit::Granted)))
        .with_rules(Arc::new(rules))
}

fn refused_name(error: &ToolError) -> &str {
    let ToolError::WorkFolder(inner) = error else {
        panic!("a work folder refusal: {error:?}");
    };
    inner.name()
}

#[test]
fn a_read_outside_asks_in_ask_and_edits_runs_in_all_and_is_barred_in_plan() {
    let rig = Rig::new("outside_modes");
    let plan = rig.plan("spec.txt");
    assert!(matches!(plan.effects(), [Effect::ReadOutside(_)]));
    let gate = gate(&[], &[]);
    for mode in [ApprovalMode::Ask, ApprovalMode::Edits] {
        let Judgment::Ask(request) = gate.judge_under(&plan, mode) else {
            panic!("{mode:?} asks");
        };
        assert_eq!(
            request.effects()[0].describe(),
            format!("read {} outside the work folder", rig.text("spec.txt"))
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

#[test]
fn a_deny_rule_that_stops_cat_in_the_shell_stops_a_read_outside_in_every_mode() {
    let rig = Rig::new("outside_deny");
    let plan = rig.plan("spec.txt");
    for rule in ["shell", "shell(cat *)", "read"] {
        for mode in [ApprovalMode::Ask, ApprovalMode::All] {
            assert!(
                matches!(
                    gate(&[], &[rule]).judge_under(&plan, mode),
                    Judgment::Settled(Admission::Barred(Bar::DeniedByRule { .. }))
                ),
                "{rule} under {mode:?}"
            );
        }
    }
    assert!(matches!(
        gate(&[], &["shell(rm *)"]).judge_under(&plan, ApprovalMode::Ask),
        Judgment::Ask(_)
    ));
}

#[cfg(unix)]
#[test]
fn a_deny_rule_for_one_file_holds_for_the_path_as_written_and_as_its_links_resolve() {
    let rig = Rig::new("outside_deny_link");
    rig.dir.link("alias.txt", rig.dir.join("spec.txt"));
    let plan = rig.plan("alias.txt");
    for named in ["alias.txt", "spec.txt"] {
        let rule = format!("shell(cat {})", rig.text(named));
        assert!(
            matches!(
                gate(&[], &[&rule]).judge_under(&plan, ApprovalMode::All),
                Judgment::Settled(Admission::Barred(Bar::DeniedByRule { .. }))
            ),
            "{rule}"
        );
    }
}

#[test]
fn an_allow_rule_for_read_does_not_grant_a_read_outside() {
    let rig = Rig::new("outside_allow");
    assert!(matches!(
        gate(&["read"], &[]).judge_under(&rig.plan("spec.txt"), ApprovalMode::Ask),
        Judgment::Ask(_)
    ));
}

#[test]
fn an_always_covers_the_one_file_and_reads_back_from_its_journal_text() {
    let rig = Rig::new("outside_always");
    rig.dir.file("other.txt", "other\n");
    let key = rig.plan("spec.txt").always_key().to_string();
    assert_eq!(key, format!("read_outside:read:{}", rig.text("spec.txt")));
    let gate = gate(&[], &[]);
    gate.restore(KeyPart::parse(&key).expect("the key reads back"));
    assert_eq!(
        gate.judge_under(&rig.plan("spec.txt"), ApprovalMode::Ask),
        Judgment::Settled(Admission::Allowed(Allowance::Granted))
    );
    assert!(matches!(
        gate.judge_under(&rig.plan("other.txt"), ApprovalMode::Ask),
        Judgment::Ask(_)
    ));
}

#[tokio::test]
async fn an_approved_read_outside_gives_the_file_and_a_rejected_one_does_not() {
    let rig = Rig::new("outside_read");
    let args = json!({"path": rig.text("spec.txt")});
    let read = call(&rig.open(), "read", &args).await.expect("approved");
    assert!(read.contains("the spec"), "{read}");
    let closed = toolbox_with(cx_of(rig.work.clone()), Arc::new(DenyAll::new("no")));
    let error = call(&closed, "read", &args).await.expect_err("rejected");
    assert!(matches!(error, ToolError::Rejected { .. }), "{error:?}");
}

#[tokio::test]
async fn only_read_and_only_an_existing_file_reach_outside() {
    let rig = Rig::new("outside_only_read");
    let toolbox = rig.open();
    let file = rig.text("spec.txt");
    for (tool, args) in [
        ("read", json!({"path": rig.text("")})),
        ("read", json!({"path": rig.text("absent.txt")})),
        ("list", json!({"path": rig.text("")})),
        ("grep", json!({"pattern": "spec", "path": file})),
        ("write", json!({"path": file, "content": "x"})),
        (
            "edit",
            json!({"path": file, "old_text": "the", "new_text": "a"}),
        ),
    ] {
        let error = call(&toolbox, tool, &args).await.expect_err(tool);
        assert_eq!(refused_name(&error), "outside_work_folder", "{tool} {args}");
    }
}

#[cfg(unix)]
#[test]
fn a_link_that_leads_outside_is_asked_about_by_the_place_it_leads_to() {
    let rig = Rig::new("outside_link");
    rig.dir.link("proj/notes.txt", rig.dir.join("spec.txt"));
    let plan = rig.plan("proj/notes.txt");
    let [Effect::ReadOutside(path)] = plan.effects() else {
        panic!("outside: {plan:?}");
    };
    assert_eq!(path.shown(), rig.text("spec.txt"));
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_moved_between_the_approval_and_the_read_is_refused() {
    let rig = Rig::new("outside_swap");
    rig.dir.file("secret.txt", "secret\n");
    rig.dir.link("proj/notes.txt", rig.dir.join("spec.txt"));
    let work = &rig.work;
    let planned = work
        .resolve_for_read(&rig.text("proj/notes.txt"))
        .expect("an outside file");
    std::fs::remove_file(rig.dir.join("proj/notes.txt")).expect("remove the link");
    rig.dir.link("proj/notes.txt", rig.dir.join("secret.txt"));
    let error = work.recheck(&planned).expect_err("the place moved");
    assert_eq!(error.name(), "path_changed");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn the_files_of_tongs_s_own_process_stay_refused() {
    let rig = Rig::new("outside_proc");
    let toolbox = rig.open();
    for path in ["/proc/self/environ", "/proc/self/maps", "/proc/version"] {
        let error = call(&toolbox, "read", &json!({"path": path}))
            .await
            .expect_err(path);
        assert_eq!(refused_name(&error), "outside_work_folder", "{path}");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn a_device_stays_refused() {
    let rig = Rig::new("outside_dev");
    let error = call(&rig.open(), "read", &json!({"path": "/dev/null"}))
        .await
        .expect_err("a device");
    assert_eq!(refused_name(&error), "outside_work_folder");
}
