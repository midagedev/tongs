//! The built-in file tools: `read`, `list`, `grep`, `write`, `edit` and `move`, all under the work-folder limit
//! (design §7.1).
//!
//! Every output that enters the model's context is bounded and deterministic: the same files give the same bytes, with
//! no time, pid or temporary path in them, and anything cut names what was dropped. Every tool plans from the
//! arguments (placing each path under a granted root) and re-resolves each path when it runs.

mod atomic;
mod edit;
mod grep;
mod list;
mod mv;
mod read;
mod tree;
mod work_files;
mod write;

use std::fs::File;
use std::io::{ErrorKind, Read as _};

use memchr::memchr;

pub use edit::EditTool;
pub use grep::GrepTool;
pub use list::{ListTool, overview};
pub use mv::MoveTool;
pub use read::ReadTool;
pub(crate) use tree::load_ignore;
pub use work_files::{Reach, WalkBounds, WorkFiles, list_work_files};
pub use write::WriteTool;

use super::error::ToolError;
use super::name::ToolName;
use super::seam::Bytes;
use super::support::{Stop, io_error, regular};
use crate::workfolder::{Opened, WorkPath};

/// The name of a built-in tool; a constant name always passes the rule, and a test proves it.
fn builtin_name(name: &str) -> Result<ToolName, ToolError> {
    ToolName::new(name)
}

/// What a file holds: text, or bytes that are not.
enum Content {
    /// UTF-8 with no NUL: a text file.
    Text(String),
    /// Anything else: an image, or a file no tool shows.
    Binary(Vec<u8>),
}

/// Reads an already-opened regular file no larger than `limit`, as text when it is UTF-8 with no NUL and as bytes
/// when it is not.
fn read_opened(
    mut file: File,
    len: u64,
    path: &WorkPath,
    limit: Bytes,
    stop: &Stop,
) -> Result<Content, ToolError> {
    let too_large = |bytes: u64| ToolError::FileTooLarge {
        path: path.shown().to_owned(),
        bytes: Bytes::new(bytes),
        limit,
    };
    if len > limit.get() {
        return Err(too_large(len));
    }
    stop.check()?;
    // One byte past the limit is enough to tell a file that grew since its length was read.
    let cap = usize::try_from(len).unwrap_or(0).saturating_add(1);
    let mut bytes = Vec::with_capacity(cap);
    (&mut file)
        .take(limit.get().saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| io_error("read", path, &error))?;
    if Bytes::of_len(bytes.len()) > limit {
        return Err(too_large(Bytes::of_len(bytes.len()).get()));
    }
    if memchr(0, &bytes).is_some() {
        return Ok(Content::Binary(bytes));
    }
    Ok(match String::from_utf8(bytes) {
        Ok(text) => Content::Text(text),
        Err(error) => Content::Binary(error.into_bytes()),
    })
}

/// Reads a whole file no larger than `limit`, as text when it is UTF-8 with no NUL and as bytes when it is not.
fn read_content(path: &WorkPath, limit: Bytes, stop: &Stop) -> Result<Content, ToolError> {
    // Opened below the granted root by descriptor, no link followed; what is read is the file that was opened, and a pipe,
    // a socket or a device that has taken the file's place is refused by name before a byte of it is read.
    let (file, len) = regular(
        path.open_file()
            .map_err(|error| io_error("read", path, &error))?,
        path,
    )?;
    read_opened(file, len, path, limit, stop)
}

/// Reads a whole UTF-8 text file no larger than `limit`; a file that is not text is [`ToolError::NotText`].
fn read_text(path: &WorkPath, limit: Bytes, stop: &Stop) -> Result<String, ToolError> {
    match read_content(path, limit, stop)? {
        Content::Text(text) => Ok(text),
        Content::Binary(_) => Err(ToolError::NotText {
            path: path.shown().to_owned(),
        }),
    }
}

/// Reads an existing UTF-8 text file no larger than `limit` before a `write` overwrites it, for its applied diff.
/// A missing file returns `Ok(Some(String::new()))`; a directory, special file, binary file, unreadable file or file
/// over `limit` returns `Ok(None)` so the write proceeds without a diff. Only cancellation stops the call.
pub(super) fn read_before_text(
    path: &WorkPath,
    limit: Bytes,
    stop: &Stop,
) -> Result<Option<String>, ToolError> {
    let (mut file, len) = match path.open_file() {
        Ok(Opened::File { file, len }) => (file, len),
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Some(String::new())),
        Ok(Opened::Dir | Opened::Special(_)) | Err(_) => return Ok(None),
    };
    if len > limit.get() {
        return Ok(None);
    }
    stop.check()?;
    let cap = usize::try_from(len).unwrap_or(0).saturating_add(1);
    let mut bytes = Vec::with_capacity(cap);
    if (&mut file)
        .take(limit.get().saturating_add(1))
        .read_to_end(&mut bytes)
        .is_err()
    {
        return Ok(None);
    }
    if Bytes::of_len(bytes.len()) > limit || memchr(0, &bytes).is_some() {
        return Ok(None);
    }
    Ok(String::from_utf8(bytes).ok())
}

/// `one` or `many`, by count.
fn plural<'a>(count: usize, one: &'a str, many: &'a str) -> &'a str {
    if count == 1 { one } else { many }
}

/// The longest prefix of `text` that is at most `max` bytes and ends on a character boundary.
fn prefix_within(text: &str, max: usize) -> &str {
    let mut end = max.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.get(..end).unwrap_or("")
}
