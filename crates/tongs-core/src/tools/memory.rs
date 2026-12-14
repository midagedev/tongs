use std::sync::Arc;

use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::cx::ToolCx;
use super::error::ToolError;
use super::name::ToolName;
use super::output::ToolOutput;
use super::plan::{Effect, MemoryAct, Plan};
use super::registry::Tool;
use super::seam::BoxFuture;
use super::spec::ToolSpec;
use super::support::{blocking, parse_args};
use crate::memory::{NoteText, Notebook, Saved, Scope};

const REMEMBER_DESCRIPTION: &str = "Save one fact a later session in this folder (or, with scope user, in every folder) will need and could not learn by reading the files: a decision and its reason, a preference of the user, a command that must be used, a trap. One line. Not progress on the current task, not what the code or the project file already says. It is seen from the next session on.";

const FORGET_DESCRIPTION: &str =
    "Remove one saved note by its exact text, when it is wrong or out of date.";

const REMEMBER_SCHEMA: &str = r#"{"type":"object","properties":{"text":{"type":"string","description":"The note: one line, at most 400 bytes."},"scope":{"type":"string","enum":["folder","user"],"description":"folder (the default): this folder only. user: every folder."}},"required":["text"],"additionalProperties":false}"#;

const FORGET_SCHEMA: &str = r#"{"type":"object","properties":{"text":{"type":"string","description":"The exact text of the note, without its leading dash and date."},"scope":{"type":"string","enum":["folder","user"],"description":"folder (the default): this folder's notes. user: the notes of every folder."}},"required":["text"],"additionalProperties":false}"#;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Args {
    text: String,
    #[serde(default)]
    scope: Scope,
}

fn name(word: &str) -> Result<ToolName, ToolError> {
    ToolName::new(word)
}

fn plan_of(
    tool: &ToolSpec,
    book: &Notebook,
    act: MemoryAct,
    arguments: &str,
) -> Result<Plan, ToolError> {
    let args: Args = parse_args(tool.name(), arguments)?;
    let text = NoteText::new(&args.text)?;
    Ok(Plan::new(
        tool.name().clone(),
        arguments,
        vec![Effect::Memory {
            act,
            scope: args.scope,
            file: book.places().shown(args.scope),
            text: text.as_str().to_owned(),
        }],
    ))
}

pub struct RememberTool {
    spec: ToolSpec,
    book: Arc<Notebook>,
}

impl RememberTool {
    pub fn new(book: Arc<Notebook>) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(
                name("remember")?.as_str(),
                REMEMBER_DESCRIPTION,
                REMEMBER_SCHEMA,
            )?,
            book,
        })
    }
}

impl Tool for RememberTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        plan_of(&self.spec, &self.book, MemoryAct::Save, arguments)
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        _cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [
                Effect::Memory {
                    act: MemoryAct::Save,
                    ..
                },
            ] = plan.effects()
            else {
                return Err(plan.foreign());
            };
            let text = NoteText::new(&args.text)?;
            let book = Arc::clone(&self.book);
            let saved = blocking(cancel, move |stop| {
                stop.check()?;
                Ok(book.save(args.scope, &text)?)
            })
            .await?;
            Ok(ToolOutput::new(match saved {
                Saved::Written => format!(
                    "saved in the notes {}. A session started from now on reads it; this session does not.",
                    args.scope
                ),
                Saved::AlreadySaved => format!(
                    "already_saved: the notes {} already hold this note; nothing was written.",
                    args.scope
                ),
            }))
        })
    }
}

pub struct ForgetTool {
    spec: ToolSpec,
    book: Arc<Notebook>,
}

impl ForgetTool {
    pub fn new(book: Arc<Notebook>) -> Result<Self, ToolError> {
        Ok(Self {
            spec: ToolSpec::new(name("forget")?.as_str(), FORGET_DESCRIPTION, FORGET_SCHEMA)?,
            book,
        })
    }
}

impl Tool for ForgetTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        plan_of(&self.spec, &self.book, MemoryAct::Forget, arguments)
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        _cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move {
            let args: Args = parse_args(plan.tool(), plan.arguments())?;
            let [
                Effect::Memory {
                    act: MemoryAct::Forget,
                    ..
                },
            ] = plan.effects()
            else {
                return Err(plan.foreign());
            };
            let text = NoteText::new(&args.text)?;
            let book = Arc::clone(&self.book);
            blocking(cancel, move |stop| {
                stop.check()?;
                Ok(book.forget(args.scope, &text)?)
            })
            .await?;
            Ok(ToolOutput::new(format!(
                "forgot: removed the note from the notes {}. A session started from now on does not read it; this session still does.",
                args.scope
            )))
        })
    }
}
