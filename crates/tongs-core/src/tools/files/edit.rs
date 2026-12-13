//! `edit`: replace one exact piece of text in a file.

use memchr::memchr_iter;
use memchr::memmem::Finder;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::atomic::atomic_write;
use super::{builtin_name, read_text};
use crate::tools::check::{CheckTable, Wrote, checked, scan_file};
use crate::tools::cx::ToolCx;
use crate::tools::error::{AMBIGUOUS_LINES_SHOWN, MISMATCH_SHOWN, Near, ToolError};
use crate::tools::output::{AppliedChange, ToolOutput};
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
    checks: CheckTable,
}

impl EditTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Self::with_checks(CheckTable::default())
    }

    /// The tool with its built-in spec, and `checks` as the parsers that read a file after it is changed: the same as
    /// [`WriteTool::with_checks`](super::WriteTool::with_checks).
    ///
    /// # Errors
    ///
    /// As [`EditTool::new`].
    pub fn with_checks(checks: CheckTable) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("edit")?.as_str(), DESCRIPTION, SCHEMA)?,
            checks,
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
        let path = cx.work().resolve_for_write(&args.path)?;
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
    /// temporary file, and the rename once started completes whole. After it the call is a success: the check of the
    /// changed file ends on the token and the result is still the edit's.
    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [Effect::Write(planned)] = plan.effects() else {
                return Err(plan.foreign());
            };
            let work = cx.work().clone();
            let planned = planned.clone();
            let file_bytes = cx.files().file_bytes;
            let wrote = blocking(cancel, move |stop| {
                let path = work.recheck(&planned)?;
                let text = read_text(&path, file_bytes, stop)?;
                let shown = path.shown().to_owned();
                if args.old_text == args.new_text {
                    return Err(ToolError::NoChange { path: shown });
                }
                let starts = match_starts(&text, &args.old_text);
                let Some(&at) = starts.first() else {
                    return Err(ToolError::NoMatch {
                        path: shown,
                        near: near(&text, &args.old_text),
                    });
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
                let mut changed = String::with_capacity(
                    text.len()
                        .saturating_sub(args.old_text.len())
                        .saturating_add(args.new_text.len()),
                );
                changed.push_str(text.get(..at).unwrap_or(""));
                changed.push_str(&args.new_text);
                changed.push_str(text.get(at + args.old_text.len()..).unwrap_or(""));
                atomic_write(&path, changed.as_bytes(), stop)?;
                let change = AppliedChange::of(&text, &changed);
                let first = line_of(&text, at);
                let last = first + memchr_iter(b'\n', args.old_text.as_bytes()).count();
                let said = if first == last {
                    format!("edited {shown} (line {first})")
                } else {
                    format!("edited {shown} (lines {first}-{last})")
                };
                let scanned = scan_file(&shown, &changed);
                Ok((
                    said,
                    Wrote {
                        path,
                        text: changed,
                        scanned,
                    },
                    change,
                ))
            })
            .await?;
            let mut out = checked(cx, &self.checks, wrote.0, wrote.1, cancel).await;
            if let Some(change) = wrote.2 {
                out = out.with_change(change);
            }
            Ok(out)
        })
    }
}

/// Where `needle` starts in `haystack`, every place including overlapping ones (so `aa` is ambiguous in `aaa`).
fn match_starts(haystack: &str, needle: &str) -> Vec<usize> {
    let finder = Finder::new(needle.as_bytes());
    let bytes = haystack.as_bytes();
    let mut starts = Vec::new();
    let mut from = 0;
    while let Some(found) = bytes.get(from..).and_then(|rest| finder.find(rest)) {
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

/// Where `wanted` first stops being `text`'s: the longest prefix of it that occurs in `text` (found by halving, since a
/// prefix of a prefix occurs too), its first place, and what each side has next.
fn near(text: &str, wanted: &str) -> Near {
    // Where each prefix of `wanted` ends, in bytes, shortest first.
    let ends: Vec<usize> = wanted
        .char_indices()
        .skip(1)
        .map(|(at, _)| at)
        .chain([wanted.len()])
        .collect();
    let occurs = |count: usize| {
        count
            .checked_sub(1)
            .and_then(|last| ends.get(last))
            .and_then(|&end| wanted.get(..end))
            .is_some_and(|prefix| text.contains(prefix))
    };
    // The most characters of `wanted` that occur: `occurs` holds up to it and not beyond.
    let (mut fits, mut over) = (0, ends.len() + 1);
    while over - fits > 1 {
        let middle = fits + (over - fits) / 2;
        if occurs(middle) {
            fits = middle;
        } else {
            over = middle;
        }
    }
    let end = fits
        .checked_sub(1)
        .and_then(|last| ends.get(last))
        .copied()
        .unwrap_or(0);
    let prefix = wanted.get(..end).unwrap_or("");
    let Some(at) = (end > 0).then(|| text.find(prefix)).flatten() else {
        return Near::Nowhere {
            first: wanted.chars().next().unwrap_or(char::REPLACEMENT_CHARACTER),
        };
    };
    let shown = |rest: Option<&str>| -> String {
        rest.unwrap_or("").chars().take(MISMATCH_SHOWN).collect()
    };
    Near::Prefix {
        chars: fits,
        line: line_of(text, at),
        wanted: shown(wanted.get(end..)),
        found: shown(text.get(at + end..)),
    }
}

/// The 1-based line a byte offset is on.
fn line_of(text: &str, offset: usize) -> usize {
    memchr_iter(b'\n', text.as_bytes().get(..offset).unwrap_or(&[])).count() + 1
}
