use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};

const NAME: &str = "tongs";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Os {
    Unix,
    Macos,
    Windows,
}

impl Os {
    pub(crate) const fn host() -> Self {
        if cfg!(target_os = "macos") {
            Self::Macos
        } else if cfg!(windows) {
            Self::Windows
        } else {
            Self::Unix
        }
    }

    const fn variables(self) -> &'static [&'static str] {
        match self {
            Self::Unix => &["XDG_DATA_HOME", "HOME"],
            Self::Macos => &["HOME"],
            Self::Windows => &["LOCALAPPDATA"],
        }
    }

    fn below(self, variable: &str) -> PathBuf {
        match (self, variable) {
            (Self::Unix, "HOME") => Path::new(".local").join("share").join(NAME),
            (Self::Macos, _) => Path::new("Library").join("Application Support").join(NAME),
            (Self::Unix | Self::Windows, _) => PathBuf::from(NAME),
        }
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoStateDir {
    os: Os,
}

impl fmt::Display for NoStateDir {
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
