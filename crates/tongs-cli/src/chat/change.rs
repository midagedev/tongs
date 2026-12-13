//! What a file tool's call would change, for its approval card: the file as it is against what the call would leave,
//! as a unified diff and its added and removed line counts.
//!
//! The card is drawn while the core waits for the decision, so the file read here is the file the call would change.
//! `write` leaves its `content`; `edit` leaves the file with its one replacement, made by the core's rule (`old_text`
//! must match in exactly one place, overlapping places counted). A call the core would refuse, and a file that is not
//! text or is too large to read here, get no diff: the card says why instead, never a diff of a guess.

use std::io::{ErrorKind, Read as _};
use std::time::Duration;

use serde::Deserialize;
use similar::{Algorithm, ChangeTag, TextDiff};
use tongs_core::workfolder::{Opened, Special, WorkPath};

/// The largest file read for a card: the read and the diff run on the chat's thread, between two frames.
pub(crate) const PREVIEW_BYTES: u64 = 1024 * 1024;

/// How long the diff may search for the fewest changed lines; past it, the diff is still exact but may be longer.
const DIFF_TIME: Duration = Duration::from_millis(50);

/// The lines of context around each change.
const CONTEXT: usize = 3;

/// A call's change to one file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    /// The change as unified-diff hunks (`@@` headers, `+`, `-` and context lines), with no file header lines.
    pub(crate) diff: String,
    /// Lines the call adds.
    pub(crate) added: usize,
    /// Lines the call removes.
    pub(crate) removed: usize,
}

impl Change {
    /// The counts as the card's title and the finished row write them: `+4 −1`, a side with none left out.
    pub(crate) fn size(&self) -> String {
        match (self.added, self.removed) {
            (0, 0) => String::new(),
            (added, 0) => format!("+{added}"),
            (0, removed) => format!("−{removed}"),
            (added, removed) => format!("+{added} −{removed}"),
        }
    }
}

/// Why a call's card shows no diff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoDiff {
    /// The arguments are not the tool's.
    Arguments,
    /// `edit` on a file that is not there.
    Missing,
    /// The path is a folder.
    Folder,
    /// The path is a named pipe, a socket or a device, which is not read.
    Special(Special),
    /// The file is larger than [`PREVIEW_BYTES`].
    TooLarge,
    /// The file is not UTF-8 text.
    NotText,
    /// The file could not be read (the I/O error's kind).
    Unreadable(ErrorKind),
    /// `old_text` matches nowhere.
    NoMatch,
    /// `old_text` matches in this many places.
    Ambiguous(usize),
    /// The file would be left as it is.
    NoChange,
}

impl NoDiff {
    /// Why, in a few words.
    pub(crate) fn words(&self) -> String {
        match self {
            Self::Arguments => "the arguments are not the tool's".to_owned(),
            Self::Missing => "the file is not there".to_owned(),
            Self::Folder => "the path is a folder".to_owned(),
            Self::Special(what) => format!("the path is a {what}"),
            Self::TooLarge => format!("the file is over {} KiB", PREVIEW_BYTES / 1024),
            Self::NotText => "the file is not text".to_owned(),
            Self::Unreadable(kind) => format!("the file could not be read ({kind})"),
            Self::NoMatch => "old_text is not in the file".to_owned(),
            Self::Ambiguous(count) => format!("old_text matches {count} places"),
            Self::NoChange => "the file would stay as it is".to_owned(),
        }
    }
}

#[derive(Deserialize)]
struct WriteArgs {
    content: String,
}

#[derive(Deserialize)]
struct EditArgs {
    old_text: String,
    new_text: String,
}

/// The file as it is: its text, or `None` when there is no file. It is opened below its work folder's root with no link
/// followed ([`WorkPath::open_file`]), and what is shown is the file that was opened: a folder of the path swapped for a link
/// since the call was planned is `Unreadable`, never a file outside the folder shown in a card.
///
/// # Errors
///
/// A folder, a pipe, a socket or a device (none is opened for its content), a file over [`PREVIEW_BYTES`], one that is not text,
/// or one that could not be read.
pub(crate) fn current(path: &WorkPath) -> Result<Option<String>, NoDiff> {
    let (mut file, len) = match path.open_file() {
        Ok(Opened::File { file, len }) => (file, len),
        Ok(Opened::Dir) => return Err(NoDiff::Folder),
        Ok(Opened::Special(what)) => return Err(NoDiff::Special(what)),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(NoDiff::Unreadable(error.kind())),
    };
    if len > PREVIEW_BYTES {
        return Err(NoDiff::TooLarge);
    }
    // One byte past the bound is enough to tell a file that grew since its length was read.
    let mut bytes = Vec::new();
    (&mut file)
        .take(PREVIEW_BYTES.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| NoDiff::Unreadable(error.kind()))?;
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > PREVIEW_BYTES {
        return Err(NoDiff::TooLarge);
    }
    let text = String::from_utf8(bytes).map_err(|_| NoDiff::NotText)?;
    if text.contains('\0') {
        return Err(NoDiff::NotText);
    }
    Ok(Some(text))
}

/// Whether `tool`'s card shows a diff: the built-in `write` and `edit`.
pub(crate) fn previews(tool: &str) -> bool {
    matches!(tool, "write" | "edit")
}

/// What `tool` called with `arguments` would change in a file whose text is `before` (`None`: no file): `write`'s
/// content, or `edit`'s one replacement.
///
/// # Errors
///
/// A call the core would refuse (arguments not the tool's, `edit` on no file or with no single match), one that
/// changes nothing, and a tool [`previews`] does not name ([`NoDiff::Arguments`]).
pub(crate) fn change(tool: &str, arguments: &str, before: Option<&str>) -> Result<Change, NoDiff> {
    let after = match tool {
        "write" => serde_json::from_str::<WriteArgs>(arguments)
            .map(|args| args.content)
            .map_err(|_| NoDiff::Arguments),
        "edit" => serde_json::from_str::<EditArgs>(arguments)
            .map_err(|_| NoDiff::Arguments)
            .and_then(|args| replaced(before.ok_or(NoDiff::Missing)?, &args)),
        _ => Err(NoDiff::Arguments),
    }?;
    diff(before.unwrap_or_default(), &after)
}

/// `text` with `edit`'s one replacement, by the core's rule.
fn replaced(text: &str, args: &EditArgs) -> Result<String, NoDiff> {
    if args.old_text.is_empty() {
        return Err(NoDiff::Arguments);
    }
    let starts = match_starts(text, &args.old_text);
    let [at] = starts.as_slice() else {
        return Err(if starts.is_empty() {
            NoDiff::NoMatch
        } else {
            NoDiff::Ambiguous(starts.len())
        });
    };
    let mut out = String::with_capacity(text.len() + args.new_text.len());
    out.push_str(text.get(..*at).unwrap_or_default());
    out.push_str(&args.new_text);
    out.push_str(text.get(at + args.old_text.len()..).unwrap_or_default());
    Ok(out)
}

/// Where `needle` starts in `haystack`, every place including overlapping ones (the core's count: `aa` is in `aaa`
/// twice).
fn match_starts(haystack: &str, needle: &str) -> Vec<usize> {
    let mut starts = Vec::new();
    let mut from = 0;
    while let Some(found) = haystack.get(from..).and_then(|rest| rest.find(needle)) {
        let at = from + found;
        starts.push(at);
        from = at
            + haystack
                .get(at..)
                .and_then(|rest| rest.chars().next())
                .map_or(1, char::len_utf8);
    }
    starts
}

/// The unified diff of `before` against `after`, and its counts.
fn diff(before: &str, after: &str) -> Result<Change, NoDiff> {
    if before == after {
        return Err(NoDiff::NoChange);
    }
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .timeout(DIFF_TIME)
        .diff_lines(before, after);
    let (mut added, mut removed) = (0, 0);
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let text = diff.unified_diff().context_radius(CONTEXT).to_string();
    Ok(Change {
        diff: text,
        added,
        removed,
    })
}

#[cfg(test)]
mod tests;
