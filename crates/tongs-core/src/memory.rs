//! Memory: what a later session should know, in files the person can read (design §7.7).
//!
//! Two plain-text files, `user.md` for every folder and one file a work folder, hold one note a line:
//! `- YYYY-MM-DD text`. No database, no index, no hidden store: a person reads them, edits them and deletes them, and a
//! missing file is no memory. A host reads both when a session is created and tells the model once, as a context note
//! (`NoteKind::Memory`); the model adds and removes notes through the `remember` and `forget` tools
//! ([`crate::tools::RememberTool`], [`crate::tools::ForgetTool`]), which reach only these two files.
//!
//! This module is the model of the files and the file work. Where the files are, which day it is and whether memory is on
//! are the host's, handed in as values ([`Places`], [`Today`]): the library reads no environment and no clock (R18).

mod error;
mod line;
mod notebook;

pub use error::MemoryError;
pub use line::{Day, FILE_MAX, LINE_MAX, Line, NoteText, Scope};
pub use notebook::{Notebook, Notes, Places, Saved, Today};
