#![cfg(test)]

mod added_folders;
mod approval;
mod checks;
mod files;
mod memory;
mod modes;
mod notebook;
mod outside_reads;
mod overview;
mod protected;
mod read_images;
mod registry;
#[cfg(unix)]
mod sandbox;
mod seat;
mod shared_temp;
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
