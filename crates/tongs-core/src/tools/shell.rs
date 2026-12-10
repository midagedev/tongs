//! The `shell` tool (design §7.5): `sh -c <command>` in a directory under a granted root, stdin closed, only the
//! environment the host lists, a timeout that always exists, the whole process group ended at the timeout or on cancel,
//! and a bounded, deterministic result: stdout and stderr in arrival order under a byte cap that keeps head and tail,
//! invalid UTF-8 replaced and said so, and the exit always in it.
//!
//! Approval belongs to the host: the plan carries one `Effect::Process` with the command as received, which the default
//! policy asks about. Where the command runs is the [`Executor`] seat.

mod capture;
mod executor;
mod local;

use std::time::Duration;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

pub use capture::Captured;
pub use executor::{Event, ExecError, ExecRequest, Executor, ExitReport, RunningCommand};
pub use local::LocalExecutor;

pub(crate) use self::capture::Capture;
use super::cx::ToolCx;
use super::error::ToolError;
use super::name::ToolName;
use super::output::ToolOutput;
use super::plan::{Effect, Plan};
use super::registry::Tool;
use super::seam::{BoxFuture, Millis};
use super::spec::ToolSpec;
use super::support::{blocking, parse_args, push_fmt};
use crate::workfolder::WorkPath;

const DESCRIPTION: &str = "Run a shell command with sh -c and get its output and exit code. It runs in the work folder or in cwd, with no input, and is ended when timeout_s seconds pass. Output is cut in the middle if it is long, and the result says how much. Prefer the file tools for reading and changing files.";

const SCHEMA: &str = r#"{"type":"object","properties":{"command":{"type":"string","description":"The command line, run with sh -c."},"cwd":{"type":"string","description":"The folder to run in. Default: the work folder."},"timeout_s":{"type":"integer","description":"Seconds before the command is ended. There is a default and a limit."}},"required":["command"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    command: String,
    cwd: Option<String>,
    timeout_s: Option<u64>,
}

/// How a command ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It exited with this code.
    Exited {
        /// The exit code.
        code: i32,
    },
    /// A signal ended it (not one tongs sent).
    Signaled {
        /// The signal's number.
        signal: i32,
    },
    /// The timeout passed and the process group was ended.
    TimedOut,
    /// The call was cancelled and the process group was ended.
    Cancelled,
}

/// What a command did: everything the result text is made of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellReport {
    /// How it ended.
    pub ended: Ended,
    /// The output, bounded.
    pub output: Captured,
    /// The timeout that applied.
    pub timeout: Millis,
    /// The timeout the call asked for when it was more than the host allows.
    pub clamped_from: Option<Millis>,
}

impl ShellReport {
    /// The text the model reads. Deterministic: the same command output gives the same bytes.
    #[must_use]
    pub fn render(&self) -> String {
        let mut out = match self.ended {
            Ended::Exited { code } => format!("exit_code: {code}\n"),
            Ended::Signaled { signal } => {
                format!("exit_code: {} (killed by signal {signal})\n", 128 + signal)
            }
            Ended::TimedOut => format!(
                "exit_code: none (timed_out after {}; the command and the processes it started were ended)\n",
                span(self.timeout)
            ),
            Ended::Cancelled => {
                "exit_code: none (cancelled; the command and the processes it started were ended)\n"
                    .to_owned()
            }
        };
        if let Some(asked) = self.clamped_from {
            push_fmt(
                &mut out,
                format_args!(
                    "note: timeout_s {} is above the limit; {} was used\n",
                    span(asked),
                    span(self.timeout)
                ),
            );
        }
        if self.output.total_bytes == 0 {
            out.push_str("(no output)");
            return out;
        }
        out.push_str(&self.output.head);
        if self.output.dropped_bytes > 0 {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            push_fmt(
                &mut out,
                format_args!(
                    "[... {} of {} output bytes not shown ...]\n{}",
                    self.output.dropped_bytes, self.output.total_bytes, self.output.tail
                ),
            );
        }
        if self.output.invalid_utf8 {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str("[output had bytes that are not valid UTF-8; they are shown as U+FFFD]");
        }
        out
    }
}

/// A duration as the model reads it: whole seconds, or milliseconds when it is not.
fn span(duration: Millis) -> String {
    if duration.get().is_multiple_of(1000) {
        format!("{} s", duration.get() / 1000)
    } else {
        format!("{} ms", duration.get())
    }
}

/// The `shell` tool.
pub struct ShellTool {
    spec: ToolSpec,
}

impl ShellTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(ToolName::new("shell")?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }

    /// Runs a planned call and returns the typed report, which [`Tool::run`] renders.
    ///
    /// # Errors
    ///
    /// [`ToolError::WorkFolder`] when `cwd` now leads elsewhere, [`ToolError::NotADirectory`] when it is not a
    /// directory, [`ToolError::Exec`] when the command could not be started or its output read.
    ///
    /// # Cancel safety
    ///
    /// On `cancel` the whole process group is ended (terminate, then kill after the grace period) and the report comes
    /// back with `Ended::Cancelled` and the output so far. Dropped, the running command's guard kills the group at
    /// once and nothing outlives the future.
    pub async fn execute(
        &self,
        plan: &Plan,
        cx: &ToolCx,
        cancel: &CancellationToken,
    ) -> Result<ShellReport, ToolError> {
        let args: Args = parse_args(plan.tool(), plan.arguments())?;
        let [Effect::Process { command, cwd }] = plan.effects() else {
            return Err(ToolError::BadArguments {
                tool: plan.tool().to_string(),
                detail: "the plan was not made by this tool".to_owned(),
            });
        };
        let config = cx.shell();
        let (timeout, clamped_from) = match args
            .timeout_s
            .map(|seconds| Millis::new(seconds.saturating_mul(1000)))
        {
            None => (config.default_timeout.min(config.max_timeout), None),
            Some(asked) if asked > config.max_timeout => (config.max_timeout, Some(asked)),
            Some(asked) => (asked, None),
        };
        let cwd = recheck_directory(cx, cwd, cancel).await?;
        let request = ExecRequest {
            argv: shell_argv(command),
            cwd,
            env: config.env.clone(),
        };
        let mut running = cx.executor().spawn(&request).await?;
        let mut capture =
            Capture::new(usize::try_from(config.output_cap.get()).unwrap_or(usize::MAX));
        let deadline = tokio::time::sleep(Duration::from_millis(timeout.get()));
        tokio::pin!(deadline);
        let mut stopped: Option<Ended> = None;
        let exit = loop {
            tokio::select! {
                biased;
                () = cancel.cancelled(), if stopped.is_none() => {
                    stopped = Some(Ended::Cancelled);
                    running.end().await?;
                }
                () = &mut deadline, if stopped.is_none() => {
                    stopped = Some(Ended::TimedOut);
                    running.end().await?;
                }
                event = running.next() => match event? {
                    Event::Output(bytes) => capture.push(&bytes),
                    Event::Exited(exit) => break exit,
                },
            }
        };
        let ended = stopped.unwrap_or(match exit {
            ExitReport::Code(code) => Ended::Exited { code },
            ExitReport::Signal(signal) => Ended::Signaled { signal },
        });
        Ok(ShellReport {
            ended,
            output: capture.finish(),
            timeout,
            clamped_from,
        })
    }
}

/// The argument vector that runs `command` through the platform's shell.
fn shell_argv(command: &str) -> Vec<String> {
    if cfg!(windows) {
        vec!["cmd".to_owned(), "/C".to_owned(), command.to_owned()]
    } else {
        vec!["/bin/sh".to_owned(), "-c".to_owned(), command.to_owned()]
    }
}

/// Resolves the planned directory again and checks it is one.
async fn recheck_directory(
    cx: &ToolCx,
    planned: &WorkPath,
    cancel: &CancellationToken,
) -> Result<WorkPath, ToolError> {
    let work = cx.work().clone();
    let planned = planned.clone();
    blocking(cancel, move |_| {
        let path = work.recheck(&planned)?;
        match std::fs::metadata(path.as_path()) {
            Ok(meta) if meta.is_dir() => Ok(path),
            Ok(_) => Err(ToolError::NotADirectory {
                path: path.shown().to_owned(),
            }),
            Err(error) => Err(super::support::io_error("run in", &path, &error)),
        }
    })
    .await
}

impl Tool for ShellTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        let bad = |detail: &str| ToolError::BadArguments {
            tool: self.spec.name().to_string(),
            detail: detail.to_owned(),
        };
        if args.command.trim().is_empty() {
            return Err(bad("command is empty; send the command line to run"));
        }
        if args.timeout_s == Some(0) {
            return Err(bad("timeout_s must be at least 1"));
        }
        let cwd = cx.work().resolve(args.cwd.as_deref().unwrap_or("."))?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![Effect::Process {
                command: args.command,
                cwd,
            }],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let report = self.execute(&plan, cx, cancel).await?;
            let text = ToolOutput::new(report.render());
            match report.ended {
                Ended::Cancelled => Err(ToolError::Cancelled {
                    partial: Some(text),
                }),
                Ended::Exited { code } => Ok(text.with_exit(code)),
                Ended::Signaled { signal } => Ok(text.with_exit(signal.saturating_add(128))),
                Ended::TimedOut => Ok(text),
            }
        })
    }
}
