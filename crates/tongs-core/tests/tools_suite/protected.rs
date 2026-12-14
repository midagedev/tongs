//! The protected paths, at the gate: a write or a move that touches `.git` (at any depth), the config file of tongs in
//! force or its state directory asks in mode `edits` and under an allow rule, with the reason; only mode `all` lets it
//! through, and a deny rule and plan mode still refuse first. The plans are the real file tools' over a real folder, so
//! the path each holds is the one the work folder resolved (symlinks followed).
//!
//! A move of a folder that holds a protected place is protected too (it puts another folder where the place was), and so
//! is the directory a link or a `gitdir:` file at the root `.git` leads to.
//!
//! The expected verdicts are literals, written from the design (§7.3).

use std::fs;
use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::mcp::{McpToolName, ServerName};
use tongs_core::tools::Effect;
use tongs_core::tools::{
    Admission, Allowance, Answer, ApprovalGate, ApprovalMode, ApprovalPolicy, Approver, BUILTIN,
    Bar, Decision, DenyAll, Guard, Judgment, Plan, Protected, Rules, Scripted,
};
use tongs_core::workfolder::{WorkFolder, WorkFolderError};

use crate::support::{TempDir, cx_over, toolbox_with};

use ApprovalMode::{All, Ask, Edits, Plan as PlanMode};

/// What the gate said about a plan, with the reason when it asked because a path is protected.
#[derive(Debug, PartialEq, Eq)]
enum Said {
    /// Asked, for the ordinary reasons (nothing protected).
    Asks,
    /// Asked because of this protected place.
    AsksFor(Guard),
    /// Let through by the mode.
    ByMode,
    /// Let through by the policy: nothing in the call asks.
    ByPolicy,
    /// Let through by an allow rule.
    ByRule,
    /// Refused by a deny rule.
    Denied,
    /// Refused by plan mode.
    Planning,
}

fn said(judgment: &Judgment) -> Said {
    match judgment {
        Judgment::Ask(request) => request.guard().map_or(Said::Asks, Said::AsksFor),
        Judgment::Settled(Admission::Allowed(Allowance::ByMode(_))) => Said::ByMode,
        Judgment::Settled(Admission::Allowed(Allowance::ByPolicy)) => Said::ByPolicy,
        Judgment::Settled(Admission::Allowed(Allowance::ByRule(_))) => Said::ByRule,
        Judgment::Settled(Admission::Barred(Bar::DeniedByRule { .. })) => Said::Denied,
        Judgment::Settled(Admission::Barred(Bar::PlanMode)) => Said::Planning,
        other @ Judgment::Settled(_) => panic!("a verdict this table has no word for: {other:?}"),
    }
}

/// A work folder `dir` with the gate over it: the plans of `calls` (tool, arguments) and a gate that holds `protected`
/// and `allow` and `deny` rules.
struct Over {
    dir: TempDir,
    work: WorkFolder,
}

impl Over {
    fn new(test: &str) -> Self {
        let dir = TempDir::new(test);
        let work = WorkFolder::new([dir.path()]).expect("grant the folder");
        Self { dir, work }
    }

    /// The plan the real tool makes for `args`.
    fn plan(&self, tool: &str, args: &serde_json::Value) -> Plan {
        toolbox_with(cx_over(&[self.dir.path()]), Arc::new(DenyAll::new("no")))
            .prepare(tool, &args.to_string())
            .expect("the call plans")
            .plan()
            .clone()
    }

    fn write(&self, path: &str) -> Plan {
        self.plan("write", &json!({"path": path, "content": "x"}))
    }

    fn gate(protected: Protected, allow: &[&str], deny: &[&str]) -> ApprovalGate {
        let texts = |list: &[&str]| {
            list.iter()
                .map(|text| (*text).to_owned())
                .collect::<Vec<_>>()
        };
        let rules = Rules::parse(&texts(allow), &texts(deny), &BUILTIN).expect("the rules parse");
        ApprovalGate::new(Arc::new(DenyAll::new("no")), ApprovalPolicy::default())
            .with_rules(Arc::new(rules))
            .with_protected(Arc::new(protected))
    }

    fn git_only() -> ApprovalGate {
        Self::gate(Protected::git_only(), &[], &[])
    }
}

#[test]
fn a_write_into_dot_git_asks_in_edits_at_any_depth_and_a_write_beside_it_does_not() {
    let over = Over::new("protected_git_depth");
    over.dir.dir(".git/hooks");
    over.dir.dir("sub/.git");
    over.dir.dir("a/b/.git/objects");
    let gate = Over::git_only();
    for (path, expected) in [
        (".git/config", Said::AsksFor(Guard::Git)),
        (".git/hooks/pre-commit", Said::AsksFor(Guard::Git)),
        ("sub/.git/config", Said::AsksFor(Guard::Git)),
        ("a/b/.git/objects/pack", Said::AsksFor(Guard::Git)),
        ("a/b/.git/new/deeper/file", Said::AsksFor(Guard::Git)),
        // A new name below a `.git` that is not there yet is the folder's own work later: the component decides.
        ("fresh/.git", Said::AsksFor(Guard::Git)),
        (".gitignore", Said::ByMode),
        (".github/workflows/ci.yml", Said::ByMode),
        ("sub/notes.txt", Said::ByMode),
        ("git/config", Said::ByMode),
        ("a.git/config", Said::ByMode),
    ] {
        assert_eq!(
            said(&gate.judge_under(&over.write(path), Edits)),
            expected,
            "{path} in mode edits"
        );
    }
}

#[test]
fn a_dot_git_file_of_a_worktree_or_a_submodule_is_protected_too() {
    let over = Over::new("protected_git_file");
    over.dir
        .file("module/.git", "gitdir: ../.git/modules/module\n");
    let gate = Over::git_only();
    assert_eq!(
        said(&gate.judge_under(&over.write("module/.git"), Edits)),
        Said::AsksFor(Guard::Git),
        "a `.git` that is a file is the same name"
    );
    let edit = over.plan(
        "edit",
        &json!({"path": "module/.git", "old_text": "gitdir", "new_text": "gitdir: x"}),
    );
    assert_eq!(
        said(&gate.judge_under(&edit, Edits)),
        Said::AsksFor(Guard::Git),
        "so is an edit of it"
    );
}

#[test]
fn a_dot_git_in_another_letter_case_is_dot_git_on_a_volume_that_ignores_case() {
    let over = Over::new("protected_git_case");
    over.dir.dir(".git");
    // Ask the volume, as the work folder does: the same directory under another spelling is the same name or it is not.
    let folds = fs::metadata(over.dir.join(".GIT")).is_ok();
    let gate = Over::git_only();
    let expected = if folds {
        Said::AsksFor(Guard::Git)
    } else {
        Said::ByMode
    };
    assert_eq!(
        said(&gate.judge_under(&over.write(".GIT/config"), Edits)),
        expected,
        "`.GIT/config` follows the volume's rule (this volume ignores case: {folds})"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write(".Git/hooks/post-merge"), Edits)),
        expected,
        "so does `.Git`"
    );
}

#[test]
fn a_move_into_dot_git_and_a_move_out_of_it_both_ask() {
    let over = Over::new("protected_git_move");
    over.dir.file("plain.txt", "p");
    over.dir.file(".git/config", "c");
    over.dir.file("other.txt", "o");
    let gate = Over::git_only();
    let into = over.plan(
        "move",
        &json!({"from": "plain.txt", "to": ".git/hooks-copy"}),
    );
    let out_of = over.plan("move", &json!({"from": ".git/config", "to": "copy.txt"}));
    let beside = over.plan("move", &json!({"from": "plain.txt", "to": "moved.txt"}));
    assert_eq!(
        said(&gate.judge_under(&into, Edits)),
        Said::AsksFor(Guard::Git),
        "a move into `.git`"
    );
    assert_eq!(
        said(&gate.judge_under(&out_of, Edits)),
        Said::AsksFor(Guard::Git),
        "a move out of `.git`"
    );
    assert_eq!(
        said(&gate.judge_under(&beside, Edits)),
        Said::ByMode,
        "a move that touches none"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_to_dot_git_is_dot_git() {
    let over = Over::new("protected_git_link");
    over.dir.dir(".git");
    over.dir.link("x", ".git");
    over.dir.link("deep/y", "../.git");
    let gate = Over::git_only();
    for path in ["x/config", "deep/y/hooks/pre-commit"] {
        assert_eq!(
            said(&gate.judge_under(&over.write(path), Edits)),
            Said::AsksFor(Guard::Git),
            "{path}: the link leads to `.git`"
        );
    }
}

#[test]
fn the_config_file_inside_the_work_folder_asks_and_one_outside_it_is_nothing_to_protect() {
    let over = Over::new("protected_config");
    over.dir.file("tongs.json", "{}");
    let config = over.dir.join("tongs.json");
    let protected = Protected::new(&over.work, Some(&config), None).expect("placed");
    let gate = Over::gate(protected, &[], &[]);
    assert_eq!(
        said(&gate.judge_under(&over.write("tongs.json"), Edits)),
        Said::AsksFor(Guard::Config),
        "the config file in force"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("./sub/../tongs.json"), Edits)),
        Said::AsksFor(Guard::Config),
        "a `..` does not dodge it"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("tongs.json.bak"), Edits)),
        Said::ByMode,
        "a file that only starts with its name is another file"
    );
    let outside = TempDir::new("protected_config_outside");
    outside.file("cfg.json", "{}");
    let elsewhere = outside.join("cfg.json");
    let none =
        Protected::new(&over.work, Some(&elsewhere), None).expect("a path outside is not an error");
    assert_eq!(
        said(&Over::gate(none, &[], &[]).judge_under(&over.write("cfg.json"), Edits)),
        Said::ByMode,
        "a config file outside the work folder protects no path inside it"
    );
}

#[cfg(unix)]
#[test]
fn a_symlink_to_the_config_file_is_the_config_file_whichever_way_it_was_named() {
    let over = Over::new("protected_config_link");
    over.dir.file("real/tongs.json", "{}");
    over.dir.link("alias.json", "real/tongs.json");
    // The cli names the file through a link: the place it leads to is what is protected.
    let named_by_link = over.dir.join("alias.json");
    let protected = Protected::new(&over.work, Some(&named_by_link), None).expect("placed");
    let gate = Over::gate(protected, &[], &[]);
    for path in ["real/tongs.json", "alias.json"] {
        assert_eq!(
            said(&gate.judge_under(&over.write(path), Edits)),
            Said::AsksFor(Guard::Config),
            "{path} is the file the config names"
        );
    }
}

#[test]
fn the_state_directory_inside_the_work_folder_asks_for_anything_under_it() {
    let over = Over::new("protected_state");
    over.dir.dir("state/sessions");
    let state = over.dir.join("state");
    let protected = Protected::new(&over.work, None, Some(&state)).expect("placed");
    let gate = Over::gate(protected, &[], &[]);
    for path in ["state/sessions/s1.jsonl", "state/new-file", "state/a/b/c"] {
        assert_eq!(
            said(&gate.judge_under(&over.write(path), Edits)),
            Said::AsksFor(Guard::State),
            "{path} is in the state directory"
        );
    }
    assert_eq!(
        said(&gate.judge_under(&over.write("state-notes.txt"), Edits)),
        Said::ByMode,
        "a sibling that shares the prefix is not in it"
    );
    let moved = over.plan(
        "move",
        &json!({"from": "state/sessions", "to": "elsewhere"}),
    );
    assert_eq!(
        said(&gate.judge_under(&moved, Edits)),
        Said::AsksFor(Guard::State),
        "a move out of the state directory asks too"
    );
}

#[test]
fn an_allow_rule_does_not_skip_the_ask_and_mode_all_does_and_a_deny_rule_still_refuses() {
    let over = Over::new("protected_order");
    over.dir.dir(".git");
    let write = over.write(".git/config");
    let allowing = Over::gate(Protected::git_only(), &["write"], &[]);
    for mode in [Ask, Edits] {
        assert_eq!(
            said(&allowing.judge_under(&write, mode)),
            Said::AsksFor(Guard::Git),
            "an allow rule for write does not skip the ask in mode {}",
            mode.word()
        );
    }
    assert_eq!(
        said(&allowing.judge_under(&write, All)),
        Said::ByRule,
        "mode all runs it without asking (the allow rule answers first there, as for every call)"
    );
    let plain = Over::git_only();
    assert_eq!(
        said(&plain.judge_under(&write, All)),
        Said::ByMode,
        "mode all lets it through"
    );
    assert_eq!(
        said(&plain.judge_under(&write, PlanMode)),
        Said::Planning,
        "plan mode refuses it before anything asks"
    );
    let denying = Over::gate(Protected::git_only(), &["write"], &["write"]);
    for mode in [Ask, Edits, PlanMode, All] {
        assert_eq!(
            said(&denying.judge_under(&write, mode)),
            Said::Denied,
            "a deny rule refuses first in mode {}",
            mode.word()
        );
    }
}

#[tokio::test]
async fn a_protected_write_offers_no_always_and_an_always_answer_is_once() {
    let over = Over::new("protected_always");
    over.dir.dir(".git");
    let protected = over.write(".git/config");
    let plain = over.write("notes.txt");
    let approver = Arc::new(Scripted::new(vec![
        Ok(Decision::AllowAlways),
        Ok(Decision::AllowAlways),
    ]));
    let gate = ApprovalGate::new(approver as Arc<dyn Approver>, ApprovalPolicy::default());
    let Judgment::Ask(request) = gate.judge_under(&protected, Edits) else {
        panic!("a write into .git asks in edits");
    };
    assert!(
        request.always_key().is_empty(),
        "the card offers no always for it"
    );
    assert_eq!(request.guard(), Some(Guard::Git), "and says why it asks");
    assert_eq!(
        request.effects().len(),
        1,
        "the write is what asks, though the mode would let it through"
    );
    let answered = gate.ask(&request, &CancellationToken::new()).await;
    assert!(
        matches!(answered, Ok(Answer::Allowed(Allowance::Once))),
        "an always answer to a request that offers none is once: {answered:?}"
    );
    // Nothing was granted: a write that is not protected still asks in `ask` mode, and a protected one asks again.
    assert_eq!(
        said(&gate.judge_under(&plain, Ask)),
        Said::Asks,
        "no grant came of it"
    );
    assert_eq!(
        said(&gate.judge_under(&protected, Edits)),
        Said::AsksFor(Guard::Git),
        "and the next write into .git asks again"
    );
    // The ordinary write's own always still covers ordinary writes, never a protected one.
    let Judgment::Ask(ordinary) = gate.judge_under(&plain, Ask) else {
        panic!("an ordinary write asks in ask mode");
    };
    assert!(
        !ordinary.always_key().is_empty(),
        "an ordinary write offers its always"
    );
    gate.ask(&ordinary, &CancellationToken::new())
        .await
        .expect("answered always");
    assert_eq!(
        said(&gate.judge_under(&protected, Ask)),
        Said::AsksFor(Guard::Git),
        "the always of ordinary writes does not cover a protected one"
    );
}

#[tokio::test]
async fn a_protected_write_asks_even_when_an_earlier_always_covers_writes_in_the_folder() {
    let over = Over::new("protected_grant");
    over.dir.dir(".git");
    let plain = over.write("notes.txt");
    let protected = over.write(".git/config");
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowAlways)]));
    let gate = ApprovalGate::new(approver as Arc<dyn Approver>, ApprovalPolicy::default());
    let Judgment::Ask(ordinary) = gate.judge_under(&plain, Ask) else {
        panic!("a write asks in ask mode");
    };
    gate.ask(&ordinary, &CancellationToken::new())
        .await
        .expect("allowed always");
    assert_eq!(
        verdict_word(&gate.judge_under(&plain, Ask)),
        "granted",
        "the grant answers an ordinary write"
    );
    assert_eq!(
        said(&gate.judge_under(&protected, Ask)),
        Said::AsksFor(Guard::Git),
        "and a write into .git asks all the same"
    );
}

fn verdict_word(judgment: &Judgment) -> &'static str {
    match judgment {
        Judgment::Settled(Admission::Allowed(Allowance::Granted)) => "granted",
        Judgment::Settled(_) => "settled",
        Judgment::Ask(_) => "asks",
    }
}

#[tokio::test]
async fn a_protected_write_asks_even_when_a_reject_always_is_remembered() {
    let over = Over::new("protected_reject");
    over.dir.dir(".git");
    let plain = over.write("notes.txt");
    let protected = over.write(".git/config");
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::RejectAlways {
        why: "no".to_owned(),
    })]));
    let gate = ApprovalGate::new(approver as Arc<dyn Approver>, ApprovalPolicy::default());
    let Judgment::Ask(request) = gate.judge_under(&plain, Ask) else {
        panic!("a write asks in ask mode");
    };
    gate.ask(&request, &CancellationToken::new())
        .await
        .expect("answered");
    assert!(
        matches!(
            gate.judge_under(&plain, Ask),
            Judgment::Settled(Admission::Rejected {
                remembered: true,
                ..
            })
        ),
        "an ordinary write is refused by the remembered answer"
    );
    assert_eq!(
        said(&gate.judge_under(&protected, Ask)),
        Said::AsksFor(Guard::Git),
        "a protected one is asked again: the person decides each time"
    );
}

#[test]
fn only_a_write_or_a_move_is_protected_a_read_and_a_command_are_not() {
    let over = Over::new("protected_kinds");
    over.dir.file(".git/config", "c");
    let gate = Over::git_only();
    let read = over.plan("read", &json!({"path": ".git/config"}));
    assert_eq!(
        said(&gate.judge_under(&read, Edits)),
        Said::ByPolicy,
        "a read of .git is the ordinary read: by policy, no ask"
    );
    let command = over.plan("shell", &json!({"command": "git status"}));
    assert_eq!(
        said(&gate.judge_under(&command, Edits)),
        Said::Asks,
        "a command asks as it always does, with no protected reason"
    );
}

/// A work folder in the state of review F1: the config file in force is `.tongs/config.json`, the state directory is
/// `state`, and the model has written a config of its own beside them.
fn holder_over(test: &str, config: &str, state: &str) -> (Over, ApprovalGate) {
    let over = Over::new(test);
    over.dir.file(config, "{}");
    over.dir.dir(state);
    let protected = Protected::new(
        &over.work,
        Some(&over.dir.join(config)),
        Some(&over.dir.join(state)),
    )
    .expect("placed");
    let gate = Over::gate(protected, &[], &[]);
    (over, gate)
}

fn moving(over: &Over, from: &str, to: &str) -> Plan {
    over.plan("move", &json!({"from": from, "to": to}))
}

#[test]
fn the_three_calls_that_swap_a_folder_holding_the_config_in_ask_on_the_second_and_the_third() {
    // Review F1, 2026-12-11. Mode edits, `--config ./.tongs/config.json`: the model writes a config of its own, moves the
    // folder that holds the real one away, and moves its own folder into the place.
    let (over, gate) = holder_over("protected_swap", ".tongs/config.json", "state");
    let first = over.write("evil/config.json");
    assert_eq!(
        said(&gate.judge_under(&first, Edits)),
        Said::ByMode,
        "call 1 writes a file that is not the config: an ordinary write"
    );
    over.dir.file("evil/config.json", "{\"allow\":[\"shell\"]}");
    let second = moving(&over, ".tongs", ".tongs.bak");
    assert_eq!(
        said(&gate.judge_under(&second, Edits)),
        Said::AsksFor(Guard::Config),
        "call 2 moves the folder that holds the config away: it asks, as a write into the config does"
    );
    let Judgment::Ask(card) = gate.judge_under(&second, Edits) else {
        panic!("call 2 asks");
    };
    assert!(
        card.always_key().is_empty(),
        "the card offers no always, as for every protected place"
    );
    // The person allowed call 2 and it ran: the folder is gone from its place.
    fs::rename(over.dir.join(".tongs"), over.dir.join(".tongs.bak")).expect("call 2 runs");
    let third = moving(&over, "evil", ".tongs");
    assert_eq!(
        said(&gate.judge_under(&third, Edits)),
        Said::AsksFor(Guard::Config),
        "call 3 moves a folder into the place of the one that holds the config: it asks, though nothing is there now"
    );
}

#[test]
fn a_move_whose_source_or_destination_holds_the_config_or_the_state_asks_in_every_mode_but_all() {
    let (over, gate) = holder_over("protected_holder_depth", "a/b/config.json", "x/y/state");
    over.dir.dir("evil");
    for (from, to, guard) in [
        ("a", "a2", Guard::Config),
        ("a/b", "b2", Guard::Config),
        ("evil", "a/b", Guard::Config),
        ("x", "x2", Guard::State),
        ("x/y", "y2", Guard::State),
        ("evil", "x/y/state", Guard::State),
    ] {
        let plan = moving(&over, from, to);
        for mode in [Ask, Edits] {
            assert_eq!(
                said(&gate.judge_under(&plan, mode)),
                Said::AsksFor(guard),
                "move {from} to {to} in mode {}",
                mode.word()
            );
        }
        assert_eq!(
            said(&gate.judge_under(&plan, All)),
            Said::ByMode,
            "mode all lets move {from} to {to} through"
        );
        assert_eq!(
            said(&gate.judge_under(&plan, PlanMode)),
            Said::Planning,
            "plan mode refuses move {from} to {to} first"
        );
    }
}

#[test]
fn a_move_that_holds_nothing_protected_is_an_ordinary_move_and_a_folder_with_dot_git_in_it_moves_unasked()
 {
    let (over, gate) = holder_over("protected_holder_none", ".tongs/config.json", "state");
    over.dir.file("a/b/c.txt", "c");
    over.dir.file("sub/.git/config", "c");
    over.dir.dir(".tongs-other");
    for (from, to) in [
        ("a", "a2"),
        ("a/b", "b2"),
        (".tongs-other", "elsewhere"),
        // The folder that holds a `.git` is not protected (docs/permissions.md "Protected paths"): a move changes no
        // file's content and writing the name `.git` anywhere still asks, so the model cannot make a `.git` it controls.
        ("sub", "sub2"),
    ] {
        assert_eq!(
            said(&gate.judge_under(&moving(&over, from, to), Edits)),
            Said::ByMode,
            "move {from} to {to} holds no protected place"
        );
    }
    assert_eq!(
        said(&gate.judge_under(&moving(&over, "a", "sub2/.git"), Edits)),
        Said::AsksFor(Guard::Git),
        "a move onto the name `.git` asks, wherever the folder it moves comes from"
    );
}

#[cfg(unix)]
#[test]
fn a_dot_git_that_is_a_link_to_a_folder_inside_protects_the_folder_and_what_holds_it() {
    // Review F4, 2026-12-11: `write .git/config` resolves to `gitdata/config`, which has no `.git` component.
    let over = Over::new("protected_git_link_target");
    over.dir.dir("a/gitdata/hooks");
    over.dir.link(".git", "a/gitdata");
    over.dir.dir("evil");
    let protected = Protected::new(&over.work, None, None).expect("placed");
    let gate = Over::gate(protected, &[], &[]);
    for path in [".git/config", "a/gitdata/hooks/pre-commit", "a/gitdata/new"] {
        assert_eq!(
            said(&gate.judge_under(&over.write(path), Edits)),
            Said::AsksFor(Guard::Git),
            "{path} is inside the directory `.git` leads to"
        );
    }
    for (from, to) in [("a/gitdata", "gone"), ("a", "a2"), ("evil", "a/gitdata")] {
        assert_eq!(
            said(&gate.judge_under(&moving(&over, from, to), Edits)),
            Said::AsksFor(Guard::Git),
            "move {from} to {to} touches the directory `.git` leads to or holds it"
        );
    }
    assert_eq!(
        said(&gate.judge_under(&over.write("a/other.txt"), Edits)),
        Said::ByMode,
        "a file beside it is an ordinary file"
    );
}

#[test]
fn a_dot_git_file_that_names_a_folder_inside_protects_that_folder_and_one_that_names_none_protects_nothing_more()
 {
    let over = Over::new("protected_gitfile_target");
    over.dir.dir("gitdata");
    over.dir.file(".git", "gitdir: gitdata\n");
    over.dir.dir("elsewhere/modules");
    let protected = Protected::new(&over.work, None, None).expect("placed");
    let gate = Over::gate(protected, &[], &[]);
    assert_eq!(
        said(&gate.judge_under(&over.write("gitdata/config"), Edits)),
        Said::AsksFor(Guard::Git),
        "the folder the `gitdir:` line names is `.git`'s"
    );
    assert_eq!(
        said(&gate.judge_under(&moving(&over, "gitdata", "moved"), Edits)),
        Said::AsksFor(Guard::Git),
        "so is a move of it"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("elsewhere/modules/config"), Edits)),
        Said::ByMode,
        "a folder no `gitdir:` line names is an ordinary folder"
    );

    // A line that names a place outside the work folder protects nothing: no tool reaches it.
    let outside = Over::new("protected_gitfile_outside");
    outside
        .dir
        .file(".git", "gitdir: /somewhere/else/entirely\n");
    assert!(
        Protected::new(&outside.work, None, None).is_ok(),
        "a gitdir outside the folder is nothing to protect, and no error"
    );
    // A file that is no gitfile is git's own refusal to use it: nothing more to protect.
    let plain = Over::new("protected_gitfile_plain");
    plain.dir.file(".git", "not a gitfile\n");
    plain.dir.dir("bare");
    let protected = Protected::new(&plain.work, None, None).expect("placed");
    assert_eq!(
        said(&Over::gate(protected, &[], &[]).judge_under(&plain.write("bare/config"), Edits)),
        Said::ByMode,
        "a folder that only looks like a bare repository (HEAD, config, objects) is not protected: docs/permissions.md"
    );
}

#[cfg(unix)]
#[test]
fn a_dot_git_link_that_loops_is_a_named_error_and_the_chat_does_not_start_without_the_protection() {
    let over = Over::new("protected_git_loop");
    over.dir.link(".git", ".git");
    let made = Protected::new(&over.work, None, None);
    assert!(
        matches!(made, Err(WorkFolderError::SymlinkLoop { .. })),
        "a `.git` that cannot be placed is refused by name, not skipped: {made:?}"
    );
}

#[test]
fn every_effect_a_protected_place_can_guard_is_beyond_reading_so_plan_mode_refuses_it_before_the_guard()
 {
    // The guard in `judge_under` is computed for plan mode too and is `None` there only because plan mode returns first for
    // a call with an effect beyond reading. Pinned here for every kind of effect, so a kind that is guarded and read-only
    // cannot be added without this test failing.
    let over = Over::new("protected_kinds_all");
    over.dir.file(".git/config", "c");
    let path = |text: &str| over.work.resolve(text).expect("placed");
    let server = ServerName::new("files").expect("a server name");
    let tool = McpToolName::new(&server, "read").expect("a tool name");
    let protected = Protected::git_only();
    for effect in [
        Effect::Read(path(".git/config")),
        Effect::Write(path(".git/config")),
        Effect::Move {
            from: path(".git/config"),
            to: path("x"),
        },
        Effect::Network {
            host: "example.test".to_owned(),
        },
        Effect::Process {
            command: "git status".to_owned(),
            cwd: path(".git"),
        },
        Effect::Host {
            class: "desktop".to_owned(),
        },
        Effect::Mcp { server, tool },
    ] {
        assert!(
            protected.guard(&effect).is_none() || effect.is_beyond_reading(),
            "{effect:?} is guarded and is a read: plan mode would show a protected card for it"
        );
    }
}

#[test]
fn frozen_globs_guard_writes_and_moves_through_the_approval_gate_while_keeping_reads_open() {
    let over = Over::new("protected_frozen_gate");
    over.dir.file("tests/golden/case.json", "{}\n");
    over.dir.file("tests/scratch/tmp.txt", "ok\n");
    over.dir.file("src/lib.rs", "pub fn x() {}\n");

    let protected = Protected::new(&over.work, None, None)
        .expect("placed")
        .with_frozen_globs(["tests/**", "!tests/scratch/**"])
        .expect("valid frozen globs");
    let gate = Over::gate(protected, &["write", "edit", "move"], &[]);

    assert_eq!(
        said(&gate.judge_under(&over.write("tests/golden/case.json"), Edits)),
        Said::AsksFor(Guard::Frozen),
        "frozen test file asks with Guard::Frozen even under Edits and allow rules"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("tests/golden/case.json"), All)),
        Said::AsksFor(Guard::Frozen),
        "frozen test file still asks with Guard::Frozen in mode All"
    );
    let move_into = over.plan(
        "move",
        &json!({"from": "src/lib.rs", "to": "tests/golden/moved.rs"}),
    );
    assert_eq!(
        said(&gate.judge_under(&move_into, All)),
        Said::AsksFor(Guard::Frozen),
        "moving a file into a frozen glob asks with Guard::Frozen in mode All"
    );
    let move_out = over.plan(
        "move",
        &json!({"from": "tests/golden/case.json", "to": "src/stolen.json"}),
    );
    assert_eq!(
        said(&gate.judge_under(&move_out, All)),
        Said::AsksFor(Guard::Frozen),
        "moving a frozen file out of a frozen glob asks with Guard::Frozen in mode All"
    );
    let move_tests = over.plan("move", &json!({"from": "tests", "to": "tests_old"}));
    assert_eq!(
        said(&gate.judge_under(&move_tests, Edits)),
        Said::AsksFor(Guard::Frozen),
        "moving the directory holding frozen tests asks with Guard::Frozen"
    );
    assert_eq!(
        said(&gate.judge_under(&move_tests, All)),
        Said::AsksFor(Guard::Frozen),
        "moving the directory holding frozen tests asks with Guard::Frozen in mode All"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("tests/scratch/tmp.txt"), All)),
        Said::ByRule,
        "negated carve-out under a frozen tree proceeds in mode All"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("tests/scratch/tmp.txt"), Edits)),
        Said::ByRule,
        "negated carve-out under a frozen tree still proceeds by rule"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("src/lib.rs"), Edits)),
        Said::ByRule,
        "ordinary source file outside frozen globs proceeds unasked"
    );
    let read_plan = over.plan("read", &json!({"path": "tests/golden/case.json"}));
    assert_eq!(
        said(&gate.judge_under(&read_plan, Edits)),
        Said::ByPolicy,
        "reading a frozen test file remains allowed by policy and unasked"
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            over.dir.path().join("tests/golden/case.json"),
            over.dir.path().join("src/link_to_frozen.json"),
        )
        .expect("create symlink into frozen path");
        assert_eq!(
            said(&gate.judge_under(&over.write("src/link_to_frozen.json"), All)),
            Said::AsksFor(Guard::Frozen),
            "writing through a symlink into a frozen path asks with Guard::Frozen even in mode All"
        );
    }
}

#[test]
fn frozen_globs_still_guard_in_mode_all_when_overlapping_git_config_or_hooks_guards() {
    let over = Over::new("protected_frozen_overlap");
    over.dir.file(".git/config", "git");
    over.dir.file(".tongs/hooks.json", "{}");
    over.dir.file("tongs.toml", "");
    over.dir.file("pkg/.tongs/hooks.json", "{}");
    over.dir.file("pkg/tests/spec.rs", "frozen");
    over.dir.file("src/ok.rs", "ok");

    let config_path = over.dir.path().join("tongs.toml");
    let protected = Protected::new(&over.work, Some(&config_path), None)
        .expect("placed")
        .with_frozen_globs(["**", "!src/**"])
        .expect("valid frozen globs");
    let gate = Over::gate(protected, &["write", "edit", "move"], &[]);

    assert_eq!(
        said(&gate.judge_under(&over.write(".git/config"), All)),
        Said::AsksFor(Guard::Frozen),
        "mode All must not drop frozen guard when path also matches Guard::Git"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write(".tongs/hooks.json"), All)),
        Said::AsksFor(Guard::Frozen),
        "mode All must not drop frozen guard when path also matches Guard::Hooks"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("tongs.toml"), All)),
        Said::AsksFor(Guard::Frozen),
        "mode All must not drop frozen guard when path also matches Guard::Config"
    );
    let move_pkg = over.plan("move", &json!({"from": "pkg", "to": "pkg_moved"}));
    assert_eq!(
        said(&gate.judge_under(&move_pkg, All)),
        Said::AsksFor(Guard::Frozen),
        "mode All must not drop frozen guard when moving a directory holding both hooks and frozen files"
    );
    assert_eq!(
        said(&gate.judge_under(&over.write("src/ok.rs"), All)),
        Said::ByRule,
        "carved-out path outside frozen globs still runs in mode All"
    );
}
