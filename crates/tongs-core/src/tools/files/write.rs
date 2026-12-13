//! `write`: create a file or replace one whole.

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::atomic::{Written, atomic_write};
use super::{builtin_name, read_before_text};
use crate::tools::check::{CheckTable, Wrote, checked, scan_file};
use crate::tools::cx::ToolCx;
use crate::tools::error::ToolError;
use crate::tools::output::{AppliedChange, ToolOutput};
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::{BoxFuture, Bytes};
use crate::tools::spec::ToolSpec;
use crate::tools::support::{blocking, parse_args};

const DESCRIPTION: &str = "Write a text file with the whole content you give, creating the file and the folders above it, or replacing the file if it exists. To change part of a file use edit instead.";

const SCHEMA: &str = r#"{"type":"object","properties":{"path":{"type":"string","description":"The file to write."},"content":{"type":"string","description":"The whole new content of the file."}},"required":["path","content"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    path: String,
    content: String,
}

/// The `write` tool.
pub struct WriteTool {
    spec: ToolSpec,
    checks: CheckTable,
}

impl WriteTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Self::with_checks(CheckTable::default())
    }

    /// The tool with its built-in spec, and `checks` as the parsers that read a file after it is written. The built-in
    /// scan of brackets and strings runs whatever the table holds; the table adds the commands that only parse
    /// ([`CheckTable::builtin`]).
    ///
    /// # Errors
    ///
    /// As [`WriteTool::new`].
    pub fn with_checks(checks: CheckTable) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("write")?.as_str(), DESCRIPTION, SCHEMA)?,
            checks,
        })
    }
}

impl Tool for WriteTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        let limit = cx.files().write_bytes;
        let size = Bytes::of_len(args.content.len());
        if size > limit {
            return Err(ToolError::ContentTooLarge { bytes: size, limit });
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
    /// On the token the write stops before the temporary file is made or before the rename: the target is untouched
    /// and no temporary file is left. Dropped, the same flag is set; only the rename itself, once started, completes,
    /// and then the file is whole. Once the file is whole the call is a success: a token that fires while the file is
    /// checked ends the checker and the result is the write's, never a cancelled call.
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
                let before = read_before_text(&path, file_bytes, stop)?;
                let how = atomic_write(&path, args.content.as_bytes(), stop)?;
                let change = before
                    .as_deref()
                    .and_then(|old| AppliedChange::of(old, &args.content));
                let verb = match how {
                    Written::Created => "created",
                    Written::Replaced => "replaced",
                };
                let first = format!("{verb} {} ({} bytes)", path.shown(), args.content.len());
                let scanned = scan_file(path.shown(), &args.content);
                Ok((
                    first,
                    Wrote {
                        path,
                        text: args.content,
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
