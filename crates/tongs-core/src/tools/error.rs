use std::io;

use thiserror::Error;

use super::approval::{ApprovalError, Bar};
use super::output::ToolOutput;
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

// PIN(2026-12-09): design value; enough for a model to pick one place to widen, few enough to stay one line.
pub(crate) const AMBIGUOUS_LINES_SHOWN: usize = 5;

// PIN(2026-12-11): design value; enough to see a missing comma, a carriage return or an indent, short enough that a
// model that repeats the call does not repeat a page of text back.
pub(crate) const MISMATCH_SHOWN: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Near {
    Nowhere {
        first: char,
    },
    Prefix {
        chars: usize,
        line: usize,
        wanted: String,
        found: String,
    },
}

fn tools_are(known: &[String]) -> String {
    if known.is_empty() {
        "this session has no tools".to_owned()
    } else {
        format!("the tools are {}", known.join(", "))
    }
}

fn tools_are_for_model(known: &[String]) -> String {
    if known.is_empty() {
        "This session has no tools.".to_owned()
    } else {
        format!("The tools are: {}.", known.join(", "))
    }
}

const UNKNOWN_TOOL_END: &str = "If the task needs something none of these does, say so in your answer instead of looking for another way.";

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ToolError {
    #[error("unknown_tool: no tool is named {name:?} — {}", tools_are(.known))]
    UnknownTool { name: String, known: Vec<String> },
    #[error(
        "duplicate_tool: a tool named {name:?} is already registered — give each tool one name"
    )]
    DuplicateTool { name: String },
    #[error(
        "bad_tool_name: {name:?} is not a tool name — use 1 to 64 lowercase letters, digits and underscores, starting with a letter"
    )]
    BadToolName { name: String },
    #[error(
        "bad_schema: the schema of {tool} is unusable at {at} ({detail}) — fix the tool's schema"
    )]
    BadSchema {
        tool: String,
        at: String,
        detail: String,
    },
    #[error(
        "bad_arguments: {tool}: {detail} — send the call again with arguments that match the schema"
    )]
    BadArguments { tool: String, detail: String },
    #[error(transparent)]
    WorkFolder(#[from] WorkFolderError),
    #[error(transparent)]
    Approval(#[from] ApprovalError),
    #[error(transparent)]
    Exec(#[from] ExecError),
    #[error(transparent)]
    Mcp(#[from] McpError),
    #[error(transparent)]
    Memory(#[from] MemoryError),
    #[error(transparent)]
    Outbox(#[from] OutboxError),
    #[error(transparent)]
    Todo(#[from] TodoError),
    #[error(transparent)]
    Skill(#[from] SkillError),
    #[error(
        "rejected: the call to {tool} was not allowed ({why}) — do not repeat it; ask the user or choose another way"
    )]
    Rejected { tool: String, why: String },
    #[error("{}", .0.text())]
    Barred(Bar),
    #[error("not_found: {path} does not exist — check the name with list")]
    NotFound { path: String },
    #[error("not_a_file: {path} is not a file — name a file inside it")]
    NotAFile { path: String },
    #[error("special_file: {path} is a {what}, not a regular file — name a regular file")]
    SpecialFile { path: String, what: Special },
    #[error("not_a_directory: {path} is not a directory — name a directory")]
    NotADirectory { path: String },
    #[error("already_exists: {path} already exists — choose another name")]
    AlreadyExists { path: String },
    #[error("not_text: {path} is not UTF-8 text — this tool works on text files only")]
    NotText { path: String },
    #[error(
        "file_too_large: {path} has {bytes} and the limit is {limit} — use grep to find the part you need"
    )]
    FileTooLarge {
        path: String,
        bytes: Bytes,
        limit: Bytes,
    },
    #[error("{} — {}", image_detail(.path, .error), image_next(.error))]
    Image { path: String, error: ImageError },
    #[error(
        "cannot_see: {path} is {} image, {width}×{height}, {}; this engine takes no images ({}) — {}",
        article(*.media),
        size(*.bytes),
        .sight.why(),
        .sight.next_step()
    )]
    CannotSee {
        path: String,
        media: ImageMedia,
        width: u32,
        height: u32,
        bytes: Bytes,
        sight: Sight,
    },
    #[error(
        "no_blob_store: this host keeps no image files, so the image this call returned could not be recorded — the call's text is all there is; ask for it another way"
    )]
    NoBlobStore,
    #[error("too_many_images: {room} — {}", room.next_step())]
    TooManyImages { room: ImagesFull },
    #[error(
        "content_too_large: the content has {bytes} and the limit is {limit} — write less, or split it across files"
    )]
    ContentTooLarge { bytes: Bytes, limit: Bytes },
    #[error(
        "no_match: the text to replace is not in {path} — read the file again and copy the text exactly"
    )]
    NoMatch { path: String, near: Near },
    #[error(
        "ambiguous_match: the text to replace is in {count} places in {path} — add surrounding lines so it matches one place"
    )]
    AmbiguousMatch {
        path: String,
        count: usize,
        lines: Vec<usize>,
    },
    #[error(
        "no_change: the old and the new text are the same in {path} — send the text you want instead"
    )]
    NoChange { path: String },
    #[error(
        "bad_pattern: the pattern is not a valid regular expression ({detail}) — fix it, or set literal to search for the text as written"
    )]
    BadPattern { detail: String },
    #[error("is_root: {path} is the work folder itself — name something inside it")]
    IsRoot { path: String },
    #[error(
        "cross_device: {from} and {to} are on different volumes — write the file at the destination instead"
    )]
    CrossDevice { from: String, to: String },
    #[error("io_error: {op} {path} failed ({kind}) — check the path and the permissions")]
    Io {
        op: &'static str,
        path: String,
        kind: io::ErrorKind,
    },
    #[error("cancelled: the call was cancelled — nothing more was done")]
    Cancelled { partial: Option<Box<ToolOutput>> },
    #[error("unsupported: {what} is not available on {platform} — use a tool that is")]
    Unsupported {
        what: &'static str,
        platform: &'static str,
    },
    #[error("worker_lost: the tool's worker stopped before it finished — try again")]
    WorkerLost,
    #[error(
        "too_many_jobs: {most} background jobs are running, the most at once — wait for one to end, or stop one"
    )]
    TooManyJobs { most: usize },
    #[error(
        "no_job_log: this session keeps no logs folder, so a background job has nowhere to write — run it in the foreground"
    )]
    NoJobLog,
    #[error(
        "job_outside_run: only a model's call in a run starts a background job — run the command in the foreground"
    )]
    JobOutsideRun,
}

impl ToolError {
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
            Self::TooManyJobs { .. } => "too_many_jobs",
            Self::NoJobLog => "no_job_log",
            Self::JobOutsideRun => "job_outside_run",
        }
    }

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
            Self::TooManyJobs { most } => format!(
                "{name}: {most} background jobs are running, the most at once; wait for one to end, or stop one with kill -- -PGID."
            ),
            Self::NoJobLog | Self::JobOutsideRun => self.to_string(),
        }
    }
}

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

fn size(bytes: Bytes) -> String {
    SizeText(bytes).to_string()
}

fn image_next(error: &ImageError) -> &'static str {
    match error {
        ImageError::NotAnImage => "pass the file of an image",
        ImageError::UnsupportedFormat { .. } => "convert it with a shell command and read the copy",
        ImageError::TooLarge { .. } => "make a smaller copy with a shell command and read it",
        ImageError::HeaderDamaged { .. } => "read a whole copy of the file",
        ImageError::NotWhole { .. } => "save a whole copy of the image and read that",
    }
}

fn article(media: ImageMedia) -> String {
    format!("a {}", media.name())
}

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
