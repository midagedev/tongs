use std::io::{self, Read as _};
use std::path::Path;
use std::sync::Arc;

use crate::tools::error::ToolError;
use crate::tools::glob::{Gitignore, Match};
use crate::tools::support::Stop;
use crate::workfolder::beneath::{self, Dir};
use crate::workfolder::{Opened, Special, WorkPath};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Dir,
    File(Size),
    Link,
    Special(Special),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Size {
    Bytes(u64),
    Unread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Budget {
    pub(super) entries: usize,
    pub(super) set_aside: usize,
}

impl Budget {
    pub(super) const UNBOUNDED: Self = Self {
        entries: usize::MAX,
        set_aside: usize::MAX,
    };
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Cut {
    #[default]
    Whole,
    AtEntries,
    AtSetAside,
}

pub(super) struct Found {
    pub(super) rel: String,
    pub(super) kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Flow {
    Continue,
    Stop,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Unreadable {
    #[default]
    Fail,
    Skip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Left {
    pub(super) ignored: usize,
    pub(super) not_utf8: usize,
    pub(super) unreadable: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Sizes {
    #[default]
    Read,
    Skip,
}

pub(super) struct Walker<'a> {
    stop: &'a Stop,
    ignores: Vec<Gitignore>,
    unreadable: Unreadable,
    sizes: Sizes,
    budget: Budget,
    visited: usize,
    queued: usize,
    pub(super) left: Left,
    pub(super) cut: Cut,
}

impl<'a> Walker<'a> {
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

    pub(super) fn skipping_unreadable(mut self) -> Self {
        self.unreadable = Unreadable::Skip;
        self
    }

    pub(super) fn without_sizes(mut self) -> Self {
        self.sizes = Sizes::Skip;
        self
    }

    pub(super) fn bounded(mut self, budget: Budget) -> Self {
        self.budget = budget;
        self
    }

    pub(super) fn walk(
        &mut self,
        dir: &Arc<Dir>,
        depth: usize,
        visit: &mut dyn FnMut(Found) -> Flow,
    ) -> Result<Flow, ToolError> {
        self.walk_in(dir, depth, &mut |_, _, found| visit(found))
    }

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
            if let Some(child_rel) = child_rel {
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

    fn set_aside_is_over(&mut self) -> bool {
        let over = self.left.ignored.saturating_add(self.left.not_utf8) > self.budget.set_aside;
        if over {
            self.cut = Cut::AtSetAside;
        }
        over
    }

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

fn load_ignore(dir: &Dir) -> Option<Gitignore> {
    let mut combined = String::new();
    for name in [".gitignore", ".tongsignore"] {
        // WHY: missing, symlinked, or non-regular ignore files are skipped as git skips them.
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
