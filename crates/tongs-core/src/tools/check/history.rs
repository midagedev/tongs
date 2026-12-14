use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use super::finding::{Finding, Findings};
use super::scan::Scanned;

// PIN(2026-12-12): design value: a session remembers the open findings of at most this many files. A file with none
// open is not held at all, so the bound is reached only by a session that leaves findings in 256 different files; the
// one that was checked longest ago is forgotten first.
pub(crate) const FILES: usize = 256;

// PIN(2026-12-12): design value of the result's second line: the findings that stood the same for this many checks in a
// row are said to remain. Two means one edit that changed nothing; three is the first time the model has tried and the
// same words came back.
pub(crate) const HELD: u32 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Verdict {
    Clean,
    Found(Findings),
    Unsure,
}

impl Verdict {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Open {
    findings: Findings,
    held: u32,
    seen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reported {
    Quiet,
    Clean {
        was: Option<usize>,
    },
    Open {
        new: Vec<Finding>,
        open: usize,
        held: u32,
    },
}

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

#[derive(Debug, Default)]
pub(crate) struct History {
    pub(super) open: BTreeMap<String, Open>,
    absent: BTreeSet<String>,
    ticks: u64,
    extracts: u64,
}

impl History {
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

    pub(crate) fn is_absent(&self, program: &str) -> bool {
        self.absent.contains(program)
    }

    pub(crate) fn mark_absent(&mut self, program: &str) {
        self.absent.insert(program.to_owned());
    }

    pub(crate) fn next_extract(&mut self) -> u64 {
        self.extracts += 1;
        self.extracts
    }
}

#[derive(Debug, Default)]
pub(crate) struct Session(Mutex<History>);

impl Session {
    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut History) -> T) -> T {
        let mut history = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut history)
    }
}
