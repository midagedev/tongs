use tongs_core::tools::ModeSeat;
use tongs_core::workfolder::WorkFolder;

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
