use std::ffi::OsString;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::state_dir::{Os, first_absolute};

pub(crate) const VARIABLE: &str = "TONGS_CONFIG";

const NAME: &str = "tongs";

const FILE: &str = "config.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Named {
    Flag,
    Variable,
    Platform,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Place {
    pub(crate) path: PathBuf,
    pub(crate) named: Named,
}

impl Place {
    pub(crate) const fn by_hand(&self) -> bool {
        !matches!(self.named, Named::Platform)
    }
}

const fn variables(os: Os) -> &'static [&'static str] {
    match os {
        Os::Unix | Os::Macos => &["XDG_CONFIG_HOME", "HOME"],
        Os::Windows => &["APPDATA"],
    }
}

fn below(os: Os, variable: &str) -> PathBuf {
    match (os, variable) {
        (Os::Unix | Os::Macos, "HOME") => Path::new(".config").join(NAME).join(FILE),
        (Os::Unix | Os::Macos | Os::Windows, _) => Path::new(NAME).join(FILE),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoPlace {
    os: Os,
}

impl fmt::Display for NoPlace {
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

pub(crate) fn dir(os: Os, var: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    first_absolute(os, variables(os), var).map(|(name, base)| match (os, name) {
        (Os::Unix | Os::Macos, "HOME") => base.join(".config").join(NAME),
        (Os::Unix | Os::Macos | Os::Windows, _) => base.join(NAME),
    })
}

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
