//! `move`: rename a file or a directory inside the work folder.

use std::io;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::{builtin_name, foreign_plan};
use crate::tools::cx::ToolCx;
use crate::tools::error::ToolError;
use crate::tools::output::ToolOutput;
use crate::tools::plan::{Effect, Plan};
use crate::tools::registry::Tool;
use crate::tools::seam::BoxFuture;
use crate::tools::spec::ToolSpec;
use crate::tools::support::{blocking, io_error, parse_args};

const DESCRIPTION: &str = "Move or rename a file or folder. The destination must not exist; the folders above it are created.";

const SCHEMA: &str = r#"{"type":"object","properties":{"from":{"type":"string","description":"The file or folder to move."},"to":{"type":"string","description":"Where it goes, including its new name."}},"required":["from","to"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    from: String,
    to: String,
}

/// The `move` tool.
pub struct MoveTool {
    spec: ToolSpec,
}

impl MoveTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(builtin_name("move")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }
}

impl Tool for MoveTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        let from = cx.work().resolve_for_write(&args.from)?;
        let to = cx.work().resolve_for_write(&args.to)?;
        for path in [&from, &to] {
            if path.is_root() {
                return Err(ToolError::IsRoot {
                    path: path.shown().to_owned(),
                });
            }
        }
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Move { from, to }],
        ))
    }

    /// # Cancel safety
    ///
    /// A token or a drop before the rename leaves both paths as they were. The rename itself is one system call that
    /// completes whole; folders created above the destination before it stay.
    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let [Effect::Move { from, to }] = plan.effects() else {
                return Err(foreign_plan(&plan));
            };
            let work = cx.work().clone();
            let (from, to) = (from.clone(), to.clone());
            blocking(cancel, move |stop| {
                let from = work.recheck(&from)?;
                let to = work.recheck(&to)?;
                // The plan refused a read-only root already; the place that renames asks again.
                from.ensure_writable()?;
                to.ensure_writable()?;
                let (Some((from_above, from_name)), Some((to_above, to_name))) =
                    (from.split(), to.split())
                else {
                    return Err(ToolError::IsRoot {
                        path: from.shown().to_owned(),
                    });
                };
                // Both folders are held open below their roots, no link followed, and the rename is made between
                // them: no step looks a path up again after the plan, so a folder swapped for a link meanwhile is a
                // refusal and never a move to or from a place outside.
                let from_dir = from
                    .root_dir()
                    .and_then(|root| root.dir(&from_above))
                    .map_err(|error| io_error("move", &from, &error))?;
                from_dir
                    .stat(from_name)
                    .map_err(|error| io_error("move", &from, &error))?;
                let to_root = to
                    .root_dir()
                    .map_err(|error| io_error("move", &to, &error))?;
                let taken = match to_root.dir(&to_above) {
                    Ok(parent) => parent.stat(to_name),
                    Err(error) => Err(error),
                };
                match taken {
                    Ok(_) => {
                        return Err(ToolError::AlreadyExists {
                            path: to.shown().to_owned(),
                        });
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(io_error("move", &to, &error)),
                }
                stop.check()?;
                let made = to_root
                    .make_dirs(&to_above)
                    .map_err(|error| io_error("move", &to, &error))?;
                stop.check()?;
                from_dir
                    .rename(from_name, &made.dir, to_name)
                    .map_err(|error| {
                        if error.kind() == io::ErrorKind::CrossesDevices {
                            ToolError::CrossDevice {
                                from: from.shown().to_owned(),
                                to: to.shown().to_owned(),
                            }
                        } else {
                            io_error("move", &from, &error)
                        }
                    })?;
                Ok(ToolOutput::new(format!(
                    "moved {} to {}",
                    from.shown(),
                    to.shown()
                )))
            })
            .await
        })
    }
}
