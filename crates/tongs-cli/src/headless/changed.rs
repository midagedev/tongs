//! What a headless run changed in the work folder, so that a caller of a run that did not end whole knows a partial result
//! exists: the files it wrote, edited and moved, and how many calls changed things this list cannot name.
//!
//! It is read off the run's own events and nothing else, never from a scan of the folder: a call is *planned* with the
//! paths its tool resolved under the granted root (`call_planned`), and *finished* with what became of it
//! (`call_finished`, whose `tool` entry is already in the journal). A file counts as changed when the call that names
//! it ran and returned. A call that was running when the run was cut (`--timeout`, a signal) may have changed what it
//! names: those paths are listed apart, as interrupted. A shell command or an MCP tool changes whatever it likes out of
//! sight, so it is counted and never listed.
//!
//! Only this run's calls count: the events are this run's, so a session continued with `-c` does not list what its
//! earlier runs wrote.

use serde_json::{Value, json};
use tongs_core::engine::CallId;
use tongs_core::events::{CallOutcome, Event};
use tongs_core::tools::Effect;

use crate::printed::inert;

/// The built-in tools whose effect on a path is a change of it, by name (`tongs-core`'s file tools); any other call that
/// is not a read is counted as one whose changes are not listed.
const WRITE: &str = "write";
const EDIT: &str = "edit";
const MOVE: &str = "move";

/// The most paths of one kind the line names before it counts the rest.
// PIN(2026-12-11): design value [d], not measured: a handful of paths fits a log line, and a caller that wants every one
// has the `changed` object of `--json`, which lists them all.
const SHOWN: usize = 6;

/// One move: a path and where it went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Move {
    pub(crate) from: String,
    pub(crate) to: String,
}

/// What a run changed, as far as its events say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Changed {
    /// Files created or overwritten by `write` calls that returned, in the order they ran, each once.
    pub(crate) written: Vec<String>,
    /// Files changed by `edit` calls that returned.
    pub(crate) edited: Vec<String>,
    /// Moves by `move` calls that returned.
    pub(crate) moved: Vec<Move>,
    /// Paths a call named that was running when the run was cut: they may be changed, whole or not at all.
    pub(crate) interrupted: Vec<String>,
    /// Calls that ran and may have changed things this list cannot name: shell commands and MCP tools.
    pub(crate) unlisted: u32,
}

/// What one effect of a planned call comes to for the folder.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Writes(String),
    Edits(String),
    Moves(Move),
    /// Something that is not a read, and that the list cannot say.
    Unlisted,
}

impl Step {
    /// The steps of a call of `tool` with `effects`: none for a call that only reads, and at most one `Unlisted`.
    fn of(tool: &str, effects: &[Effect]) -> Vec<Self> {
        let mut steps: Vec<Self> = Vec::new();
        for effect in effects {
            let step = match (tool, effect) {
                // A read changes nothing, and a note is the person's own file outside the work folder: the run changed nothing
                // in the folder.
                // Opening a page writes nothing in the work folder either: the browser's own files are in its profile, in
                // the session's temp folder, removed after the look.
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

/// A call that was planned and not yet answered.
#[derive(Debug)]
struct Open {
    call: CallId,
    steps: Vec<Step>,
    /// Whether it had started to run: a call cut before that changed nothing.
    running: bool,
}

/// Follows the run's calls as the events go by.
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    open: Vec<Open>,
    done: Changed,
}

/// Adds `value` to `list` unless it is there.
fn push_once<T: PartialEq>(list: &mut Vec<T>, value: T) {
    if !list.contains(&value) {
        list.push(value);
    }
}

impl Changed {
    /// The steps of a call that ran and returned.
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

    /// The steps of a call that was running when the run was cut.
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

    /// The `changed` object of the `result` that `--json` ends with: every list, empty when there is nothing in it.
    pub(crate) fn json(&self) -> Value {
        json!({
            "written": self.written,
            "edited": self.edited,
            "moved": self.moved.iter().map(|step| json!({"from": step.from, "to": step.to})).collect::<Vec<_>>(),
            "interrupted": self.interrupted,
            "unlisted": self.unlisted,
        })
    }

    /// What the run did to the folder, in words for the line a person reads: each kind that has paths, then the calls
    /// that cannot be listed, or that nothing was changed. A path is shown inert, and a kind with more than [`SHOWN`] is
    /// cut with the count of the rest.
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

/// `paths` shown inert, at most [`SHOWN`] of them, with the count of the rest.
fn listed(paths: &[String]) -> String {
    let inert_paths: Vec<String> = paths.iter().map(|path| inert(path).into_owned()).collect();
    cut_to_shown(&inert_paths)
}

/// The first [`SHOWN`] of `items` joined by commas, and how many more there are.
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
    /// Follows `event`: a call planned, started and answered.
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
            | Event::JournalRepaired { .. }
            | Event::Branched { .. }
            | Event::HeadSwitched { .. }
            | Event::Lagged { .. } => {}
        }
    }

    /// What the run changed so far. A call still open that had started (the run was dropped under it) may have changed
    /// what it names, as one cancelled while it ran.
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
