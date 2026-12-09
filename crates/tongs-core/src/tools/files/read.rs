//! `read`: a file, or a range of its lines.

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::{builtin_name, foreign_plan, prefix_within, read_text};
use crate::tools::cx::{FileLimits, ToolCx};
use crate::tools::error::ToolError;
use crate::tools::output::ToolOutput;
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::BoxFuture;
use crate::tools::spec::ToolSpec;
use crate::tools::support::{blocking, parse_args, push_fmt};
use crate::workfolder::WorkPath;

const DESCRIPTION: &str = "Read a text file, or a range of its lines. Lines count from 1. A long file is cut and the result says which lines were not shown; call read again with start_line to continue.";

const SCHEMA: &str = r#"{"type":"object","properties":{"path":{"type":"string","description":"The file to read."},"start_line":{"type":"integer","description":"The first line to read, counting from 1. Default 1."},"end_line":{"type":"integer","description":"The last line to read. Default: the last line of the file."}},"required":["path"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    start_line: Option<usize>,
    end_line: Option<usize>,
}

/// The `read` tool.
pub struct ReadTool {
    spec: ToolSpec,
}

impl ReadTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("read")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

impl Tool for ReadTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        let path = cx.work().resolve(&args.path)?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Read(path)],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [Effect::Read(planned)] = plan.effects() else {
                return Err(foreign_plan(&plan));
            };
            let work = cx.work().clone();
            let planned = planned.clone();
            let limits = cx.files().clone();
            blocking(cancel, move |stop| {
                let path = work.recheck(&planned)?;
                let text = read_text(&path, limits.file_bytes, stop)?;
                render(&path, &text, args.start_line, args.end_line, &limits).map(ToolOutput::new)
            })
            .await
        })
    }
}

/// The result for lines `start..=end` of `text`: a header, the lines, and a footer naming what was cut.
fn render(
    path: &WorkPath,
    text: &str,
    start: Option<usize>,
    end: Option<usize>,
    limits: &FileLimits,
) -> Result<String, ToolError> {
    let bad = |detail: String| ToolError::BadArguments {
        tool: "read".to_owned(),
        detail,
    };
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let total = lines.len();
    if total == 0 {
        return Ok(format!("{} (empty)", path.shown()));
    }
    let first = start.unwrap_or(1);
    let last = end.unwrap_or(total).min(total);
    if first == 0 {
        return Err(bad("start_line counts from 1".to_owned()));
    }
    if first > total {
        return Err(bad(format!(
            "start_line {first} is past the end of the file, which has {total} lines"
        )));
    }
    if last < first {
        return Err(bad(format!("end_line {last} is before start_line {first}")));
    }
    let wanted = lines
        .get(first - 1..last)
        .ok_or_else(|| bad("the line range is outside the file".to_owned()))?;
    let (body, shown_lines, cut_line) = take_within(wanted, limits);
    let shown_last = first + shown_lines - 1;
    let header = if first == 1 && last == total && shown_last == last && cut_line.is_none() {
        format!("{} ({total} lines)", path.shown())
    } else {
        format!("{} (lines {first}-{shown_last} of {total})", path.shown())
    };
    let mut out = format!("{header}\n{body}");
    let rest = last - shown_last;
    if cut_line.is_some() || rest > 0 {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        if let Some((shown_bytes, line_bytes)) = cut_line {
            push_fmt(
                &mut out,
                format_args!(
                    "[line {shown_last} cut: {shown_bytes} of its {line_bytes} bytes are shown]\n"
                ),
            );
        }
        if rest > 0 {
            let dropped: usize = wanted.iter().skip(shown_lines).map(|line| line.len()).sum();
            push_fmt(
                &mut out,
                format_args!(
                    "[not shown: lines {}-{last} ({rest} lines, {dropped} bytes); call read with start_line={}]",
                    shown_last + 1,
                    shown_last + 1
                ),
            );
        } else if out.ends_with('\n') {
            out.pop();
        }
    }
    Ok(out)
}

/// The whole lines of `wanted` that fit the limits, joined; how many; and, if the first line alone is over the byte
/// limit, `(bytes shown, bytes in the line)` for it.
fn take_within(wanted: &[&str], limits: &FileLimits) -> (String, usize, Option<(usize, usize)>) {
    let max_bytes = usize::try_from(limits.read_bytes.get()).unwrap_or(usize::MAX);
    let mut body = String::new();
    let mut count = 0;
    for line in wanted {
        if count >= limits.read_lines {
            break;
        }
        if body.len() + line.len() > max_bytes {
            if count == 0 {
                let shown = prefix_within(line, max_bytes);
                body.push_str(shown);
                return (body, 1, Some((shown.len(), line.len())));
            }
            break;
        }
        body.push_str(line);
        count += 1;
    }
    (body, count, None)
}
