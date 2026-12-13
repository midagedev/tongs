//! Core events for the chat's tests, built as the core builds them.

use std::sync::Arc;

use tongs_core::engine::CallId;
use tongs_core::engine::ToolName;
use tongs_core::events::{CallOutcome, Event, TurnEnd};
use tongs_core::ids::EntryId;
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::tools::{AllowAll, ApprovalGate, ApprovalPolicy, Effect, Judgment, Plan, Said};
use tongs_core::units::{Bytes, Millis, Tokens as CoreTokens};
use tongs_core::workfolder::WorkFolder;
use tongs_tui::UiEvent;

/// A tool's name as the model wrote it.
pub(crate) fn tool(name: &str) -> ToolName {
    ToolName::new(name)
}

pub(crate) fn shell_effects(command: &str) -> Vec<Effect> {
    let work = WorkFolder::new([std::env::temp_dir()]).unwrap();
    vec![Effect::Process {
        command: command.to_owned(),
        cwd: work.resolve(".").unwrap(),
    }]
}

pub(crate) fn planned(call: &str, command: &str) -> Event {
    Event::CallPlanned {
        call: CallId::new(call),
        tool: tool("shell"),
        effects: shell_effects(command),
    }
}

pub(crate) fn asked(call: &str, command: &str) -> Event {
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let plan = Plan::new(
        tongs_core::tools::ToolName::new("shell").unwrap(),
        r#"{"command":"ls"}"#,
        shell_effects(command),
    );
    let Judgment::Ask(request) = gate.judge(&plan) else {
        panic!("the default policy asks for a process");
    };
    Event::ApprovalRequested {
        call: CallId::new(call),
        request: Arc::new(request),
    }
}

/// The effect of a file tool's call on `path`, in a work folder at the temporary folder.
fn write_effects(path: &str) -> Vec<Effect> {
    let work = WorkFolder::new([std::env::temp_dir()]).unwrap();
    vec![Effect::Write(work.resolve(path).unwrap())]
}

/// `tool` (`write`, `edit`) planned on `path` with `arguments`.
pub(crate) fn planned_file(call: &str, tool_name: &str, path: &str) -> Event {
    Event::CallPlanned {
        call: CallId::new(call),
        tool: tool(tool_name),
        effects: write_effects(path),
    }
}

/// `tool` (`write`, `edit`) on `path` with `arguments`, asked under the default policy.
pub(crate) fn asked_file(call: &str, tool_name: &str, path: &str, arguments: &str) -> Event {
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let plan = Plan::new(
        tongs_core::tools::ToolName::new(tool_name).unwrap(),
        arguments,
        write_effects(path),
    );
    let Judgment::Ask(request) = gate.judge(&plan) else {
        panic!("the default policy asks for a write");
    };
    Event::ApprovalRequested {
        call: CallId::new(call),
        request: Arc::new(request),
    }
}

pub(crate) fn finished(call: &str, outcome: CallOutcome) -> Event {
    Event::CallFinished {
        call: CallId::new(call),
        tool: tool("shell"),
        entry: EntryId::from_bytes([7; 16]),
        outcome,
        change: None,
        todo: None,
    }
}

pub(crate) fn output(exit: Option<i32>) -> CallOutcome {
    CallOutcome::Output {
        exit,
        bytes: Bytes::new(3),
        preview: Arc::from("a b"),
        took: Millis::new(12),
        images: Vec::new(),
        said: Said::Nothing,
    }
}

pub(crate) fn turn_ended(usage: Usage, verdict: Verdict, end: TurnEnd) -> Event {
    Event::TurnEnded {
        turn: 1,
        speed: None,
        entry: EntryId::from_bytes([1; 16]),
        end,
        usage,
        reread: None,
        verdict,
        model: None,
    }
}

pub(crate) fn reported(prompt: u64, cached: u64) -> Usage {
    Usage {
        reused: Reused::Reported {
            prompt: CoreTokens::new(prompt),
            cached: CoreTokens::new(cached),
        },
        completion: Some(CoreTokens::new(5)),
    }
}

pub(crate) fn refusal(reason: &str, next_step: &str) -> UiEvent {
    UiEvent::Refusal {
        reason: reason.to_owned(),
        next_step: next_step.to_owned(),
    }
}

/// The end of a run that stopped with `stop`, its last entry a typed prompt.
pub(crate) fn run_end(stop: tongs_core::run::Stop) -> tongs_core::run::RunEnd {
    use tongs_core::entry::{Entry, EntryBody, Origin, UserEntry};
    tongs_core::run::RunEnd {
        stop,
        turns: 1,
        last: Arc::new(Entry {
            id: EntryId::from_bytes([3; 16]),
            parent: None,
            at: tongs_core::units::UnixMillis::new(1),
            body: EntryBody::User(UserEntry {
                text: "hello".into(),
                origin: Origin::Typed,
                image: None,
            }),
        }),
    }
}
