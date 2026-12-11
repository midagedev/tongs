//! The rows the chat says before its first prompt about what it was started with, that need no session: a work folder
//! so wide that mode `edits` writes everything in it unasked, in a chat that has a mode. (The rows about servers and rules are the MCP owner's:
//! `Servers::start_rows`, `Servers::rule_rows`.)

use tongs_core::tools::ModeSeat;
use tongs_core::workfolder::WorkFolder;

/// The row for a work folder that is the person's home folder or the root of a volume, when it is: a folder tongs would
/// otherwise start in without a word, where mode `edits` lets every file written without asking (a protected one
/// excepted). `home` is `$HOME` as the environment gave it; both it and the work folder are placed the way a tool's path
/// is, so a link to the home folder is the home folder. The volume's root is the one row when both are true. The row is
/// about mode `edits`, so a chat with no mode (`mode` is `None`: `--no-tools`, where the model has no tool to write with)
/// gets none.
#[must_use]
pub(super) fn wide_folder(
    work: &WorkFolder,
    home: Option<&str>,
    mode: Option<&ModeSeat>,
) -> Option<String> {
    mode?;
    let is_root = work
        .roots()
        .iter()
        .any(|root| std::path::Path::new(root).parent().is_none());
    if is_root {
        return Some(
            "work_folder_is_root: the work folder is the root of a volume, so in mode edits every file on it is written without asking (a protected one excepted) — start in a project folder with --work, or keep the mode at ask"
                .to_owned(),
        );
    }
    let is_home = home.is_some_and(|home| work.resolve(home).is_ok_and(|placed| placed.is_root()));
    is_home.then(|| {
        "work_folder_is_home: the work folder is your home folder, so in mode edits every file in it is written without asking (a protected one excepted) — start in a project folder with --work, or keep the mode at ask"
            .to_owned()
    })
}

#[cfg(test)]
mod tests;
