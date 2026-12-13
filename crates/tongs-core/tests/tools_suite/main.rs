//! The tools and the work-folder limit, driven directly: the registry and its schema check, the approval gate, the file
//! tools on a temporary directory, the work-folder resolver on a real disk, and `shell` on fixed commands. One test
//! crate, seven subjects, one shared `support` (the shape of `tongs-fake`'s tests). No test lets a model choose a command
//! (AGENTS.md "Never"): every command here is a literal in this directory.
#![cfg(test)]

mod added_folders;
mod approval;
mod checks;
mod files;
mod memory;
mod modes;
mod notebook;
mod overview;
mod protected;
mod read_images;
mod registry;
#[cfg(unix)]
mod sandbox;
mod seat;
mod shell;
#[cfg(unix)]
mod special_files;
mod support;
mod tell;
#[cfg(unix)]
mod tilde;
mod todo;
mod work_files;
#[cfg(unix)]
mod workfolder;
