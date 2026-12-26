use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::cx::ToolCx;
use super::error::ToolError;
use super::name::ToolName;
use super::output::ToolOutput;
use super::plan::Plan;
use super::registry::Tool;
use super::seam::BoxFuture;
use super::spec::ToolSpec;
use crate::todo::{TOOL, TodoList, TodoParse};

pub(crate) const DESCRIPTION: &str = "Keep a short checklist for work of three or more steps, or when the user asks; not for one step or a question. Use a few checkable, outcome-sized steps of at most 120 characters, not one per file, command or error. Send the whole list each call, one item doing. Mark an item done only when done and checked. Drop items that no longer apply. Send an empty list when the task changes.";

const SCHEMA: &str = r#"{"type":"object","properties":{"items":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"state":{"type":"string","enum":["pending","doing","done"]}},"required":["text"],"additionalProperties":false}}},"required":["items"],"additionalProperties":false}"#;

pub struct TodoTool {
    spec: ToolSpec,
}

impl TodoTool {
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(ToolName::new(TOOL)?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }

    fn list(&self, arguments: &str) -> Result<TodoList, ToolError> {
        TodoList::parse(arguments).map_err(|error| match error {
            TodoParse::Shape { detail } => ToolError::BadArguments {
                tool: self.spec.name().to_string(),
                detail,
            },
            TodoParse::Refused(refusal) => ToolError::Todo(refusal),
        })
    }
}

impl Tool for TodoTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        self.list(arguments)?;
        Ok(Plan::new(self.spec.name().clone(), arguments, Vec::new()))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        _cx: &'a ToolCx,
        _cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let list = self.list(plan.arguments())?;
            Ok(ToolOutput::new(list.result_line()).with_todo(Arc::new(list)))
        })
    }
}
