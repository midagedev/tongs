use std::ffi::OsStr;
use std::fmt;
use std::path::{Path, PathBuf};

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

const BUNDLES: [&str; 5] = [
    "Google Chrome.app/Contents/MacOS/Google Chrome",
    "Chromium.app/Contents/MacOS/Chromium",
    "Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
    "Brave Browser.app/Contents/MacOS/Brave Browser",
    "Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
];

const OTHERS_ON_PATH: [&str; 1] = ["firefox"];

const OTHER_BUNDLES: [&str; 1] = ["Firefox.app/Contents/MacOS/firefox"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Browser {
    path: PathBuf,
}

impl Browser {
    #[must_use]
    pub fn chromium(path: PathBuf) -> Self {
        Self { path }
    }

    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Browsers {
    Found(Browser),
    Missing(Missing),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Missing {
    pub looked: Vec<String>,
    pub undriven: Vec<PathBuf>,
}

impl Missing {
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
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "no browser found: {}", self.tried())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FoundBy {
    Named,
    OnPath(&'static str),
    Bundle(&'static str),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Located {
    Found { browser: Browser, by: FoundBy },
    Missing(Missing),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Search {
    pub named: Option<PathBuf>,
    pub path: Option<std::ffi::OsString>,
    pub home: Option<PathBuf>,
    pub bundles: bool,
}

impl Search {
    #[must_use]
    pub fn find(&self) -> Browsers {
        match self.locate() {
            Located::Found { browser, .. } => Browsers::Found(browser),
            Located::Missing(missing) => Browsers::Missing(missing),
        }
    }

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

fn is_other_family(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|name| name.to_ascii_lowercase().contains("firefox"))
}

#[cfg(unix)]
fn runnable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(path)
        .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn runnable(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file())
}

#[cfg(test)]
mod tests;
