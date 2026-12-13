//! Where the config file is, as [`crate::state_dir`] finds the state directory: no directory crate, the environment
//! passed in as a function and the platform as a value, so every platform's rule runs on every host's test.
//!
//! `--config FILE` wins, then `$TONGS_CONFIG`; both are taken as given, because a person typed them. Otherwise
//! `$XDG_CONFIG_HOME/tongs/config.json`, else `$HOME/.config/tongs/config.json` on every Unix including macOS, and
//! `%APPDATA%\tongs\config.json` on Windows. A variable that is unset, empty or not an absolute path is skipped.

use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::state_dir::{Os, first_absolute};

/// The variable that names the config file.
pub(crate) const VARIABLE: &str = "TONGS_CONFIG";

/// The directory name under the platform's config directory.
const NAME: &str = "tongs";

/// The file's name in that directory.
const FILE: &str = "config.json";

/// Which rule named the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Named {
    /// `--config FILE`.
    Flag,
    /// `$TONGS_CONFIG`.
    Variable,
    /// The platform's config directory.
    Platform,
}

/// The file's path and the rule that named it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) path: PathBuf,
    pub(crate) named: Named,
}

impl Place {
    /// Whether a person named this file: a file they named that is not there is a mistake, where one the platform's
    /// rule names that is not there is a person who has no config.
    pub(crate) const fn by_hand(&self) -> bool {
        !matches!(self.named, Named::Platform)
    }
}

/// The variables that can name the config directory on `os`, in the order they are tried.
const fn variables(os: Os) -> &'static [&'static str] {
    match os {
        Os::Unix | Os::Macos => &["XDG_CONFIG_HOME", "HOME"],
        Os::Windows => &["APPDATA"],
    }
}

/// What is added to the variable's value to make the file's path.
fn below(os: Os, variable: &str) -> PathBuf {
    match (os, variable) {
        (Os::Unix | Os::Macos, "HOME") => Path::new(".config").join(NAME).join(FILE),
        (Os::Unix | Os::Macos | Os::Windows, _) => Path::new(NAME).join(FILE),
    }
}

/// No rule gave a place and no file was named.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoPlace {
    os: Os,
}

impl fmt::Display for NoPlace {
    /// `no_config_path: <what> — <next step>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = variables(self.os).join(" and ");
        let many = variables(self.os).len() > 1;
        write!(
            f,
            "no_config_path: {VARIABLE} is not set, and {names} {} unset, empty or not an absolute path, so there is no place for the config file — pass --config FILE",
            if many { "are" } else { "is" }
        )
    }
}

impl std::error::Error for NoPlace {}

/// The platform's tongs config directory (`$XDG_CONFIG_HOME/tongs`, else `$HOME/.config/tongs` on
/// Unix/macOS, `%APPDATA%\tongs` on Windows), when any platform variable is set to an absolute path.
pub(crate) fn dir(os: Os, var: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    first_absolute(os, variables(os), var).map(|(name, base)| match (os, name) {
        (Os::Unix | Os::Macos, "HOME") => base.join(".config").join(NAME),
        (Os::Unix | Os::Macos | Os::Windows, _) => base.join(NAME),
    })
}

/// The config file's place: `flag` as given, else `$TONGS_CONFIG` as given, else the platform's.
///
/// # Errors
///
/// [`NoPlace`] when `flag` is `None`, `$TONGS_CONFIG` is unset or empty and every platform variable is unset, empty or
/// not an absolute path.
pub(crate) fn resolve(
    os: Os,
    flag: Option<&Path>,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Result<Place, NoPlace> {
    if let Some(path) = flag {
        return Ok(Place {
            path: path.to_path_buf(),
            named: Named::Flag,
        });
    }
    if let Some(path) = var(VARIABLE).filter(|value| !value.is_empty()) {
        return Ok(Place {
            path: PathBuf::from(path),
            named: Named::Variable,
        });
    }
    first_absolute(os, variables(os), var)
        .map(|(name, base)| Place {
            path: base.join(below(os, name)),
            named: Named::Platform,
        })
        .ok_or(NoPlace { os })
}

#[cfg(test)]
mod tests;
