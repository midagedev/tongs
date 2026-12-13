//! `todo`: the model's short list of the steps of a task, kept in the journal and shown on the screen.
//!
//! A call sends the whole list, which replaces the one before; nothing is stored beside the journal
//! ([`crate::todo::Standing::on_path`]). The call reaches no file and no process, so its plan lists no effect and the gate
//! lets it through in every mode, `plan` included: writing down what it means to do is what planning is. The answer is
//! one line of counts, never the list echoed back; the run says `unchanged:` before the counts when the call sent the
//! list as it was ([`crate::todo::answer`]).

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

/// What the model reads about the tool: when to use it and when not, the size of a step, the whole list each call, one
/// item doing, done only when checked, and how to clear it. At most 70 words (a test counts them). The limits are in the
/// answer to a call over one, by name, and not repeated here.
pub(crate) const DESCRIPTION: &str = "Keep a short checklist for work of three or more steps, or when the user asks; not for one step or a question. Use a few checkable, outcome-sized steps, not one per file, command or error. Send the whole list each call, one item doing. Mark an item done only when done and checked. Drop items that no longer apply. Send an empty list when the task changes.";

/// The arguments' schema. The bounds ([`crate::todo::ITEMS_MAX`], [`crate::todo::TEXT_MAX`]) are checked by the tool and
/// refused by name with the limit in the answer: a constrained decoder that held a text to a length would cut it.
const SCHEMA: &str = r#"{"type":"object","properties":{"items":{"type":"array","items":{"type":"object","properties":{"text":{"type":"string"},"state":{"type":"string","enum":["pending","doing","done"]}},"required":["text","state"],"additionalProperties":false}}},"required":["items"],"additionalProperties":false}"#;

/// The `todo` tool: replaces the session's list.
pub struct TodoTool {
    spec: ToolSpec,
}

impl TodoTool {
    /// The tool with its built-in spec.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] if the built-in spec stopped passing the checks (a test covers it).
    pub fn new() -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(ToolName::new(TOOL)?.as_str(), DESCRIPTION, SCHEMA)?,
        })
    }

    /// The list the call's arguments hold, or the refusal by name.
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

    /// The list is checked here, so a call over a bound is refused before it runs. The plan lists no effect, so no mode
    /// asks about it and `plan` lets it through.
    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        self.list(arguments)?;
        Ok(Plan::new(self.spec.name().clone(), arguments, Vec::new()))
    }

    /// # Cancel safety
    ///
    /// The call awaits nothing and writes nothing: the list lives in the journal's entries for the call, which the run
    /// writes.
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
