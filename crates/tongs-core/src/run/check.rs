mod command;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::error::RunError;
use super::input::Stop;
use super::turn::Run;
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
    Admission, Browsers, CheckRecord, Effect, Ended, FrozenVerdict, Judgment, Opened, PageCheck,
    PageReport, Plan, ShellTool, StopCheckSpec, StopChecks, Target, ToolError, ToolName, Toolbox,
    open_page, push_fmt,
};
use crate::tree::{FLAG_CHECK_RELEVANT, Tree};
use crate::workfolder::{WorkFolder, WorkPath};

// PIN(2026-12-12): design value: one return to fix what a page shows and one to fix what the fix broke; a model that
// has not fixed it by then is told no more, and the person sees the findings.
pub const RETURNS: u32 = 2;

// PIN(2026-12-12): design value: a page takes 4 to 10 s to watch [m: the round's probe], so three bound a check to the
// time of one slow tool call.
pub const PAGES: usize = 3;

const PAGE_EXTENSIONS: [&str; 2] = ["html", "htm"];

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
        pages: Vec<String>,
        why: NotChecked,
    },
    Held {
        checks: Vec<String>,
        why: NotChecked,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotChecked {
    Off,
    NoBrowser(String),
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
            Self::NotChecked { pages, why } => {
                let why = reason_words(why);
                if pages.is_empty() {
                    vec![format!("not checked: {why}")]
                } else {
                    vec![format!("not checked: {}: {why}", pages.join(", "))]
                }
            }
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
enum Due {
    Page(Box<WorkPath>),
    Command(Arc<StopCheckSpec>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingCall {
    MayChangeFiles,
    Change(String),
    Open(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Record {
    changes: BTreeMap<String, usize>,
    opened: BTreeMap<String, usize>,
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
                        let field = match call.name.as_str() {
                            "write" | "edit" | "page" => Some("path"),
                            "move" => Some("to"),
                            _ => None,
                        };
                        field
                            .and_then(|key| argument(&call.arguments, key))
                            .map(|requested| {
                                if call.name.as_str() == "page" {
                                    PendingCall::Open(requested)
                                } else {
                                    PendingCall::Change(requested)
                                }
                            })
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
                    Some(PendingCall::Open(requested)) => {
                        self.opened.insert(requested.clone(), at);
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
        self.changes
            .keys()
            .chain(self.opened.keys())
            .cloned()
            .collect()
    }

    fn last_check(&self) -> Option<usize> {
        self.checks_since_person
            .iter()
            .copied()
            .filter(|&at| at < self.person)
            .chain(self.last_check_before_person)
            .max()
    }

    fn commands_due(&self, places: &BTreeMap<String, WorkPath>, checks: &StopChecks) -> Vec<Due> {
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
            .map(|spec| Due::Command(Arc::clone(spec)))
            .collect()
    }

    fn due(
        &self,
        places: &BTreeMap<String, WorkPath>,
        exists: impl Fn(&WorkPath) -> bool,
    ) -> Vec<Due> {
        let place = |requested: &String| places.get(requested);
        let last_check = self.last_check();
        let mut pages: BTreeMap<&Path, (usize, &WorkPath)> = BTreeMap::new();
        for (requested, &at) in &self.changes {
            if let Some(path) = place(requested).filter(|path| is_page(path.as_path())) {
                let entry = pages.entry(path.as_path()).or_insert((at, path));
                if at >= entry.0 {
                    *entry = (at, path);
                }
            }
        }
        let mut due: Vec<(usize, &WorkPath)> = pages
            .into_values()
            .filter_map(|(own, page)| {
                let folder = page.as_path().parent()?;
                let changed = self
                    .changes
                    .iter()
                    .filter(|(requested, _)| {
                        place(requested).is_some_and(|path| path.as_path().starts_with(folder))
                    })
                    .map(|(_, &at)| at)
                    .max()?;
                let opened = self
                    .opened
                    .iter()
                    .filter(|(requested, _)| {
                        place(requested).is_some_and(|path| path.as_path() == page.as_path())
                    })
                    .map(|(_, &at)| at)
                    .max();
                let seen = opened.max(last_check);
                (seen.is_none_or(|seen| changed > seen) && exists(page)).then_some((own, page))
            })
            .collect();
        crate::sort::by(&mut due, |a, b| {
            b.0.cmp(&a.0).then_with(|| a.1.shown().cmp(b.1.shown()))
        });
        due.into_iter()
            .take(PAGES)
            .map(|(_, page)| Due::Page(Box::new(page.clone())))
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

fn is_page(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            PAGE_EXTENSIONS
                .iter()
                .any(|page| extension.eq_ignore_ascii_case(page))
        })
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

async fn due_now(work: WorkFolder, record: Record, checks: StopChecks) -> Result<Vec<Due>, String> {
    tokio::task::spawn_blocking(move || {
        let places: BTreeMap<String, WorkPath> = record
            .requested()
            .into_iter()
            .filter_map(|requested| {
                let place = work.resolve(&requested).ok()?;
                Some((requested, place))
            })
            .collect();
        record
            .due(&places, |page| page.as_path().is_file())
            .into_iter()
            .chain(record.commands_due(&places, &checks))
            .collect()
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
        let due = match (self.state.nudge, self.nudged) {
            (Nudge::Once, Nudged::NotNudged) => self.state.tools.has(todo::TOOL),
            (Nudge::Off, _) | (Nudge::Once, Nudged::Nudged) => false,
        };
        if !due {
            return Ok(None);
        }
        let standing = self.state.todo.standing();
        if standing.list().counts().left() == 0 {
            return Ok(None);
        }
        self.nudged = Nudged::Nudged;
        let note = self.append_note(todo::nudge_note(standing.list())).await?;
        Ok(Some(note))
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
        let due = match due_now(toolbox.cx().work().clone(), record, checks).await {
            Ok(due) => due,
            Err(why) => {
                self.not_checked(Vec::new(), NotChecked::Failed(why));
                return Ok(Checked::Accepted);
            }
        };
        if due.is_empty() {
            return Ok(Checked::Accepted);
        }
        let mut pages: Vec<WorkPath> = Vec::new();
        let mut commands: Vec<Arc<StopCheckSpec>> = Vec::new();
        for item in due {
            match item {
                Due::Page(page) => pages.push(*page),
                Due::Command(spec) => commands.push(spec),
            }
        }
        let shown: Vec<String> = pages.iter().map(|page| page.shown().to_owned()).collect();
        if !pages.is_empty()
            && let Some(why) = held_back(&toolbox, &pages)
        {
            self.not_checked(shown.clone(), why);
            pages.clear();
        }
        let shell = ShellTool::for_model();
        let planned = command::planned(&toolbox, &shell, &commands);
        for (name, why) in &planned.said {
            self.held(vec![name.clone()], why.clone());
        }
        let mut reports = Vec::with_capacity(pages.len());
        for page in &pages {
            match open_page(&Target::File(page.clone()), toolbox.cx(), cancel).await {
                Ok(Opened::Looked { report, .. }) => reports.push(*report),
                Ok(Opened::NoBrowser(missing)) => {
                    self.not_checked(shown.clone(), NotChecked::NoBrowser(missing.to_string()));
                    pages.clear();
                    reports.clear();
                    break;
                }
                Err(ToolError::Cancelled { .. }) => return Ok(Checked::Accepted),
                Err(error) => {
                    self.not_checked(shown.clone(), NotChecked::Failed(error.to_string()));
                    pages.clear();
                    reports.clear();
                    break;
                }
            }
        }
        let ran = match self
            .run_commands(&toolbox, &shell, planned.run, cancel)
            .await
        {
            Commands::Ran(ran) => ran,
            Commands::Cancelled => return Ok(Checked::Accepted),
            Commands::Failed(error) => return Err(error),
        };
        if reports.is_empty() && ran.is_empty() {
            return Ok(Checked::Accepted);
        }
        let pages_failing = reports.iter().any(|report| report.verdict().is_failing());
        let commands_failing = ran.iter().any(command::Ran::found);
        let outcome = Outcome::of(pages_failing || commands_failing, bounce, returns);
        let entry = self
            .append_path_as(
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Check,
                    outcome.note(&reports, &ran, &open),
                )),
                Durability::Written,
            )
            .await?;
        if !reports.is_empty() {
            self.ctx.events.send(Event::Checked {
                entry: Some(entry.id),
                check: Arc::new(Outcome::of(pages_failing, bounce, returns).check(&reports, &open)),
            });
        }
        if !ran.is_empty() {
            let lines = Outcome::of(commands_failing, bounce, returns)
                .check_commands(&ran, if reports.is_empty() { &open } else { &[] });
            self.ctx.events.send(Event::Checked {
                entry: Some(entry.id),
                check: Arc::new(lines),
            });
        }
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
            let exec = shell.execute(plan.plan(), toolbox.cx(), cancel).await;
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

    fn not_checked(&self, pages: Vec<String>, why: NotChecked) {
        self.ctx.events.send(Event::Checked {
            entry: None,
            check: Arc::new(StopCheck::NotChecked { pages, why }),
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
        NotChecked::Off => "the page check is off".to_owned(),
        NotChecked::NoBrowser(detail)
        | NotChecked::NotPermitted(detail)
        | NotChecked::Failed(detail) => detail.clone(),
    }
}

fn held_back(toolbox: &Toolbox, pages: &[WorkPath]) -> Option<NotChecked> {
    let seat = toolbox.cx().page();
    if seat.check() == PageCheck::Off {
        return Some(NotChecked::Off);
    }
    if let Browsers::Missing(missing) = seat.browsers() {
        return Some(NotChecked::NoBrowser(missing.to_string()));
    }
    let tool = match ToolName::new("page") {
        Ok(tool) => tool,
        Err(error) => return Some(NotChecked::Failed(error.to_string())),
    };
    let gate = toolbox.gate();
    let mode = gate.mode();
    pages.iter().find_map(|page| {
        let arguments = serde_json::json!({ "path": page.shown() }).to_string();
        let plan = Plan::new(
            tool.clone(),
            &arguments,
            vec![Effect::Browser {
                page: page.shown().to_owned(),
            }],
        );
        match gate.judge_under(&plan, mode) {
            Judgment::Settled(Admission::Allowed(_)) => None,
            Judgment::Settled(Admission::Rejected { why, .. }) => Some(NotChecked::NotPermitted(
                format!("opening a page is refused ({why})"),
            )),
            Judgment::Settled(Admission::Barred(bar)) => {
                Some(NotChecked::NotPermitted(format!("opening a page is barred ({})", bar.text())))
            }
            Judgment::Ask(_) => Some(NotChecked::NotPermitted(format!(
                "opening a page asks for approval in mode {}; answer always to a page call, allow the rule \"page\", or use mode all",
                mode.word()
            ))),
        }
    })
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

    fn check(self, reports: &[PageReport], open: &[String]) -> StopCheck {
        let lines = reports
            .iter()
            .map(PageReport::line)
            .chain(open.iter().cloned())
            .collect();
        self.account(lines)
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

    fn note(self, reports: &[PageReport], ran: &[command::Ran], open: &[String]) -> String {
        if ran.is_empty() {
            return self.page_note(reports, open);
        }
        let pages_found = reports.iter().any(|report| report.verdict().is_failing());
        if reports.is_empty() {
            self.command_note(ran, open)
        } else {
            self.both_note(reports, pages_found, ran, open)
        }
    }

    fn page_note(self, reports: &[PageReport], open: &[String]) -> String {
        let full = || {
            reports
                .iter()
                .map(PageReport::text)
                .chain(open.iter().cloned())
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        match self {
            Self::Clean => format!(
                "{NOTE_LEAD}before your turn ended, tongs opened the pages you changed in a headless browser: {}.",
                reports
                    .iter()
                    .map(PageReport::line)
                    .chain(open.iter().cloned())
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::Returned(nth) => {
                let next = if nth < RETURNS {
                    "When you end your turn, tongs opens them again."
                } else {
                    "This is the last time tongs hands this back: the next time, the findings go to the user as they are."
                };
                format!(
                    "{NOTE_LEAD}you ended your turn, and tongs opened the pages you changed in a headless browser first. \
                     Quoted text comes from the page.\n{}\nFix what this shows, or say in your answer why it stays. {next}",
                    full()
                )
            }
            Self::Failing => format!(
                "{NOTE_LEAD}before your turn ended, tongs opened the pages you changed in a headless browser and they \
                 still show findings; the user sees this. Quoted text comes from the page.\n{}",
                full()
            ),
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
                    Self::Clean | Self::Returned(_) | Self::Failing => LAST_TIME.to_owned(),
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

    fn both_note(
        self,
        reports: &[PageReport],
        pages_found: bool,
        ran: &[command::Ran],
        open: &[String],
    ) -> String {
        let page_lines = reports
            .iter()
            .map(PageReport::line)
            .collect::<Vec<_>>()
            .join("; ");
        let page_reports = || {
            reports
                .iter()
                .map(PageReport::text)
                .collect::<Vec<_>>()
                .join("\n\n")
        };
        let failing = ran.iter().filter(|one| one.found()).collect::<Vec<_>>();
        let named: Vec<&str> = if failing.is_empty() {
            ran.iter().map(command::Ran::name).collect()
        } else {
            failing.iter().map(|one| one.name()).collect()
        };
        match self {
            Self::Clean => format!(
                "{NOTE_LEAD}before your turn ended, tongs opened the pages you changed in a headless browser and ran \
                 {} your config names for what you changed: {page_lines}; {}.",
                phrase(&named),
                ran.iter()
                    .map(command::Ran::line)
                    .chain(open.iter().cloned())
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::Returned(_) | Self::Failing => {
                let next = match self {
                    Self::Returned(nth) if nth < RETURNS => {
                        "When you end your turn, tongs opens them and runs them \
                                                             again."
                            .to_owned()
                    }
                    Self::Clean | Self::Returned(_) | Self::Failing => LAST_TIME.to_owned(),
                };
                let mut text = format!(
                    "{NOTE_LEAD}you ended your turn, and before tongs accepts the end tongs opened the pages you \
                     changed in a headless browser and ran {} your config names for what you changed. Quoted text \
                     comes from the page or is the command's own output.\n",
                    phrase(&named)
                );
                if pages_found {
                    text.push_str(&page_reports());
                } else {
                    push_fmt(
                        &mut text,
                        format_args!("The pages showed nothing wrong: {page_lines}."),
                    );
                }
                text.push_str("\n\n");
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
    push_fmt(
        text,
        format_args!("Fix what this shows, or say in your answer why it stays. {next}"),
    );
}

fn names<'a>(of: impl IntoIterator<Item = &'a command::Ran>) -> Vec<&'a str> {
    of.into_iter().map(command::Ran::name).collect()
}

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

#[cfg(test)]
#[path = "check/tests/due.rs"]
mod due;
#[cfg(test)]
mod tests;
