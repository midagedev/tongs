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
#[cfg(test)]
pub(crate) use resolve::{Given, Var};
pub(crate) use skills::Skills;
pub(crate) use todo::{TodoListing, TodoNudge};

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
