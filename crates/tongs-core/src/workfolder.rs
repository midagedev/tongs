pub(crate) mod beneath;
mod error;
#[cfg(test)]
mod fake;
mod folder;
mod lexical;
mod walk;

pub use beneath::{Opened, Special};
pub use error::{RootFault, WorkFolderError};
pub use folder::{Access, GrantOutcome, OutsideReads, WorkFolder, WorkPath};
pub use lexical::PathFault;
