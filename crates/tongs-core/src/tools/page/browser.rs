//! Which browser `page` opens a page in. The host looks once, from what it reads of its own environment (a named path,
//! the `PATH`, the home folder), and hands the answer to the tool as a value: tongs-core reads no environment (R18).
//!
//! Only the Chromium family is driven (Chrome, Chromium, Edge, Brave, and Chrome's headless shell speak one protocol
//! over a pipe). A Firefox that is found is named in the answer as found and not driven, so a model is not sent hunting
//! for a browser the machine has.

use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

/// The browsers of the Chromium family, by the name their program has on `PATH`, in the order they are tried.
const ON_PATH: [&str; 9] = [
    "chromium",
    "chromium-browser",
    "google-chrome",
    "google-chrome-stable",
    "chrome",
    "microsoft-edge",
    "microsoft-edge-stable",
    "brave-browser",
    "chrome-headless-shell",
];

/// The Chromium-family application bundles of macOS, below an `Applications` folder.
const BUNDLES: [&str; 5] = [
    "Google Chrome.app/Contents/MacOS/Google Chrome",
    "Chromium.app/Contents/MacOS/Chromium",
    "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "Brave Browser.app/Contents/MacOS/Brave Browser",
    "Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
];

/// Browsers of another family, looked for only to say they were found and are not driven.
const OTHERS_ON_PATH: [&str; 1] = ["firefox"];

/// The bundle of a browser of another family.
const OTHER_BUNDLES: [&str; 1] = ["Firefox.app/Contents/MacOS/firefox"];

/// A browser `page` can drive: its program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Browser {
    path: PathBuf,
}

impl Browser {
    /// The browser whose program is `path`, taken as one of the Chromium family.
    #[must_use]
    pub fn chromium(path: PathBuf) -> Self {
        Self { path }
    }

    /// Its program.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

/// What the host found: a browser to drive, or none, with where it looked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Browsers {
    /// One to drive.
    Found(Browser),
    /// None to drive.
    Missing(Missing),
}

/// Where a search for a browser looked, and what it found that it cannot drive.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Missing {
    /// What was looked for, in words: names on `PATH`, bundles, or the path the person named.
    pub looked: Vec<String>,
    /// Browsers found that `page` does not drive (another family), by path.
    pub undriven: Vec<PathBuf>,
}

impl Missing {
    /// What the search tried, in the words after `no browser found: `: `looked for …` (or `none was looked for`), then
    /// each browser found that `page` does not drive.
    #[must_use]
    pub fn tried(&self) -> String {
        let looked = if self.looked.is_empty() {
            "none was looked for".to_owned()
        } else {
            format!("looked for {}", self.looked.join(", "))
        };
        let undriven = self.undriven.iter().map(|path| {
            format!(
                "found {}, which tongs does not drive (it drives Chrome, Chromium, Edge and Brave)",
                path.display()
            )
        });
        std::iter::once(looked)
            .chain(undriven)
            .collect::<Vec<_>>()
            .join("; ")
    }
}

impl fmt::Display for Missing {
    /// `no browser found: looked for …`, and the browsers found and not driven.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no browser found: {}", self.tried())
    }
}

/// How a search reached the browser it found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoundBy {
    /// The program the host named: the person's variable or config key, which only the host can say.
    Named,
    /// The first program of this name in a folder of the `PATH`.
    OnPath(&'static str),
    /// The application bundle of this name (`Google Chrome.app`) in an `Applications` folder.
    Bundle(&'static str),
}

/// What [`Search::locate`] came to: a browser to drive and how it was reached, or none with where it looked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Located {
    /// One to drive.
    Found {
        /// The browser.
        browser: Browser,
        /// How the search reached it.
        by: FoundBy,
    },
    /// None to drive.
    Missing(Missing),
}

/// Where to look, as the host read it from its environment and its config file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Search {
    /// A program the person named (the config file's `browser`, or `TONGS_BROWSER`): the only one tried when set.
    pub named: Option<PathBuf>,
    /// The `PATH`, as the host's environment holds it.
    pub path: Option<std::ffi::OsString>,
    /// The person's home folder, for `~/Applications` on macOS.
    pub home: Option<PathBuf>,
    /// Whether to look in the macOS `Applications` folders.
    pub bundles: bool,
}

impl Search {
    /// Looks, in this order: the named program alone when one is named; else each name of `ON_PATH` in each folder of
    /// the `PATH`; else, where `bundles` is set, each bundle in `/Applications` and `~/Applications`. The first program
    /// that exists and may be run is the answer. This reads the file system (a few `stat` calls) and nothing else.
    #[must_use]
    pub fn find(&self) -> Browsers {
        match self.locate() {
            Located::Found { browser, .. } => Browsers::Found(browser),
            Located::Missing(missing) => Browsers::Missing(missing),
        }
    }

    /// [`Search::find`] with how the browser was reached: what `tongs config` says of the program pages open in.
    #[must_use]
    pub fn locate(&self) -> Located {
        if let Some(named) = &self.named {
            return if !runnable(named) {
                Located::Missing(Missing {
                    looked: vec![format!("{} (named)", named.display())],
                    undriven: Vec::new(),
                })
            } else if is_other_family(named) {
                Located::Missing(Missing {
                    looked: vec![format!("{} (named)", named.display())],
                    undriven: vec![named.clone()],
                })
            } else {
                Located::Found {
                    browser: Browser::chromium(named.clone()),
                    by: FoundBy::Named,
                }
            };
        }
        let folders: Vec<PathBuf> = self
            .path
            .as_deref()
            .map(|path| std::env::split_paths(path).collect())
            .unwrap_or_default();
        for name in ON_PATH {
            if let Some(found) = folders
                .iter()
                .map(|folder| folder.join(name))
                .find(|candidate| runnable(candidate))
            {
                return Located::Found {
                    browser: Browser::chromium(found),
                    by: FoundBy::OnPath(name),
                };
            }
        }
        let apps = self.applications();
        for bundle in BUNDLES {
            if let Some(found) = apps
                .iter()
                .map(|folder| folder.join(bundle))
                .find(|candidate| runnable(candidate))
            {
                return Located::Found {
                    browser: Browser::chromium(found),
                    by: FoundBy::Bundle(bundle.split('/').next().unwrap_or(bundle)),
                };
            }
        }
        let mut undriven: Vec<PathBuf> = Vec::new();
        for name in OTHERS_ON_PATH {
            undriven.extend(
                folders
                    .iter()
                    .map(|folder| folder.join(name))
                    .find(|candidate| runnable(candidate)),
            );
        }
        for bundle in OTHER_BUNDLES {
            undriven.extend(
                apps.iter()
                    .map(|folder| folder.join(bundle))
                    .find(|candidate| runnable(candidate)),
            );
        }
        let mut looked = vec![format!("{} on PATH", ON_PATH.join(", "))];
        if self.bundles {
            looked.push("Chrome, Chromium, Edge and Brave in Applications".to_owned());
        }
        Located::Missing(Missing { looked, undriven })
    }

    /// The `Applications` folders a bundle is looked for in: none unless `bundles` is set.
    fn applications(&self) -> Vec<PathBuf> {
        if !self.bundles {
            return Vec::new();
        }
        let mut folders = vec![PathBuf::from("/Applications")];
        if let Some(home) = &self.home {
            folders.push(home.join("Applications"));
        }
        folders
    }
}

/// Whether `path` names a program of a family `page` does not drive, by its file name.
fn is_other_family(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.to_ascii_lowercase().contains("firefox"))
}

/// Whether `path` is a file this user may run.
#[cfg(unix)]
fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// Whether `path` is a file (no mode bits to read here).
#[cfg(not(unix))]
fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

#[cfg(test)]
mod tests;
