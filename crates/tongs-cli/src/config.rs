mod ask_budget;
mod cache_release;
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
mod path;
mod percent;
mod resolve;
mod skills;
mod todo;

use std::path::{Path, PathBuf};

use crate::app::Env;
use crate::state_dir::Os;

pub(crate) use cache_release::CacheRelease;
pub(crate) use command::{lines, show};
pub(crate) use edit::save_project_hook_trust;
pub(crate) use error::Error;
#[cfg(test)]
pub(crate) use file::File;
#[cfg(test)]
pub(crate) use file::Name;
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
#[cfg(test)]
pub(crate) use path::Named;
pub(crate) use path::{Place, dir};
pub(crate) use percent::Percent;
pub(crate) use resolve::{
    Address, ENDPOINT_VAR, Flags, MOTION_WORDS, Origin, Pick, Resolved, Setting, show_key,
};
#[cfg(test)]
pub(crate) use resolve::{Chosen, Given, Var};
pub(crate) use skills::Skills;
pub(crate) use todo::{TodoListing, TodoNudge};

pub(crate) fn folder_of(work: Option<&Path>, here: crate::app::Here<'_>) -> Option<PathBuf> {
    work.map(Path::to_path_buf).or_else(|| here().ok())
}

pub(crate) fn settings(
    os: Os,
    config: Option<&Path>,
    flags: &Flags<'_>,
    env: Env<'_>,
) -> Result<Resolved, Error> {
    resolve::resolve(
        &load::load(os, config, env)?.in_folder(flags.folder),
        flags,
        env,
    )
}

#[cfg(test)]
mod tests;
