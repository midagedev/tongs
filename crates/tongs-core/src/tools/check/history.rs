//! What a session remembers between checks: per file, the findings the last check left open, so that the next one tells
//! a new finding from an old one; and per program, that it is not on this machine. The state is a value the context
//! holds ([`Session`]), changed by one pure transition ([`advance`]) that has its own tests.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use super::finding::{Finding, Findings};
use super::scan::Scanned;

// PIN(2026-12-12): design value: a session remembers the open findings of at most this many files. A file with none
// open is not held at all, so the bound is reached only by a session that leaves findings in 256 different files; the
// one that was checked longest ago is forgotten first.
/// The most files whose open findings a session holds.
pub(crate) const FILES: usize = 256;

// PIN(2026-12-12): design value of the result's second line: the findings that stood the same for this many checks in a
// row are said to remain. Two means one edit that changed nothing; three is the first time the model has tried and the
// same words came back.
/// How many checks in a row leave the same findings before the note says so.
pub(crate) const HELD: u32 = 3;

/// What one check concluded about a file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// Nothing is wrong, as far as the check can say.
    Clean,
    /// These are wrong.
    Found(Findings),
    /// The check cannot say (a construct it does not read surely, a verdict that depends on how the file is loaded).
    Unsure,
}

impl Verdict {
    /// The built-in scan's result as a verdict, for the file `text`.
    pub(crate) fn of_scan(scanned: Scanned, text: &str) -> Self {
        match scanned {
            Scanned::Clean => Self::Clean,
            Scanned::Unsure => Self::Unsure,
            Scanned::Found(problems) => {
                Findings::of(problems, text).map_or(Self::Clean, Self::Found)
            }
        }
    }
}

/// The findings a file has open after a check, and for how many checks they have been the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Open {
    findings: Findings,
    /// Checks in a row, this one included, whose findings were these.
    held: u32,
    /// When it was last checked: the session's count of checks.
    seen: u64,
}

/// What a check says to the model about a file, before it is put in words ([`super::note`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reported {
    /// Nothing to say: the check found nothing before or now, or could not tell and the file keeps what it had.
    Quiet,
    /// The file has no findings now; `was` is how many it had open at the check before, when it had any.
    Clean { was: Option<usize> },
    /// The file has findings.
    Open {
        /// The ones the check before did not have, in the order found.
        new: Vec<Finding>,
        /// How many are open in all, the new ones included.
        open: usize,
        /// For how many checks in a row they have been the same (1 when they just changed).
        held: u32,
    },
}

/// The transition: what the check before left (`prev`), what this check concluded, and when (`tick`), give what the
/// file holds now and what is said.
pub(crate) fn advance(
    prev: Option<&Open>,
    verdict: &Verdict,
    tick: u64,
) -> (Option<Open>, Reported) {
    match verdict {
        Verdict::Unsure => (prev.cloned(), Reported::Quiet),
        Verdict::Clean => (
            None,
            prev.map_or(Reported::Clean { was: None }, |open| Reported::Clean {
                was: Some(open.findings.len()),
            }),
        ),
        Verdict::Found(now) => {
            let before = prev.map_or(&[][..], |open| open.findings.as_slice());
            let new: Vec<Finding> = now
                .as_slice()
                .iter()
                .filter(|finding| !before.iter().any(|old| old.same_as(finding)))
                .cloned()
                .collect();
            let same = prev.is_some_and(|open| same_findings(&open.findings, now));
            let held = match prev {
                Some(open) if same => open.held.saturating_add(1),
                Some(_) | None => 1,
            };
            let open = now.len();
            (
                Some(Open {
                    findings: now.clone(),
                    held,
                    seen: tick,
                }),
                Reported::Open { new, open, held },
            )
        }
    }
}

/// Whether two sets of findings are the same ones, each by [`Finding::same_as`].
fn same_findings(left: &Findings, right: &Findings) -> bool {
    left.len() == right.len()
        && left
            .as_slice()
            .iter()
            .all(|one| right.as_slice().iter().any(|other| one.same_as(other)))
        && right
            .as_slice()
            .iter()
            .all(|one| left.as_slice().iter().any(|other| one.same_as(other)))
}

/// A session's memory of its checks.
#[derive(Debug, Default)]
pub(crate) struct History {
    /// The findings still open of each file checked, by the file's shown path; held to [`FILES`] files.
    pub(super) open: BTreeMap<String, Open>,
    absent: BTreeSet<String>,
    ticks: u64,
    extracts: u64,
}

impl History {
    /// Settles a check of `file`: what it says, and what the session now holds.
    pub(crate) fn settle(&mut self, file: &str, verdict: &Verdict) -> Reported {
        self.ticks += 1;
        let (next, reported) = advance(self.open.get(file), verdict, self.ticks);
        match next {
            Some(open) => {
                self.open.insert(file.to_owned(), open);
            }
            None => {
                self.open.remove(file);
            }
        }
        while self.open.len() > FILES {
            let oldest = self
                .open
                .iter()
                .min_by_key(|(_, open)| open.seen)
                .map(|(name, _)| name.clone());
            match oldest {
                Some(name) => {
                    self.open.remove(&name);
                }
                None => break,
            }
        }
        reported
    }

    /// Whether `program` was found not to be on this machine.
    pub(crate) fn is_absent(&self, program: &str) -> bool {
        self.absent.contains(program)
    }

    /// Notes that `program` is not on this machine: it is not started again this session.
    pub(crate) fn mark_absent(&mut self, program: &str) {
        self.absent.insert(program.to_owned());
    }

    /// A number no other extract of this session has: the name of a script written out for a parser.
    pub(crate) fn next_extract(&mut self) -> u64 {
        self.extracts += 1;
        self.extracts
    }
}

/// The history a context holds, shared by every call of the session. A lock is held only while the history is read or
/// changed, never across an await.
#[derive(Debug, Default)]
pub(crate) struct Session(Mutex<History>);

impl Session {
    /// Runs `f` on the history.
    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut History) -> T) -> T {
        let mut history = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut history)
    }
}
