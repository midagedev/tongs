//! Protected paths: the places a write asks about whatever the mode and the rules say (design §7.3).
//!
//! A file tool that writes inside the work folder is let through by mode `edits` and by an allow rule, so a call that
//! changes a file the *next command* reads as instructions is a way past the card: `.git/config` (`core.fsmonitor`
//! names a program `git status` runs), `.git/hooks/*`, the config file of tongs itself (it holds the allow rules) and
//! its state directory (the journals hold the "always" grants and the modes). [`Protected`] names those places once,
//! when the chat starts, and the gate asks about a write or a move that touches one ([`Guard`]), in every mode but
//! `all`.
//!
//! A move touches a place in two ways: its source or destination is at or under the place, or it is above it (the
//! folder that holds the config, moved away, and another folder moved into its place, changes the file the next chat
//! reads). The second way is protected for the places the model could otherwise fill with its own content: the config
//! file, the state directory and the directory a root `.git` leads to. It is not protected for a folder that holds a
//! `.git`: a move changes no file's content, and writing the name `.git` or moving onto it asks, so the model cannot make
//! a `.git` whose content it controls.
//!
//! The comparison is on resolved paths, the way the work folder places a tool's path ([`WorkPath`]): a symlink or a
//! `..` leads to the place it leads to, and a name is compared by the letter-case rule of the volume. It is a limit on
//! what a tool's path says, not a sandbox: a path that was resolved at start (the config file, the state directory)
//! is not resolved again, and a command the person allows can write anywhere they can.

use std::fmt;
use std::io::{self, Read};
use std::path::Path;

use super::glob::{GlobErrorKind, GlobOverride, Match, SubtreeMatch};
use super::plan::Effect;
use crate::workfolder::{Opened, PathFault, WorkFolder, WorkFolderError, WorkPath};

/// The name of the directory git keeps a repository in.
const GIT: &str = ".git";

/// The bytes of a `.git` file read for its `gitdir:` line.
// PIN(2026-12-11): design value; the line is one path and a path is at most a few KiB on any host. [u]
const GITFILE_READ: u64 = 4096;

/// Why a write asks whatever the mode and the rules say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    /// The path has a `.git` component, at any depth (a worktree's or a submodule's `.git` file too), or it is at or
    /// under the directory the root `.git` leads to (a link, or the `gitdir:` line of a `.git` file).
    Git,
    /// The path is the config file of tongs in force, or a move that holds it.
    Config,
    /// The path is the tongs state directory or lies under it, or a move that holds it.
    State,
    /// The path matches a frozen read-only glob (for example an independent verification test suite in the `ExecCritic`
    /// pattern, `arXiv:2609.09133`), or a move that would relocate a directory holding one.
    Frozen,
    /// The path is a repository hooks file (`.tongs/hooks.json`, `.claude/settings*.json`, etc.) or a directory
    /// holding one, so the model cannot edit or swap hooks silently.
    Hooks,
}

impl Guard {
    /// The words a card says, text and not colour: `protected: .git`, `protected: tongs config`,
    /// `protected: tongs state`, `protected: frozen path`, `protected: repository hooks`.
    #[must_use]
    pub const fn words(self) -> &'static str {
        match self {
            Self::Git => "protected: .git",
            Self::Config => "protected: tongs config",
            Self::State => "protected: tongs state",
            Self::Frozen => "protected: frozen path",
            Self::Hooks => "protected: repository hooks",
        }
    }
}

/// Named error returned when a frozen-path glob pattern cannot be compiled (R3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrozenGlobError {
    /// The pattern was empty or contained no path segments.
    Empty {
        /// The pattern as given.
        pattern: String,
    },
    /// The pattern ended with an incomplete backslash escape.
    DanglingEscape {
        /// The pattern as given.
        pattern: String,
    },
    /// A `[...]` character class was never closed.
    UnclosedClass {
        /// The pattern as given.
        pattern: String,
    },
    /// A character class range had its start after its end (for example `[z-a]`).
    InvertedRange {
        /// The pattern as given.
        pattern: String,
    },
    /// Brace expansion exceeded the maximum alternative limit.
    TooManyBraces {
        /// The pattern as given.
        pattern: String,
    },
    /// A closing `}` had no matching `{`.
    UnmatchedClosingBrace {
        /// The pattern as given.
        pattern: String,
    },
    /// An opening `{` was never closed.
    UnclosedBrace {
        /// The pattern as given.
        pattern: String,
    },
}

impl FrozenGlobError {
    fn from_glob(pattern: String, kind: GlobErrorKind) -> Self {
        match kind {
            GlobErrorKind::Empty => Self::Empty { pattern },
            GlobErrorKind::DanglingEscape => Self::DanglingEscape { pattern },
            GlobErrorKind::UnclosedClass => Self::UnclosedClass { pattern },
            GlobErrorKind::InvertedRange => Self::InvertedRange { pattern },
            GlobErrorKind::TooManyBraces => Self::TooManyBraces { pattern },
            GlobErrorKind::UnmatchedClosingBrace => Self::UnmatchedClosingBrace { pattern },
            GlobErrorKind::UnclosedBrace => Self::UnclosedBrace { pattern },
        }
    }

    /// The pattern as given.
    #[must_use]
    pub fn pattern(&self) -> &str {
        match self {
            Self::Empty { pattern }
            | Self::DanglingEscape { pattern }
            | Self::UnclosedClass { pattern }
            | Self::InvertedRange { pattern }
            | Self::TooManyBraces { pattern }
            | Self::UnmatchedClosingBrace { pattern }
            | Self::UnclosedBrace { pattern } => pattern,
        }
    }

    /// Static description of why the pattern was rejected.
    #[must_use]
    pub const fn detail(&self) -> &'static str {
        match self {
            Self::Empty { .. } => GlobErrorKind::Empty.detail(),
            Self::DanglingEscape { .. } => GlobErrorKind::DanglingEscape.detail(),
            Self::UnclosedClass { .. } => GlobErrorKind::UnclosedClass.detail(),
            Self::InvertedRange { .. } => GlobErrorKind::InvertedRange.detail(),
            Self::TooManyBraces { .. } => GlobErrorKind::TooManyBraces.detail(),
            Self::UnmatchedClosingBrace { .. } => GlobErrorKind::UnmatchedClosingBrace.detail(),
            Self::UnclosedBrace { .. } => GlobErrorKind::UnclosedBrace.detail(),
        }
    }
}

impl fmt::Display for FrozenGlobError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "bad_frozen_glob: `{}`: {} — write a valid glob pattern (for example `tests/**`)",
            self.pattern(),
            self.detail()
        )
    }
}

impl std::error::Error for FrozenGlobError {}

/// Whether a path being checked against frozen globs is a file or a directory (R11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PathKind {
    File,
    Dir,
}

impl PathKind {
    const fn is_dir(self) -> bool {
        matches!(self, Self::Dir)
    }
}

/// The protected places of one chat, resolved once when it starts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Protected {
    config: Option<WorkPath>,
    state: Option<WorkPath>,
    /// The directories a root's `.git` leads to when they carry no `.git` name themselves: where a link points, where a
    /// `gitdir:` line points.
    git: Vec<WorkPath>,
    /// Optional frozen-path globs (evaluated in order, last match wins; `!` negates an earlier glob).
    frozen: Vec<GlobOverride>,
}

impl Protected {
    /// Nothing but `.git` by name is protected: the config file and the state directory lie outside the work folder, or
    /// a host has none, and no work folder is read for a `.git` that leads elsewhere.
    #[must_use]
    pub const fn git_only() -> Self {
        Self {
            config: None,
            state: None,
            git: Vec::new(),
            frozen: Vec::new(),
        }
    }

    /// The protected places of a chat in `work`: `.git` everywhere, the directory a root's `.git` leads to when it is a
    /// link or a file with a `gitdir:` line and the directory lies inside the work folder, and `config` (the config file
    /// in force) and `state` (the state directory) when they lie inside the work folder. Each is placed the way a tool's
    /// path is, symlinks followed, so a link or a `..` cannot lead a write to it unseen; a path outside the folder is
    /// nothing to protect (no tool can write it). A `.git` file that has no `gitdir:` line is no repository git uses, and
    /// adds nothing.
    ///
    /// # Errors
    ///
    /// The [`WorkFolderError`] of a path that is inside the folder or might be and cannot be placed (a link loop, an
    /// unreadable parent), and of a `.git` file that exists and cannot be read: the chat must not start with a
    /// protection it could not make.
    pub fn new(
        work: &WorkFolder,
        config: Option<&Path>,
        state: Option<&Path>,
    ) -> Result<Self, WorkFolderError> {
        Ok(Self {
            config: config.map(|path| place(work, path)).transpose()?.flatten(),
            state: state.map(|path| place(work, path)).transpose()?.flatten(),
            git: git_targets(work)?,
            frozen: Vec::new(),
        })
    }

    /// Adds frozen read-only path globs (`ExecCritic` pattern, `arXiv:2609.09133`): any write or move touching a
    /// matching work-folder-relative path is guarded as [`Guard::Frozen`], requiring one-shot approval in every mode
    /// including `all` and under allow rules or hooks. Patterns are evaluated in order with last-match-wins semantics,
    /// so a `!`-prefixed glob can carve out a writable sub-path inside a frozen tree.
    ///
    /// # Errors
    ///
    /// [`FrozenGlobError`] when any pattern is empty or has malformed wildcard, class, or brace syntax.
    pub fn with_frozen_globs<I, S>(mut self, patterns: I) -> Result<Self, FrozenGlobError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        for raw in patterns {
            let text = raw.as_ref();
            let matcher = GlobOverride::parse(text)
                .map_err(|error| FrozenGlobError::from_glob(text.to_owned(), error.kind()))?;
            self.frozen.push(matcher);
        }
        Ok(self)
    }

    /// Whether any frozen-path globs are active.
    #[must_use]
    pub const fn has_frozen(&self) -> bool {
        !self.frozen.is_empty()
    }

    /// The config file in force, when it lies inside the work folder: where it leads, links followed.
    #[must_use]
    pub fn config(&self) -> Option<&WorkPath> {
        self.config.as_ref()
    }

    /// The state directory, when it lies inside the work folder: where it leads, links followed.
    #[must_use]
    pub fn state(&self) -> Option<&WorkPath> {
        self.state.as_ref()
    }

    /// Why `effect` is protected, when it is: a write whose target is a protected place, or a move whose source or
    /// target is one or holds one (a folder above it). Any other effect is nothing to protect.
    #[must_use]
    pub fn guard(&self, effect: &Effect) -> Option<Guard> {
        match effect {
            Effect::Write(path) => self.of(path),
            Effect::Move { from, to } => self.moved(from).or_else(|| self.moved(to)),
            Effect::Read(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        }
    }

    /// Whether `effect` touches a frozen-path glob, independent of other protected places (`.git`, config, state,
    /// repository hooks).
    ///
    /// Checked directly in `ApprovalMode::All` so a path matching both another protected place and a frozen glob (or
    /// moving a directory holding both) can never bypass `--freeze` / `permissions.frozen`.
    #[must_use]
    pub fn is_frozen(&self, effect: &Effect) -> bool {
        match effect {
            Effect::Write(path) => self.matches_frozen_path(path),
            Effect::Move { from, to } => {
                self.matches_frozen_path(from)
                    || self.moves_frozen_subtree(from)
                    || self.matches_frozen_path(to)
                    || self.moves_frozen_subtree(to)
            }
            Effect::Read(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => false,
        }
    }

    /// The places that have a place of their own, each with why it is protected: the config file, the state directory and
    /// the directories a root's `.git` leads to.
    fn places(&self) -> impl Iterator<Item = (Guard, &WorkPath)> {
        let config = self.config.iter().map(|place| (Guard::Config, place));
        let state = self.state.iter().map(|place| (Guard::State, place));
        let git = self.git.iter().map(|place| (Guard::Git, place));
        config.chain(state).chain(git)
    }

    /// Why a write to `path` is protected, when it is: it has a `.git` component, is at or under a protected place, is a
    /// repository hooks file, or matches a frozen-path glob.
    fn of(&self, path: &WorkPath) -> Option<Guard> {
        if path.has_name(GIT) {
            return Some(Guard::Git);
        }
        if let Some(guard) = self
            .places()
            .find(|(_, place)| path.is_at_or_under(place))
            .map(|(guard, _)| guard)
        {
            return Some(guard);
        }
        if is_project_hooks_path(path) {
            return Some(Guard::Hooks);
        }
        self.matches_frozen_path(path).then_some(Guard::Frozen)
    }

    /// Why a move that has `path` at one end is protected, when it is: the write rule ([`Protected::of`]), `path` is
    /// above a place, `path` is a repository hooks folder, or `path` is a directory containing a frozen-path glob
    /// subtree.
    fn moved(&self, path: &WorkPath) -> Option<Guard> {
        self.of(path)
            .or_else(|| {
                self.places()
                    .find(|(_, place)| place.is_at_or_under(path))
                    .map(|(guard, _)| guard)
            })
            .or_else(|| moves_project_hooks_dir(path).then_some(Guard::Hooks))
            .or_else(|| self.moves_frozen_subtree(path).then_some(Guard::Frozen))
    }

    /// Whether `rel` matches the active frozen globs (last match wins).
    fn matches_frozen_rel(&self, rel: &str, kind: PathKind) -> bool {
        if self.frozen.is_empty() || rel.is_empty() {
            return false;
        }
        let mut frozen = false;
        for matcher in &self.frozen {
            match matcher.matched_rel(rel, kind.is_dir()) {
                Match::Whitelist => frozen = true,
                Match::Ignore => frozen = false,
                Match::None => {}
            }
        }
        frozen
    }

    /// Whether `path`'s root-relative POSIX path is matched by the frozen globs.
    fn matches_frozen_path(&self, path: &WorkPath) -> bool {
        if self.frozen.is_empty() {
            return false;
        }
        let rel = path.below().join("/");
        self.matches_frozen_rel(&rel, PathKind::File)
    }

    /// Whether moving a directory at `path` could relocate or overwrite any frozen descendant (including wildcard-
    /// prefixed globs such as `**/*_test.rs` or `crates/*/tests/**`, while respecting full-subtree `!dir/**` carve-
    /// outs).
    fn moves_frozen_subtree(&self, path: &WorkPath) -> bool {
        if self.frozen.is_empty() {
            return false;
        }
        let rel = path.below().join("/");
        if !rel.is_empty() && self.matches_frozen_rel(&rel, PathKind::Dir) {
            return true;
        }
        let mut may_contain_frozen = false;
        for matcher in &self.frozen {
            match matcher.subtree_effect(&rel) {
                SubtreeMatch::MayMatch => may_contain_frozen = true,
                SubtreeMatch::UnmatchesAll => may_contain_frozen = false,
                SubtreeMatch::None => {}
            }
        }
        may_contain_frozen
    }
}

/// Places `path` the way a tool's path is placed: `None` when it lies outside every root (no file tool reaches it).
fn place(work: &WorkFolder, path: &Path) -> Result<Option<WorkPath>, WorkFolderError> {
    // A path that is not text is not placed by a lossy copy of it: that would protect another place.
    let Some(text) = path.to_str() else {
        return Err(WorkFolderError::BadPath {
            requested: path.to_string_lossy().into_owned(),
            fault: PathFault::NotUtf8,
        });
    };
    match work.resolve(text) {
        Ok(placed) => Ok(Some(placed)),
        // Outside every root: no file tool reaches it.
        Err(WorkFolderError::Outside { .. } | WorkFolderError::NotGranted) => Ok(None),
        Err(error) => Err(error),
    }
}

/// The directories the root `.git` of each granted root leads to that carry no `.git` name: where it is a link, and where
/// it is a file whose `gitdir:` line names one. A `.git` below a root is not followed (the walk would read the whole
/// folder); a `.git` that is a directory is named already.
fn git_targets(work: &WorkFolder) -> Result<Vec<WorkPath>, WorkFolderError> {
    let mut found = Vec::new();
    for root in work.roots() {
        let Some(dot_git) = place(work, Path::new(&format!("{root}/{GIT}")))? else {
            continue;
        };
        if !dot_git.has_name(GIT) {
            found.push(dot_git.clone());
        }
        if let Some(line) = gitdir_line(&dot_git)? {
            // A relative line starts in the folder that holds the file; an absolute one replaces the path.
            let named = dot_git.as_path().with_file_name(line);
            if let Some(placed) = place(work, &named)?
                && !placed.has_name(GIT)
            {
                found.push(placed);
            }
        }
    }
    Ok(found)
}

/// The path after `gitdir:` on the first line of `file`, when it is a regular file that has one.
fn gitdir_line(file: &WorkPath) -> Result<Option<String>, WorkFolderError> {
    let unreadable = |error: &io::Error| WorkFolderError::Unreadable {
        at: file.shown().to_owned(),
        kind: error.kind(),
    };
    // Opened below its root with no link followed, and what is read is the file that was opened. A link that appeared since
    // the place was resolved is an unreadable gitfile, never a quiet `None`: the guard fails closed.
    let open = match file.open_file() {
        Ok(Opened::File { file, .. }) => file,
        // A folder, a pipe, a socket or a device is no gitfile (and is not read: a pipe would wait for a writer).
        Ok(Opened::Dir | Opened::Special(_)) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(&error)),
    };
    let mut text = String::new();
    match open.take(GITFILE_READ).read_to_string(&mut text) {
        Ok(_) => {}
        // Not text: no gitfile.
        Err(error) if error.kind() == io::ErrorKind::InvalidData => return Ok(None),
        Err(error) => return Err(unreadable(&error)),
    }
    Ok(text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_owned))
}

/// Whether `path` targets a repository hooks file that tongs reads or warns on (`.tongs/hooks*`,
/// `.claude/settings.json`, `.claude/settings.local.json`, `.claude/hooks*`, `.agents/hooks*`), compared
/// case-insensitively on ASCII so case-insensitive filesystems cannot slip past the guard.
fn is_project_hooks_path(path: &WorkPath) -> bool {
    let parts = path.below();
    let Some((first, rest)) = parts.split_first() else {
        return false;
    };
    let Some(second) = rest.first() else {
        return false;
    };
    if first.eq_ignore_ascii_case(".tongs") || first.eq_ignore_ascii_case(".agents") {
        return second.eq_ignore_ascii_case("hooks.json") || second.eq_ignore_ascii_case("hooks");
    }
    if first.eq_ignore_ascii_case(".claude") {
        return second.eq_ignore_ascii_case("settings.json")
            || second.eq_ignore_ascii_case("settings.local.json")
            || second.eq_ignore_ascii_case("hooks.json")
            || second.eq_ignore_ascii_case("hooks");
    }
    false
}

/// Whether moving `path` would relocate or replace a root directory that holds repository hooks (`.tongs`, `.claude`,
/// `.agents`).
fn moves_project_hooks_dir(path: &WorkPath) -> bool {
    matches!(
        path.below(),
        [only]
            if only.eq_ignore_ascii_case(".tongs")
                || only.eq_ignore_ascii_case(".claude")
                || only.eq_ignore_ascii_case(".agents")
    )
}

#[cfg(test)]
mod tests;
