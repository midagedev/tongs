mod watch;

use std::fmt;
use std::io::{self, Read};
use std::path::Path;
use std::sync::Arc;
pub use watch::{
    FROZEN_ERROR_NAME, FROZEN_MAX_BYTES, FROZEN_MAX_FILES, FROZEN_RESTORE_FAILED_NAME,
    FrozenBounds, FrozenMode, FrozenRestoreError, FrozenWatchError,
};
pub(crate) use watch::{FrozenVerdict, FrozenViolation, FrozenWatch};

use super::glob::{GlobErrorKind, GlobOverride, Match, SubtreeMatch};
use super::plan::Effect;
use crate::workfolder::{Opened, PathFault, WorkFolder, WorkFolderError, WorkPath};

const GIT: &str = ".git";

// PIN(2026-12-11): design value; the line is one path and a path is at most a few KiB on any host. [u]
const GITFILE_READ: u64 = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Guard {
    Git,
    Config,
    State,
    Frozen,
    Hooks,
}

impl Guard {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrozenGlobError {
    Empty { pattern: String },
    DanglingEscape { pattern: String },
    UnclosedClass { pattern: String },
    InvertedRange { pattern: String },
    TooManyBraces { pattern: String },
    UnmatchedClosingBrace { pattern: String },
    UnclosedBrace { pattern: String },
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

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FrozenRules(Arc<[GlobOverride]>);

impl FrozenRules {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn as_slice(&self) -> &[GlobOverride] {
        &self.0
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Protected {
    config: Option<WorkPath>,
    state: Option<WorkPath>,
    away: Vec<(Guard, WorkPath)>,
    git: Vec<WorkPath>,
    frozen: Vec<GlobOverride>,
}

impl Protected {
    #[must_use]
    pub const fn git_only() -> Self {
        Self {
            config: None,
            state: None,
            away: Vec::new(),
            git: Vec::new(),
            frozen: Vec::new(),
        }
    }

    pub fn new(
        work: &WorkFolder,
        config: Option<&Path>,
        state: Option<&Path>,
    ) -> Result<Self, WorkFolderError> {
        let placed = |path: Option<&Path>| -> Result<Option<WorkPath>, WorkFolderError> {
            Ok(path.map(|path| place(work, path)).transpose()?.flatten())
        };
        let (config_place, state_place) = (placed(config)?, placed(state)?);
        // WHY: a place outside the work folder can still be in the shared temp folder, where the file tools may write.
        let away = [
            (Guard::Config, config, &config_place),
            (Guard::State, state, &state_place),
        ]
        .into_iter()
        .filter(|(_, _, held)| held.is_none())
        .filter_map(|(guard, path, _)| Some((guard, placed_alone(path?)?)))
        .collect();
        Ok(Self {
            config: config_place,
            state: state_place,
            away,
            git: git_targets(work)?,
            frozen: Vec::new(),
        })
    }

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

    #[must_use]
    pub const fn has_frozen(&self) -> bool {
        !self.frozen.is_empty()
    }

    #[must_use]
    pub fn frozen_rules(&self) -> FrozenRules {
        FrozenRules(Arc::from(self.frozen.as_slice()))
    }
    #[must_use]
    pub fn config(&self) -> Option<&WorkPath> {
        self.config.as_ref()
    }

    #[must_use]
    pub fn state(&self) -> Option<&WorkPath> {
        self.state.as_ref()
    }

    #[must_use]
    pub fn guard(&self, effect: &Effect) -> Option<Guard> {
        match effect {
            Effect::Write(path) => self.of(path),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        }
    }

    #[must_use]
    pub fn is_frozen(&self, effect: &Effect) -> bool {
        match effect {
            Effect::Write(path) => self.matches_frozen_path(path),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => false,
        }
    }

    fn places(&self) -> impl Iterator<Item = (Guard, &WorkPath)> {
        let config = self.config.iter().map(|place| (Guard::Config, place));
        let state = self.state.iter().map(|place| (Guard::State, place));
        let git = self.git.iter().map(|place| (Guard::Git, place));
        let away = self.away.iter().map(|(guard, place)| (*guard, place));
        config.chain(state).chain(away).chain(git)
    }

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

    pub(crate) fn matches_frozen_rel_path(&self, rel: &str, is_dir: bool) -> bool {
        let kind = if is_dir {
            PathKind::Dir
        } else {
            PathKind::File
        };
        self.matches_frozen_rel(rel, kind)
    }

    pub(crate) fn subtree_may_contain_frozen(&self, dir_rel: &str) -> bool {
        if self.frozen.is_empty() {
            return false;
        }
        if !dir_rel.is_empty() && self.matches_frozen_rel(dir_rel, PathKind::Dir) {
            return true;
        }
        let mut may_contain_frozen = false;
        for matcher in &self.frozen {
            match matcher.subtree_effect(dir_rel) {
                SubtreeMatch::MayMatch => may_contain_frozen = true,
                SubtreeMatch::UnmatchesAll => may_contain_frozen = false,
                SubtreeMatch::None => {}
            }
        }
        may_contain_frozen
    }
    fn matches_frozen_path(&self, path: &WorkPath) -> bool {
        if self.frozen.is_empty() || path.is_temp() {
            return false;
        }
        let rel = path.below().join("/");
        self.matches_frozen_rel(&rel, PathKind::File)
    }
}

fn place(work: &WorkFolder, path: &Path) -> Result<Option<WorkPath>, WorkFolderError> {
    let Some(text) = path.to_str() else {
        return Err(WorkFolderError::BadPath {
            requested: path.to_string_lossy().into_owned(),
            fault: PathFault::NotUtf8,
        });
    };
    match work.resolve(text) {
        Ok(placed) => Ok(Some(placed)),
        Err(WorkFolderError::Outside { .. } | WorkFolderError::NotGranted) => Ok(None),
        Err(error) => Err(error),
    }
}

fn placed_alone(path: &Path) -> Option<WorkPath> {
    match placed_below_its_parent(path)? {
        // WHY: a last part that is a link leads out of its parent, to a place that is already resolved.
        Err(WorkFolderError::Outside { resolved, .. }) => {
            placed_below_its_parent(Path::new(&resolved))?.ok()
        }
        placed => placed.ok(),
    }
}

fn placed_below_its_parent(path: &Path) -> Option<Result<WorkPath, WorkFolderError>> {
    let above = path
        .ancestors()
        .skip(1)
        .find_map(|above| WorkFolder::new([above]).ok())?;
    Some(above.resolve(path.to_str()?))
}

fn git_targets(work: &WorkFolder) -> Result<Vec<WorkPath>, WorkFolderError> {
    let mut found = Vec::new();
    for root in work.roots() {
        let named = format!("{root}/{GIT}");
        let Some(dot_git) = place(work, Path::new(&named))? else {
            found.extend(placed_alone(Path::new(&named)));
            continue;
        };
        if !dot_git.has_name(GIT) {
            found.push(dot_git.clone());
        }
        if let Some(line) = gitdir_line(&dot_git)? {
            let named = dot_git.as_path().with_file_name(line);
            if let Some(placed) = place(work, &named)?.or_else(|| placed_alone(&named))
                && !placed.has_name(GIT)
            {
                found.push(placed);
            }
        }
    }
    Ok(found)
}

fn gitdir_line(file: &WorkPath) -> Result<Option<String>, WorkFolderError> {
    let unreadable = |error: &io::Error| WorkFolderError::Unreadable {
        at: file.shown().to_owned(),
        kind: error.kind(),
    };
    let open = match file.open_file() {
        Ok(Opened::File { file, .. }) => file,
        Ok(Opened::Dir | Opened::Special(_)) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(&error)),
    };
    let mut text = String::new();
    match open.take(GITFILE_READ).read_to_string(&mut text) {
        Ok(_) => {}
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

#[cfg(test)]
mod tests;
