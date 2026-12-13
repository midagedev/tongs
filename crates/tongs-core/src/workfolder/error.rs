//! The work folder's error enum (R3): each variant has a name, the text for a person (`<name>: <what> — <next step>`,
//! design §12) and a separate text for the model.

use std::fmt;
use std::io;

use thiserror::Error;

use super::lexical::PathFault;

/// Why a granted root cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootFault {
    /// The root is not an absolute path.
    NotAbsolute,
    /// The path is not valid UTF-8.
    NotUtf8,
    /// The path names nothing that exists.
    Missing,
    /// The path names something that is not a directory.
    NotADirectory,
    /// The path is a form the limit refuses.
    Form(PathFault),
    /// The file system refused to read it.
    Unreadable(io::ErrorKind),
    /// Symbolic links lead in a circle.
    Loop,
    /// The folder it leads to, written as a journal records a session's folder, would not read back as a folder
    /// path ([`crate::entry::FolderPath`]), so a session started in it would leave a journal nothing can read.
    Unrecordable,
    /// It is the same place as another granted folder, or lies inside it or holds it, and one of the two is read-only.
    Overlaps {
        /// The granted folder it overlaps.
        with: String,
    },
}

impl fmt::Display for RootFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotAbsolute => f.write_str("it is not an absolute path"),
            Self::NotUtf8 => f.write_str("it is not valid UTF-8"),
            Self::Missing => f.write_str("it does not exist"),
            Self::NotADirectory => f.write_str("it is not a directory"),
            Self::Form(fault) => write!(f, "{fault}"),
            Self::Unreadable(kind) => write!(f, "it cannot be read: {kind}"),
            Self::Loop => f.write_str("its symbolic links lead in a circle"),
            Self::Unrecordable => f.write_str(
                "the folder it leads to would not read back from a journal as a folder path",
            ),
            Self::Overlaps { with } => write!(
                f,
                "it overlaps the granted folder {with} (the same place, or one inside the other) and one of them is read-only, so a path under both would have two accesses"
            ),
        }
    }
}

/// A refusal of the work-folder limit.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum WorkFolderError {
    /// The session granted no folder at all.
    #[error(
        "not_granted: no work folder is granted — grant a folder to the session before using this tool"
    )]
    NotGranted,
    /// The path resolves, symlinks followed, to a place under no granted root.
    #[error(
        "outside_work_folder: {requested} resolves to {resolved}, which is outside every granted folder ({}) — use a path inside one, or start tongs with `--add-dir PATH` to grant that folder (`--add-dir PATH:ro` to read it only)",
        .roots.join(", ")
    )]
    Outside {
        /// The path as the call wrote it.
        requested: String,
        /// Where it leads.
        resolved: String,
        /// The granted roots.
        roots: Vec<String>,
    },
    /// The path starts with `~`, the home folder, and the host gave this folder none to place it under.
    #[error(
        "no_home: {requested} starts with ~, the home folder, which this session does not know — use a path inside the work folder (a folder named ~ there is written ./~)"
    )]
    NoHome {
        /// The path as the call wrote it.
        requested: String,
    },
    /// The path starts with `~` and a name: another user's home folder, which is not expanded.
    #[error(
        "other_home: {requested} starts with ~ and a name, another user's home folder, which tongs does not expand — use the full path, or ./{requested} for a file or folder of that name in the work folder"
    )]
    OtherHome {
        /// The path as the call wrote it.
        requested: String,
    },
    /// The path is under a root that was granted for reading only, and a tool was about to change it.
    #[error(
        "read_only_folder: {requested} is in {root}, which was granted read-only — write inside a read-write folder, or grant it without `:ro` (`--add-dir PATH`)"
    )]
    ReadOnly {
        /// The path as the call wrote it.
        requested: String,
        /// The granted root that holds it.
        root: String,
    },
    /// The text is not a path the limit accepts.
    #[error(
        "bad_path: {requested:?} cannot be used as a path ({fault}) — send a plain path inside the work folder"
    )]
    BadPath {
        /// The text as the call wrote it.
        requested: String,
        /// What is wrong with it.
        fault: PathFault,
    },
    /// A symbolic link in the path points at something that is not a usable path.
    #[error(
        "bad_link: the link at {link} points to a form the limit refuses ({fault}) — use the real path instead"
    )]
    BadLink {
        /// The link's own path.
        link: String,
        /// What is wrong with its target.
        fault: PathFault,
    },
    /// More symbolic links than one lookup follows.
    #[error("symlink_loop: {requested} passes through too many symbolic links — use the real path")]
    SymlinkLoop {
        /// The path as the call wrote it.
        requested: String,
    },
    /// A file was used where the path needs a directory.
    #[error(
        "not_a_directory: {requested} goes through {at}, which is not a directory — fix the path"
    )]
    NotADirectory {
        /// The path as the call wrote it.
        requested: String,
        /// The path up to the file.
        at: String,
    },
    /// The path leads somewhere else than when the call was planned.
    #[error(
        "path_changed: {requested} leads somewhere else than when the call was approved — plan the call again"
    )]
    Changed {
        /// The path as the call wrote it.
        requested: String,
    },
    /// A granted root cannot be used.
    #[error(
        "bad_root: {root} cannot be granted as a folder because {why} — grant an existing directory by its absolute path"
    )]
    BadRoot {
        /// The root as the host wrote it.
        root: String,
        /// Why not.
        why: RootFault,
    },
    /// The file system refused to read a part of the path.
    #[error(
        "path_unreadable: {at} could not be read ({kind}) — check that it exists and may be read"
    )]
    Unreadable {
        /// The path the failing call was made on.
        at: String,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
}

impl WorkFolderError {
    /// The stable name of the refusal, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::NotGranted => "not_granted",
            Self::Outside { .. } => "outside_work_folder",
            Self::NoHome { .. } => "no_home",
            Self::OtherHome { .. } => "other_home",
            Self::ReadOnly { .. } => "read_only_folder",
            Self::BadPath { .. } => "bad_path",
            Self::BadLink { .. } => "bad_link",
            Self::SymlinkLoop { .. } => "symlink_loop",
            Self::NotADirectory { .. } => "not_a_directory",
            Self::Changed { .. } => "path_changed",
            Self::BadRoot { .. } => "bad_root",
            Self::Unreadable { .. } => "path_unreadable",
        }
    }

    /// The text the model reads: one sentence, what happened and what to do. It names the granted folders but not
    /// where an outside path leads.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::NotGranted => format!(
                "{name}: no folder is available to this session; tell the user a folder must be granted."
            ),
            Self::Outside {
                requested, roots, ..
            } => format!(
                "{name}: {requested} is outside the work folder ({}); use a path inside it, or tell the user the folder must be granted with `--add-dir PATH`.",
                roots.join(", ")
            ),
            Self::NoHome { requested } => format!(
                "{name}: {requested} starts with ~, the home folder, which is not known here; use a path inside the work folder (a folder named ~ there is ./~)."
            ),
            Self::OtherHome { requested } => format!(
                "{name}: {requested} starts with ~ and a name, another user's home, which is not expanded; use the full path, or ./{requested} for a file or folder of that name in the work folder."
            ),
            Self::ReadOnly { requested, root } => format!(
                "{name}: {requested} is in {root}, which can be read but not changed; write inside the work folder, or tell the user it needs write access."
            ),
            Self::BadPath { requested, fault } => {
                format!(
                    "{name}: {requested:?} cannot be used ({fault}); send a plain path inside the work folder."
                )
            }
            Self::BadLink { link, fault } => {
                format!(
                    "{name}: the symbolic link {link} cannot be followed ({fault}); use the real path."
                )
            }
            Self::SymlinkLoop { requested } => {
                format!(
                    "{name}: {requested} passes through too many symbolic links; use the real path."
                )
            }
            Self::NotADirectory { requested, at } => {
                format!(
                    "{name}: {requested} goes through {at}, which is a file, not a directory; fix the path."
                )
            }
            Self::Changed { requested } => {
                format!(
                    "{name}: {requested} now leads somewhere else than when you asked; send the call again."
                )
            }
            Self::BadRoot { root, why } => format!("{name}: {root} cannot be used because {why}."),
            Self::Unreadable { at, kind } => {
                format!("{name}: {at} could not be read ({kind}); check that it exists.")
            }
        }
    }
}
