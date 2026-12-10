//! Where `tongs` keeps its state (design §11.2), with no directory crate (the common ones pull an MPL-2.0 dependency).
//!
//! `--state-dir DIR` wins. Otherwise on Linux and the BSDs `$XDG_DATA_HOME/tongs`, else `$HOME/.local/share/tongs`; on
//! macOS `$HOME/Library/Application Support/tongs`; on Windows `%LOCALAPPDATA%\tongs`. A variable that is unset, empty
//! or not an absolute path is skipped, and none left is [`NoStateDir`].
//!
//! The environment is passed in as a function and the platform as a value, so every platform's rule runs on every
//! host's test.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};

/// The directory name under the platform's data directory.
const NAME: &str = "tongs";

/// Whose rules decide where the state lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    /// Linux and the BSDs.
    Unix,
    /// macOS.
    Macos,
    /// Windows.
    Windows,
}

impl Os {
    /// The platform this binary was built for.
    pub(crate) const fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Unix
        }
    }

    /// The variables that can name the state directory, in the order they are tried.
    const fn variables(self) -> &'static [&'static str] {
        match self {
            Self::Unix => &["XDG_DATA_HOME", "HOME"],
            Self::Macos => &["HOME"],
            Self::Windows => &["LOCALAPPDATA"],
        }
    }

    /// What is added to the variable's value to make the state directory.
    fn below(self, variable: &str) -> PathBuf {
        match (self, variable) {
            (Self::Unix, "HOME") => Path::new(".local").join("share").join(NAME),
            (Self::Macos, _) => Path::new("Library").join("Application Support").join(NAME),
            (Self::Unix | Self::Windows, _) => PathBuf::from(NAME),
        }
    }

    /// Whether `value` is an absolute path by this platform's rule, whatever platform the test runs on.
    pub(crate) fn is_absolute(self, value: &OsStr) -> bool {
        let text = value.to_string_lossy();
        match self {
            Self::Unix | Self::Macos => text.starts_with('/'),
            Self::Windows => {
                let bytes = text.as_bytes();
                let drive = matches!(bytes, [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
                drive || text.starts_with("\\\\")
            }
        }
    }
}

/// No variable gave a usable directory and `--state-dir` was not given.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoStateDir {
    os: Os,
}

impl fmt::Display for NoStateDir {
    /// `no_state_dir: <what> — <next step>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.os.variables().join(" and ");
        let many = self.os.variables().len() > 1;
        write!(
            f,
            "no_state_dir: {names} {} unset, empty or not an absolute path, so there is no place for the journal — pass --state-dir DIR",
            if many { "are" } else { "is" }
        )
    }
}

impl std::error::Error for NoStateDir {}

/// The first of `names` whose variable is set, not empty and an absolute path by `os`'s rule, with its name. The
/// config file's place is found by the same rule (`crate::config`).
pub(crate) fn first_absolute<'a>(
    os: Os,
    names: &[&'a str],
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Option<(&'a str, PathBuf)> {
    names.iter().find_map(|name| {
        let value = var(name).filter(|value| !value.is_empty() && os.is_absolute(value))?;
        Some((*name, PathBuf::from(value)))
    })
}

/// The state directory: `flag` as given, else the first usable variable's directory.
///
/// # Errors
///
/// [`NoStateDir`] when `flag` is `None` and every variable is unset, empty or not an absolute path.
pub(crate) fn resolve(
    os: Os,
    flag: Option<&Path>,
    var: &dyn Fn(&str) -> Option<OsString>,
) -> Result<PathBuf, NoStateDir> {
    if let Some(dir) = flag {
        return Ok(dir.to_path_buf());
    }
    first_absolute(os, os.variables(), var)
        .map(|(name, base)| base.join(os.below(name)))
        .ok_or(NoStateDir { os })
}

#[cfg(test)]
mod tests;
