//! What the status line says of the work folder: the git branch and the name of the project file, read from the disk
//! without starting a process, and told apart where a read failed from where there is nothing to read.
//!
//! The branch is read at start and again when a run or a shell line ends ([`Branch::read`]), so a checkout made during the
//! chat shows at the next turn. Each read is one small file; none is on the render path.

use std::fmt;
use std::io;
use std::path::Path;

use crate::args::ProjectFile;

/// Maximum parent directory hops when looking for `.git` around the work folder.
const GIT_WALK_MAX_DEPTH: usize = 8;

/// What reading the git head of the work folder came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Branch {
    /// No `.git` within [`GIT_WALK_MAX_DEPTH`] folders up from the work folder: it is not in a repository.
    NoRepository,
    /// On this branch (`main`, `feat/x`), or detached at a short sha (`@abc1234`).
    At(String),
    /// A repository is there and its head could not be read.
    Unreadable(Unread),
}

/// Why a head or a project file could not be had.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    /// The disk refused: the kind of its error.
    Disk(io::ErrorKind),
    /// The head file was read and is neither `ref: refs/heads/NAME` nor a commit id.
    NotAHead,
}

impl fmt::Display for Unread {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disk(kind) => write!(f, "{kind}"),
            Self::NotAHead => f.write_str("it holds neither a branch nor a commit id"),
        }
    }
}

/// What looking for the project file of the work folder came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectName {
    /// The session reads none (`--no-project`), so none was looked for.
    NotRead,
    /// Neither `AGENTS.md` nor `CLAUDE.md` is in the work folder.
    Absent,
    /// This file is.
    Found(&'static str),
    /// A file of that name could not be looked at.
    Unreadable(Unread),
}

/// What the work folder holds that the status line names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Workspace {
    /// The git head.
    pub(crate) branch: Branch,
    /// The project file.
    pub(crate) project: ProjectName,
}

/// The two names the status line shows, as the UI takes them: each `None` where there is nothing to name, whatever the
/// reason.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Names {
    /// The branch, or the short sha of a detached head.
    pub(crate) branch: Option<String>,
    /// The project file's name.
    pub(crate) project_file: Option<String>,
}

impl ProjectName {
    /// The row that says the project file could not be looked at, as [`Branch::note`] says of the head.
    pub(crate) fn note(&self) -> Option<String> {
        let Self::Unreadable(why) = self else {
            return None;
        };
        Some(format!(
            "project_file_unlooked: the folder's AGENTS.md or CLAUDE.md could not be looked at ({why}), so the status line names no project file — check the permissions of the work folder"
        ))
    }

    /// What the work folder `root` holds of the project file, for a session that reads one as `project` says.
    pub(crate) async fn read(root: &Path, project: ProjectFile) -> Self {
        match project {
            ProjectFile::Skip => Self::NotRead,
            ProjectFile::Read => {
                for name in ["AGENTS.md", "CLAUDE.md"] {
                    match tokio::fs::metadata(root.join(name)).await {
                        Ok(meta) if meta.is_file() => return Self::Found(name),
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Self::Unreadable(Unread::Disk(error.kind())),
                    }
                }
                Self::Absent
            }
        }
    }
}

impl Branch {
    /// The row that says the head could not be used, as `<name>: <what> — <next step>`; none for a head that was read or
    /// that is not there.
    pub(crate) fn note(&self) -> Option<String> {
        let Self::Unreadable(why) = self else {
            return None;
        };
        Some(format!(
            "git_head_unreadable: the git head of this folder could not be used ({why}), so the status line shows no branch — check the permissions of the .git folder"
        ))
    }

    /// The head of the repository around `start` now, with no process started: its `.git` is looked for up to
    /// [`GIT_WALK_MAX_DEPTH`] folders up, and read whether it is a folder or the file a linked worktree has
    /// (`gitdir: PATH`). One small file, or two where `.git` is a file.
    pub(crate) async fn read(start: &Path) -> Self {
        let mut dir = Some(start);
        for _ in 0..GIT_WALK_MAX_DEPTH {
            let Some(current) = dir else {
                break;
            };
            let dot_git = current.join(".git");
            match tokio::fs::metadata(&dot_git).await {
                Ok(meta) => return read_head(current, &dot_git, meta.is_dir()).await,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Self::Unreadable(Unread::Disk(error.kind())),
            }
            dir = current.parent();
        }
        Self::NoRepository
    }
}

impl Workspace {
    /// Reads the branch and, when the session reads one, looks for the project file in `root`.
    pub(crate) async fn read(root: &Path, project: ProjectFile) -> Self {
        Self {
            branch: Branch::read(root).await,
            project: ProjectName::read(root, project).await,
        }
    }

    /// What the UI is told: the names, and nothing for a branch or a file that is not there or could not be read.
    pub(crate) fn names(&self) -> Names {
        Names {
            branch: match &self.branch {
                Branch::At(name) => Some(name.clone()),
                Branch::NoRepository | Branch::Unreadable(_) => None,
            },
            project_file: match &self.project {
                ProjectName::Found(name) => Some((*name).to_owned()),
                ProjectName::NotRead | ProjectName::Absent | ProjectName::Unreadable(_) => None,
            },
        }
    }

    /// The rows the chat says before the first prompt, for what could not be read: the status line shows no branch or no
    /// project file then, which a folder that has none shows too.
    pub(crate) fn notes(&self) -> Vec<String> {
        self.branch
            .note()
            .into_iter()
            .chain(self.project.note())
            .collect()
    }

    /// A work folder nothing was read of: it names nothing and says nothing.
    pub(crate) const fn unread() -> Self {
        Self {
            branch: Branch::NoRepository,
            project: ProjectName::NotRead,
        }
    }
}

/// Parses `.git/HEAD` text into a branch name (`main`, `feat/x`) or a short detached SHA (`@abc1234`).
pub(crate) fn parse_git_head(contents: &str) -> Option<String> {
    let trimmed = contents.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(reference) = trimmed.strip_prefix("ref:") {
        let reference = reference.trim();
        let name = reference.strip_prefix("refs/heads/").unwrap_or(reference);
        return (!name.is_empty()).then(|| name.to_owned());
    }
    if trimmed.len() >= 7 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return trimmed.get(..7).map(|sha| format!("@{sha}"));
    }
    None
}

/// The head of the repository whose `.git` is `dot_git`, found in the folder `current`.
async fn read_head(current: &Path, dot_git: &Path, is_dir: bool) -> Branch {
    let head_path = if is_dir {
        dot_git.join("HEAD")
    } else {
        let text = match tokio::fs::read_to_string(dot_git).await {
            Ok(text) => text,
            Err(error) => return Branch::Unreadable(Unread::Disk(error.kind())),
        };
        let Some(gitdir) = text.trim().strip_prefix("gitdir:").map(str::trim) else {
            return Branch::Unreadable(Unread::NotAHead);
        };
        let resolved = Path::new(gitdir);
        if resolved.is_absolute() {
            resolved.join("HEAD")
        } else {
            current.join(resolved).join("HEAD")
        }
    };
    match tokio::fs::read_to_string(head_path).await {
        Ok(head) => parse_git_head(&head).map_or(Branch::Unreadable(Unread::NotAHead), Branch::At),
        Err(error) => Branch::Unreadable(Unread::Disk(error.kind())),
    }
}

#[cfg(test)]
mod tests;
