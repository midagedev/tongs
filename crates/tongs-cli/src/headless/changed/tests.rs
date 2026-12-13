//! What a run's calls changed, read off its events.

use std::sync::Arc;

use serde_json::json;
use tongs_core::engine::{CallId, ToolName};
use tongs_core::events::{CallOutcome, Event};
use tongs_core::ids::EntryId;
use tongs_core::tools::{Allowance, BUILTIN, Effect, Millis, Said};
use tongs_core::units::Bytes;
use tongs_core::workfolder::WorkFolder;

use super::{Changed, Ledger, SHOWN};
use crate::app::tests::dir::TempDir;

/// A work folder to resolve the paths of effects in.
fn folder() -> (TempDir, WorkFolder) {
    let dir = TempDir::new("changed");
    let work = WorkFolder::new([dir.path()]).expect("a work folder");
    (dir, work)
}

fn planned(work: &WorkFolder, call: &str, tool: &str, effects: &[(&str, Option<&str>)]) -> Event {
    let effects = effects
        .iter()
        .map(|(path, to)| {
            let path = work.resolve(path).expect("a path inside the work folder");
            match (tool, to) {
                ("read" | "list" | "grep", _) => Effect::Read(path),
                (_, Some(to)) => Effect::Move {
                    from: path,
                    to: work.resolve(to).expect("a path inside the work folder"),
                },
                _ => Effect::Write(path),
            }
        })
        .collect();
    Event::CallPlanned {
        call: CallId::new(call),
        tool: ToolName::new(tool),
        effects,
    }
}

fn started(call: &str, tool: &str) -> Event {
    Event::CallStarted {
        call: CallId::new(call),
        tool: ToolName::new(tool),
        allowance: Allowance::ByPolicy,
    }
}

fn finished(call: &str, tool: &str, outcome: CallOutcome) -> Event {
    Event::CallFinished {
        call: CallId::new(call),
        tool: ToolName::new(tool),
        entry: EntryId::from_bytes([1; 16]),
        outcome,
        change: None,
        todo: None,
    }
}

fn output() -> CallOutcome {
    CallOutcome::Output {
        exit: None,
        bytes: Bytes::new(0),
        preview: Arc::from(""),
        took: Millis::new(1),
        images: Vec::new(),
        said: Said::Nothing,
    }
}

fn run(events: &[Event]) -> Ledger {
    let mut ledger = Ledger::default();
    for event in events {
        ledger.see(event);
    }
    ledger
}

#[test]
fn a_call_counts_when_it_ran_and_returned_and_only_then() {
    let (_dir, work) = folder();
    let ledger = run(&[
        // Ran and returned: written.
        planned(&work, "c1", "write", &[("a.txt", None)]),
        started("c1", "write"),
        finished("c1", "write", output()),
        // Refused by the host, failed by name, never run, cancelled before it started: nothing changed.
        planned(&work, "c2", "write", &[("b.txt", None)]),
        finished(
            "c2",
            "write",
            CallOutcome::Rejected {
                why: "no".to_owned(),
                remembered: false,
            },
        ),
        planned(&work, "c3", "edit", &[("c.txt", None)]),
        started("c3", "edit"),
        finished(
            "c3",
            "edit",
            CallOutcome::Failed {
                error: tongs_core::entry::ErrorName::new("no_match").expect("a name"),
                refusal: tongs_core::events::Refusal::of(&"no_match: x — y"),
                took: None,
            },
        ),
        planned(&work, "c4", "write", &[("d.txt", None)]),
        finished("c4", "write", CallOutcome::NotRun),
        planned(&work, "c5", "write", &[("e.txt", None)]),
        finished("c5", "write", CallOutcome::Cancelled { took: None }),
    ]);
    assert_eq!(
        ledger.changed(),
        Changed {
            written: vec!["a.txt".to_owned()],
            ..Changed::default()
        }
    );
}

#[test]
fn writes_edits_and_moves_are_told_apart_by_the_tool_and_each_path_is_listed_once_in_the_order_it_ran()
 {
    let (_dir, work) = folder();
    let mut events = Vec::new();
    for (call, tool, effect) in [
        ("c1", "write", ("one.txt", None)),
        ("c2", "edit", ("two.txt", None)),
        ("c3", "move", ("three.txt", Some("four.txt"))),
        ("c4", "write", ("one.txt", None)),
    ] {
        events.push(planned(&work, call, tool, &[effect]));
        events.push(started(call, tool));
        events.push(finished(call, tool, output()));
    }
    let changed = run(&events).changed();
    assert_eq!(changed.written, ["one.txt"], "written twice, listed once");
    assert_eq!(changed.edited, ["two.txt"]);
    assert_eq!(changed.moved.len(), 1);
    assert_eq!(
        (changed.moved[0].from.as_str(), changed.moved[0].to.as_str()),
        ("three.txt", "four.txt")
    );
    assert_eq!(
        changed.json()["moved"],
        json!([{"from": "three.txt", "to": "four.txt"}])
    );
}

#[test]
fn a_call_cut_while_it_ran_is_interrupted_and_one_cut_before_it_started_is_nothing() {
    let (_dir, work) = folder();
    let cut_running = run(&[
        planned(&work, "c1", "write", &[("a.txt", None)]),
        started("c1", "write"),
        finished("c1", "write", CallOutcome::Cancelled { took: None }),
    ]);
    assert_eq!(cut_running.changed().interrupted, ["a.txt"]);
    assert!(cut_running.changed().written.is_empty());
    // The run was dropped under the call: it never finished, and it had started.
    let dropped = run(&[
        planned(&work, "c1", "move", &[("a.txt", Some("b.txt"))]),
        started("c1", "move"),
    ]);
    assert_eq!(dropped.changed().interrupted, ["a.txt", "b.txt"]);
    // Planned and waiting for an answer when the run ended: it never started.
    let waiting = run(&[planned(&work, "c1", "write", &[("a.txt", None)])]);
    assert_eq!(waiting.changed(), Changed::default());
}

#[test]
fn a_shell_command_or_an_mcp_tool_is_counted_never_listed_and_a_read_is_nothing() {
    let (dir, work) = folder();
    let cwd = work.resolve(".").expect("the folder itself");
    let _ = dir.path();
    let shell = |call: &str| {
        [
            Event::CallPlanned {
                call: CallId::new(call),
                tool: ToolName::new("shell"),
                effects: vec![Effect::Process {
                    command: "make".to_owned(),
                    cwd: cwd.clone(),
                }],
            },
            started(call, "shell"),
            finished(call, "shell", output()),
        ]
    };
    let mut events: Vec<Event> = shell("c1").into_iter().chain(shell("c2")).collect();
    events.extend([
        planned(&work, "c3", "read", &[("a.txt", None)]),
        started("c3", "read"),
        finished("c3", "read", output()),
    ]);
    let changed = run(&events).changed();
    assert_eq!(changed.unlisted, 2, "two commands, counted");
    assert!(changed.written.is_empty() && changed.interrupted.is_empty());
    assert!(
        changed
            .words()
            .contains("ran 2 calls whose changes are not listed"),
        "{}",
        changed.words()
    );
}

#[test]
fn the_words_say_nothing_changed_cut_a_long_list_and_show_a_path_inert() {
    assert_eq!(Changed::default().words(), "wrote, edited or moved no file");
    let many = Changed {
        written: (0..SHOWN + 3).map(|n| format!("f{n}.txt")).collect(),
        ..Changed::default()
    };
    let words = many.words();
    assert!(
        words.starts_with("wrote f0.txt, f1.txt") && words.ends_with("and 3 more"),
        "{words}"
    );
    let hostile = Changed {
        edited: vec!["a\u{1b}[31m.txt".to_owned()],
        ..Changed::default()
    };
    assert!(!hostile.words().contains('\u{1b}'), "{:?}", hostile.words());
    // The object holds every path, whole.
    assert_eq!(
        many.json()["written"].as_array().map(Vec::len),
        Some(SHOWN + 3)
    );
}

#[test]
fn the_tools_this_reads_by_name_are_built_in_tools() {
    for name in [super::WRITE, super::EDIT, super::MOVE] {
        assert!(
            BUILTIN.contains(&name),
            "{name} is a tool `tongs-core` has; a rename there must move it here"
        );
    }
}
