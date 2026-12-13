//! The work folder: the roots a tool may touch, the resolver that places a path under one of them, and `WorkPath`, the
//! proof that it did (design §7.4).
//!
//! Every path a tool plan holds is resolved with its symlinks followed and must lie under a root the host granted. One
//! outside is `outside_work_folder` before any approval, and the run resolves it again. The resolver reads names, and a
//! name read once is not a place, so what a tool does to a path it opens by descriptor: `beneath::Dir` holds the
//! granted root open and opens the resolver's link-free names below it with no link followed, so a directory swapped for
//! a link between the check and the use is a refusal, never a place outside. This is a limit, not a sandbox: it binds the
//! file tools, no process a command starts.
//!
//! The resolver is split so its forms are tested everywhere: `lexical` reads path text under the POSIX or the Windows
//! grammar and compares components, and `walk` follows symlinks against a `Probe` that is the real disk in production
//! and a map of names in tests.

pub(crate) mod beneath;
mod error;
#[cfg(test)]
mod fake;
mod folder;
mod lexical;
mod walk;

pub use beneath::{Opened, Special};
pub use error::{RootFault, WorkFolderError};
pub use folder::{Access, GrantOutcome, WorkFolder, WorkPath};
pub use lexical::PathFault;
