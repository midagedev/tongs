mod command;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::Value;

use super::error::RunError;
use super::input::Stop;
use super::turn::Run;
use crate::BoxFuture;
use crate::engine::CancellationToken;
use crate::entry::{
    Entry, EntryBody, HookEntry, NOTE_LEAD, NoteEntry, NoteKind, Origin, StopReturn, ToolResult,
};
use crate::events::{Event, HookOutcome};
use crate::hooks::{
    HookEvent, RESULT_HEAD_MAX_BYTES, STOP_RETURNS_MAX, StopInput, StopVerdict,
    format_hook_entry_text, head_line, hook_label, truncate_utf8,
};
use crate::store::Durability;
use crate::todo::{self, Nudge, Nudged};
use crate::tools::{
    CheckRecord, Ended, FrozenVerdict, Plan, ShellReport, ShellTool, StopCheckSpec, StopChecks,
    ToolCx, ToolError, Toolbox, push_fmt,
};
use crate::tree::{FLAG_CHECK_RELEVANT, Tree};
use crate::workfolder::{WorkFolder, WorkPath};

// PIN(2026-12-12): design value: one return to fix what a check shows and one to fix what the fix broke; a model that
// has not fixed it by then is told no more, and the person sees the findings.
pub const RETURNS: u32 = 2;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopCheck {
    Clean {
        lines: Vec<String>,
    },
    Returned {
        nth: u32,
        lines: Vec<String>,
    },
    Failing {
        lines: Vec<String>,
    },
    NotChecked {
        why: NotChecked,
    },
    Held {
        checks: Vec<String>,
        why: NotChecked,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotChecked {
    NotPermitted(String),
    Failed(String),
}

impl StopCheck {
    #[must_use]
    pub fn lines(&self) -> Vec<String> {
        match self {
            Self::Clean { lines } => lines
                .iter()
                .map(|line| format!("checked: {line}"))
                .collect(),
            Self::Returned { nth, lines } => lines
                .iter()
                .map(|line| {
                    format!("checked: {line} (handed back to the model, {nth} of {RETURNS})")
                })
                .collect(),
            Self::Failing { lines } => lines
                .iter()
                .map(|line| format!("failing: {line}"))
                .collect(),
            Self::Held { checks, why } => {
                vec![format!(
                    "not checked: {}: {}",
                    checks.join(", "),
                    reason_words(why)
                )]
            }
            Self::NotChecked { why } => vec![format!("not checked: {}", reason_words(why))],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bounce {
    May,
    Not,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Checked {
    Accepted,
    Returned,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingCall {
    MayChangeFiles,
    Change(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Record {
    changes: BTreeMap<String, usize>,
    last_check_before_person: Option<usize>,
    checks_since_person: Vec<usize>,
    person: usize,
    syntax: BTreeMap<String, CheckRecord>,
    last_ran: Option<usize>,
    path_len: usize,
    pending_calls: BTreeMap<String, PendingCall>,
}

impl Record {
    pub(super) fn from_flagged(path_slots: &[usize], flagged: &[(usize, Arc<Entry>)]) -> Self {
        let mut by_slot: BTreeMap<usize, &Arc<Entry>> = BTreeMap::new();
        for (slot_idx, entry) in flagged {
            by_slot.insert(*slot_idx, entry);
        }
        let mut record = Self::default();
        for (depth, &slot_idx) in path_slots.iter().enumerate() {
            if let Some(&entry) = by_slot.get(&slot_idx) {
                record.observe_at(depth, entry);
            }
        }
        record.path_len = path_slots.len();
        record
    }

    pub(super) fn from_active(tree: &Tree) -> Self {
        let Some(path_slots) = tree.path_slot_indices(tree.active_entry()) else {
            return Self::default();
        };
        let flagged_slots = tree.flagged_slots_for_path(&path_slots, FLAG_CHECK_RELEVANT, false);
        let flagged = tree.resolve_slots(&flagged_slots, &[]);
        Self::from_flagged(&path_slots, &flagged)
    }

    pub(super) fn observe(&mut self, entry: &Entry) {
        let at = self.path_len;
        self.path_len = self.path_len.saturating_add(1);
        self.observe_at(at, entry);
    }

    fn observe_at(&mut self, at: usize, entry: &Entry) {
        match &entry.body {
            EntryBody::Assistant(assistant) => {
                self.pending_calls.clear();
                for call in &assistant.answer.calls {
                    let pending = if may_change_files(call.name.as_str()) {
                        Some(PendingCall::MayChangeFiles)
                    } else {
                        matches!(call.name.as_str(), "write" | "edit")
                            .then(|| argument(&call.arguments, "path"))
                            .flatten()
                            .map(PendingCall::Change)
                    };
                    if let Some(pending) = pending {
                        self.pending_calls
                            .insert(call.id.as_str().to_owned(), pending);
                    }
                }
            }
            EntryBody::Tool(tool) => {
                if let Some(check) = tool.result.check() {
                    self.syntax.insert(check.path.clone(), check.clone());
                }
                let ToolResult::Output { .. } = tool.result else {
                    return;
                };
                match self.pending_calls.get(tool.call.as_str()) {
                    Some(PendingCall::MayChangeFiles) => {
                        self.last_ran = Some(at);
                    }
                    Some(PendingCall::Change(requested)) => {
                        self.changes.insert(requested.clone(), at);
                    }
                    None => {}
                }
            }
            EntryBody::Note(note) if note.note == NoteKind::Check => {
                self.pending_calls.clear();
                self.checks_since_person.push(at);
            }
            EntryBody::User(user) if matches!(user.origin, Origin::Typed | Origin::Attachment) => {
                self.pending_calls.clear();
                if let Some(latest) = self.checks_since_person.drain(..).max() {
                    self.last_check_before_person = Some(
                        self.last_check_before_person
                            .map_or(latest, |prev| prev.max(latest)),
                    );
                }
                self.person = at;
            }
            EntryBody::Header(_)
            | EntryBody::User(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_) => {
                self.pending_calls.clear();
            }
        }
    }

    fn has_activity(&self) -> bool {
        !self.changes.is_empty() || self.last_ran.is_some()
    }

    fn returns(&self) -> u32 {
        u32::try_from(
            self.checks_since_person
                .iter()
                .filter(|&&at| at > self.person)
                .count(),
        )
        .unwrap_or(u32::MAX)
    }

    fn open_findings(&self) -> Vec<String> {
        self.syntax
            .values()
            .filter(|check| check.open > 0)
            .map(|check| {
                let findings = if check.open == 1 {
                    "finding"
                } else {
                    "findings"
                };
                format!(
                    "{}: {} {findings} open at its last syntax check ({})",
                    check.path,
                    check.open,
                    check.by.words()
                )
            })
            .collect()
    }

    fn requested(&self) -> BTreeSet<String> {
        self.changes.keys().cloned().collect()
    }

    fn last_check(&self) -> Option<usize> {
        self.checks_since_person
            .iter()
            .copied()
            .filter(|&at| at < self.person)
            .chain(self.last_check_before_person)
            .max()
    }

    fn commands_due(
        &self,
        places: &BTreeMap<String, WorkPath>,
        checks: &StopChecks,
    ) -> Vec<Arc<StopCheckSpec>> {
        if checks.is_empty() {
            return Vec::new();
        }
        let after = |at: usize, last_check: Option<usize>| last_check.is_none_or(|seen| at > seen);
        let last_check = self.last_check();
        let call_ran = self.last_ran.is_some_and(|at| after(at, last_check));
        checks
            .rows()
            .filter(|spec| {
                call_ran
                    || self
                        .changes
                        .iter()
                        .filter_map(|(requested, &at)| Some((at, places.get(requested)?)))
                        .filter(|(_, place)| spec.names(&relative(place)))
                        .any(|(at, _)| after(at, last_check))
            })
            .map(Arc::clone)
            .collect()
    }
}

fn argument(arguments: &str, field: &str) -> Option<String> {
    serde_json::from_str::<Value>(arguments)
        .ok()?
        .get(field)?
        .as_str()
        .map(str::to_owned)
}

fn may_change_files(name: &str) -> bool {
    name == "shell" || crate::mcp::is_mcp_tool(name)
}

fn relative(place: &WorkPath) -> String {
    place
        .as_path()
        .strip_prefix(std::path::Path::new(place.root_path()))
        .map_or_else(
            |_| place.shown().to_owned(),
            |path| path.to_string_lossy().into_owned(),
        )
}

async fn due_now(
    work: WorkFolder,
    record: Record,
    checks: StopChecks,
) -> Result<Vec<Arc<StopCheckSpec>>, String> {
    tokio::task::spawn_blocking(move || {
        let places: BTreeMap<String, WorkPath> = record
            .requested()
            .into_iter()
            .filter_map(|requested| {
                let place = work.resolve(&requested).ok()?;
                (!place.is_temp()).then_some((requested, place))
            })
            .collect();
        record.commands_due(&places, &checks)
    })
    .await
    .map_err(|error| format!("the work folder could not be read ({error})"))
}

impl Run<'_, '_> {
    pub(super) async fn ended(
        &mut self,
        last: &mut Arc<Entry>,
        last_turn: bool,
        left: bool,
        cancel: &CancellationToken,
    ) -> Result<Option<Stop>, RunError> {
        if last_turn {
            self.stop_check(last, Bounce::Not, cancel).await?;
            self.stop_hooks(last, Bounce::Not, cancel).await?;
            return Ok(Some(Stop::TurnLimit));
        }
        if !left {
            self.stop_check(last, Bounce::Not, cancel).await?;
            self.stop_hooks(last, Bounce::Not, cancel).await?;
            return Ok(Some(Stop::EndTurn));
        }
        if self.goes_on(last).await? {
            return Ok(None);
        }
        if self.stop_check(last, Bounce::May, cancel).await? == Checked::Returned {
            return Ok(None);
        }
        if self.stop_hooks(last, Bounce::May, cancel).await? == Checked::Returned {
            return Ok(None);
        }
        Ok(match self.nudge().await? {
            Some(note) => {
                *last = note;
                None
            }
            None => Some(Stop::EndTurn),
        })
    }

    async fn stop_hooks(
        &mut self,
        last: &mut Arc<Entry>,
        bounce: Bounce,
        cancel: &CancellationToken,
    ) -> Result<Checked, RunError> {
        if cancel.is_cancelled() || !self.ctx.seats.hooks.has_hooks(HookEvent::Stop) {
            return Ok(Checked::Accepted);
        }
        let last_assistant_message = match &last.body {
            EntryBody::Assistant(assistant) => {
                truncate_utf8(&assistant.answer.text, RESULT_HEAD_MAX_BYTES).0
            }
            EntryBody::Header(_)
            | EntryBody::User(_)
            | EntryBody::Tool(_)
            | EntryBody::Command(_)
            | EntryBody::Cut(_)
            | EntryBody::Note(_)
            | EntryBody::Hook(_)
            | EntryBody::Partial(_)
            | EntryBody::Refused(_)
            | EntryBody::Empty(_)
            | EntryBody::Head(_)
            | EntryBody::Started(_)
            | EntryBody::Fact(_)
            | EntryBody::Policy(_)
            | EntryBody::Engine(_)
            | EntryBody::Inbox(_)
            | EntryBody::Todo(_)
            | EntryBody::HookEffect(_) => String::new(),
        };
        let input = StopInput {
            ctx: self.hook_context(),
            stop_reason: Stop::EndTurn.name().to_owned(),
            stop_returns: self.stop_hook_returns,
            stop_returns_max: STOP_RETURNS_MAX,
            last_assistant_message,
        };
        let report = self.ctx.seats.hooks.stop(&input, cancel).await;
        self.emit_hook_failures(HookEvent::Stop, None, report.failures);
        if cancel.is_cancelled() {
            return Ok(Checked::Accepted);
        }
        match report.verdict {
            StopVerdict::Pass => Ok(Checked::Accepted),
            StopVerdict::Continue {
                hook,
                origin,
                reason,
            } => {
                let head = head_line(&reason);
                if bounce == Bounce::May && self.stop_hook_returns < STOP_RETURNS_MAX {
                    self.stop_hook_returns = self.stop_hook_returns.saturating_add(1);
                    let label = hook_label(&hook, origin);
                    let text = format_hook_entry_text(HookEvent::Stop, &label, None, &reason);
                    let entry = self
                        .append_path(EntryBody::Hook(HookEntry {
                            event: HookEvent::Stop,
                            hook: hook.clone(),
                            origin,
                            tool: None,
                            stop_return: Some(StopReturn {
                                nth: self.stop_hook_returns,
                                of: STOP_RETURNS_MAX,
                            }),
                            text,
                        }))
                        .await?;
                    *last = Arc::clone(&entry);
                    self.ctx.events.send(Event::Hooked {
                        event: HookEvent::Stop,
                        hook,
                        origin,
                        tool: None,
                        entry: Some(entry.id),
                        outcome: HookOutcome::Continued {
                            nth: self.stop_hook_returns,
                            of: STOP_RETURNS_MAX,
                            head,
                        },
                    });
                    Ok(Checked::Returned)
                } else {
                    self.ctx.events.send(Event::Hooked {
                        event: HookEvent::Stop,
                        hook,
                        origin,
                        tool: None,
                        entry: None,
                        outcome: HookOutcome::StopBoundReached {
                            max: STOP_RETURNS_MAX,
                            head,
                        },
                    });
                    Ok(Checked::Accepted)
                }
            }
        }
    }

    async fn nudge(&mut self) -> Result<Option<Arc<Entry>>, RunError> {
        if self.nudged == Nudged::Nudged {
            return Ok(None);
        }
        let mut note = None;
        if self.state.nudge == Nudge::Once && self.state.tools.has(todo::TOOL) {
            let standing = self.state.todo.standing();
            if standing.list().counts().left() > 0 {
                note = Some(todo::nudge_note(standing.list()));
            }
        }
        if note.is_none() && self.state.jobs_nudge {
            note = self.jobs_note(false);
        }
        let Some(note) = note else {
            return Ok(None);
        };
        self.nudged = Nudged::Nudged;
        Ok(Some(self.append_note(note).await?))
    }

    async fn stop_check(
        &mut self,
        last: &mut Arc<Entry>,
        bounce: Bounce,
        cancel: &CancellationToken,
    ) -> Result<Checked, RunError> {
        let Some(toolbox) = self.state.tools.toolbox() else {
            return Ok(Checked::Accepted);
        };
        let record = self.state.checks.clone();
        if !record.has_activity() {
            return Ok(Checked::Accepted);
        }
        let returns = record.returns();
        let open = record.open_findings();
        let checks = toolbox.cx().stop_checks().clone();
        let commands = match due_now(toolbox.cx().work().clone(), record, checks).await {
            Ok(due) => due,
            Err(why) => {
                self.not_checked(NotChecked::Failed(why));
                return Ok(Checked::Accepted);
            }
        };
        if commands.is_empty() {
            return Ok(Checked::Accepted);
        }
        let shell = ShellTool::for_model();
        let planned = command::planned(&toolbox, &shell, &commands);
        for (name, why) in &planned.said {
            self.held(vec![name.clone()], why.clone());
        }
        let ran = match self
            .run_commands(&toolbox, &shell, planned.run, cancel)
            .await
        {
            Commands::Ran(ran) => ran,
            Commands::Cancelled => return Ok(Checked::Accepted),
            Commands::Failed(error) => return Err(error),
        };
        if ran.is_empty() {
            return Ok(Checked::Accepted);
        }
        let outcome = Outcome::of(ran.iter().any(command::Ran::found), bounce, returns);
        let entry = self
            .append_path_as(
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Check,
                    outcome.command_note(&ran, &open),
                )),
                Durability::Written,
            )
            .await?;
        self.ctx.events.send(Event::Checked {
            entry: Some(entry.id),
            check: Arc::new(outcome.check_commands(&ran, &open)),
        });
        if matches!(outcome, Outcome::Returned(_)) {
            *last = entry;
        }
        Ok(match outcome {
            Outcome::Returned(_) => Checked::Returned,
            Outcome::Clean | Outcome::Failing => Checked::Accepted,
        })
    }

    async fn run_commands(
        &mut self,
        toolbox: &Toolbox,
        shell: &Result<ShellTool, ToolError>,
        plans: Vec<(Arc<StopCheckSpec>, command::Cleared)>,
        cancel: &CancellationToken,
    ) -> Commands {
        let mut ran = Vec::with_capacity(plans.len());
        let Ok(shell) = shell else {
            return Commands::Ran(ran);
        };
        for (spec, plan) in &plans {
            let started = self.ctx.seats.clock.now();
            let exec = execute(shell, plan.plan(), toolbox.cx(), cancel).await;
            let frozen = match self.verify_frozen(None).await {
                Ok(verdict) => verdict,
                Err(verify_err) => {
                    return Commands::Failed(verify_err.into());
                }
            };
            match exec {
                Ok(report) if matches!(report.ended, Ended::Cancelled) => {
                    return Commands::Cancelled;
                }
                Ok(mut report) => {
                    if let FrozenVerdict::Violated(violation) = frozen {
                        let msg = violation.model_message();
                        if matches!(report.ended, Ended::Exited { code: 0 }) {
                            report.ended = Ended::Exited { code: 1 };
                        }
                        if !report.output.tail.is_empty() && !report.output.tail.ends_with('\n') {
                            report.output.tail.push('\n');
                        }
                        let line = format!("frozen: {msg}\n");
                        report.output.total_bytes = report
                            .output
                            .total_bytes
                            .saturating_add(u64::try_from(line.len()).unwrap_or(0));
                        report.output.tail.push_str(&line);
                    }
                    ran.push(command::Ran::new(
                        Arc::clone(spec),
                        report,
                        started,
                        self.ctx.seats.clock.now(),
                    ));
                }
                Err(ToolError::Cancelled { .. }) => return Commands::Cancelled,
                Err(error) => {
                    let why = NotChecked::Failed(format!("could not be started ({error})"));
                    toolbox.cx().unpaid().not_started(spec.name());
                    self.held(vec![spec.name().to_owned()], why);
                }
            }
        }
        Commands::Ran(ran)
    }

    fn not_checked(&self, why: NotChecked) {
        self.ctx.events.send(Event::Checked {
            entry: None,
            check: Arc::new(StopCheck::NotChecked { why }),
        });
    }

    fn held(&self, checks: Vec<String>, why: NotChecked) {
        self.ctx.events.send(Event::Checked {
            entry: None,
            check: Arc::new(StopCheck::Held { checks, why }),
        });
    }
}

enum Commands {
    Ran(Vec<command::Ran>),
    Cancelled,
    Failed(RunError),
}

fn reason_words(why: &NotChecked) -> String {
    match why {
        NotChecked::NotPermitted(detail) | NotChecked::Failed(detail) => detail.clone(),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Clean,
    Returned(u32),
    Failing,
}

impl Outcome {
    fn of(failing: bool, bounce: Bounce, returns: u32) -> Self {
        if !failing {
            Self::Clean
        } else if bounce == Bounce::May && returns < RETURNS {
            Self::Returned(returns.saturating_add(1))
        } else {
            Self::Failing
        }
    }

    fn check_commands(self, ran: &[command::Ran], open: &[String]) -> StopCheck {
        let lines = ran
            .iter()
            .map(command::Ran::line)
            .chain(open.iter().cloned())
            .collect();
        self.account(lines)
    }

    fn account(self, lines: Vec<String>) -> StopCheck {
        match self {
            Self::Clean => StopCheck::Clean { lines },
            Self::Returned(nth) => StopCheck::Returned { nth, lines },
            Self::Failing => StopCheck::Failing { lines },
        }
    }

    fn command_note(self, ran: &[command::Ran], open: &[String]) -> String {
        match self {
            Self::Clean => format!(
                "{NOTE_LEAD}before your turn ended, tongs ran {} your config names for what you changed: {}.",
                phrase(&names(ran)),
                ran.iter()
                    .map(command::Ran::line)
                    .chain(open.iter().cloned())
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::Returned(_) | Self::Failing => {
                let failing = ran.iter().filter(|one| one.found()).collect::<Vec<_>>();
                let finding = names(failing.iter().copied());
                let next = match self {
                    Self::Returned(nth) if nth < RETURNS => plural(
                        &finding,
                        "When you end your turn, tongs runs it again.",
                        "When you end your turn, tongs runs them again.",
                    ),
                    Self::Clean | Self::Returned(_) => LAST_TIME.to_owned(),
                    Self::Failing => ENDED.to_owned(),
                };
                let next = match self {
                    Self::Failing => next,
                    Self::Clean | Self::Returned(_) => format!("{ASK} {next}"),
                };
                let mut text = format!(
                    "{NOTE_LEAD}you ended your turn, and before tongs accepts the end tongs ran {} your config names \
                     for what you changed. Quoted text is the command's own output.\n",
                    phrase(&finding)
                );
                findings(&mut text, &failing, ran, open, &next);
                text
            }
        }
    }
}

fn findings(
    text: &mut String,
    failing: &[&command::Ran],
    ran: &[command::Ran],
    open: &[String],
    next: &str,
) {
    for one in failing {
        text.push_str(&one.text());
    }
    for one in ran.iter().filter(|one| one.passed()) {
        push_fmt(
            text,
            format_args!(
                "The stop check {} ({}) passed.\n",
                one.name(),
                one.command()
            ),
        );
    }
    for line in open {
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(next);
}

fn names<'a>(of: impl IntoIterator<Item = &'a command::Ran>) -> Vec<&'a str> {
    of.into_iter().map(command::Ran::name).collect()
}

const ASK: &str = "Fix what this shows, or say in your answer why it stays.";
const ENDED: &str = "tongs does not hand this back again: the user was shown it as it is.";
const LAST_TIME: &str = "This is the last time tongs hands this back: the next time, the findings go to the user as they are.";

fn phrase(names: &[&str]) -> String {
    format!(
        "the stop check{} {}",
        if names.len() == 1 { "" } else { "s" },
        joined(names)
    )
}

fn joined(names: &[&str]) -> String {
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, [one])) => format!("{one} and {last}"),
        Some((last, head)) => format!("{} and {last}", head.join(", ")),
    }
}

fn plural(names: &[&str], one: &'static str, many: &'static str) -> String {
    if names.len() == 1 { one } else { many }.to_owned()
}

// WHY: boxed and never inlined, so the shell future is built once, here, and not again in each crate that awaits a run.
#[inline(never)]
fn execute<'a>(
    shell: &'a ShellTool,
    plan: &'a Plan,
    cx: &'a ToolCx,
    cancel: &'a CancellationToken,
) -> BoxFuture<'a, Result<ShellReport, ToolError>> {
    Box::pin(shell.execute(plan, cx, cancel))
}

#[cfg(test)]
mod tests;
