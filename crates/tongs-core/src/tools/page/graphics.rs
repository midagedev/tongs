//! Whether the browser is asked to draw WebGL on the machine's graphics card, and what a run has found of it. A browser
//! with no GPU draws every frame in software, which on a machine with a card costs seconds of CPU time per look and
//! shows a frame count that is the machine's and not the page's. The look asks for the card once per run (Linux); where
//! the browser draws in software anyway, or does not start with the request, the look is the software look it was, and
//! the run remembers it, so no later look asks again.

#[cfg(any(target_os = "linux", test))]
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};

use super::PageError;
use super::look::Looked;
use super::report::{Card, NotUsed, Rendering};

/// The browser's request for the card: ANGLE on the system's EGL, which is the card where the machine has an EGL driver
/// for it, and the browser's own software rasteriser where it has none.
// PIN(2026-12-13): [m: one aarch64 Linux machine with an NVIDIA GPU and its EGL and Vulkan drivers, Chrome 160's headless
// shell, three Three.js pages, 3 looks each] `--use-angle=gl-egl` drew on the card (renderer "ANGLE (NVIDIA Corporation,
// NVIDIA GB10/PCIe, OpenGL ES 3.2)"), 241 frames in the window against 1 to 5 in software, 3.3 to 4.3 CPU-s against
// 16 to 45, and the same findings as the software look (0 errors on all nine looks). `--use-angle=vulkan` drew on the
// card too and was faster still (2.1 to 2.8 CPU-s) but made Three.js report "Shader Error 1282 - VALIDATE_STATUS false"
// on all nine looks (4 to 9 errors a page, a picture with fewer colours), which is a finding the software look does
// not have: not chosen. `--use-gl=egl`, `--enable-gpu --ignore-gpu-blocklist`, `--use-angle=gles` and `--use-angle=gl`
// left SwiftShader. With no EGL driver for the card, `--use-angle=gl-egl` drew in SwiftShader as the look did without it.
pub(super) const CARD_FLAG: &str = "--use-angle=gl-egl";

/// The folder of the device nodes.
pub(super) const DEV: &str = "/dev/";

/// The graphics device nodes a browser asked for the card may open for writing under a confining sandbox, each as the one
/// file it is, read from `folder` (the host's `/dev`) as the look starts: the nodes of its `dri` folder (`dri/card0`,
/// `dri/renderD128`: every vendor's open driver) and the proprietary NVIDIA driver's (`nvidiactl`, `nvidia0`,
/// `nvidia-uvm`, `nvidia-modeset`). A folder, a link and a file that is no device node are never listed, so no folder is
/// opened and nothing below a listed path can be made, removed or renamed. A machine with no card lists none; empty off
/// Linux.
// PIN(2026-12-13): [m: one aarch64 Linux machine with an NVIDIA GPU, a Landlock sandbox that lets a browser write only its
// profile and `/dev/null`, three looks] with no node granted the look drew in SwiftShader (16 to 18 CPU-s and 4 to 5
// frames on the two light pages); with `--sandbox off` the same request drew on the card (3.2 CPU-s, 240 frames).
#[cfg(target_os = "linux")]
pub(super) fn devices(folder: &Path) -> Vec<PathBuf> {
    use std::os::unix::fs::FileTypeExt as _;

    // R4 reason: a device folder that cannot be read, or an entry whose type cannot be read, lists no node: the browser is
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

/// The graphics device nodes are none off Linux.
#[cfg(not(target_os = "linux"))]
pub(super) fn devices(_folder: &Path) -> Vec<PathBuf> {
    Vec::new()
}

/// The paths below `folder` that [`devices`] lists among `found` (each path relative to it, with whether it is a device
/// node), in a fixed order: a node of the proprietary driver directly in it (`nvidia…`) and a node directly in its `dri`
/// folder.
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

/// What a look does about the card, from the seat's setting, what the run found, whether the sandbox confines the browser
/// and the device nodes `scan` finds (called only for a look that would ask).
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Plan {
    /// Whether the browser is asked for the card.
    pub(super) asks: bool,
    /// The nodes the confined browser may open: those found when it asks, none otherwise.
    pub(super) devices: Vec<PathBuf>,
    /// What the report says before the look: not asked, or asked for and no node to reach it by.
    pub(super) card: Card,
}

/// A look asks only where the setting is on and the run has not found software, and under a confining sandbox only where a
/// node was found to reach the card by: with none, the browser would draw in software whatever it is asked, so it is not
/// asked, the report says why, and the run keeps to software.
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

/// Whether a look asks the browser for the machine's graphics card (the config key `browser_gpu`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Graphics {
    /// It does, on Linux; the first look of a run decides, and a browser that draws in software, or does not start with
    /// the request, is not asked again in that run.
    Card,
    /// It does not: the browser draws as it does with no request, on the card only where it chooses one itself.
    #[default]
    Software,
}

impl Graphics {
    /// Whether a look asks, given what the run has found: only where the browser takes the request (Linux), and not
    /// after the run found it draws in software.
    pub(super) const fn asks(self, found: Found) -> bool {
        cfg!(target_os = "linux") && matches!(self, Self::Card) && !matches!(found, Found::Software)
    }
}

/// What a run has found of the card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Found {
    /// No look has asked.
    Untried,
    /// A look asked and the browser drew on a card.
    Card,
    /// A look asked and the browser drew in software, or did not start with the request.
    Software,
}

/// [`Found`], shared by the looks of one run: the seat is cloned for each, and the clones read and write one value.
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

/// What a look that asked for the card came to.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Judged {
    /// The look stands, and this is what the run found.
    Stands(Found, Card),
    /// The browser could not be used with the request: look again without it, for this reason.
    Again(NotUsed),
}

/// What the look that asked for the card came to: it stands when the browser started and drew, on the card or in
/// software; it is run again without the request when the browser did not answer with it, crashed with it, or had no
/// WebGL with it (a machine whose EGL driver has no device to draw on). An error
/// that is not the browser's answer (a profile that cannot be made, a cancel) stands, and nothing is found.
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
