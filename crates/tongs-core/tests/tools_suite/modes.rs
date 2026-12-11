//! The approval modes and the allow and deny rules, at the gate: the whole decision table (every tool kind under every
//! mode under every rule situation), the order that makes it (deny rule, plan mode, protected path, remembered
//! rejection, allow rule, mode, remembered grant, the person), a command with an operator, and the mode seat a switch
//! goes through. The protected paths are in `protected.rs`.
//!
//! The expected verdicts are literal tables, written from the design (§7.3), not computed by the code under test.

use std::sync::Arc;

use serde_json::json;
use tokio_util::sync::CancellationToken;
use tongs_core::mcp::{McpToolName, ServerName};
use tongs_core::tools::{
    Admission, AllPermit, Allowance, Answer, ApprovalGate, ApprovalMode, ApprovalPolicy, Approver,
    BUILTIN, Bar, Decision, DenyAll, Effect, Judgment, ModeSeat, Plan, ReadPolicy, Rules,
    SchemaSubset, Scripted, ToolName, Toolbox,
};

use crate::support::{TempDir, cx_over, toolbox_with};

use ApprovalMode::{All, Ask, Edits, Plan as PlanMode};

/// The modes in the order the tables list them.
const MODES: [ApprovalMode; 4] = [Ask, Edits, PlanMode, All];

/// What the gate said, without the texts.
#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    Denied,
    Planning,
    Rejected,
    ByRule,
    ByPolicy,
    ByMode(ApprovalMode),
    Granted,
    Asks,
}

fn verdict(judgment: Judgment) -> Verdict {
    match judgment {
        Judgment::Settled(Admission::Barred(Bar::DeniedByRule { .. })) => Verdict::Denied,
        Judgment::Settled(Admission::Barred(Bar::PlanMode)) => Verdict::Planning,
        Judgment::Settled(Admission::Rejected {
            remembered: true, ..
        }) => Verdict::Rejected,
        Judgment::Settled(Admission::Allowed(Allowance::ByRule(_))) => Verdict::ByRule,
        Judgment::Settled(Admission::Allowed(Allowance::ByPolicy)) => Verdict::ByPolicy,
        Judgment::Settled(Admission::Allowed(Allowance::ByMode(mode))) => Verdict::ByMode(mode),
        Judgment::Settled(Admission::Allowed(Allowance::Granted)) => Verdict::Granted,
        Judgment::Ask(_) => Verdict::Asks,
        other @ Judgment::Settled(_) => panic!("a verdict the table has no word for: {other:?}"),
    }
}

/// The names a rule may use here: the built-ins and the two host tools below.
fn known() -> Vec<&'static str> {
    let mut known = BUILTIN.to_vec();
    known.extend(["fetch", "host_act"]);
    known
}

/// One tool kind: its plan, and a rule text (allow and deny read the same) that matches it.
struct Kind {
    name: &'static str,
    plan: Plan,
    rule: &'static str,
}

/// A plan for every effect kind: the five a real tool plans (read, write, move, shell) and the three the loop gets from
/// host and MCP tools (network, host action, MCP call).
fn kinds(dir: &TempDir) -> Vec<Kind> {
    dir.file("a.txt", "a");
    let toolbox = toolbox_with(cx_over(&[dir.path()]), Arc::new(DenyAll::new("no")));
    let planned = |tool: &str, args: serde_json::Value| {
        toolbox
            .prepare(tool, &args.to_string())
            .expect("the call plans")
            .plan()
            .clone()
    };
    let server = ServerName::new("srv").expect("a server");
    let own = McpToolName::new(&server, "lookup").expect("a tool");
    vec![
        Kind {
            name: "read",
            plan: planned("read", json!({"path": "a.txt"})),
            rule: "read",
        },
        Kind {
            name: "write",
            plan: planned("write", json!({"path": "n.txt", "content": "x"})),
            rule: "write",
        },
        Kind {
            name: "move",
            plan: planned("move", json!({"from": "a.txt", "to": "b.txt"})),
            rule: "move",
        },
        Kind {
            name: "shell",
            plan: planned("shell", json!({"command": "echo hi"})),
            rule: "shell(echo *)",
        },
        Kind {
            name: "network",
            plan: Plan::new(
                ToolName::new("fetch").expect("name"),
                "{}",
                vec![Effect::Network {
                    host: "example.org".to_owned(),
                }],
            ),
            rule: "fetch",
        },
        Kind {
            name: "host",
            plan: Plan::new(
                ToolName::new("host_act").expect("name"),
                "{}",
                vec![Effect::Host {
                    class: "open".to_owned(),
                }],
            ),
            rule: "host_act",
        },
        Kind {
            name: "mcp",
            plan: Plan::new(
                ToolName::new("mcp__srv__lookup").expect("name"),
                "{}",
                vec![Effect::Mcp { server, tool: own }],
            ),
            rule: "mcp__srv__*",
        },
    ]
}

/// A gate with `rules` over a refusing approver (the table never asks it).
fn gate(allow: &[&str], deny: &[&str]) -> ApprovalGate {
    let texts = |list: &[&str]| {
        list.iter()
            .map(|text| (*text).to_owned())
            .collect::<Vec<_>>()
    };
    let rules = Rules::parse(&texts(allow), &texts(deny), &known()).expect("the rules parse");
    ApprovalGate::new(Arc::new(DenyAll::new("no")), ApprovalPolicy::default())
        .with_rules(Arc::new(rules))
}

/// The verdicts of kind `name` with no rule, under `MODES` in order.
fn no_rule(name: &str) -> [Verdict; 4] {
    match name {
        "read" => [
            Verdict::ByPolicy,
            Verdict::ByPolicy,
            Verdict::ByPolicy,
            Verdict::ByPolicy,
        ],
        "write" | "move" => [
            Verdict::Asks,
            Verdict::ByMode(Edits),
            Verdict::Planning,
            Verdict::ByMode(All),
        ],
        "shell" | "network" | "host" | "mcp" => [
            Verdict::Asks,
            Verdict::Asks,
            Verdict::Planning,
            Verdict::ByMode(All),
        ],
        other => panic!("no table row for {other}"),
    }
}

/// The verdicts of kind `name` when an allow rule matches it (and nothing denies it).
fn allow_only(name: &str) -> [Verdict; 4] {
    match name {
        "read" => [
            Verdict::ByRule,
            Verdict::ByRule,
            Verdict::ByRule,
            Verdict::ByRule,
        ],
        _ => [
            Verdict::ByRule,
            Verdict::ByRule,
            Verdict::Planning,
            Verdict::ByRule,
        ],
    }
}

#[test]
fn the_whole_table_every_kind_under_every_mode_under_every_rule_situation() {
    let dir = TempDir::new("modes_table");
    for kind in kinds(&dir) {
        // (the situation, its gate, the verdict under each mode)
        let situations: [(&str, ApprovalGate, [Verdict; 4]); 5] = [
            ("no rule", gate(&[], &[]), no_rule(kind.name)),
            (
                "a rule for other tools",
                gate(&["list"], &["grep"]),
                no_rule(kind.name),
            ),
            (
                "an allow rule",
                gate(&[kind.rule], &[]),
                allow_only(kind.name),
            ),
            (
                "a deny rule",
                gate(&[], &[kind.rule]),
                [
                    Verdict::Denied,
                    Verdict::Denied,
                    Verdict::Denied,
                    Verdict::Denied,
                ],
            ),
            (
                "an allow rule and a deny rule",
                gate(&[kind.rule], &[kind.rule]),
                [
                    Verdict::Denied,
                    Verdict::Denied,
                    Verdict::Denied,
                    Verdict::Denied,
                ],
            ),
        ];
        for (situation, gate, expected) in situations {
            for (mode, want) in MODES.into_iter().zip(expected) {
                assert_eq!(
                    verdict(gate.judge_under(&kind.plan, mode)),
                    want,
                    "{} under {} with {situation}",
                    kind.name,
                    mode.word()
                );
            }
        }
    }
}

#[test]
fn reads_that_ask_by_policy_still_ask_under_edits_and_plan_and_not_under_all() {
    let dir = TempDir::new("modes_reads_ask");
    let kinds = kinds(&dir);
    let read = &kinds[0].plan;
    let strict = ApprovalPolicy {
        reads: ReadPolicy::Ask,
    };
    let gate = ApprovalGate::new(Arc::new(DenyAll::new("no")), strict);
    let seen: Vec<Verdict> = MODES
        .map(|mode| verdict(gate.judge_under(read, mode)))
        .into();
    assert_eq!(
        seen,
        [
            Verdict::Asks,
            Verdict::Asks,
            Verdict::Asks,
            Verdict::ByMode(All)
        ],
        "with the policy asking for reads, only all lets one through, and it says by mode"
    );
}

#[tokio::test]
async fn the_order_a_deny_rule_beats_plan_mode_beats_a_remembered_rejection_beats_an_allow_rule() {
    let dir = TempDir::new("modes_order");
    let kinds = kinds(&dir);
    let write = &kinds[1].plan;
    // A remembered "reject always" for writes: the person's earlier refusal.
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::RejectAlways {
        why: "no writes".to_owned(),
    })]));
    let rejecting = ApprovalGate::new(
        Arc::clone(&approver) as Arc<dyn Approver>,
        ApprovalPolicy::default(),
    );
    let Judgment::Ask(request) = rejecting.judge_under(write, Ask) else {
        panic!("a write asks in ask mode");
    };
    let answered = rejecting.ask(&request, &CancellationToken::new()).await;
    assert!(
        matches!(answered, Ok(Answer::Rejected { .. })),
        "the person rejected always: {answered:?}"
    );
    assert!(
        matches!(
            rejecting.judge_under(write, Ask),
            Judgment::Settled(Admission::Rejected {
                remembered: true,
                ..
            })
        ),
        "without a rule the remembered rejection answers"
    );
    let rules = Rules::parse(&["write".to_owned()], &[], &known()).expect("rules");
    let with_rule = rejecting.with_rules(Arc::new(rules));
    assert_eq!(
        verdict(with_rule.judge_under(write, Ask)),
        Verdict::Rejected,
        "a remembered rejection outranks an allow rule: refusals win in both pairs"
    );
    assert_eq!(
        verdict(with_rule.judge_under(write, Edits)),
        Verdict::Rejected,
        "and the mode that would let the write through"
    );
    assert_eq!(
        verdict(with_rule.judge_under(write, All)),
        Verdict::Rejected,
        "and mode all: the person's refusal is not undone by a mode that only stops asking"
    );
    assert_eq!(
        verdict(with_rule.judge_under(write, PlanMode)),
        Verdict::Planning,
        "plan mode outranks a remembered rejection: it refuses before anything is read"
    );
    let denying = Rules::parse(&[], &["write".to_owned()], &known()).expect("rules");
    let with_deny = with_rule.with_rules(Arc::new(denying));
    assert_eq!(
        verdict(with_deny.judge_under(write, Ask)),
        Verdict::Denied,
        "a deny rule outranks a remembered rejection"
    );
}

#[tokio::test]
async fn plan_mode_outranks_an_earlier_allow_always() {
    let dir = TempDir::new("modes_plan_always");
    let kinds = kinds(&dir);
    let shell = &kinds[3].plan;
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowAlways)]));
    let gate = ApprovalGate::new(approver as Arc<dyn Approver>, ApprovalPolicy::default());
    let Judgment::Ask(request) = gate.judge_under(shell, Ask) else {
        panic!("a command asks in ask mode");
    };
    gate.ask(&request, &CancellationToken::new())
        .await
        .expect("allowed always");
    assert_eq!(
        verdict(gate.judge_under(shell, Ask)),
        Verdict::Granted,
        "in ask mode the grant answers"
    );
    assert_eq!(
        verdict(gate.judge_under(shell, PlanMode)),
        Verdict::Planning,
        "in plan mode the same command is barred however it was granted"
    );
}

#[test]
fn a_shell_command_with_an_operator_never_matches_an_allow_rule_and_is_caught_by_a_deny_rule() {
    let dir = TempDir::new("modes_operators");
    dir.file("a.txt", "a");
    let toolbox = toolbox_with(cx_over(&[dir.path()]), Arc::new(DenyAll::new("no")));
    let plan_of = |command: &str| {
        toolbox
            .prepare("shell", &json!({ "command": command }).to_string())
            .expect("the call plans")
            .plan()
            .clone()
    };
    let allowing = gate(&["shell(echo *)"], &[]);
    let denying = gate(&[], &["shell(rm *)"]);
    assert_eq!(
        verdict(allowing.judge_under(&plan_of("echo hi"), Ask)),
        Verdict::ByRule
    );
    for command in [
        "echo hi; rm -rf x",
        "echo hi && rm -rf x",
        "echo hi || rm -rf x",
        "echo hi | rm -rf x",
        "echo hi > a.txt",
        "echo hi < a.txt",
        "echo $(rm -rf x)",
        "echo `rm -rf x`",
        "echo hi\nrm -rf x",
        "echo hi\n; rm x",
        "echo 'quoted; still an operator'",
        "echo (x)",
        "echo \\n",
    ] {
        let plan = plan_of(command);
        assert_eq!(
            verdict(allowing.judge_under(&plan, Ask)),
            Verdict::Asks,
            "{command:?} has an operator, so the allow rule leaves it to the person"
        );
    }
    for command in [
        "echo hi; rm -rf x",
        "make && rm -rf build",
        "echo $(rm -rf x)",
        "rm x",
    ] {
        assert_eq!(
            verdict(denying.judge_under(&plan_of(command), All)),
            Verdict::Denied,
            "{command:?} runs rm, so the deny rule bars it even in all"
        );
    }
    assert_eq!(
        verdict(denying.judge_under(&plan_of("echo rm"), All)),
        Verdict::ByMode(All),
        "a command that only mentions rm is not denied"
    );
}

#[test]
fn a_switch_on_the_seat_is_read_by_the_next_judgment_and_all_needs_the_permit() {
    let dir = TempDir::new("modes_seat");
    let kinds = kinds(&dir);
    let write = &kinds[1].plan;
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let gate = ApprovalGate::new(Arc::new(DenyAll::new("no")), ApprovalPolicy::default())
        .with_mode(Arc::clone(&seat));
    assert_eq!(
        verdict(gate.judge(write)),
        Verdict::Asks,
        "a new seat is in ask"
    );
    seat.set(Edits).expect("edits");
    assert_eq!(
        verdict(gate.judge(write)),
        Verdict::ByMode(Edits),
        "the gate reads the seat each time"
    );
    seat.set(PlanMode).expect("plan");
    assert_eq!(verdict(gate.judge(write)), Verdict::Planning);
    assert!(seat.set(All).is_err(), "all is refused without the permit");
    assert_eq!(
        verdict(gate.judge(write)),
        Verdict::Planning,
        "a refused switch changes nothing"
    );
}

#[test]
fn a_write_outside_the_work_folder_never_reaches_the_gate_in_any_mode() {
    let dir = TempDir::new("modes_outside");
    let toolbox = toolbox_with(cx_over(&[dir.path()]), Arc::new(DenyAll::new("no")));
    let Err(error) = toolbox.prepare(
        "write",
        &json!({"path": "../escape.txt", "content": "x"}).to_string(),
    ) else {
        panic!("the work-folder limit refuses a write outside it while planning");
    };
    assert_eq!(
        error.name(),
        "outside_work_folder",
        "edits mode lets writes inside the folder through; one outside is refused before any mode is read"
    );
}

#[test]
fn the_names_a_rule_may_use_are_the_names_of_the_built_in_registry_in_its_order() {
    let registry =
        Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in tools register");
    let names: Vec<&str> = registry.specs().map(|spec| spec.name().as_str()).collect();
    assert_eq!(
        names, BUILTIN,
        "a built-in tool the rules do not know would be refused by a config that names it, and a name the registry does not hold would be a rule that matches nothing"
    );
}
