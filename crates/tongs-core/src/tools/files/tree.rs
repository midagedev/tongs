//! The directory walk `list` and `grep` share (R26): names in byte order, `.git` never entered, `.gitignore` rules
//! honoured, symbolic links reported and never followed, and a count of everything left out so the result can say so.
//!
//! Not following links is the work-folder limit's part of the walk: a directory link inside the folder may lead outside
//! it, and the arguments' resolution does not cover what a walk finds below them.
//!
//! # A bounded walk
//!
//! A walk given a [`Budget`] bounds its work, not only the entries it hands to its caller. The names of one directory
//! are read until the walk has as many as it may still visit plus one (a directory with millions of names is not read
//! whole: the names kept are the first the operating system returned, not the first by name, and the walk is cut); names
//! that are set aside (hidden by `.gitignore`, or not UTF-8) are counted against a bound of their own, so a directory of
//! millions of ignored names cannot make the walk unbounded either; and the stop flag is read at every name. Names read
//! and not yet visited count against the entries bound too, so the walk holds at most one more name than it may visit.

use std::io::{self, Read as _};
use std::path::Path;
use std::sync::Arc;

use crate::tools::error::ToolError;
use crate::tools::glob::{Gitignore, Match};
use crate::tools::support::Stop;
use crate::workfolder::beneath::{self, Dir};
use crate::workfolder::{Opened, Special, WorkPath};

/// What the walk found at one name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// A directory.
    Dir,
    /// A file, with its size where the walk reads it.
    File(Size),
    /// A symbolic link, not followed.
    Link,
    /// A named pipe, a socket or a device: never opened, so never read, and not a file of the folder.
    Special(Special),
}

/// A file's size as far as the walk was asked to read it: reading it is one `lstat` a name, which a caller that only
/// wants the names ([`Walker::without_sizes`]) does not pay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Size {
    /// The file is this many bytes.
    Bytes(u64),
    /// The walk was not asked for sizes.
    Unread,
}

/// How much work a walk may do ([`Walker::bounded`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Budget {
    /// The most entries the walk hands to its caller; the entry after them ends it ([`Cut::AtEntries`]).
    pub(super) entries: usize,
    /// The most names it sets aside (hidden by `.gitignore`, or not UTF-8); one more ends it ([`Cut::AtSetAside`]).
    pub(super) set_aside: usize,
}

impl Budget {
    /// No bound: `list` and `grep` answer for the whole tree.
    pub(super) const UNBOUNDED: Self = Self {
        entries: usize::MAX,
        set_aside: usize::MAX,
    };
}

/// Whether a bounded walk stopped short, and at which bound.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Cut {
    /// The walk was not stopped by its budget.
    #[default]
    Whole,
    /// The walk met an entry past [`Budget::entries`].
    AtEntries,
    /// The walk set aside more than [`Budget::set_aside`] names.
    AtSetAside,
}

/// One entry: its path below the walk's start (`/`-separated) and what it is.
pub(super) struct Found {
    pub(super) rel: String,
    pub(super) kind: Kind,
}

/// Whether the walk goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flow {
    Continue,
    Stop,
}

/// What the walk does when a folder below its start cannot be read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Unreadable {
    /// The walk ends with the error: a tool that answers for the whole tree cannot answer for part of it.
    #[default]
    Fail,
    /// The folder is counted in [`Left::unreadable`] and the walk goes on. The start folder always fails the walk.
    Skip,
}

/// What the walk left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Left {
    /// Names `.gitignore` rules hide.
    pub(super) ignored: usize,
    /// Names that are not valid UTF-8.
    pub(super) not_utf8: usize,
    /// Folders below the start that could not be read ([`Unreadable::Skip`] only).
    pub(super) unreadable: usize,
}

/// Whether the walk reads each file's size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sizes {
    /// One `lstat` a file: [`Size::Bytes`].
    #[default]
    Read,
    /// The directory entry's own file type answers, and the size is [`Size::Unread`].
    Skip,
}

/// A walk over one directory tree.
pub(super) struct Walker<'a> {
    stop: &'a Stop,
    ignores: Vec<Gitignore>,
    unreadable: Unreadable,
    sizes: Sizes,
    budget: Budget,
    /// The entries handed to the caller so far.
    visited: usize,
    /// The names read from the directories being walked and not yet handed on.
    queued: usize,
    /// What was left out so far.
    pub(super) left: Left,
    /// Whether the budget ended the walk, and at which bound.
    pub(super) cut: Cut,
}

impl<'a> Walker<'a> {
    /// A walk of `start`. The `.gitignore` files from the granted root down to `start` apply to everything below it;
    /// none above the root is read. Each is read from the directory held open, so a name swapped for a link is not read.
    pub(super) fn new(start: &WorkPath, stop: &'a Stop) -> Self {
        let mut ignores = Vec::new();
        if let Ok(mut dir) = start.root_dir() {
            ignores.extend(load_ignore(&dir));
            for name in start.below() {
                let Ok(next) = dir.dir(&[name.as_str()]) else {
                    break;
                };
                dir = next;
                ignores.extend(load_ignore(&dir));
            }
        }
        Self {
            stop,
            ignores,
            unreadable: Unreadable::Fail,
            sizes: Sizes::Read,
            budget: Budget::UNBOUNDED,
            visited: 0,
            queued: 0,
            left: Left::default(),
            cut: Cut::Whole,
        }
    }

    /// The same walk, going on past a folder below its start that cannot be read.
    pub(super) fn skipping_unreadable(mut self) -> Self {
        self.unreadable = Unreadable::Skip;
        self
    }

    /// The same walk, reading no file's size: no `lstat` a name where the directory entry's file type answers.
    pub(super) fn without_sizes(mut self) -> Self {
        self.sizes = Sizes::Skip;
        self
    }

    /// The same walk, bounded by `budget` ([`Cut`] says whether it ended the walk).
    pub(super) fn bounded(mut self, budget: Budget) -> Self {
        self.budget = budget;
        self
    }

    /// Visits the entries below `dir` in order, descending `depth` levels (1 is `dir`'s own entries), calling `visit`
    /// for each. A directory is visited before what it holds.
    pub(super) fn walk(
        &mut self,
        dir: &Arc<Dir>,
        depth: usize,
        visit: &mut dyn FnMut(Found) -> Flow,
    ) -> Result<Flow, ToolError> {
        self.walk_in(dir, depth, &mut |_, _, found| visit(found))
    }

    /// Visits the entries below `dir` in order, handing each entry's held parent directory and own file name to
    /// `visit` so a caller can open files directly from the parent descriptor without re-walking from the root.
    pub(super) fn walk_in(
        &mut self,
        dir: &Arc<Dir>,
        depth: usize,
        visit: &mut dyn FnMut(&Arc<Dir>, &str, Found) -> Flow,
    ) -> Result<Flow, ToolError> {
        self.descend(dir, "", depth, visit)
    }

    fn descend(
        &mut self,
        dir: &Arc<Dir>,
        prefix: &str,
        depth: usize,
        visit: &mut dyn FnMut(&Arc<Dir>, &str, Found) -> Flow,
    ) -> Result<Flow, ToolError> {
        self.stop.check()?;
        let mut entries = match self.read_sorted(dir) {
            Ok(entries) => entries,
            Err(_unreadable) if self.unreadable == Unreadable::Skip && !prefix.is_empty() => {
                self.left.unreadable += 1;
                return Ok(Flow::Continue);
            }
            Err(error) => return Err(error),
        };
        self.queued = self.queued.saturating_add(entries.len());
        crate::sort::by(&mut entries, |left, right| left.0.cmp(&right.0));
        for (name, kind) in entries {
            self.queued = self.queued.saturating_sub(1);
            if self.visited >= self.budget.entries {
                self.cut = Cut::AtEntries;
                return Ok(Flow::Stop);
            }
            self.visited += 1;
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let will_descend = kind == Kind::Dir && depth > 1 && self.cut == Cut::Whole;
            let child_rel = if will_descend {
                Some(rel.clone())
            } else {
                None
            };
            if visit(dir, &name, Found { rel, kind }) == Flow::Stop {
                return Ok(Flow::Stop);
            }
            // A walk the set-aside bound ended hands on the names it had read and goes no deeper.
            if let Some(child_rel) = child_rel {
                // Held open below this directory with no link followed: a folder swapped for a link since it was
                // listed is not entered.
                let child = match dir.dir(&[name.as_str()]) {
                    Ok(child) => Arc::new(child),
                    Err(_unreadable) if self.unreadable == Unreadable::Skip => {
                        self.left.unreadable += 1;
                        continue;
                    }
                    Err(error) => return Err(io_failed(&dir.path().join(&name), &error)),
                };
                let pushed = load_ignore(&child);
                let has_rules = pushed.is_some();
                self.ignores.extend(pushed);
                let flow = self.descend(&child, &child_rel, depth - 1, visit);
                if has_rules {
                    self.ignores.pop();
                }
                if flow? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
        }
        Ok(match self.cut {
            Cut::Whole => Flow::Continue,
            Cut::AtEntries | Cut::AtSetAside => Flow::Stop,
        })
    }

    /// The names in `dir` with their kinds, `.git` left out, names `.gitignore` hides and non-UTF-8 names counted and
    /// left out. Reading stops once the walk has as many names as it may still visit plus one, or has set aside more
    /// names than its budget allows ([`Cut::AtSetAside`]); the stop flag is read at every name.
    fn read_sorted(&mut self, dir: &Dir) -> Result<Vec<(String, Kind)>, ToolError> {
        let room = self
            .budget
            .entries
            .saturating_sub(self.visited.saturating_add(self.queued));
        let mut found = Vec::new();
        for entry in dir
            .entries()
            .map_err(|error| io_failed(dir.path(), &error))?
        {
            self.stop.check()?;
            let entry = entry.map_err(|error| io_failed(dir.path(), &error))?;
            let Some(name) = entry.name.to_str().map(str::to_owned) else {
                self.left.not_utf8 += 1;
                if self.set_aside_is_over() {
                    break;
                }
                continue;
            };
            if name == ".git" {
                continue;
            }
            let is_dir = entry.kind == beneath::Kind::Dir;
            if !self.ignores.is_empty() && self.is_ignored(&dir.path().join(&name), is_dir) {
                self.left.ignored += 1;
                if self.set_aside_is_over() {
                    break;
                }
                continue;
            }
            let kind = if let beneath::Kind::Special(special) = entry.kind {
                Kind::Special(special)
            } else if entry.kind == beneath::Kind::Link {
                Kind::Link
            } else if is_dir {
                Kind::Dir
            } else {
                match self.sizes {
                    Sizes::Read => Kind::File(Size::Bytes(
                        dir.stat(&name)
                            .map_err(|error| io_failed(dir.path(), &error))?
                            .len,
                    )),
                    Sizes::Skip => Kind::File(Size::Unread),
                }
            };
            found.push((name, kind));
            if found.len() > room {
                break;
            }
        }
        Ok(found)
    }

    /// Whether the names set aside so far are more than the budget allows; if so the walk is cut at that bound.
    fn set_aside_is_over(&mut self) -> bool {
        let over = self.left.ignored.saturating_add(self.left.not_utf8) > self.budget.set_aside;
        if over {
            self.cut = Cut::AtSetAside;
        }
        over
    }

    /// Whether the nearest `.gitignore` that has an opinion hides `path`: a deeper file overrides a shallower one.
    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        for rules in self.ignores.iter().rev() {
            match rules.matched(path, is_dir) {
                Match::Ignore => return true,
                Match::Whitelist => return false,
                Match::None => {}
            }
        }
        false
    }
}

/// The error for a directory that could not be read, named by its last name.
fn io_failed(at: &Path, error: &io::Error) -> ToolError {
    ToolError::Io {
        op: "list",
        path: at.file_name().map_or_else(
            || ".".to_owned(),
            |name| name.to_string_lossy().into_owned(),
        ),
        kind: error.kind(),
    }
}

/// The rules of `dir`'s own `.gitignore` and `.tongsignore`, if it has either. Each file is opened below `dir` with no
/// link followed (git itself no longer reads an ignore file that is a link); a file that cannot be read, and a
/// malformed line in one, are skipped as git skips them. `.tongsignore` rules are appended after `.gitignore` so
/// tongs-specific hides and `!` negations win at the same directory depth.
pub(crate) fn load_ignore(dir: &Dir) -> Option<Gitignore> {
    let mut combined = String::new();
    for name in [".gitignore", ".tongsignore"] {
        // R4 reason: missing, symlinked, or non-regular ignore files are skipped as git skips them.
        let Ok(Opened::File { mut file, .. }) = dir.open(&[name]) else {
            continue;
        };
        let mut text = String::new();
        if file.read_to_string(&mut text).is_ok() && !text.is_empty() {
            if !combined.is_empty() && !combined.ends_with('\n') {
                combined.push('\n');
            }
            combined.push_str(&text);
        }
    }
    if combined.is_empty() {
        return None;
    }
    Some(Gitignore::parse(dir.path().to_path_buf(), &combined))
}

#[cfg(test)]
mod tests;
