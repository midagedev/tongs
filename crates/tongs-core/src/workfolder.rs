//! The work folder: the roots a tool may touch, the resolver that places a path under one of them, and `WorkPath`, the
//! proof that it did (design §7.4).
//!
//! Every path a tool plan holds is resolved with its symlinks followed and must lie under a root the host granted. One
//! outside is `outside_work_folder` before any approval, and the run resolves it again. This is a limit, not a
//! sandbox: a change between the check and the use can slip through, and it binds no process a command starts.
//!
//! The resolver is split so its forms are tested everywhere: `lexical` reads path text under the POSIX or the Windows
//! grammar and compares components, and `walk` follows symlinks against a `Probe` that is the real disk in production
//! and a map of names in tests.

mod error;
#[cfg(test)]
mod fake;
mod folder;
mod lexical;
mod walk;

pub use error::{RootFault, WorkFolderError};
pub use folder::{Access, WorkFolder, WorkPath};
pub use lexical::PathFault;
