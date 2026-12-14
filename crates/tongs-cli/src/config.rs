//! The config file (design §11.2): where it is, what it holds, how the command line, the environment and the file's
//! engines combine into the settings a command runs with, and `tongs config`, which shows the result.
//!
//! - [`path`]: where the file is, per platform and environment (pure).
//! - [`json`]: JSON text read to a value, refusing a key given twice (pure).
//! - [`mod@file`]: the value walked into typed settings; every refusal names its key (pure).
//! - [`ask_budget`]: the `ask_budget` setting, on or off.
//! - [`browser_gpu`]: the `browser_gpu` setting, on or off.
//! - [`history`]: the `history` setting, on or off.
//! - [`keyboard_probe`]: the `keyboard_probe` setting, off or the milliseconds the start waits for the terminal's answer.
//! - [`memory`]: the `memory` setting, on or off.
//! - [`overview`]: the `overview` setting, on or off.
//! - [`page_check`]: the `page_check` setting, on or off.
//! - [`mod@todo`]: the `todo` setting (on or off) and the `todo_nudge` setting (off or once).
//! - [`load`]: the file read from disk, and `--init`'s starter written.
//! - [`percent`]: the share of the context window at which the chat compacts, checked in one place (pure).
//! - [`resolve`]: the one rule that combines flags, environment and the chosen engine (pure).
//! - [`command`]: `tongs config`.
//! - [`error`]: the refusals, one enum.

mod ask_budget;
mod browser_gpu;
mod command;
mod edit;
mod error;
mod file;
mod history;
mod json;
mod keyboard_probe;
mod keys;
mod load;
mod memory;
mod overview;
mod page_check;
mod path;
mod percent;
mod resolve;
mod skills;
mod todo;

use std::path::Path;

use crate::app::Env;
use crate::state_dir::Os;

// Only a test of the chat names the setting's type; the code reads it off `Resolved`.
#[cfg(test)]
pub(crate) use browser_gpu::BrowserGpu;
pub(crate) use command::{lines, show};
pub(crate) use edit::save_project_hook_trust;
pub(crate) use error::Error;
#[cfg(test)]
pub(crate) use file::File;
#[cfg(test)]
pub(crate) use file::STOP_CHECK;
pub(crate) use file::{
    CompactAt, ENGINE, HOOK, HOOKS, HooksConfig, MCP_SERVER, McpServer, PERMISSIONS, SHOW, Shape,
    TOP, TrustedProjectHook, normalize_sha256,
};
pub(crate) use history::History;
pub(crate) use keyboard_probe::KeyboardProbe;
#[cfg(test)]
pub(crate) use keys::every_key;
pub(crate) use keys::{Listed, chat_text, listed, settable};
pub(crate) use memory::Memory;
pub(crate) use overview::Overview;
pub(crate) use page_check::PageCheck;
#[cfg(test)]
pub(crate) use path::Named;
pub(crate) use path::{Place, dir};
pub(crate) use percent::Percent;
pub(crate) use resolve::{
    Address, ENDPOINT_VAR, Flags, MOTION_WORDS, Origin, Pick, Resolved, Setting, show_key,
};
pub(crate) use skills::Skills;
pub(crate) use todo::{TodoListing, TodoNudge};
// Only the tests of other modules name a variable or build a value with its origin; the code reads them off a setting.
#[cfg(test)]
pub(crate) use resolve::{Given, Var};

/// The settings for `flags`: the config file found by `config`, `$TONGS_CONFIG` or the platform, read and resolved
/// against the environment.
///
/// # Errors
///
/// Whatever [`load::load`] and [`resolve::resolve`] refuse.
pub(crate) fn settings(
    os: Os,
    config: Option<&Path>,
    flags: &Flags<'_>,
    env: Env<'_>,
) -> Result<Resolved, Error> {
    resolve::resolve(&load::load(os, config, env)?, flags, env)
}

#[cfg(test)]
mod tests;
