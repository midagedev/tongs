use std::fmt;
use std::io;

use thiserror::Error;

use super::lexical::PathFault;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootFault {
    NotAbsolute,
    NotUtf8,
    Missing,
    NotADirectory,
    Form(PathFault),
    Unreadable(io::ErrorKind),
    Loop,
    Unrecordable,
    Overlaps { with: String },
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

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum WorkFolderError {
    #[error(
        "not_granted: no work folder is granted — grant a folder to the session before using this tool"
    )]
    NotGranted,
    #[error(
        "outside_work_folder: {requested} resolves to {resolved}, which is outside every granted folder ({}) — use a path inside one, or grant that folder with `--add-dir PATH` (`--add-dir PATH:ro` to read it only) or `add_dirs` in the config file",
        .roots.join(", ")
    )]
    Outside {
        requested: String,
        resolved: String,
        roots: Vec<String>,
        temp: Option<String>,
    },
    #[error(
        "no_home: {requested} starts with ~, the home folder, which this session does not know — use a path inside the work folder (a folder named ~ there is written ./~)"
    )]
    NoHome { requested: String },
    #[error(
        "other_home: {requested} starts with ~ and a name, another user's home folder, which tongs does not expand — use the full path, or ./{requested} for a file or folder of that name in the work folder"
    )]
    OtherHome { requested: String },
    #[error(
        "read_only_folder: {requested} is in {root}, which was granted read-only — write inside a read-write folder, or grant it without `:ro` (`--add-dir PATH` or `add_dirs` in the config file)"
    )]
    ReadOnly { requested: String, root: String },
    #[error(
        "bad_path: {requested:?} cannot be used as a path ({fault}) — send a plain path inside the work folder"
    )]
    BadPath { requested: String, fault: PathFault },
    #[error(
        "bad_link: the link at {link} points to a form the limit refuses ({fault}) — use the real path instead"
    )]
    BadLink { link: String, fault: PathFault },
    #[error("symlink_loop: {requested} passes through too many symbolic links — use the real path")]
    SymlinkLoop { requested: String },
    #[error(
        "not_a_directory: {requested} goes through {at}, which is not a directory — fix the path"
    )]
    NotADirectory { requested: String, at: String },
    #[error(
        "path_changed: {requested} leads somewhere else than when the call was approved — plan the call again"
    )]
    Changed { requested: String },
    #[error(
        "bad_root: {root} cannot be granted as a folder because {why} — grant an existing directory by its absolute path"
    )]
    BadRoot { root: String, why: RootFault },
    #[error(
        "path_unreadable: {at} could not be read ({kind}) — check that it exists and may be read"
    )]
    Unreadable { at: String, kind: io::ErrorKind },
}

impl WorkFolderError {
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

    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::NotGranted => format!(
                "{name}: no folder is available to this session; tell the user a folder must be granted."
            ),
            Self::Outside {
                requested,
                roots,
                temp: Some(temp),
                ..
            } => format!(
                "{name}: {requested} is outside the work folder ({}); write a temporary file below {temp}, any other file inside the work folder, or tell the user the folder must be granted with `--add-dir PATH`.",
                roots.join(", ")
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
