//! `tell`: the model's one way to say something to whoever started the run, while it works (design §7.9).
//!
//! It is registered only when the host attached an [`Outbox`], so a session without one lists the tools it always did.
//! It writes one line to the file the launcher named and nothing else: no path comes from the model, no file of the work
//! folder is touched, so its plan lists no effect and no mode asks about it. The line says which session and turn it
//! comes from, so a reader that sees a line twice (a crash between the write and the call's `tool` entry leaves the call
//! `not_run`, and the model may call again) can tell which.

use std::sync::Arc;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::cx::ToolCx;
use super::error::ToolError;
use super::name::ToolName;
use super::output::ToolOutput;
use super::plan::Plan;
use super::registry::Tool;
use super::seam::BoxFuture;
use super::spec::ToolSpec;
use super::support::{blocking, parse_args};
use crate::outbox::{Outbox, OutboxError, PER_RUN, Post};

const DESCRIPTION: &str = "Tell the program or person that started this run something now, before the run ends: progress they must know, a question that blocks you, or your final report line. It is one line to them, never an answer to the user in this conversation. Say it in a few plain sentences.";

const SCHEMA: &str = r#"{"type":"object","properties":{"text":{"type":"string","description":"What to tell them, a few sentences at most."}},"required":["text"],"additionalProperties":false}"#;

/// What the model reads after its line was written.
const CONFIRMATION: &str =
    "told: your message was written to the outbox of whoever started this run.";

/// What the tool takes.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    text: String,
}

/// The `tell` tool: appends one line to the outbox.
pub struct TellTool {
    spec: ToolSpec,
    outbox: Arc<Outbox>,
}

impl TellTool {
    /// The tool over `outbox`, with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new(outbox: Arc<Outbox>) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(ToolName::new("tell")?.as_str(), DESCRIPTION, SCHEMA)?,
            outbox,
        })
    }
}

impl Tool for TellTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// The text is checked here, so a call that cannot be written is refused before it runs. The plan lists no effect:
    /// the file is the launcher's and is not part of the work folder, and the gate lets a call with no effect through in
    /// every mode.
    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        Outbox::check(&args.text)?;
        Ok(Plan::new(self.spec.name().clone(), arguments, Vec::new()))
    }

    /// # Cancel safety
    ///
    /// A call cancelled before its write starts writes nothing. Once started the write is not withdrawn: the line is one
    /// write call, whole or absent.
    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            Outbox::check(&args.text)?;
            let site = cx.site().ok_or(OutboxError::OutsideRun)?;
            if site.earlier >= PER_RUN {
                return Err(OutboxError::Full.into());
            }
            let line = self
                .outbox
                .line(site.session, site.turn, site.at, &args.text);
            let outbox = Arc::clone(&self.outbox);
            blocking(cancel, move |stop| {
                stop.check()?;
                Ok(outbox.append(&line)?)
            })
            .await?;
            Ok(ToolOutput::new(CONFIRMATION.to_owned()).with_post(Post {
                turn: site.turn,
                text: args.text,
            }))
        })
    }
}
