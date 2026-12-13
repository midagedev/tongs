//! The files of the work folder as a list the host keeps for the composer's `@` mention: one walk, bounded in what it
//! visits, in the names it reads and sets aside, and in how deep it goes, over the walk `list` and `grep` share
//! ([`Walker`]): `.git` never entered, `.gitignore` rules honoured, symbolic links never followed, names in byte order.
//!
//! The list is paths only: no file is opened and no size is read. A path that leaves the list is counted, never dropped
//! without a count: names that are not UTF-8, symbolic links, named pipes, sockets and devices, and each folder that could
//! not be read.
//!
//! # What the bounds say of the work
//!
//! The walk reads at most as many names of one directory as it may still visit, plus one ([`Walker`] has the rule). So
//! a directory of millions of names is not read whole, and **within such a directory the names kept are the first the
//! operating system returned, not the first by name**; the list is then cut ([`Reach::CutAtEntries`]). Names set aside
//! (hidden by `.gitignore`, or not UTF-8) are bounded by [`WalkBounds::set_aside`] for the whole walk
//! ([`Reach::CutAtSetAside`]). The walk is depth first in byte order, so a cut list holds the first folders and not the
//! shallowest paths.

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::tree::{Budget, Cut, Flow, Found, Kind, Walker};
use crate::tools::error::ToolError;
use crate::tools::support::{blocking, io_error};
use crate::workfolder::WorkFolder;

/// The bounds of one walk.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WalkBounds {
    /// The most entries (files and folders) the walk visits: the list is bounded by it, and so is the number of names
    /// the walk holds in memory and reads from one directory (at most this many still to visit, plus one).
    pub entries: usize,
    /// The deepest level of folders entered; 1 is the work folder's own entries.
    pub depth: usize,
    /// The most names the whole walk sets aside, hidden by `.gitignore` rules or not UTF-8: the work of reading a
    /// directory whose names are all set aside is bounded by it.
    pub set_aside: usize,
}

impl WalkBounds {
    /// What the composer's `@` mention walks with.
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

/// Whether the walk reached everything it was to list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    /// Every entry below the work folder was visited.
    Whole,
    /// The walk stopped at [`WalkBounds::entries`] (an entry past it was met, or a directory held more names than the
    /// walk could still visit): files exist that are not in the list.
    CutAtEntries,
    /// The walk stopped at [`WalkBounds::set_aside`]: it set aside more names than that: files exist that are not in the
    /// list.
    CutAtSetAside,
    /// A folder lay at [`WalkBounds::depth`] and was not entered: it may hold files that are not in the list.
    CutAtDepth,
}

/// What one walk found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkFiles {
    /// The files' paths below the work folder, `/`-separated, in byte order folder by folder.
    pub files: Vec<String>,
    /// Whether a bound cut the walk.
    pub reach: Reach,
    /// Names that are not valid UTF-8, left out.
    pub not_utf8: usize,
    /// Symbolic links, left out (a link is not followed, and a link to a file is not a file of the folder).
    pub links: usize,
    /// Named pipes, sockets and devices, left out (none is a file of the folder, and none is opened).
    pub specials: usize,
    /// Folders below the work folder that could not be read, left out whole.
    pub unreadable: usize,
}

/// Walks the work folder's start folder once, off the async runtime, within `bounds`.
///
/// # Errors
///
/// The folder cannot be resolved or read ([`ToolError`] from the work-folder limit and the start folder's own read);
/// [`ToolError::Cancelled`] when `cancel` fires or the future is dropped.
///
/// # Cancel safety
///
/// Reads only: dropped, nothing has changed, and the walk ends at its next folder.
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
                    // A folder at the last level is not entered: it may hold files, and the list says it is cut.
                    if found.rel.matches('/').count() + 1 >= bounds.depth {
                        at_depth = true;
                    }
                }
            }
            Flow::Continue
        })?;
        // A bound that ended the walk outranks a folder that was only not entered.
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
