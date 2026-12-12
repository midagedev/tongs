//! The stop check (design §7.10): before an answer that made no call is accepted as the end of the person's turn, the
//! harness checks the work the session changed, with the same code the model's own tools use.
//!
//! One kind of check exists: pages. A page is an `.html` or `.htm` file the session wrote, edited or moved into place;
//! it is due when a file at or below its folder changed after the page was last opened (by the model's `page` call or by
//! an earlier check). The harness opens each due page in the browser `page` uses; a clean page ends the turn with one
//! line of evidence, and findings go back to the model as a `check` note, at most [`RETURNS`] times in one person's
//! turn, after which the turn ends with them shown. Whether a page is due and how many returns were made are read from
//! the journal's path each time ([`Record::of`]), never kept beside it, so a resumed or reopened session counts the
//! same. What a command run by `shell` wrote is not seen: only the file tools' writes make a page due.
//!
//! The syntax check `write` and `edit` run on a file (`tools/check`) keeps its record with the call in the journal. A
//! check that opens pages also names each file whose last such record left findings open, as a line of evidence of
//! its own: what that check said then, not a new look, and not a reason to hand back.
//!
//! The seam for the next kind is [`Due`]: a variant of its own, the rule that makes it due in [`Record`], and its arm
//! where [`Run::stop_check`] opens what is due.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use serde_json::Value;

use super::error::RunError;
use super::input::Stop;
use super::turn::Run;
use crate::engine::CancellationToken;
use crate::entry::{Entry, EntryBody, NOTE_LEAD, NoteEntry, NoteKind, Origin, ToolResult};
use crate::events::Event;
use crate::store::Durability;
use crate::tools::{
    Admission, Browsers, CheckRecord, Effect, Judgment, Opened, PageCheck, PageReport, Plan,
    Target, ToolError, ToolName, Toolbox, open_page,
};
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
            Self::NotChecked { pages, why } => {
                let why = match why {
                    NotChecked::Off => "the page check is off".to_owned(),
                    NotChecked::NoBrowser(missing) => missing.clone(),
                    NotChecked::NotPermitted(why) | NotChecked::Failed(why) => why.clone(),
                };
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

/// What a check is due for. Pages are the one kind; the next is a variant here.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Due {
    /// A page to open.
    Page(WorkPath),
}

/// What the active path says of the session's files, in path order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Record {
    /// Each file a file tool wrote, edited or moved into place, as requested, with its place on the path.
    changes: Vec<(usize, String)>,
    /// Each page the model's `page` call opened, as requested, with its place on the path.
    opened: Vec<(usize, String)>,
    /// The places of the `check` notes.
    checks: Vec<usize>,
    /// The place of the person's last message: a check note after it handed findings back in this turn of theirs.
    person: usize,
    /// The records of the syntax checks `write` and `edit` ran, in path order.
    syntax: Vec<CheckRecord>,
}

impl Record {
    /// Reads `path`: the calls whose `tool` entry says they ran, and the `check` notes.
    pub(super) fn of(path: &[Arc<Entry>]) -> Self {
        let mut record = Self::default();
        let mut calls: BTreeMap<&str, (&str, &str)> = BTreeMap::new();
        let mut person = 0;
        for (at, entry) in path.iter().enumerate() {
            match &entry.body {
                EntryBody::Assistant(assistant) => {
                    for call in &assistant.answer.calls {
                        calls.insert(
                            call.id.as_str(),
                            (call.name.as_str(), call.arguments.as_str()),
                        );
                    }
                }
                EntryBody::Tool(tool) => {
                    if let Some(check) = tool.result.check() {
                        record.syntax.push(check.clone());
                    }
                    let ToolResult::Output { .. } = tool.result else {
                        continue;
                    };
                    let Some((name, arguments)) = calls.get(tool.call.as_str()) else {
                        continue;
                    };
                    let field = match *name {
                        "write" | "edit" | "page" => "path",
                        "move" => "to",
                        _ => continue,
                    };
                    let Some(requested) = argument(arguments, field) else {
                        continue;
                    };
                    if *name == "page" {
                        record.opened.push((at, requested));
                    } else {
                        record.changes.push((at, requested));
                    }
                }
                EntryBody::Note(note) if note.note == NoteKind::Check => record.checks.push(at),
                EntryBody::User(user)
                    if matches!(user.origin, Origin::Typed | Origin::Attachment) =>
                {
                    person = at;
                }
                EntryBody::Header(_)
                | EntryBody::User(_)
                | EntryBody::Command(_)
                | EntryBody::Cut(_)
                | EntryBody::Note(_)
                | EntryBody::Partial(_)
                | EntryBody::Refused(_)
                | EntryBody::Empty(_)
                | EntryBody::Head(_)
                | EntryBody::Started(_)
                | EntryBody::Fact(_)
                | EntryBody::Policy(_)
                | EntryBody::Engine(_)
                | EntryBody::Inbox(_) => {}
            }
        }
        record.person = person;
        record
    }

    /// The `check` notes that follow the person's last message: the returns made in this turn of theirs.
    fn returns(&self) -> u32 {
        u32::try_from(self.checks.iter().filter(|at| **at > self.person).count())
            .unwrap_or(u32::MAX)
    }

    /// One line for each file whose last syntax check left findings open, in path order: what that check said, as a
    /// line of the stop check's evidence.
    fn open_findings(&self) -> Vec<String> {
        let mut last: BTreeMap<&str, &CheckRecord> = BTreeMap::new();
        for check in &self.syntax {
            last.insert(check.path.as_str(), check);
        }
        last.into_values()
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
            .iter()
            .chain(&self.opened)
            .map(|(_, requested)| requested.clone())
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
        // A check of this turn handed findings back: its pages are not seen until a look comes out clean, so a model
        // that ends again without a fix meets the same findings again, and the last time they go to the person.
        let last_check = self
            .checks
            .iter()
            .copied()
            .filter(|at| *at < self.person)
            .max();
        let mut pages: BTreeMap<&Path, (usize, &WorkPath)> = BTreeMap::new();
        for (at, requested) in &self.changes {
            if let Some(path) = place(requested).filter(|path| is_page(path.as_path())) {
                pages.insert(path.as_path(), (*at, path));
            }
        }
        let mut due: Vec<(usize, &WorkPath)> = pages
            .into_values()
            .filter_map(|(own, page)| {
                let folder = page.as_path().parent()?;
                let changed = self
                    .changes
                    .iter()
                    .filter(|(_, requested)| {
                        place(requested).is_some_and(|path| path.as_path().starts_with(folder))
                    })
                    .map(|(at, _)| *at)
                    .max()?;
                let opened = self
                    .opened
                    .iter()
                    .filter(|(_, requested)| {
                        place(requested).is_some_and(|path| path.as_path() == page.as_path())
                    })
                    .map(|(at, _)| *at)
                    .max();
                let seen = opened.max(last_check);
                // Due on a change at or below its folder (its scripts, its images); ordered by its own last change.
                (seen.is_none_or(|seen| changed > seen) && exists(page)).then_some((own, page))
            })
            .collect();
        due.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.shown().cmp(b.1.shown())));
        due.into_iter()
            .take(PAGES)
            .map(|(_, page)| Due::Page(page.clone()))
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

/// Places each requested path in `work` and says which pages are due. Blocking: a few `lstat` calls a path.
async fn due_now(work: WorkFolder, record: Record) -> Result<Vec<Due>, String> {
    tokio::task::spawn_blocking(move || {
        let places: BTreeMap<String, WorkPath> = record
            .requested()
            .into_iter()
            .filter_map(|requested| {
                let place = work.resolve(&requested).ok()?;
                Some((requested, place))
            })
            .collect();
        record.due(&places, |page| page.as_path().is_file())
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
            return Ok(Some(Stop::TurnLimit));
        }
        if !left {
            self.stop_check(last, Bounce::Not, cancel).await?;
            return Ok(Some(Stop::EndTurn));
        }
        if self.goes_on(last).await? {
            return Ok(None);
        }
        Ok(match self.stop_check(last, Bounce::May, cancel).await? {
            Checked::Accepted => Some(Stop::EndTurn),
            Checked::Returned => None,
        })
    }

    /// The stop check of an answer that made no call: [`Checked::Returned`] when findings went back to the model and
    /// the run goes on, else [`Checked::Accepted`]. `last` moves to the `check` note only when the run goes on from it:
    /// an accepted end leaves it on the answer, which a host reads as the run's final answer ([`super::RunEnd::last`]).
    /// A session with no tools, or with no page due, checks nothing and says nothing.
    ///
    /// # Errors
    ///
    /// [`RunError::Journal`] when the note cannot be written.
    ///
    /// # Cancel safety
    ///
    /// On the token the browser is ended, nothing is written, and the turn is accepted. Dropped, the browser's group is
    /// killed with the future.
    async fn stop_check(
        &mut self,
        last: &mut Arc<Entry>,
        bounce: Bounce,
        cancel: &CancellationToken,
    ) -> Result<Checked, RunError> {
        let Some(toolbox) = self.state.tools.toolbox() else {
            return Ok(Checked::Accepted);
        };
        let record = Record::of(self.state.projection.path());
        if record.changes.is_empty() {
            return Ok(Checked::Accepted);
        }
        let returns = record.returns();
        let open = record.open_findings();
        let due = match due_now(toolbox.cx().work().clone(), record).await {
            Ok(due) => due,
            Err(why) => {
                self.not_checked(Vec::new(), NotChecked::Failed(why));
                return Ok(Checked::Accepted);
            }
        };
        if due.is_empty() {
            return Ok(Checked::Accepted);
        }
        let pages: Vec<WorkPath> = due
            .into_iter()
            .map(|due| match due {
                Due::Page(page) => page,
            })
            .collect();
        let shown: Vec<String> = pages.iter().map(|page| page.shown().to_owned()).collect();
        if let Some(why) = held_back(&toolbox, &pages) {
            self.not_checked(shown, why);
            return Ok(Checked::Accepted);
        }
        let mut reports = Vec::with_capacity(pages.len());
        for page in pages {
            match open_page(&Target::File(page), toolbox.cx(), cancel).await {
                Ok(Opened::Looked { report, .. }) => reports.push(*report),
                Ok(Opened::NoBrowser(missing)) => {
                    self.not_checked(shown, NotChecked::NoBrowser(missing.to_string()));
                    return Ok(Checked::Accepted);
                }
                Err(ToolError::Cancelled { .. }) => return Ok(Checked::Accepted),
                Err(error) => {
                    self.not_checked(shown, NotChecked::Failed(error.to_string()));
                    return Ok(Checked::Accepted);
                }
            }
        }
        let failing = reports.iter().any(|report| !report.findings().is_empty());
        let outcome = if !failing {
            Outcome::Clean
        } else if bounce == Bounce::May && returns < RETURNS {
            Outcome::Returned(returns.saturating_add(1))
        } else {
            Outcome::Failing
        };
        let entry = self
            .append_path_as(
                EntryBody::Note(NoteEntry::of(
                    NoteKind::Check,
                    outcome.note(&reports, &open),
                )),
                Durability::Written,
            )
            .await?;
        self.ctx.events.send(Event::Checked {
            entry: Some(entry.id),
            check: Arc::new(outcome.check(&reports, &open)),
        });
        if matches!(outcome, Outcome::Returned(_)) {
            *last = entry;
        }
        Ok(match outcome {
            Outcome::Returned(_) => Checked::Returned,
            Outcome::Clean | Outcome::Failing => Checked::Accepted,
        })
    }

    /// Says that due pages were not opened, and why; nothing is written.
    fn not_checked(&self, pages: Vec<String>, why: NotChecked) {
        self.ctx.events.send(Event::Checked {
            entry: None,
            check: Arc::new(StopCheck::NotChecked { pages, why }),
        });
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

/// What a check that opened its pages came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// No page showed a finding.
    Clean,
    /// Findings, handed back: the `nth` return.
    Returned(u32),
    /// Findings, shown and not handed back.
    Failing,
}

impl Outcome {
    /// The event's account of it: a line a page, then a line a file its last syntax check left with findings (`open`).
    fn check(self, reports: &[PageReport], open: &[String]) -> StopCheck {
        let lines = reports
            .iter()
            .map(PageReport::line)
            .chain(open.iter().cloned())
            .collect();
        match self {
            Self::Clean => StopCheck::Clean { lines },
            Self::Returned(nth) => StopCheck::Returned { nth, lines },
            Self::Failing => StopCheck::Failing { lines },
        }
    }

    /// The `check` note's text: what was opened and what it showed, in words the model acts on, then the files whose
    /// last syntax check left findings open (`open`).
    fn note(self, reports: &[PageReport], open: &[String]) -> String {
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
}

#[cfg(test)]
mod tests;
