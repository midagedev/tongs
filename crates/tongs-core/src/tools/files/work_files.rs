use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::tree::{Budget, Cut, Flow, Found, Kind, Walker};
use crate::tools::error::ToolError;
use crate::tools::support::{blocking, io_error};
use crate::workfolder::WorkFolder;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkBounds {
    pub entries: usize,
    pub depth: usize,
    pub set_aside: usize,
}

impl WalkBounds {
    // PIN(2026-12-11): design values, not measured. 20 000 entries keep the list a few MiB in memory and the one walk
    // short on a source tree; 12 levels is deeper than a source tree goes; 100 000 set-aside names (five times the
    // entries) let a tree full of ignored build output be walked past without making the bound the first thing it
    // hits. A tree past any of them says its list is cut.
    pub const MENTION: Self = Self {
        entries: 20_000,
        depth: 12,
        set_aside: 100_000,
    };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Whole,
    CutAtEntries,
    CutAtSetAside,
    CutAtDepth,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkFiles {
    pub files: Vec<String>,
    pub reach: Reach,
    pub not_utf8: usize,
    pub links: usize,
    pub specials: usize,
    pub unreadable: usize,
}

pub async fn list_work_files(
    work: &WorkFolder,
    bounds: WalkBounds,
    cancel: &CancellationToken,
) -> Result<WorkFiles, ToolError> {
    let work = work.clone();
    blocking(cancel, move |stop| {
        let start = work.resolve(".")?;
        let held = start
            .open_dir()
            .map_err(|error| io_error("list", &start, &error))?;
        let mut walker = Walker::new(&start, stop)
            .skipping_unreadable()
            .without_sizes()
            .bounded(Budget {
                entries: bounds.entries,
                set_aside: bounds.set_aside,
            });
        let mut files = Vec::new();
        let (mut links, mut specials, mut at_depth) = (0_usize, 0_usize, false);
        walker.walk(&Arc::new(held), bounds.depth, &mut |found: Found| {
            match found.kind {
                Kind::File(_) => files.push(found.rel),
                Kind::Link => links += 1,
                Kind::Special(_) => specials += 1,
                Kind::Dir => {
                    if found.rel.matches('/').count() + 1 >= bounds.depth {
                        at_depth = true;
                    }
                }
            }
            Flow::Continue
        })?;
        let reach = match (walker.cut, at_depth) {
            (Cut::AtEntries, _) => Reach::CutAtEntries,
            (Cut::AtSetAside, _) => Reach::CutAtSetAside,
            (Cut::Whole, true) => Reach::CutAtDepth,
            (Cut::Whole, false) => Reach::Whole,
        };
        Ok(WorkFiles {
            files,
            reach,
            not_utf8: walker.left.not_utf8,
            links,
            specials,
            unreadable: walker.left.unreadable,
        })
    })
    .await
}
