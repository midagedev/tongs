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

use std::io::Read as _;

pub use edit::EditTool;
pub use grep::GrepTool;
pub use list::ListTool;
pub use mv::MoveTool;
pub use read::ReadTool;
pub use work_files::{Reach, WalkBounds, WorkFiles, list_work_files};
pub use write::WriteTool;

use super::error::ToolError;
use super::name::ToolName;
use super::plan::Plan;
use super::seam::Bytes;
use super::support::{Stop, io_error};
use crate::workfolder::WorkPath;

/// The error for a plan that another tool made: its effects are not the shape this tool plans.
fn foreign_plan(plan: &Plan) -> ToolError {
    ToolError::BadArguments {
        tool: plan.tool().to_string(),
        detail: "the plan was not made by this tool".to_owned(),
    }
}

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

/// Reads a whole file no larger than `limit`, as text when it is UTF-8 with no NUL and as bytes when it is not.
fn read_content(path: &WorkPath, limit: Bytes, stop: &Stop) -> Result<Content, ToolError> {
    // Opened below the granted root by descriptor, no link followed; what is read is the file that was opened.
    let mut file = path
        .open_file()
        .map_err(|error| io_error("read", path, &error))?;
    let meta = file
        .metadata()
        .map_err(|error| io_error("read", path, &error))?;
    if meta.is_dir() {
        return Err(ToolError::NotAFile {
            path: path.shown().to_owned(),
        });
    }
    let too_large = |bytes: u64| ToolError::FileTooLarge {
        path: path.shown().to_owned(),
        bytes: Bytes::new(bytes),
        limit,
    };
    if meta.len() > limit.get() {
        return Err(too_large(meta.len()));
    }
    stop.check()?;
    // One byte past the limit is enough to tell a file that grew since its length was read.
    let mut bytes = Vec::new();
    (&mut file)
        .take(limit.get().saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|error| io_error("read", path, &error))?;
    if Bytes::of_len(bytes.len()) > limit {
        return Err(too_large(Bytes::of_len(bytes.len()).get()));
    }
    Ok(match String::from_utf8(bytes) {
        Ok(text) if !text.contains('\0') => Content::Text(text),
        Ok(text) => Content::Binary(text.into_bytes()),
        Err(error) => Content::Binary(error.into_bytes()),
    })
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
