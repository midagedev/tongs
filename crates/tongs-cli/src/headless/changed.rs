use serde_json::{Value, json};
use tongs_core::engine::CallId;
use tongs_core::events::{CallOutcome, Event};
use tongs_core::tools::Effect;

use crate::printed::inert;

const WRITE: &str = "write";
const EDIT: &str = "edit";
const MOVE: &str = "move";

// PIN(2026-12-11): design value [d], not measured: a handful of paths fits a log line, and a caller that wants every one
// has the `changed` object of `--json`, which lists them all.
const SHOWN: usize = 6;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Move {
    pub(crate) from: String,
    pub(crate) to: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Changed {
    pub(crate) written: Vec<String>,
    pub(crate) edited: Vec<String>,
    pub(crate) moved: Vec<Move>,
    pub(crate) interrupted: Vec<String>,
    pub(crate) unlisted: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Writes(String),
    Edits(String),
    Moves(Move),
    Unlisted,
}

impl Step {
    fn of(tool: &str, effects: &[Effect]) -> Vec<Self> {
        let mut steps: Vec<Self> = Vec::new();
        for effect in effects {
            let step = match (tool, effect) {
                (
                    _,
                    Effect::Read(_)
                    | Effect::Memory { .. }
                    | Effect::Browser { .. }
                    | Effect::Skill { .. },
                ) => continue,
                (WRITE, Effect::Write(path)) => Self::Writes(path.shown().to_owned()),
                (EDIT, Effect::Write(path)) => Self::Edits(path.shown().to_owned()),
                (MOVE, Effect::Move { from, to }) => Self::Moves(Move {
                    from: from.shown().to_owned(),
                    to: to.shown().to_owned(),
                }),
                (
                    _,
                    Effect::Write(_)
                    | Effect::Move { .. }
                    | Effect::Network { .. }
                    | Effect::Process { .. }
                    | Effect::Host { .. }
                    | Effect::Mcp { .. },
                ) => Self::Unlisted,
            };
            if step != Self::Unlisted || !steps.contains(&Self::Unlisted) {
                steps.push(step);
            }
        }
        steps
    }
}

#[derive(Debug)]
struct Open {
    call: CallId,
    steps: Vec<Step>,
    running: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Ledger {
    open: Vec<Open>,
    done: Changed,
}

fn push_once<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.contains(&value) {
        list.push(value);
    }
}

impl Changed {
    fn ran(&mut self, steps: Vec<Step>) {
        for step in steps {
            match step {
                Step::Writes(path) => push_once(&mut self.written, path),
                Step::Edits(path) => push_once(&mut self.edited, path),
                Step::Moves(step) => push_once(&mut self.moved, step),
                Step::Unlisted => self.unlisted = self.unlisted.saturating_add(1),
            }
        }
    }

    fn cut(&mut self, steps: Vec<Step>) {
        for step in steps {
            match step {
                Step::Writes(path) | Step::Edits(path) => push_once(&mut self.interrupted, path),
                Step::Moves(Move { from, to }) => {
                    push_once(&mut self.interrupted, from);
                    push_once(&mut self.interrupted, to);
                }
                Step::Unlisted => self.unlisted = self.unlisted.saturating_add(1),
            }
        }
    }

    pub(crate) fn json(&self) -> Value {
        json!({
            "written": self.written,
            "edited": self.edited,
            "moved": self.moved.iter().map(|step| json!({"from": step.from, "to": step.to})).collect::<Vec<_>>(),
            "interrupted": self.interrupted,
            "unlisted": self.unlisted,
        })
    }

    pub(crate) fn words(&self) -> String {
        let mut parts = Vec::new();
        if !self.written.is_empty() {
            parts.push(format!("wrote {}", listed(&self.written)));
        }
        if !self.edited.is_empty() {
            parts.push(format!("edited {}", listed(&self.edited)));
        }
        if !self.moved.is_empty() {
            let moves: Vec<String> = self
                .moved
                .iter()
                .map(|step| format!("{} to {}", inert(&step.from), inert(&step.to)))
                .collect();
            parts.push(format!("moved {}", cut_to_shown(&moves)));
        }
        if !self.interrupted.is_empty() {
            parts.push(format!(
                "was cut off while it changed {}, which may or may not be changed",
                listed(&self.interrupted)
            ));
        }
        if self.unlisted > 0 {
            let calls = if self.unlisted == 1 { "call" } else { "calls" };
            parts.push(format!(
                "ran {} {calls} whose changes are not listed (shell commands and MCP tools)",
                self.unlisted
            ));
        }
        if parts.is_empty() {
            "wrote, edited or moved no file".to_owned()
        } else {
            parts.join("; ")
        }
    }
}

fn listed(paths: &[String]) -> String {
    let inert_paths: Vec<String> = paths.iter().map(|path| inert(path).into_owned()).collect();
    cut_to_shown(&inert_paths)
}

fn cut_to_shown(items: &[String]) -> String {
    let more = items.len().saturating_sub(SHOWN);
    let text = items
        .iter()
        .take(SHOWN)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join(", ");
    if more > 0 {
        format!("{text} and {more} more")
    } else {
        text
    }
}

impl Ledger {
    pub(crate) fn see(&mut self, event: &Event) {
        match event {
            Event::CallPlanned {
                call,
                tool,
                effects,
            } => self.open.push(Open {
                call: call.clone(),
                steps: Step::of(tool.as_str(), effects),
                running: false,
            }),
            Event::CallStarted { call, .. } => {
                if let Some(open) = self.open.iter_mut().find(|open| open.call == *call) {
                    open.running = true;
                }
            }
            Event::CallFinished { call, outcome, .. } => {
                let Some(at) = self.open.iter().position(|open| open.call == *call) else {
                    return;
                };
                let open = self.open.remove(at);
                match outcome {
                    CallOutcome::Output { .. } => self.done.ran(open.steps),
                    CallOutcome::Cancelled { .. } if open.running => self.done.cut(open.steps),
                    CallOutcome::Cancelled { .. }
                    | CallOutcome::Failed { .. }
                    | CallOutcome::Rejected { .. }
                    | CallOutcome::NotRun => {}
                }
            }
            Event::RunStarted { .. }
            | Event::Noted { .. }
            | Event::Checked { .. }
            | Event::Hooked { .. }
            | Event::Received { .. }
            | Event::InboxRefused { .. }
            | Event::Posted { .. }
            | Event::Waiting { .. }
            | Event::TurnStarted { .. }
            | Event::FirstToken { .. }
            | Event::TextDelta { .. }
            | Event::ThoughtDelta { .. }
            | Event::CallStart { .. }
            | Event::CallArgs { .. }
            | Event::TurnEnded { .. }
            | Event::Slip { .. }
            | Event::ApprovalRequested { .. }
            | Event::ApprovalDecided { .. }
            | Event::RepeatBlocked { .. }
            | Event::SummaryAgain { .. }
            | Event::Compacted { .. }
            | Event::RunEnded { .. }
            | Event::RunFailed { .. }
            | Event::CompactionStopped { .. }
            | Event::ContextCounted { .. }
            | Event::ContextOverflow { .. }
            | Event::JournalRepaired { .. }
            | Event::Branched { .. }
            | Event::HeadSwitched { .. }
            | Event::Lagged { .. } => {}
        }
    }

    pub(crate) fn changed(&self) -> Changed {
        let mut changed = self.done.clone();
        for open in self.open.iter().filter(|open| open.running) {
            changed.cut(open.steps.clone());
        }
        changed
    }
}

#[cfg(test)]
mod tests;
