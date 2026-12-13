//! `ToolError`: every way a tool call is refused or fails, by name (R3, design §12).
//!
//! Each variant has two texts. `Display` is for a person: `<name>: <what> — <next step>`, printed as is by the CLI and
//! sent by ACP. [`ToolError::for_model`] is for the model: one sentence, what happened and what to do next, written
//! so a small local model can act on it.

use std::io;

use thiserror::Error;

use super::approval::{ApprovalError, Bar};
use super::output::ToolOutput;
use super::page::PageError;
use super::seam::Bytes;
use super::shell::ExecError;
use crate::image::{ImageError, ImageMedia, ImagesFull, SizeText};
use crate::mcp::McpError;
use crate::memory::MemoryError;
use crate::outbox::OutboxError;
use crate::sight::Sight;
use crate::skills::SkillError;
use crate::todo::TodoError;
use crate::workfolder::{Special, WorkFolderError};

/// How many line numbers an ambiguous edit names.
// PIN(2026-12-09): design value; enough for a model to pick one place to widen, few enough to stay one line.
pub(crate) const AMBIGUOUS_LINES_SHOWN: usize = 5;

/// How many characters of each side of the first difference an edit's `no_match` shows.
// PIN(2026-12-11): design value; enough to see a missing comma, a carriage return or an indent, short enough that a
// model that repeats the call does not repeat a page of text back.
pub(crate) const MISMATCH_SHOWN: usize = 24;

/// Where an edit's `old_text` first stops being the file's text: what a model that got it wrong needs to change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Near {
    /// Not even the first character of `old_text` is in the file.
    Nowhere {
        /// That character.
        first: char,
    },
    /// The longest prefix of `old_text` that occurs in the file, at its first occurrence.
    Prefix {
        /// How many characters of `old_text` occur there.
        chars: usize,
        /// The 1-based line the prefix starts on.
        line: usize,
        /// What `old_text` has next, as many characters as `MISMATCH_SHOWN` allows.
        wanted: String,
        /// What the file has there, as many characters as `MISMATCH_SHOWN` allows; empty at the end of the file.
        found: String,
    },
}

/// How a person is told which tools exist, after an unknown tool's name.
fn tools_are(known: &[String]) -> String {
    if known.is_empty() {
        "this session has no tools".to_owned()
    } else {
        format!("the tools are {}", known.join(", "))
    }
}

/// How the model is told which tools exist, in the unknown tool's refusal.
fn tools_are_for_model(known: &[String]) -> String {
    if known.is_empty() {
        "This session has no tools.".to_owned()
    } else {
        format!("The tools are: {}.", known.join(", "))
    }
}

/// What the unknown tool's refusal ends with: the model is sent back to its answer, not to another way round.
const UNKNOWN_TOOL_END: &str = "If the task needs something none of these does, say so in your answer instead of looking for another way.";

/// A refusal or failure of a tool call.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ToolError {
    /// No registered tool has this name.
    #[error("unknown_tool: no tool is named {name:?} — {}", tools_are(.known))]
    UnknownTool {
        /// The name the call used, as received.
        name: String,
        /// The names of the tools that do exist, in the session's order; empty when the session has none.
        known: Vec<String>,
    },
    /// Two tools were registered under one name.
    #[error(
        "duplicate_tool: a tool named {name:?} is already registered — give each tool one name"
    )]
    DuplicateTool {
        /// The name.
        name: String,
    },
    /// A tool name outside the rule.
    #[error(
        "bad_tool_name: {name:?} is not a tool name — use 1 to 64 lowercase letters, digits and underscores, starting with a letter"
    )]
    BadToolName {
        /// The text.
        name: String,
    },
    /// A tool's schema is malformed.
    #[error(
        "bad_schema: the schema of {tool} is unusable at {at} ({detail}) — fix the tool's schema"
    )]
    BadSchema {
        /// The tool.
        tool: String,
        /// Where in the schema, as a JSON pointer.
        at: String,
        /// What is wrong.
        detail: String,
    },
    /// The arguments break the tool's schema or cannot be read.
    #[error(
        "bad_arguments: {tool}: {detail} — send the call again with arguments that match the schema"
    )]
    BadArguments {
        /// The tool.
        tool: String,
        /// What is wrong, as the parser found it.
        detail: String,
    },
    /// The work-folder limit refused a path.
    #[error(transparent)]
    WorkFolder(#[from] WorkFolderError),
    /// The approval hook failed or was cancelled.
    #[error(transparent)]
    Approval(#[from] ApprovalError),
    /// The executor could not run a command.
    #[error(transparent)]
    Exec(#[from] ExecError),
    /// An MCP server failed, or one of its tools reported an error.
    #[error(transparent)]
    Mcp(#[from] McpError),
    /// A note was refused, or a notes file cannot be used (`remember`, `forget`).
    #[error(transparent)]
    Memory(#[from] MemoryError),
    /// The outbox refused the `tell` call, or cannot be written (design §7.9).
    #[error(transparent)]
    Outbox(#[from] OutboxError),
    /// `page` could not open the page in a browser.
    #[error(transparent)]
    Page(#[from] PageError),
    /// The `todo` call's list is over a bound (design §7.1).
    #[error(transparent)]
    Todo(#[from] TodoError),
    /// The `skill` tool could not find or read the named skill.
    #[error(transparent)]
    Skill(#[from] SkillError),
    /// The host or the user refused the call.
    #[error(
        "rejected: the call to {tool} was not allowed ({why}) — do not repeat it; ask the user or choose another way"
    )]
    Rejected {
        /// The tool.
        tool: String,
        /// The reason the host gave, as given.
        why: String,
    },
    /// The call was refused before anyone was asked: a deny rule, or plan mode.
    #[error("{}", .0.text())]
    Barred(Bar),
    /// A path names nothing.
    #[error("not_found: {path} does not exist — check the name with list")]
    NotFound {
        /// The path as shown to the model.
        path: String,
    },
    /// A directory was named where a file is needed.
    #[error("not_a_file: {path} is not a file — name a file inside it")]
    NotAFile {
        /// The path as shown to the model.
        path: String,
    },
    /// A named pipe, a socket or a device was named where a regular file is needed. It is never opened: opening a pipe
    /// that has no writer waits for one.
    #[error("special_file: {path} is a {what}, not a regular file — name a regular file")]
    SpecialFile {
        /// The path as shown to the model.
        path: String,
        /// What it is.
        what: Special,
    },
    /// A file was named where a directory is needed.
    #[error("not_a_directory: {path} is not a directory — name a directory")]
    NotADirectory {
        /// The path as shown to the model.
        path: String,
    },
    /// The destination is taken.
    #[error("already_exists: {path} already exists — choose another name")]
    AlreadyExists {
        /// The path as shown to the model.
        path: String,
    },
    /// The file is not UTF-8 text.
    #[error("not_text: {path} is not UTF-8 text — this tool works on text files only")]
    NotText {
        /// The path as shown to the model.
        path: String,
    },
    /// The file is over the size a tool handles whole.
    #[error(
        "file_too_large: {path} has {bytes} and the limit is {limit} — use grep to find the part you need"
    )]
    FileTooLarge {
        /// The path as shown to the model.
        path: String,
        /// Its size.
        bytes: Bytes,
        /// The limit.
        limit: Bytes,
    },
    /// The file is an image tongs does not send: a format it recognises and does not send, an image over a bound, or a
    /// header it cannot read. A file that is no image at all is [`ToolError::NotText`].
    #[error("{} — {}", image_detail(.path, .error), image_next(.error))]
    Image {
        /// The path as shown to the model.
        path: String,
        /// What is wrong with the image.
        error: ImageError,
    },
    /// The file is an image and the session's engine does not take images, or nothing says that it does.
    #[error(
        "cannot_see: {path} is {} image, {width}×{height}, {}; this engine takes no images ({}) — {}",
        article(*.media),
        size(*.bytes),
        .sight.why(),
        .sight.next_step()
    )]
    CannotSee {
        /// The path as shown to the model.
        path: String,
        /// The image's format.
        media: ImageMedia,
        /// Its width, in pixels.
        width: u32,
        /// Its height, in pixels.
        height: u32,
        /// The file's size.
        bytes: Bytes,
        /// Why the engine's sight is not "sees".
        sight: Sight,
    },
    /// The host keeps no image files, so the image a call returned could not be recorded.
    #[error(
        "no_blob_store: this host keeps no image files, so the image this call returned could not be recorded — the call's text is all there is; ask for it another way"
    )]
    NoBlobStore,
    /// The request the image would join has no room for it (a request carries at most [`crate::image::IMAGES_PER_REQUEST`]
    /// images, with or without a `context` configured): the call's images were not kept.
    #[error("too_many_images: {room} — {}", room.next_step())]
    TooManyImages {
        /// What is full.
        room: ImagesFull,
    },
    /// The content to write is over the limit.
    #[error(
        "content_too_large: the content has {bytes} and the limit is {limit} — write less, or split it across files"
    )]
    ContentTooLarge {
        /// Its size.
        bytes: Bytes,
        /// The limit.
        limit: Bytes,
    },
    /// An edit's old text is nowhere in the file.
    #[error(
        "no_match: the text to replace is not in {path} — read the file again and copy the text exactly"
    )]
    NoMatch {
        /// The path as shown to the model.
        path: String,
        /// Where the text first differs from the file.
        near: Near,
    },
    /// An edit's old text is in more than one place.
    #[error(
        "ambiguous_match: the text to replace is in {count} places in {path} — add surrounding lines so it matches one place"
    )]
    AmbiguousMatch {
        /// The path as shown to the model.
        path: String,
        /// How many places.
        count: usize,
        /// The first lines they start on, up to five, 1-based.
        lines: Vec<usize>,
    },
    /// An edit would change nothing.
    #[error(
        "no_change: the old and the new text are the same in {path} — send the text you want instead"
    )]
    NoChange {
        /// The path as shown to the model.
        path: String,
    },
    /// A search pattern that is not a regular expression.
    #[error(
        "bad_pattern: the pattern is not a valid regular expression ({detail}) — fix it, or set literal to search for the text as written"
    )]
    BadPattern {
        /// The parser's message.
        detail: String,
    },
    /// The call would change or remove a granted root itself.
    #[error("is_root: {path} is the work folder itself — name something inside it")]
    IsRoot {
        /// The path as shown to the model.
        path: String,
    },
    /// A move across two volumes.
    #[error(
        "cross_device: {from} and {to} are on different volumes — write the file at the destination instead"
    )]
    CrossDevice {
        /// The source as shown to the model.
        from: String,
        /// The destination as shown to the model.
        to: String,
    },
    /// The file system failed.
    #[error("io_error: {op} {path} failed ({kind}) — check the path and the permissions")]
    Io {
        /// What was being done: `read`, `write`, `list` and so on.
        op: &'static str,
        /// The path as shown to the model.
        path: String,
        /// The kind the operating system reported.
        kind: io::ErrorKind,
    },
    /// The token fired. A tool that has output so far returns it here.
    #[error("cancelled: the call was cancelled — nothing more was done")]
    Cancelled {
        /// What the call had produced when it stopped. Boxed so that an error is not as large as a result: `Skipped`
        /// (an MCP tool that cannot be registered) holds a `ToolError` and the name beside it.
        partial: Option<Box<ToolOutput>>,
    },
    /// A feature this platform does not have.
    #[error("unsupported: {what} is not available on {platform} — use a tool that is")]
    Unsupported {
        /// What was asked for.
        what: &'static str,
        /// The platform.
        platform: &'static str,
    },
    /// A worker thread of the tool died before it answered.
    #[error("worker_lost: the tool's worker stopped before it finished — try again")]
    WorkerLost,
}

impl ToolError {
    /// The stable name of the refusal, the first word of its text.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::UnknownTool { .. } => "unknown_tool",
            Self::DuplicateTool { .. } => "duplicate_tool",
            Self::BadToolName { .. } => "bad_tool_name",
            Self::BadSchema { .. } => "bad_schema",
            Self::BadArguments { .. } => "bad_arguments",
            Self::WorkFolder(error) => error.name(),
            Self::Approval(error) => error.name(),
            Self::Exec(error) => error.name(),
            Self::Mcp(error) => error.name(),
            Self::Memory(error) => error.name(),
            Self::Outbox(error) => error.name(),
            Self::Page(error) => error.name(),
            Self::Todo(error) => error.name(),
            Self::Skill(error) => error.name(),
            Self::Rejected { .. } => "rejected",
            Self::Barred(bar) => bar.name(),
            Self::NotFound { .. } => "not_found",
            Self::NotAFile { .. } => "not_a_file",
            Self::SpecialFile { .. } => "special_file",
            Self::NotADirectory { .. } => "not_a_directory",
            Self::AlreadyExists { .. } => "already_exists",
            Self::NotText { .. } => "not_text",
            Self::Image { error, .. } => match error {
                ImageError::NotAnImage => "not_an_image",
                ImageError::UnsupportedFormat { .. } => "unsupported_image_format",
                ImageError::TooLarge { .. } => "image_too_large",
                ImageError::HeaderDamaged { .. } => "image_header_damaged",
                ImageError::NotWhole { .. } => "image_not_whole",
            },
            Self::CannotSee { .. } => "cannot_see",
            Self::NoBlobStore => "no_blob_store",
            Self::TooManyImages { .. } => "too_many_images",
            Self::FileTooLarge { .. } => "file_too_large",
            Self::ContentTooLarge { .. } => "content_too_large",
            Self::NoMatch { .. } => "no_match",
            Self::AmbiguousMatch { .. } => "ambiguous_match",
            Self::NoChange { .. } => "no_change",
            Self::BadPattern { .. } => "bad_pattern",
            Self::IsRoot { .. } => "is_root",
            Self::CrossDevice { .. } => "cross_device",
            Self::Io { .. } => "io_error",
            Self::Cancelled { .. } => "cancelled",
            Self::Unsupported { .. } => "unsupported",
            Self::WorkerLost => "worker_lost",
        }
    }

    /// The text the model reads: one sentence that says what happened and what to do next, with no pid, no temporary
    /// path and no time in it, so the same failure is the same bytes.
    #[must_use]
    pub fn for_model(&self) -> String {
        let name = self.name();
        match self {
            Self::UnknownTool { name: asked, known } => {
                format!(
                    "{name}: there is no tool named {asked:?}. {} {UNKNOWN_TOOL_END}",
                    tools_are_for_model(known)
                )
            }
            Self::DuplicateTool { .. } | Self::BadToolName { .. } | Self::BadSchema { .. } => {
                format!("{name}: this tool cannot be used; tell the user its definition is wrong.")
            }
            Self::BadArguments { tool, detail } => format!(
                "{name}: the arguments of {tool} are wrong ({detail}); send the call again with arguments that match its schema."
            ),
            Self::WorkFolder(error) => error.for_model(),
            Self::Approval(error) => error.for_model(),
            Self::Exec(error) => error.for_model(),
            Self::Mcp(error) => error.for_model(),
            Self::Memory(error) => error.for_model(),
            Self::Outbox(error) => error.for_model(),
            Self::Page(error) => error.for_model(),
            Self::Todo(error) => error.for_model(),
            Self::Skill(error) => error.for_model(),
            Self::Rejected { tool, why } => format!(
                "{name}: the user did not allow this call to {tool} ({why}); do not repeat it, ask the user or choose another way."
            ),
            Self::Barred(bar) => bar.for_model(),
            Self::NotFound { path } => {
                format!("{name}: {path} does not exist; check the name with list.")
            }
            Self::NotAFile { path } => {
                format!("{name}: {path} is a directory, not a file; name a file inside it.")
            }
            Self::SpecialFile { path, what } => format!(
                "{name}: {path} is a {what}, not a regular file; this tool does not open it, name a regular file."
            ),
            Self::NotADirectory { path } => {
                format!("{name}: {path} is a file, not a directory; name a directory.")
            }
            Self::AlreadyExists { path } => {
                format!("{name}: {path} already exists; choose another name.")
            }
            Self::NotText { path } => {
                format!("{name}: {path} is not UTF-8 text; this tool works on text files only.")
            }
            Self::FileTooLarge { path, bytes, limit } => format!(
                "{name}: {path} has {bytes} and the limit is {limit}; use grep to find the part you need."
            ),
            // The person's text and the model's are one string for these: the name, what was found, and the way on.
            Self::Image { .. }
            | Self::CannotSee { .. }
            | Self::NoBlobStore
            | Self::TooManyImages { .. } => self.to_string(),
            Self::ContentTooLarge { bytes, limit } => format!(
                "{name}: the content has {bytes} and the limit is {limit}; write less, or split it across files."
            ),
            Self::NoMatch { path, near } => no_match_for_model(name, path, near),
            Self::AmbiguousMatch { path, count, lines } => {
                let at = lines
                    .iter()
                    .map(usize::to_string)
                    .collect::<Vec<_>>()
                    .join(", ");
                let more = if lines.len() < *count {
                    " and more"
                } else {
                    ""
                };
                format!(
                    "{name}: old_text is in {count} places in {path} (starting on lines {at}{more}); add the lines around the one you mean so it matches once."
                )
            }
            Self::NoChange { path } => format!(
                "{name}: old_text and new_text are the same, so {path} would not change; send the new text you want."
            ),
            Self::BadPattern { detail } => format!(
                "{name}: the pattern is not a valid regular expression ({detail}); fix it, or set literal to true to search for the text as written."
            ),
            Self::IsRoot { path } => {
                format!("{name}: {path} is the work folder itself; name something inside it.")
            }
            Self::CrossDevice { from, to } => format!(
                "{name}: {from} and {to} are on different volumes; write the file at the destination instead."
            ),
            Self::Io { op, path, kind } => {
                format!(
                    "{name}: {op} {path} failed ({kind}); check that the path is right and may be used."
                )
            }
            Self::Cancelled { .. } => format!("{name}: the call was cancelled before it finished."),
            Self::Unsupported { what, platform } => {
                format!("{name}: {what} is not available on {platform}; use another tool.")
            }
            Self::WorkerLost => format!("{name}: the tool stopped before it finished; try again."),
        }
    }
}

/// Formats [`ToolError::NoMatch`] for the model.
fn no_match_for_model(name: &str, path: &str, near: &Near) -> String {
    let at = match near {
        Near::Nowhere { first } => {
            format!(
                "its first character {:?} is not in the file at all",
                first.to_string()
            )
        }
        Near::Prefix {
            chars,
            line,
            wanted,
            found,
        } => {
            let file = if found.is_empty() {
                "where the file ends".to_owned()
            } else {
                format!("where the file has {found:?}")
            };
            format!(
                "its first {chars} characters occur at line {line}, then old_text has {wanted:?} {file}"
            )
        }
    };
    format!(
        "{name}: old_text is not in {path}; {at}; read the file again and copy old_text exactly, with its spaces and line breaks."
    )
}

/// A size as a person reads it.
fn size(bytes: Bytes) -> String {
    SizeText(bytes).to_string()
}

/// What to do about an image tongs does not send.
fn image_next(error: &ImageError) -> &'static str {
    match error {
        ImageError::NotAnImage => "pass the file of an image",
        ImageError::UnsupportedFormat { .. } => "convert it with a shell command and read the copy",
        ImageError::TooLarge { .. } => "make a smaller copy with a shell command and read it",
        ImageError::HeaderDamaged { .. } => "read a whole copy of the file",
        ImageError::NotWhole { .. } => "save a whole copy of the image and read that",
    }
}

/// `a png` or `a jpeg`: the format as a sentence names it.
fn article(media: ImageMedia) -> String {
    format!("a {}", media.name())
}

/// What is wrong with the image at `path`, as a name and a sentence: the first part of the person's text and the
/// model's alike.
fn image_detail(path: &str, error: &ImageError) -> String {
    match error {
        ImageError::NotAnImage => {
            format!("not_an_image: {path} is not a png or a jpeg image")
        }
        ImageError::UnsupportedFormat { format } => format!(
            "unsupported_image_format: {path} is {}; tongs sends png and jpeg",
            format.name()
        ),
        ImageError::TooLarge {
            width,
            height,
            bytes,
            max_side,
            max_bytes,
        } => format!(
            "image_too_large: {path} is {width}×{height}, {}; the bound is {max_side} px a side and {}",
            SizeText(*bytes),
            SizeText(*max_bytes)
        ),
        ImageError::HeaderDamaged { media, damage } => format!(
            "image_header_damaged: the {} header of {path} is unreadable: {} — the file is cut or damaged",
            media.name(),
            damage.describe()
        ),
        ImageError::NotWhole { media, ending } => format!(
            "image_not_whole: {path} is a {} that {}",
            media.name(),
            ending.describe(*media)
        ),
    }
}
