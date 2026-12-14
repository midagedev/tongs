//! The stop check (design §7.10): before an answer that made no call is accepted as the end of the person's turn, the
//! harness checks the work the session changed, with the same code the model's own tools use.
//!
//! Two kinds of check exist, and a third is a variant of [`Due`], a rule in [`Record`] and an arm of [`Run::stop_check`].
//! A **page** is an `.html` or `.htm` file the session wrote, edited or moved into place; it is due when a file at or
//! below its folder changed after the page was last opened (by the model's `page` call or by an earlier check). A
//! **command** is a row of [`StopChecks`], the config key `stop_checks`: a command the person named, due when a file its
//! glob names was written, edited or moved after the last check, and run as a `shell` call of the model's is
//! ([`command`]). It is due when a file tool changed a file its glob names, or when a `shell` or MCP call ran: what
//! such a call wrote is not known, so then every row is due, whatever its glob (rule (b) of the design). The person
//! named these commands, so one run a working turn is what they asked for; the page kind keeps to the file tools' writes.
//!
//! The harness runs what is due. A clean check ends the turn with one line of evidence, and findings go back to the
//! model as a `check` note, at most [`RETURNS`] times in one person's turn, after which the turn ends with them shown.
//! The bound is one for every kind: a stop writes one note, and the returns are the `check` notes after the person's last
//! message. Whether something is due and how many returns were made are read from the journal's path each time
//! ([`Record::from_active`]), so a resumed or reopened session counts the same. A check the gate holds is
//! said once for its reason in a session, and one that could not be started is not tried again ([`crate::tools::Unpaid`]).
//!
//! The syntax check `write` and `edit` run on a file (`tools/check`) keeps its record with the call in the journal. A
//! check that ran also names each file whose last such record left findings open, as a line of evidence of its own: what
//! that check said then, not a new look, and not a reason to hand back.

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
    Admission, Browsers, CheckRecord, Effect, Ended, Judgment, Opened, PageCheck, PageReport, Plan,
    ShellTool, StopCheckSpec, StopChecks, Target, ToolError, ToolName, Toolbox, open_page,
    push_fmt,
};
use crate::tree::{FLAG_CHECK_RELEVANT, Tree};
use crate::workfolder::{WorkFolder, WorkPath};

/// How many times one person's turn hands findings back to the model before the turn ends with them shown.
// PIN(2026-12-12): design value: one return to fix what a page shows and one to fix what the fix broke; a model that
// has not fixed it by then is told no more, and the person sees the findings.
pub const RETURNS: u32 = 2;

/// The most pages one check opens: the most recently changed first.
// PIN(2026-12-12): design value: a page takes 4 to 10 s to watch [m: the round's probe], so three bound a check to the
// time of one slow tool call.
pub const PAGES: usize = 3;

/// The extensions of a page, compared without case.
const PAGE_EXTENSIONS: [&str; 2] = ["html", "htm"];

/// What the stop check came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StopCheck {
    /// Every due page opened without a finding: the turn ends. One line a page.
    Clean {
        /// What was opened and what it showed.
        lines: Vec<String>,
    },
    /// A page showed findings and they went back to the model, which goes on: the `nth` return of this person's turn.
    Returned {
        /// Which return, from 1 to [`RETURNS`].
        nth: u32,
        /// What was opened and what it showed.
        lines: Vec<String>,
    },
    /// A page showed findings and the turn ends with them: the returns were spent, or the run is at its turn limit.
    Failing {
        /// What was opened and what it showed.
        lines: Vec<String>,
    },
    /// Due pages were not opened.
    NotChecked {
        /// The pages, as shown.
        pages: Vec<String>,
        /// Why.
        why: NotChecked,
    },
    /// A due command was not run. One report a row: its reason names the row and the rule that would allow it.
    Held {
        /// The check, by name.
        checks: Vec<String>,
        /// Why.
        why: NotChecked,
    },
}

/// Why due pages were not opened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotChecked {
    /// The person turned the check off.
    Off,
    /// No browser `page` can drive was found: where the host looked.
    NoBrowser(String),
    /// Opening a page is not permitted without asking, in this mode or by a rule: why.
    NotPermitted(String),
    /// The browser could not be used: its error.
    Failed(String),
}

impl StopCheck {
    /// The lines a person reads at the end of the turn, each starting with what it is: `checked:`, `failing:`, or `not
    /// checked:`.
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

/// Whether a check that finds something may hand it back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bounce {
    /// It may: a turn is left.
    May,
    /// It may not: the run is at its turn limit, and the findings are only shown.
    Not,
}

/// What the run does after the check.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Checked {
    /// The turn ends.
    Accepted,
    /// Findings went back: the run asks the model again.
    Returned,
}

/// What a check is due for. A kind is a variant; the next kind is one here, a rule in [`Record`] and an arm of
/// [`Run::stop_check`].
#[derive(Clone, Debug, PartialEq, Eq)]
enum Due {
    /// A page to open.
    Page(Box<WorkPath>),
    /// A configured command to run.
    Command(Arc<StopCheckSpec>),
}

/// A pending call from the current assistant turn that can affect [`Record`], storing only the target path (never
/// large file contents).
#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingCall {
    /// A `shell` or MCP call that may change arbitrary files.
    MayChangeFiles,
    /// A `write`, `edit`, or `move` targeting this requested path.
    Change(String),
    /// A `page` call opening this requested path.
    Open(String),
}

/// What the active path says of the session's files, maintained incrementally across compactions and shedding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Record {
    /// Latest path depth at which each requested file was written, edited, or moved into place.
    changes: BTreeMap<String, usize>,
    /// Latest path depth at which each requested page was opened by the model's `page` call.
    opened: BTreeMap<String, usize>,
    /// Latest `check` note depth strictly before the previous person prompt (folded when a new prompt arrives).
    last_check_before_person: Option<usize>,
    /// `check` note depths recorded since the last prompt (bounded by [`RETURNS`] per turn in real sessions).
    checks_since_person: Vec<usize>,
    /// Path depth of the person's last message.
    person: usize,
    /// Last syntax check record per file path.
    syntax: BTreeMap<String, CheckRecord>,
    /// Latest path depth at which a `shell` or MCP call ran.
    last_ran: Option<usize>,
    /// Number of path entries observed on the active path.
    path_len: usize,
    /// Check-relevant calls of the currently open assistant turn, cleared on the next non-tool path entry.
    pending_calls: BTreeMap<String, PendingCall>,
}

impl Record {
    /// Rebuilds the record for `path_slots` from its `FLAG_CHECK_RELEVANT` entries (reloaded on branch switch).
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

    /// Builds the record from a hydrated `tree`'s active path (called at open/settle before shedding).
    pub(super) fn from_active(tree: &Tree) -> Self {
        let Some(path_slots) = tree.path_slot_indices(tree.active_entry()) else {
            return Self::default();
        };
        let flagged_slots = tree.flagged_slots_for_path(&path_slots, FLAG_CHECK_RELEVANT, false);
        let flagged = tree.resolve_slots(&flagged_slots, &[]);
        Self::from_flagged(&path_slots, &flagged)
    }

    /// Advances the record by one path entry appended to the active path.
    pub(super) fn observe(&mut self, entry: &Entry) {
        let at = self.path_len;
        self.path_len = self.path_len.saturating_add(1);
        self.observe_at(at, entry);
    }

    /// Applies `entry` at path depth `at` (depths must be supplied in strictly increasing path order).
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

    /// Whether any file change or shell/MCP call has been observed on the active path.
    fn has_activity(&self) -> bool {
        !self.changes.is_empty() || self.last_ran.is_some()
    }

    /// The `check` notes that follow the person's last message: the returns made in this turn of theirs.
    fn returns(&self) -> u32 {
        u32::try_from(
            self.checks_since_person
                .iter()
                .filter(|&&at| at > self.person)
                .count(),
        )
        .unwrap_or(u32::MAX)
    }

    /// One line for each file whose last syntax check left findings open, in path order: what that check said, as a
    /// line of the stop check's evidence.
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

    /// The requested paths, each once.
    fn requested(&self) -> BTreeSet<String> {
        self.changes
            .keys()
            .chain(self.opened.keys())
            .cloned()
            .collect()
    }

    /// The last check before the person's last message. A check of this turn handed findings back: what it looked at is
    /// not seen until a look comes out clean, so a model that ends again without a fix meets the same findings again,
    /// and the last time they go to the person. One rule for every kind, and a note counts for everything that was due
    /// when it was written.
    fn last_check(&self) -> Option<usize> {
        self.checks_since_person
            .iter()
            .copied()
            .filter(|&at| at < self.person)
            .chain(self.last_check_before_person)
            .max()
    }

    /// The configured checks due, in the order written, each for either of two reasons since the last check:
    /// (a) a file its glob names (relative to the folder that holds it) was written, edited or moved, or (b) a `shell`
    /// or MCP call ran, which may have changed any file, so the glob is not asked. `places` is where each requested
    /// path leads now.
    fn commands_due(&self, places: &BTreeMap<String, WorkPath>, checks: &StopChecks) -> Vec<Due> {
        if checks.is_empty() {
            return Vec::new();
        }
        let after = |at: usize, last_check: Option<usize>| last_check.is_none_or(|seen| at > seen);
        let last_check = self.last_check();
        // Rule (b): one call that ran after the last check makes every row due.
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

    /// The pages due, most recently changed first, at most [`PAGES`]: `places` is where each requested path leads now
    /// (a path that leads nowhere in the work folder is absent), `exists` whether a page is still there.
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
                // Due on a change at or below its folder (its scripts, its images); ordered by its own last change.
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

/// The text argument `field` of a call's arguments; `None` when they are not an object holding one.
fn argument(arguments: &str, field: &str) -> Option<String> {
    serde_json::from_str::<Value>(arguments)
        .ok()?
        .get(field)?
        .as_str()
        .map(str::to_owned)
}

/// Whether `path` is a page, by its extension.
fn is_page(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            PAGE_EXTENSIONS
                .iter()
                .any(|page| extension.eq_ignore_ascii_case(page))
        })
}

/// Whether a call of the tool `name` may have changed files where the journal cannot see: a `shell` command, or a tool
/// of an MCP server by its registered name. The file tools are seen (their path is on the path), and a read changes
/// nothing.
fn may_change_files(name: &str) -> bool {
    name == "shell" || crate::mcp::is_mcp_tool(name)
}

/// A file's path as its row's glob reads it: relative to the granted folder that holds it (the work folder, or one added
/// with `--add-dir`); as the model is shown it, where that cannot be had.
fn relative(place: &WorkPath) -> String {
    place
        .as_path()
        .strip_prefix(std::path::Path::new(place.root_path()))
        .map_or_else(
            |_| place.shown().to_owned(),
            |path| path.to_string_lossy().into_owned(),
        )
}

/// Places each requested path in `work` and says what is due, the pages first. Blocking: a few `lstat` calls a path.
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
    /// An answer that ended its turn by itself, on the run's last turn (`last_turn`) or with turns `left` or none: the
    /// stop the run ends with, or `None` when it goes on.
    ///
    /// It goes on when a message arrived while the answer was given and a turn is left: the inbox is read once here,
    /// nothing is waited for (design §7.8). The message is new input, so the request that carries it is a fresh one,
    /// whatever this answer was the answer to: a re-ask or a retry does not carry over to it, and an empty answer to it
    /// is asked again once as any is. With no message, the stop check runs (design §7.10): findings it hands back are
    /// the model's next input, asked for as a fresh request is; a clean check, or one that may not hand back (the last
    /// turn, or no turn left), ends the run.
    ///
    /// # Errors
    ///
    /// [`RunError`] when the inbox or the journal fails.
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

    /// Runs `stop` hooks when the model would end its turn; bounded to [`STOP_RETURNS_MAX`] returns per run.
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

    /// The nudge of a run the model ended with todo items left (`todo_nudge: once`): once a run, a `todo_nudge` note with
    /// the block and [`todo::NUDGE`], and the run goes on from it; `None`, writing nothing, when the session's setting is
    /// off, the run has nudged already, the session does not list the `todo` tool, or no item is left.
    ///
    /// # Errors
    ///
    /// [`RunError`] when the journal fails.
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

    /// The stop check of an answer that made no call: [`Checked::Returned`] when findings went back to the model and
    /// the run goes on, else [`Checked::Accepted`]. `last` moves to the `check` note only when the run goes on from it:
    /// an accepted end leaves it on the answer, which a host reads as the run's final answer ([`super::RunEnd::last`]).
    /// A session with no tools, or with nothing due, checks nothing and says nothing.
    ///
    /// What is due runs a kind at a time, the pages then the commands. Each kind that had something due reports its own
    /// `checked` event; each kind that ran says its own verdict in it, and the note, one a stop, is written once for
    /// them both. A command the gate holds is judged at every stop and said once for its reason in the session; one that
    /// could not be started is not tried again ([`crate::tools::Unpaid`]).
    ///
    /// # Errors
    ///
    /// [`RunError::Journal`] when the note cannot be written.
    ///
    /// # Cancel safety
    ///
    /// On the token the browser and a running command are ended, nothing is written, and the turn is accepted. Dropped,
    /// the browser's group is killed with the future, and a command's with its guard.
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
        // The page kind, as it always was: held by the gate, it is said and nothing of it is opened.
        if !pages.is_empty()
            && let Some(why) = held_back(&toolbox, &pages)
        {
            self.not_checked(shown.clone(), why);
            pages.clear();
        }
        // The command kind: each row is planned and judged before any runs. A row the gate holds is said once for its
        // reason; a row the tool refuses before it starts is said once and not tried again in the session.
        let shell = ShellTool::for_model();
        // A report a row: a reason names its own row and the rule that would allow it, so one reason cannot stand
        // for another row.
        let planned = command::planned(&toolbox, &shell, &commands);
        for (name, why) in &planned.said {
            self.held(vec![name.clone()], why.clone());
        }
        // The pages are opened.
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
        // The commands run, one at a time, in the order written.
        let ran = match self
            .run_commands(&toolbox, &shell, planned.run, cancel)
            .await
        {
            Commands::Ran(ran) => ran,
            Commands::Cancelled => return Ok(Checked::Accepted),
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

    /// Runs each planned command as a `shell` call runs, one at a time. A command that could not be started is said
    /// once and remembered for the session.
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
            match shell.execute(plan.plan(), toolbox.cx(), cancel).await {
                // The typed report says a cancel in its `ended`, where the tool's own result is the error.
                Ok(report) if matches!(report.ended, Ended::Cancelled) => {
                    return Commands::Cancelled;
                }
                Ok(report) => ran.push(command::Ran::new(
                    Arc::clone(spec),
                    report,
                    started,
                    self.ctx.seats.clock.now(),
                )),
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

    /// Says that due pages were not opened, and why; nothing is written.
    fn not_checked(&self, pages: Vec<String>, why: NotChecked) {
        self.ctx.events.send(Event::Checked {
            entry: None,
            check: Arc::new(StopCheck::NotChecked { pages, why }),
        });
    }

    /// Says that due commands were not run, and why; nothing is written. One call a row: each has its own reason.
    fn held(&self, checks: Vec<String>, why: NotChecked) {
        self.ctx.events.send(Event::Checked {
            entry: None,
            check: Arc::new(StopCheck::Held { checks, why }),
        });
    }
}

/// What running the planned commands came to.
enum Commands {
    /// Each ran and is reported, or could not be started and was said.
    Ran(Vec<command::Ran>),
    /// The token fired while one ran: nothing more runs and nothing is written.
    Cancelled,
}

/// A reason in the words a line shows it.
fn reason_words(why: &NotChecked) -> String {
    match why {
        NotChecked::Off => "the page check is off".to_owned(),
        NotChecked::NoBrowser(detail)
        | NotChecked::NotPermitted(detail)
        | NotChecked::Failed(detail) => detail.clone(),
    }
}

/// Why the pages may not be opened, when they may not: the check is off, no browser was found, or the session's gate
/// would ask (or refuse) a `page` call for one of them. The gate is asked as it is for the model's call, without asking
/// anyone: a check never puts a question to the person.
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

/// What a check that ran came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// Nothing it ran found anything.
    Clean,
    /// Findings, handed back: the `nth` return.
    Returned(u32),
    /// Findings, shown and not handed back.
    Failing,
}

impl Outcome {
    /// What a check comes to from whether it found something: handed back while a return is left, else shown.
    fn of(failing: bool, bounce: Bounce, returns: u32) -> Self {
        if !failing {
            Self::Clean
        } else if bounce == Bounce::May && returns < RETURNS {
            Self::Returned(returns.saturating_add(1))
        } else {
            Self::Failing
        }
    }

    /// The event's account of the pages: a line a page, then a line a file its last syntax check left with findings
    /// (`open`).
    fn check(self, reports: &[PageReport], open: &[String]) -> StopCheck {
        let lines = reports
            .iter()
            .map(PageReport::line)
            .chain(open.iter().cloned())
            .collect();
        self.account(lines)
    }

    /// The event's account of the commands: a line a command, then the open syntax findings (`open`) when no page
    /// carries them.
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

    /// The `check` note's text. With no command it is the pages' text, as it always was; with commands, their reports
    /// follow the pages'.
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

    /// The `check` note's text for pages alone: what was opened and what it showed, in words the model acts on, then
    /// the files whose last syntax check left findings open (`open`).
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

    /// The `check` note's text for commands alone.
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

    /// The `check` note's text when pages and commands both ran.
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

/// The findings of a stop after its lead: a report a check that found something, a line a check that passed, a line a
/// file whose last syntax check left findings open, then the sentence the model acts on.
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

/// The names of `of`, in its order.
fn names<'a>(of: impl IntoIterator<Item = &'a command::Ran>) -> Vec<&'a str> {
    of.into_iter().map(command::Ran::name).collect()
}

/// The sentence of the last return: after it the findings go to the person.
const LAST_TIME: &str = "This is the last time tongs hands this back: the next time, the findings go to the user as they are.";

/// `the stop check tests` or `the stop checks build, test and lint`.
fn phrase(names: &[&str]) -> String {
    format!(
        "the stop check{} {}",
        if names.len() == 1 { "" } else { "s" },
        joined(names)
    )
}

/// `tests`, `build and test`, `build, test and lint`.
fn joined(names: &[&str]) -> String {
    match names.split_last() {
        None => String::new(),
        Some((last, [])) => (*last).to_owned(),
        Some((last, [one])) => format!("{one} and {last}"),
        Some((last, head)) => format!("{} and {last}", head.join(", ")),
    }
}

/// One of two sentences, by whether one check or several is meant.
fn plural(names: &[&str], one: &'static str, many: &'static str) -> String {
    if names.len() == 1 { one } else { many }.to_owned()
}

#[cfg(test)]
#[path = "check/tests/due.rs"]
mod due;
#[cfg(test)]
mod tests;
