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

const CONFIRMATION: &str =
    "told: your message was written to the outbox of whoever started this run.";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    text: String,
}

pub struct TellTool {
    spec: ToolSpec,
    outbox: Arc<Outbox>,
}

impl TellTool {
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

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        let args: Args = parse_args(self.spec.name(), arguments)?;
        Outbox::check(&args.text)?;
        Ok(Plan::new(self.spec.name().clone(), arguments, Vec::new()))
    }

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
