//! `list`: the entries of a directory, to a depth.

use std::fs;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::tree::{Flow, Found, Kind, Size, Walker};
use super::{builtin_name, foreign_plan, plural};
use crate::tools::cx::ToolCx;
use crate::tools::error::ToolError;
use crate::tools::output::ToolOutput;
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::BoxFuture;
use crate::tools::spec::ToolSpec;
use crate::tools::support::{blocking, io_error, parse_args, push_fmt};

const DESCRIPTION: &str = "List the files and folders in a folder, in name order, folders marked with a trailing /. Names that .gitignore hides are not listed, and the .git folder never is. depth 2 or more lists inside the folders too.";

const SCHEMA: &str = r#"{"type":"object","properties":{"path":{"type":"string","description":"The folder to list. Default: the work folder."},"depth":{"type":"integer","description":"How many levels to list, 1 to 4. Default 1."}},"additionalProperties":false}"#;

/// The deepest listing a call may ask for.
// PIN(2026-12-09): design value; four levels already reach the entry limit in most trees.
const MAX_DEPTH: usize = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: Option<String>,
    depth: Option<usize>,
}

/// The `list` tool.
pub struct ListTool {
    spec: ToolSpec,
}

impl ListTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("list")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

fn depth_of(args: &Args, tool: &str) -> Result<usize, ToolError> {
    match args.depth {
        None => Ok(1),
        Some(depth @ 1..=MAX_DEPTH) => Ok(depth),
        Some(depth) => Err(ToolError::BadArguments {
            tool: tool.to_owned(),
            detail: format!("depth {depth} is not between 1 and {MAX_DEPTH}"),
        }),
    }
}

impl Tool for ListTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        depth_of(&args, self.spec.name().as_str())?;
        // An empty path is the default too: some models send "" for an argument they leave out.
        let asked = args.path.as_deref().filter(|path| !path.trim().is_empty());
        let path = cx.work().resolve(asked.unwrap_or("."))?;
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
            let depth = depth_of(&args, plan.tool().as_str())?;
            let [Effect::Read(planned)] = plan.effects() else {
                return Err(foreign_plan(&plan));
            };
            let work = cx.work().clone();
            let planned = planned.clone();
            let max_entries = cx.files().list_entries;
            blocking(cancel, move |stop| {
                let dir = work.recheck(&planned)?;
                let meta = fs::metadata(dir.as_path()).map_err(|error| io_error("list", &dir, &error))?;
                if !meta.is_dir() {
                    return Err(ToolError::NotADirectory {
                        path: dir.shown().to_owned(),
                    });
                }
                let mut walker = Walker::new(&dir, stop);
                let mut lines: Vec<String> = Vec::new();
                let mut more = false;
                walker.walk(dir.as_path(), depth, &mut |found: Found| {
                    if lines.len() >= max_entries {
                        more = true;
                        return Flow::Stop;
                    }
                    lines.push(match found.kind {
                        Kind::Dir => format!("{}/", found.rel),
                        Kind::File(Size::Bytes(bytes)) => format!("{} ({bytes} bytes)", found.rel),
                        // `list` reads every size, so this is not reached; the name alone says no size was read.
                        Kind::File(Size::Unread) => found.rel,
                        Kind::Link => format!("{} (symbolic link)", found.rel),
                    });
                    Flow::Continue
                })?;
                let mut out = format!(
                    "{} ({} {})\n",
                    dir.shown(),
                    lines.len(),
                    plural(lines.len(), "entry", "entries")
                );
                for line in &lines {
                    out.push_str(line);
                    out.push('\n');
                }
                if more {
                    push_fmt(&mut out, format_args!(
                        "[stopped at {max_entries} entries; more exist, list a folder inside or use a smaller depth]\n"
                    ));
                }
                if walker.left.ignored > 0 {
                    push_fmt(&mut out, format_args!(
                        "[hidden by .gitignore: {} {}]\n",
                        walker.left.ignored,
                        plural(walker.left.ignored, "name", "names")
                    ));
                }
                if walker.left.not_utf8 > 0 {
                    push_fmt(&mut out, format_args!(
                        "[not shown, name is not UTF-8: {}]\n",
                        walker.left.not_utf8
                    ));
                }
                out.pop();
                Ok(ToolOutput::new(out))
            })
            .await
        })
    }
}
