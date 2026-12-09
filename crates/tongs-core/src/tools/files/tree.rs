//! The directory walk `list` and `grep` share (R26): names in byte order, `.git` never entered, `.gitignore` rules
//! honoured, symbolic links reported and never followed, and a count of everything left out so the result can say so.
//!
//! Not following links is the work-folder limit's part of the walk: a directory link inside the folder may lead outside
//! it, and the arguments' resolution does not cover what a walk finds below them.

use std::fs;
use std::path::{Path, PathBuf};

use ignore::Match;
use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::tools::error::ToolError;
use crate::tools::support::Stop;
use crate::workfolder::WorkPath;

/// What the walk found at one name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    /// A directory.
    Dir,
    /// A regular file of this many bytes.
    File(u64),
    /// A symbolic link, not followed.
    Link,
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

/// What the walk left out.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Left {
    /// Names `.gitignore` rules hide.
    pub(super) ignored: usize,
    /// Names that are not valid UTF-8.
    pub(super) not_utf8: usize,
}

/// A walk over one directory tree.
pub(super) struct Walker<'a> {
    stop: &'a Stop,
    ignores: Vec<Gitignore>,
    /// What was left out so far.
    pub(super) left: Left,
}

impl<'a> Walker<'a> {
    /// A walk of `start`. The `.gitignore` files from the granted root down to `start` apply to everything below it;
    /// none above the root is read.
    pub(super) fn new(start: &WorkPath, stop: &'a Stop) -> Self {
        let mut dir = PathBuf::from(start.root_path());
        let mut ignores: Vec<Gitignore> = load_ignore(&dir).into_iter().collect();
        for name in start.below() {
            dir.push(name);
            ignores.extend(load_ignore(&dir));
        }
        Self {
            stop,
            ignores,
            left: Left::default(),
        }
    }

    /// Visits the entries below `dir` in order, descending `depth` levels (1 is `dir`'s own entries), calling `visit`
    /// for each. A directory is visited before what it holds.
    pub(super) fn walk(
        &mut self,
        dir: &Path,
        depth: usize,
        visit: &mut dyn FnMut(Found) -> Flow,
    ) -> Result<Flow, ToolError> {
        self.descend(dir, "", depth, visit)
    }

    fn descend(
        &mut self,
        dir: &Path,
        prefix: &str,
        depth: usize,
        visit: &mut dyn FnMut(Found) -> Flow,
    ) -> Result<Flow, ToolError> {
        self.stop.check()?;
        let mut entries = self.read_sorted(dir)?;
        entries.sort_by(|left, right| left.0.cmp(&right.0));
        for (name, kind) in entries {
            let path = dir.join(&name);
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            if self.is_ignored(&path, kind == Kind::Dir) {
                self.left.ignored += 1;
                continue;
            }
            if visit(Found {
                rel: rel.clone(),
                kind,
            }) == Flow::Stop
            {
                return Ok(Flow::Stop);
            }
            if kind == Kind::Dir && depth > 1 {
                let pushed = load_ignore(&path);
                let has_rules = pushed.is_some();
                self.ignores.extend(pushed);
                let flow = self.descend(&path, &rel, depth - 1, visit);
                if has_rules {
                    self.ignores.pop();
                }
                if flow? == Flow::Stop {
                    return Ok(Flow::Stop);
                }
            }
        }
        Ok(Flow::Continue)
    }

    /// The names in `dir` with their kinds, `.git` left out and non-UTF-8 names counted.
    fn read_sorted(&mut self, dir: &Path) -> Result<Vec<(String, Kind)>, ToolError> {
        let io_failed = |error: &std::io::Error| ToolError::Io {
            op: "list",
            path: dir.file_name().map_or_else(
                || ".".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            ),
            kind: error.kind(),
        };
        let mut found = Vec::new();
        for entry in fs::read_dir(dir).map_err(|error| io_failed(&error))? {
            let entry = entry.map_err(|error| io_failed(&error))?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                self.left.not_utf8 += 1;
                continue;
            };
            if name == ".git" {
                continue;
            }
            let kind_of = entry.file_type().map_err(|error| io_failed(&error))?;
            let kind = if kind_of.is_symlink() {
                Kind::Link
            } else if kind_of.is_dir() {
                Kind::Dir
            } else {
                Kind::File(entry.metadata().map_err(|error| io_failed(&error))?.len())
            };
            found.push((name, kind));
        }
        Ok(found)
    }

    /// Whether the nearest `.gitignore` that has an opinion hides `path`: a deeper file overrides a shallower one.
    fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        for rules in self.ignores.iter().rev() {
            match rules.matched(path, is_dir) {
                Match::Ignore(_) => return true,
                Match::Whitelist(_) => return false,
                Match::None => {}
            }
        }
        false
    }
}

/// The rules of `dir`'s own `.gitignore`, if it has a usable one. A file that cannot be read, and a malformed line in
/// one, are skipped as git skips them.
fn load_ignore(dir: &Path) -> Option<Gitignore> {
    let file = dir.join(".gitignore");
    if !file.is_file() {
        return None;
    }
    let mut builder = GitignoreBuilder::new(dir);
    // `add` returns the first malformed line as an error and keeps the rest of the file's rules.
    builder.add(&file);
    builder.build().ok()
}
