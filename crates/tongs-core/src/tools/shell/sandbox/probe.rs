#[cfg(target_os = "linux")]
use std::os::unix::fs::FileTypeExt as _;
use std::path::PathBuf;
#[cfg(any(target_os = "linux", test))]
use std::path::{Component, Path};

use super::error::Unavailable;

#[cfg(target_os = "linux")]
const DEV: &str = "/dev/";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Engine {
    Landlock { abi: u32 },
    Seatbelt,
}

impl Engine {
    #[must_use]
    pub fn words(&self) -> String {
        match self {
            Self::Landlock { abi } => format!("landlock ABI {abi}"),
            Self::Seatbelt => "seatbelt".to_owned(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    answer: Result<Engine, Unavailable>,
    devices: Vec<PathBuf>,
}

impl Probe {
    #[must_use]
    pub const fn ready(engine: Engine) -> Self {
        Self {
            answer: Ok(engine),
            devices: Vec::new(),
        }
    }

    #[must_use]
    pub const fn unavailable(why: Unavailable) -> Self {
        Self {
            answer: Err(why),
            devices: Vec::new(),
        }
    }

    #[must_use]
    pub fn with_devices(mut self, devices: Vec<PathBuf>) -> Self {
        if matches!(self.answer, Ok(Engine::Landlock { .. })) {
            self.devices = devices;
        }
        self
    }

    pub const fn answer(&self) -> &Result<Engine, Unavailable> {
        &self.answer
    }

    #[must_use]
    pub fn devices(&self) -> &[PathBuf] {
        &self.devices
    }

    #[must_use]
    pub fn detect() -> Self {
        #[cfg(target_os = "linux")]
        {
            let answer = super::linux::detect();
            let devices = if answer.is_ok() {
                gpu_devices(Path::new(DEV))
            } else {
                Vec::new()
            };
            Self { answer, devices }
        }
        #[cfg(target_os = "macos")]
        {
            Self {
                answer: super::macos::detect(),
                devices: Vec::new(),
            }
        }
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        {
            Self {
                answer: Err(Unavailable::NoEngine {
                    os: std::env::consts::OS,
                }),
                devices: Vec::new(),
            }
        }
    }
}

#[cfg(target_os = "linux")]
pub(super) fn gpu_devices(dev: &Path) -> Vec<PathBuf> {
    // WHY: a device folder that cannot be read, or an entry whose type cannot be read, lists no node so the
    // sandbox still confines the work folder and `/dev/null`.
    let Ok(entries) = std::fs::read_dir(dev) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let name = PathBuf::from(entry.file_name());
        if name.as_os_str() == "dri" && kind.is_dir() {
            for inside in std::fs::read_dir(entry.path())
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
            {
                if let Ok(kind) = inside.file_type() {
                    found.push((name.join(inside.file_name()), kind.is_char_device()));
                }
            }
        }
        found.push((name, kind.is_char_device()));
    }
    gpu_nodes(dev, found)
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn gpu_nodes(
    dev: &Path,
    found: impl IntoIterator<Item = (PathBuf, bool)>,
) -> Vec<PathBuf> {
    let mut nodes: Vec<PathBuf> = found
        .into_iter()
        .filter(|(path, is_node)| {
            if !*is_node {
                return false;
            }
            let parts: Vec<_> = path.components().collect();
            match parts.as_slice() {
                [Component::Normal(name)] => {
                    name.to_str().is_some_and(|name| name.starts_with("nvidia"))
                }
                [Component::Normal(folder), Component::Normal(name)] => {
                    folder.to_str() == Some("dri")
                        && name
                            .to_str()
                            .is_some_and(|name| name.starts_with("renderD"))
                }
                _ => false,
            }
        })
        .map(|(path, _)| dev.join(path))
        .collect();
    crate::sort::ord(&mut nodes);
    nodes.dedup();
    nodes
}
