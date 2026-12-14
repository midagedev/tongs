#[cfg(any(target_os = "linux", test))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::PageError;
use super::look::Looked;
use super::report::{Card, NotUsed, Rendering};

// PIN(2026-12-13): [m: one aarch64 Linux machine with an NVIDIA GPU and its EGL and Vulkan drivers, Chrome 160's headless
// shell, three Three.js pages, 3 looks each] `--use-angle=gl-egl` drew on the card (renderer "ANGLE (NVIDIA Corporation,
// NVIDIA GB10/PCIe, OpenGL ES 3.2)"), 241 frames in the window against 1 to 5 in software, 3.3 to 4.3 CPU-s against
// 16 to 45, and the same findings as the software look (0 errors on all nine looks). `--use-angle=vulkan` drew on the
// card too and was faster still (2.1 to 2.8 CPU-s) but made Three.js report "Shader Error 1282 - VALIDATE_STATUS false"
// on all nine looks (4 to 9 errors a page, a picture with fewer colours), which is a finding the software look does
// not have: not chosen. `--use-gl=egl`, `--enable-gpu --ignore-gpu-blocklist`, `--use-angle=gles` and `--use-angle=gl`
// left SwiftShader. With no EGL driver for the card, `--use-angle=gl-egl` drew in SwiftShader as the look did without it.
pub(super) const CARD_FLAG: &str = "--use-angle=gl-egl";

pub(super) const DEV: &str = "/dev/";

// PIN(2026-12-13): [m: one aarch64 Linux machine with an NVIDIA GPU, a Landlock sandbox that lets a browser write only its
// profile and `/dev/null`, three looks] with no node granted the look drew in SwiftShader (16 to 18 CPU-s and 4 to 5
// frames on the two light pages); with `--sandbox off` the same request drew on the card (3.2 CPU-s, 240 frames).
#[cfg(target_os = "linux")]
pub(super) fn devices(folder: &Path) -> Vec<PathBuf> {
    use std::os::unix::fs::FileTypeExt as _;

    // WHY: a device folder that cannot be read, or an entry whose type cannot be read, lists no node: the browser is
    // then not asked for the card and the report says no node was found (`graphics:`).
    let Ok(entries) = std::fs::read_dir(folder) else {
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
    nodes(folder, found)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn devices(_folder: &Path) -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(any(target_os = "linux", test))]
pub(super) fn nodes(
    folder: &Path,
    found: impl IntoIterator<Item = (PathBuf, bool)>,
) -> Vec<PathBuf> {
    let mut nodes: Vec<PathBuf> = found
        .into_iter()
        .filter(|(path, is_node)| {
            let parts: Vec<_> = path.components().map(Component::as_os_str).collect();
            *is_node
                && match parts.as_slice() {
                    [name] => name.to_string_lossy().starts_with("nvidia"),
                    [folder, _] => *folder == "dri",
                    _ => false,
                }
        })
        .map(|(path, _)| folder.join(path))
        .collect();
    crate::sort::ord(&mut nodes);
    nodes
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    pub(super) asks: bool,
    pub(super) devices: Vec<PathBuf>,
    pub(super) card: Card,
}

pub(super) fn plan(
    graphics: Graphics,
    found: Found,
    confined: bool,
    scan: impl FnOnce() -> Vec<PathBuf>,
) -> Plan {
    if !graphics.asks(found) {
        return Plan {
            asks: false,
            devices: Vec::new(),
            card: Card::NotAsked,
        };
    }
    let devices = scan();
    if confined && devices.is_empty() {
        return Plan {
            asks: false,
            devices,
            card: Card::NotUsed(NotUsed::NoNode),
        };
    }
    Plan {
        asks: true,
        devices,
        card: Card::NotAsked,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Graphics {
    Card,
    #[default]
    Software,
}

impl Graphics {
    pub(super) const fn asks(self, found: Found) -> bool {
        cfg!(target_os = "linux") && matches!(self, Self::Card) && !matches!(found, Found::Software)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Found {
    Untried,
    Card,
    Software,
}

#[derive(Clone, Debug)]
pub(super) struct Memory(Arc<AtomicU8>);

impl Memory {
    pub(super) fn new() -> Self {
        Self(Arc::new(AtomicU8::new(0)))
    }

    pub(super) fn get(&self) -> Found {
        match self.0.load(Ordering::Acquire) {
            1 => Found::Card,
            2 => Found::Software,
            _ => Found::Untried,
        }
    }

    pub(super) fn set(&self, found: Found) {
        let value = match found {
            Found::Untried => 0,
            Found::Card => 1,
            Found::Software => 2,
        };
        self.0.store(value, Ordering::Release);
    }
}

impl PartialEq for Memory {
    fn eq(&self, other: &Self) -> bool {
        self.get() == other.get()
    }
}

impl Eq for Memory {}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Judged {
    Stands(Found, Card),
    Again(NotUsed),
}

pub(super) fn judge(looked: &Result<Looked, PageError>) -> Judged {
    match looked {
        Ok(looked) if looked.report.crashed => Judged::Again(NotUsed::Crashed),
        Ok(looked) => match looked.report.rendering {
            Rendering::Hardware(_) => Judged::Stands(Found::Card, Card::Used),
            Rendering::Software(_) => {
                Judged::Stands(Found::Software, Card::NotUsed(NotUsed::DrewInSoftware))
            }
            Rendering::NoWebGl | Rendering::Unknown => Judged::Again(NotUsed::NoRenderer),
        },
        Err(PageError::NoAnswer { .. }) => Judged::Again(NotUsed::NoAnswer),
        Err(_) => Judged::Stands(Found::Untried, Card::NotAsked),
    }
}

#[cfg(test)]
mod tests;
