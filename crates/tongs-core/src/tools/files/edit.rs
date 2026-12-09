//! `edit`: replace one exact piece of text in a file.

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::atomic::atomic_write;
use super::{builtin_name, foreign_plan, read_text};
use crate::tools::cx::ToolCx;
use crate::tools::error::{AMBIGUOUS_LINES_SHOWN, ToolError};
use crate::tools::output::ToolOutput;
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::BoxFuture;
use crate::tools::spec::ToolSpec;
use crate::tools::support::{blocking, parse_args};

const DESCRIPTION: &str = "Replace one exact piece of text in a file. old_text must match the file exactly, spaces and line breaks included, and must match in exactly one place; add the lines around it if it matches more than once.";

const SCHEMA: &str = r#"{"type":"object","properties":{"path":{"type":"string","description":"The file to change."},"old_text":{"type":"string","description":"The exact text to replace."},"new_text":{"type":"string","description":"The text to put in its place."}},"required":["path","old_text","new_text"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    old_text: String,
    new_text: String,
}

/// The `edit` tool.
pub struct EditTool {
    spec: ToolSpec,
}

impl EditTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("edit")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

impl Tool for EditTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        if args.old_text.is_empty() {
            return Err(ToolError::BadArguments {
                tool: self.spec.name().to_string(),
                detail: "old_text is empty; to create or replace a whole file use write".to_owned(),
            });
        }
        let path = cx.work().resolve(&args.path)?;
        if path.is_root() {
            return Err(ToolError::IsRoot {
                path: path.shown().to_owned(),
            });
        }
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Write(path)],
        ))
    }

    /// # Cancel safety
    ///
    /// The same as `write`: the file is untouched until the rename, a token or a drop before it leaves no change and no
    /// temporary file, and the rename once started completes whole.
    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [Effect::Write(planned)] = plan.effects() else {
                return Err(foreign_plan(&plan));
            };
            let work = cx.work().clone();
            let planned = planned.clone();
            let file_bytes = cx.files().file_bytes;
            blocking(cancel, move |stop| {
                let path = work.recheck(&planned)?;
                let text = read_text(&path, file_bytes, stop)?;
                let shown = path.shown().to_owned();
                if args.old_text == args.new_text {
                    return Err(ToolError::NoChange { path: shown });
                }
                let starts = match_starts(&text, &args.old_text);
                let Some(&at) = starts.first() else {
                    return Err(ToolError::NoMatch { path: shown });
                };
                if starts.len() > 1 {
                    return Err(ToolError::AmbiguousMatch {
                        path: shown,
                        count: starts.len(),
                        lines: starts
                            .iter()
                            .take(AMBIGUOUS_LINES_SHOWN)
                            .map(|start| line_of(&text, *start))
                            .collect(),
                    });
                }
                let mut changed = String::with_capacity(text.len() + args.new_text.len());
                changed.push_str(text.get(..at).unwrap_or(""));
                changed.push_str(&args.new_text);
                changed.push_str(text.get(at + args.old_text.len()..).unwrap_or(""));
                atomic_write(&path, changed.as_bytes(), stop)?;
                let first = line_of(&text, at);
                let last = first + args.old_text.matches('\n').count();
                Ok(ToolOutput::new(if first == last {
                    format!("edited {shown} (line {first})")
                } else {
                    format!("edited {shown} (lines {first}-{last})")
                }))
            })
            .await
        })
    }
}

/// Where `needle` starts in `haystack`, every place including overlapping ones (so `aa` is ambiguous in `aaa`).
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

/// The 1-based line a byte offset is on.
fn line_of(text: &str, offset: usize) -> usize {
    text.get(..offset).unwrap_or("").matches('\n').count() + 1
}
