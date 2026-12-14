use std::fmt;
use std::io;
use std::path::Path;

use crate::args::ProjectFile;

const GIT_WALK_MAX_DEPTH: usize = 8;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Branch {
    NoRepository,
    At(String),
    Unreadable(Unread),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unread {
    Disk(io::ErrorKind),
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ProjectName {
    NotRead,
    Absent,
    Found(&'static str),
    Unreadable(Unread),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Workspace {
    pub(crate) branch: Branch,
    pub(crate) project: ProjectName,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Names {
    pub(crate) branch: Option<String>,
    pub(crate) project_file: Option<String>,
}

impl ProjectName {
    pub(crate) fn note(&self) -> Option<String> {
        let Self::Unreadable(why) = self else {
            return None;
        };
        Some(format!(
            "project_file_unlooked: the folder's AGENTS.md or CLAUDE.md could not be looked at ({why}), so the status line names no project file — check the permissions of the work folder"
        ))
    }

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
    pub(crate) fn note(&self) -> Option<String> {
        let Self::Unreadable(why) = self else {
            return None;
        };
        Some(format!(
            "git_head_unreadable: the git head of this folder could not be used ({why}), so the status line shows no branch — check the permissions of the .git folder"
        ))
    }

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
    pub(crate) async fn read(root: &Path, project: ProjectFile) -> Self {
        Self {
            branch: Branch::read(root).await,
            project: ProjectName::read(root, project).await,
        }
    }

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

    pub(crate) fn notes(&self) -> Vec<String> {
        self.branch
            .note()
            .into_iter()
            .chain(self.project.note())
            .collect()
    }

    pub(crate) const fn unread() -> Self {
        Self {
            branch: Branch::NoRepository,
            project: ProjectName::NotRead,
        }
    }
}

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
