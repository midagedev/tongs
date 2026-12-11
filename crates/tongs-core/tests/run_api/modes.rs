#![cfg(test)]
//! The approval modes and the rules in the loop (design §7.3): plan mode and a deny rule answer the model by name and
//! ask nobody, `edits` lets a write through and still asks for a command, a switch applies from the next call and
//! never to a card already open, and the mode a session was left in is a journal entry that a reopened session reads
//! back, with `all` coming back as `ask` unless the host permits it again.

use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::{CancellationToken, Engine, EngineId, ModelName};
use tongs_core::entry::{
    CommandEnd, EngineEntry, EngineName, Entry, EntryBody, PolicyEvent, ToolResult,
};
use tongs_core::facts::EngineFacts;
use tongs_core::ids::{EntryId, Ids, SeqIds, SessionId};
use tongs_core::run::{Stop, Unrecorded, UserInput};
use tongs_core::tools::{
    AllPermit, ApprovalError, ApprovalMode, ApprovalRequest, Approver, BUILTIN, BoxFuture,
    Decision, ModeSeat, Protected, Recorded, Reopened, Rules, Scripted,
};
use tongs_core::workfolder::WorkFolder;

use super::support::{
    Scripted as ScriptedEngine, Step, TempDir, kinds, result_of, rig, tool_spec, toolset,
};

fn typed(text: &str) -> UserInput {
    UserInput::typed(text)
}

/// The modes the journal's `policy` entries record, in the order written.
fn recorded(entries: &[Arc<Entry>]) -> Vec<ApprovalMode> {
    entries
        .iter()
        .filter_map(|entry| {
            if let EntryBody::Policy(policy) = &entry.body
                && let PolicyEvent::Mode { mode } = &policy.event
            {
                Some(*mode)
            } else {
                None
            }
        })
        .collect()
}

/// The name and text of a failed call's `tool` entry: the model's next input.
fn error_of(entries: &[Arc<Entry>], call: &str) -> (String, String) {
    let ToolResult::Error { name, message } = result_of(entries, call) else {
        panic!("{call} was not answered by a named error");
    };
    (name.as_str().to_owned(), message)
}

fn error_name(entries: &[Arc<Entry>], call: &str) -> String {
    error_of(entries, call).0
}

fn error_text(entries: &[Arc<Entry>], call: &str) -> String {
    error_of(entries, call).1
}

/// Ids that start after the first `skip` of a sequential seat: a second harness over a store the first one wrote, as a
/// new process is, with ids of its own.
struct After(SeqIds);

impl After {
    fn new(skip: u64) -> Arc<Self> {
        let ids = SeqIds::new();
        for _ in 0..skip {
            ids.entry();
            ids.session();
        }
        Arc::new(Self(ids))
    }
}

impl Ids for After {
    fn entry(&self) -> EntryId {
        self.0.entry()
    }

    fn session(&self) -> SessionId {
        self.0.session()
    }
}

fn known() -> Vec<&'static str> {
    BUILTIN.to_vec()
}

#[tokio::test]
async fn plan_mode_answers_the_model_by_name_asks_nobody_and_runs_nothing() {
    let dir = TempDir::new("modes-plan");
    dir.file("a.txt", "alpha\n");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    seat.set(ApprovalMode::Plan).expect("plan");
    // No answers: a request to the person would fail `approval_transport` and end the run.
    let approver = Arc::new(Scripted::new(vec![]));
    let rig = rig()
        .toolset(toolset(Arc::clone(&approver) as _).mode(Arc::clone(&seat)))
        .build(vec![
            Step::reply(&["I will change it."])
                .call("c1", "read", &json!({"path": "a.txt"}))
                .call(
                    "c2",
                    "write",
                    &json!({"path": "b.txt", "content": "beta\n"}),
                )
                .call("c3", "shell", &json!({"command": "echo hi"})),
            Step::reply(&["Here is the plan."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(typed("Change it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        (end.stop, end.turns),
        (Stop::EndTurn, 2),
        "the refusals did not halt the turn: the model answered after them"
    );
    assert!(approver.asked().is_empty(), "the person was not asked");
    assert_eq!(dir.read("b.txt"), None, "the write did not run");
    let entries = rig.entries(session.id()).await;
    assert!(
        matches!(result_of(&entries, "c1"), ToolResult::Output { .. }),
        "a read still runs in plan mode"
    );
    assert_eq!(error_name(&entries, "c2"), "plan_mode");
    assert_eq!(error_name(&entries, "c3"), "plan_mode");
    assert!(
        !kinds(&entries).contains(&"started"),
        "a refused call writes no `started`: nothing was about to run, {:?}",
        kinds(&entries)
    );
    let seen = rig.engine.seen();
    let second = String::from_utf8_lossy(&seen[1].body).into_owned();
    assert!(
        second.contains("plan_mode: the chat is in plan mode"),
        "the model's next request carries the refusal: {second}"
    );
    assert_eq!(
        recorded(&entries),
        [ApprovalMode::Plan],
        "the mode the calls ran under is a journal entry, written once"
    );
}

#[tokio::test]
async fn a_deny_rule_answers_by_name_with_the_rule_and_the_turn_goes_on() {
    let dir = TempDir::new("modes-deny");
    dir.file("a.txt", "alpha\n");
    let rules = Rules::parse(&[], &["shell(rm *)".to_owned()], &known()).expect("rules");
    let approver = Arc::new(Scripted::new(vec![]));
    let rig = rig()
        .toolset(toolset(Arc::clone(&approver) as _).rules(rules))
        .build(vec![
            Step::reply(&[])
                .call("c1", "shell", &json!({"command": "echo ok; rm -rf a.txt"}))
                .call("c2", "read", &json!({"path": "a.txt"})),
            Step::reply(&["Done."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(typed("Clean up."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert!(approver.asked().is_empty(), "a denied call asks nobody");
    assert_eq!(
        dir.read("a.txt").as_deref(),
        Some("alpha\n"),
        "the denied command did not run"
    );
    let entries = rig.entries(session.id()).await;
    assert_eq!(error_name(&entries, "c1"), "denied_by_rule");
    assert!(
        error_text(&entries, "c1").contains("shell(rm *)"),
        "the refusal names the rule: {}",
        error_text(&entries, "c1")
    );
    assert!(
        matches!(result_of(&entries, "c2"), ToolResult::Output { .. }),
        "the next call of the turn ran: a denial is the model's next input, not a halt"
    );
}

#[tokio::test]
async fn edits_lets_a_write_through_unasked_and_still_asks_for_a_command() {
    let dir = TempDir::new("modes-edits");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    seat.set(ApprovalMode::Edits).expect("edits");
    // One answer, for the command: a second request (the write asking) would fail the run.
    let approver = Arc::new(Scripted::new(vec![Ok(Decision::AllowOnce)]));
    let rig = rig()
        .toolset(toolset(Arc::clone(&approver) as _).mode(seat))
        .build(vec![
            Step::reply(&[])
                .call(
                    "c1",
                    "write",
                    &json!({"path": "b.txt", "content": "beta\n"}),
                )
                .call("c2", "shell", &json!({"command": "cat b.txt"})),
            Step::reply(&["Done."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let end = session
        .prompt(typed("Write it."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(end.stop, Stop::EndTurn);
    assert_eq!(
        dir.read("b.txt").as_deref(),
        Some("beta\n"),
        "the write ran"
    );
    let asked = approver.asked();
    assert_eq!(asked.len(), 1, "only the command asked");
    assert_eq!(asked[0].tool().as_str(), "shell");
}

/// An approver that switches the chat to plan mode while its card is open, then allows the call: the one case where a
/// switch and a card meet.
struct SwitchesWhileAsked {
    seat: Arc<ModeSeat>,
}

impl Approver for SwitchesWhileAsked {
    fn decide<'a>(
        &'a self,
        _request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        self.seat.set(ApprovalMode::Plan).expect("plan");
        Box::pin(async { Ok(Decision::AllowOnce) })
    }
}

#[tokio::test]
async fn a_switch_while_a_card_is_open_applies_from_the_next_call_and_the_open_card_stays_a_question()
 {
    let dir = TempDir::new("modes-switch");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let approver = Arc::new(SwitchesWhileAsked {
        seat: Arc::clone(&seat),
    });
    let rig = rig()
        .toolset(toolset(approver).mode(Arc::clone(&seat)))
        .build(vec![
            Step::reply(&[])
                .call("c1", "shell", &json!({"command": "echo one"}))
                .call("c2", "write", &json!({"path": "b.txt", "content": "x"})),
            Step::reply(&["Done."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .prompt(typed("Go."), CancellationToken::new())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    assert!(
        matches!(result_of(&entries, "c1"), ToolResult::Output { .. }),
        "the open card was answered as asked, in the mode it was asked in"
    );
    assert_eq!(
        error_name(&entries, "c2"),
        "plan_mode",
        "the next call of the same turn is judged in the new mode"
    );
    assert_eq!(
        recorded(&entries),
        [ApprovalMode::Plan],
        "the journal says plan from the call that ran under it; c1 ran in ask, the mode a session that never recorded one is in"
    );
}

#[tokio::test]
async fn the_mode_a_session_was_left_in_is_read_back_and_all_without_a_permit_comes_back_as_ask() {
    let dir = TempDir::new("modes-reopen-all");
    let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
    seat.set(ApprovalMode::All).expect("permitted");
    let approver = Arc::new(Scripted::new(vec![]));
    let first = rig()
        .toolset(toolset(Arc::clone(&approver) as _).mode(Arc::clone(&seat)))
        .build(vec![
            Step::reply(&[]).call("c1", "shell", &json!({"command": "echo one"})),
            Step::reply(&["Ran."]),
        ]);
    let session = first.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .prompt(typed("Run it."), CancellationToken::new())
        .await
        .unwrap();
    assert!(approver.asked().is_empty(), "all asked nobody");
    assert_eq!(
        session.recorded_mode().unwrap(),
        Recorded::Was(ApprovalMode::All),
        "the call ran under all, and the journal says so"
    );
    let id = session.id();
    drop(session);

    // The chat is started again without the permit: the journal says `all`, the seat says `ask` and says why.
    let fresh = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let asked_again = Arc::new(Scripted::new(vec![Ok(Decision::AllowOnce)]));
    let second = rig()
        .store(Arc::clone(&first.store))
        .ids(After::new(1000))
        .toolset(toolset(Arc::clone(&asked_again) as _).mode(Arc::clone(&fresh)))
        .build(vec![
            Step::reply(&[]).call("c2", "shell", &json!({"command": "echo two"})),
            Step::reply(&["Ran again."]),
        ]);
    let session = second
        .harness
        .open_session_with(&id, WorkFolder::new([dir.path()]).unwrap())
        .await
        .unwrap();
    let Recorded::Was(was) = session.recorded_mode().unwrap() else {
        panic!("the journal records the mode the call ran under");
    };
    assert_eq!(
        fresh.reopen(was),
        Reopened::Downgraded {
            from: ApprovalMode::All
        }
    );
    assert_eq!(fresh.get(), ApprovalMode::Ask);
    session
        .prompt(typed("Again."), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        asked_again.asked().len(),
        1,
        "the downgraded session asks for the command all had let through"
    );
    assert_eq!(
        recorded(&second.entries(id).await),
        [ApprovalMode::All, ApprovalMode::Ask],
        "the downgrade is in the journal, after the `all` it replaced"
    );
    session.record_mode(fresh.get()).await.unwrap();
    assert_eq!(
        recorded(&second.entries(id).await).len(),
        2,
        "recording the mode the journal already says writes nothing"
    );
}

#[tokio::test]
async fn a_switch_is_in_the_journal_the_moment_it_is_recorded_on_an_idle_session_and_a_second_record_writes_nothing()
 {
    let dir = TempDir::new("modes-record-at-once");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let rig = rig()
        .toolset(toolset(Arc::new(Scripted::new(vec![]))).mode(Arc::clone(&seat)))
        .build(vec![Step::reply(&["Nothing."])]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    let id = session.id();
    assert_eq!(
        session.recorded_mode().unwrap(),
        Recorded::Never,
        "a session that never recorded a mode says so, which is not the same as having recorded ask"
    );
    seat.set(ApprovalMode::Edits).expect("edits");
    session.record_mode(seat.get()).await.unwrap();
    assert_eq!(
        session.recorded_mode().unwrap(),
        Recorded::Was(ApprovalMode::Edits)
    );
    assert_eq!(
        recorded(&rig.entries(id).await),
        [ApprovalMode::Edits],
        "the switch is a synced entry already, with no prompt and no end of the chat"
    );
    session.record_mode(ApprovalMode::Edits).await.unwrap();
    seat.set(ApprovalMode::Ask).expect("ask");
    session.record_mode(seat.get()).await.unwrap();
    assert_eq!(
        recorded(&rig.entries(id).await),
        [ApprovalMode::Edits, ApprovalMode::Ask],
        "the same mode twice writes once; a switch back is a record of ask, which a never-recorded session is not"
    );
}

#[tokio::test]
async fn a_recorded_plan_is_kept_by_a_reopen_and_refuses_the_next_write() {
    let dir = TempDir::new("modes-reopen-plan");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let first = rig()
        .toolset(toolset(Arc::new(Scripted::new(vec![]))).mode(Arc::clone(&seat)))
        .build(vec![Step::reply(&["Nothing to do yet."])]);
    let session = first.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .prompt(typed("Hello."), CancellationToken::new())
        .await
        .unwrap();
    seat.set(ApprovalMode::Plan).expect("plan");
    session.record_mode(seat.get()).await.unwrap();
    let id = session.id();
    drop(session);

    // A new chat, a new seat: the journal's mode puts it back in plan, and the next write is refused.
    let fresh = Arc::new(ModeSeat::new(AllPermit::Withheld));
    let second = rig()
        .store(Arc::clone(&first.store))
        .ids(After::new(1000))
        .toolset(toolset(Arc::new(Scripted::new(vec![]))).mode(Arc::clone(&fresh)))
        .build(vec![
            Step::reply(&[]).call("c1", "write", &json!({"path": "b.txt", "content": "x"})),
            Step::reply(&["Planned."]),
        ]);
    let session = second
        .harness
        .open_session_with(&id, WorkFolder::new([dir.path()]).unwrap())
        .await
        .unwrap();
    let Recorded::Was(was) = session.recorded_mode().unwrap() else {
        panic!("the journal records the switch");
    };
    assert_eq!(fresh.reopen(was), Reopened::Kept(ApprovalMode::Plan));
    session
        .prompt(typed("Write it."), CancellationToken::new())
        .await
        .unwrap();
    let entries = second.entries(id).await;
    assert_eq!(error_name(&entries, "c1"), "plan_mode");
    assert_eq!(dir.read("b.txt"), None, "nothing was written");
    assert_eq!(
        recorded(&entries),
        [ApprovalMode::Plan],
        "a reopen that keeps the mode adds no second entry"
    );
}

#[tokio::test]
async fn a_persons_command_runs_in_every_mode_asks_nobody_and_no_deny_rule_bars_it() {
    // The command is the person's own (`!cmd` in the chat), not a call of the model's: the modes, the rules and the
    // protected places judge the calls (`ApprovalGate::judge_under`), and `Session::run_command` never reaches the gate.
    // Both rules below would answer the same text as a call of the model's (`denied_by_rule`) in every mode.
    for mode in [
        ApprovalMode::Ask,
        ApprovalMode::Edits,
        ApprovalMode::Plan,
        ApprovalMode::All,
    ] {
        let dir = TempDir::new("modes-person");
        let seat = Arc::new(ModeSeat::new(AllPermit::Granted));
        seat.set(mode).expect("the seat takes every mode");
        let rules = Rules::parse(
            &[],
            &["shell(echo *)".to_owned(), "write".to_owned()],
            &known(),
        )
        .expect("rules");
        // No answers: a request to the person would fail `approval_transport`.
        let approver = Arc::new(Scripted::new(vec![]));
        let rig = rig()
            .toolset(
                toolset(Arc::clone(&approver) as _)
                    .mode(Arc::clone(&seat))
                    .rules(rules)
                    .protected(
                        Protected::new(&WorkFolder::new([dir.path()]).unwrap(), None, None)
                            .expect("a work folder with no config or state inside it"),
                    ),
            )
            .build(vec![]);
        let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
        let entry = session
            .run_command("echo beta > b.txt", CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(entry.ended, CommandEnd::Exited { code: 0 }, "{mode:?}");
        assert_eq!(
            dir.read("b.txt").as_deref(),
            Some("beta\n"),
            "{mode:?}: the command wrote the file, which no mode, rule or card was asked about"
        );
        // A write into `.git` asks in every mode but `all` when the model makes it; the person's own does not.
        let entry = session
            .run_command(
                "mkdir -p .git && echo x > .git/config",
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(entry.ended, CommandEnd::Exited { code: 0 }, "{mode:?}");
        assert_eq!(
            dir.read(".git/config").as_deref(),
            Some("x\n"),
            "{mode:?}: a protected place is no bar to the person's own command"
        );
        assert!(approver.asked().is_empty(), "{mode:?}: nobody was asked");
        assert_eq!(seat.get(), mode, "{mode:?}: the mode is as it was");
    }
}

#[tokio::test]
async fn plan_mode_refuses_the_models_write_by_name_and_not_the_persons_command_in_the_same_session()
 {
    let dir = TempDir::new("modes-plan-person");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    seat.set(ApprovalMode::Plan).expect("plan");
    let approver = Arc::new(Scripted::new(vec![]));
    let rig = rig()
        .toolset(toolset(Arc::clone(&approver) as _).mode(Arc::clone(&seat)))
        .build(vec![
            Step::reply(&[]).call("c1", "shell", &json!({"command": "echo model > m.txt"})),
            Step::reply(&["Planned."]),
        ]);
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .run_command("echo person > p.txt", CancellationToken::new())
        .await
        .unwrap();
    session
        .prompt(typed("Write it."), CancellationToken::new())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    assert_eq!(error_name(&entries, "c1"), "plan_mode");
    assert_eq!(dir.read("m.txt"), None, "the model's command did not run");
    assert_eq!(
        dir.read("p.txt").as_deref(),
        Some("person\n"),
        "the person's did, in the same session and the same mode"
    );
    assert!(approver.asked().is_empty(), "nobody was asked");
}

#[tokio::test]
async fn a_command_and_an_engine_move_after_a_mode_record_leave_the_mode_the_session_was_left_in() {
    // The journal's last `policy` mode entry is the record, whatever side entries follow it: a `command` (`!cmd`) and an
    // `engine` (`/model NAME`) are not modes. Read back from the journal, as a reopened session reads it.
    let dir = TempDir::new("modes-side-entries");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    seat.set(ApprovalMode::Plan).expect("plan");
    let approver = Arc::new(Scripted::new(vec![]));
    let rig = rig()
        .toolset(toolset(Arc::clone(&approver) as _).mode(Arc::clone(&seat)))
        .build(vec![]);
    let other = EngineId {
        backend: "other".into(),
        served_model: ModelName::new("m2"),
        fingerprint: "test2".into(),
    };
    rig.harness.adopt(
        ScriptedEngine::serving(other.clone(), vec![]) as Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session.record_mode(ApprovalMode::Plan).await.unwrap();
    session
        .run_command("echo hi", CancellationToken::new())
        .await
        .unwrap();
    session
        .use_engine(
            &EngineEntry {
                name: EngineName::Named("other".to_owned()),
                engine: other,
            },
            Unrecorded::Record,
        )
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        kinds(&entries).iter().rev().take(2).collect::<Vec<_>>(),
        [&"engine", &"command"],
        "both entries come after the mode's: {:?}",
        kinds(&entries)
    );
    assert_eq!(
        session.recorded_mode().unwrap(),
        Recorded::Was(ApprovalMode::Plan)
    );
    let id = session.id();
    drop(session);
    let reopened = rig
        .harness
        .open_session_with(&id, WorkFolder::new([dir.path()]).unwrap())
        .await
        .unwrap();
    assert_eq!(
        reopened.recorded_mode().unwrap(),
        Recorded::Was(ApprovalMode::Plan),
        "read back from the journal, the record is the last mode entry"
    );
}

#[tokio::test]
async fn plan_mode_stays_in_force_for_the_models_calls_when_the_session_moves_to_another_engine() {
    // `/model NAME` moves the session; the tools and the gate belong to the harness, so the mode, the rules and the
    // protected places judge the new engine's calls as they judged the old one's.
    let dir = TempDir::new("modes-plan-moved");
    let seat = Arc::new(ModeSeat::new(AllPermit::Withheld));
    seat.set(ApprovalMode::Plan).expect("plan");
    let approver = Arc::new(Scripted::new(vec![]));
    let rig = rig()
        .toolset(toolset(Arc::clone(&approver) as _).mode(Arc::clone(&seat)))
        .build(vec![]);
    let other = EngineId {
        backend: "other".into(),
        served_model: ModelName::new("m2"),
        fingerprint: "test2".into(),
    };
    rig.harness.adopt(
        ScriptedEngine::serving(
            other.clone(),
            vec![
                Step::reply(&[]).call(
                    "c1",
                    "write",
                    &json!({"path": "b.txt", "content": "beta\n"}),
                ),
                Step::reply(&["Planned."]),
            ],
        ) as Arc<dyn Engine>,
        EngineFacts::default(),
        None,
    );
    let session = rig.harness.new_session(tool_spec(&dir)).await.unwrap();
    session
        .use_engine(
            &EngineEntry {
                name: EngineName::Named("other".to_owned()),
                engine: other,
            },
            Unrecorded::Record,
        )
        .await
        .unwrap();
    session
        .prompt(typed("Write it."), CancellationToken::new())
        .await
        .unwrap();
    let entries = rig.entries(session.id()).await;
    assert_eq!(
        error_name(&entries, "c1"),
        "plan_mode",
        "the moved session's call is refused as it would have been before the move"
    );
    assert_eq!(dir.read("b.txt"), None, "the write did not run");
    assert!(approver.asked().is_empty(), "nobody was asked");
    assert_eq!(
        seat.get(),
        ApprovalMode::Plan,
        "the move left the mode as it was"
    );
}
