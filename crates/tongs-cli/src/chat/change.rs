use std::io::{ErrorKind, Read as _};
use std::time::Duration;

use serde::Deserialize;
use similar::{Algorithm, TextDiff};
use tongs_core::workfolder::{Opened, Special, WorkPath};

pub(crate) const PREVIEW_BYTES: u64 = 1024 * 1024;

const DIFF_TIME: Duration = Duration::from_millis(50);

const CONTEXT: usize = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Change {
    pub(crate) diff: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NoDiff {
    Arguments,
    Missing,
    Folder,
    Special(Special),
    TooLarge,
    NotText,
    Unreadable(ErrorKind),
    NoMatch,
    Ambiguous(usize),
    NoChange,
}

impl NoDiff {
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

pub(crate) fn previews(tool: &str) -> bool {
    matches!(tool, "write" | "edit")
}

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

fn diff(before: &str, after: &str) -> Result<Change, NoDiff> {
    if before == after {
        return Err(NoDiff::NoChange);
    }
    let diff = TextDiff::configure()
        .algorithm(Algorithm::Myers)
        .timeout(DIFF_TIME)
        .diff_lines(before, after);
    let text = diff.unified_diff().context_radius(CONTEXT).to_string();
    Ok(Change { diff: text })
}

#[cfg(test)]
mod tests;
