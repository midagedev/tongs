//! The `Tool` trait and the registry that holds a session's tools in a fixed order (design §7.1, §7.2, §7.6).

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::cx::ToolCx;
use super::error::ToolError;
use super::output::ToolOutput;
use super::plan::Plan;
use super::schema::SchemaSubset;
use super::seam::BoxFuture;
use super::spec::ToolSpec;

/// A tool the model can call. Built-in tools and a host's tools (the CLI's `fetch`, an app's own) implement the same
/// trait: plan, then approve, then run (design §7.1).
pub trait Tool: Send + Sync {
    /// The name, description and schema. Bytes fixed within a session.
    fn spec(&self) -> &ToolSpec;

    /// Reads the arguments as the server sent them and lists what the call would do. No side effect: it may look at
    /// the file system to place a path, and nothing more.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadArguments`] for arguments the tool cannot read, [`ToolError::WorkFolder`] for a path outside
    /// the granted folders, and any other refusal that needs no run to know.
    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError>;

    /// Runs a planned call. The work-folder limit is checked again first: a path that now leads elsewhere is refused.
    ///
    /// # Errors
    ///
    /// The tool's own failures by name; [`ToolError::Cancelled`] when `cancel` fired.
    ///
    /// # Cancel safety
    ///
    /// On `cancel` the tool stops at its next safe point and returns [`ToolError::Cancelled`]. Dropped, nothing the
    /// tool started outlives the drop beyond the step that cannot be withdrawn, which each tool names: a child
    /// process group is ended by its guard; a file write is whole or absent.
    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>>;
}

/// One registered tool and whether an engine's schema subset can constrain its calls.
#[derive(Clone)]
struct Entry {
    tool: Arc<dyn Tool>,
    constrainable: bool,
}

/// The tools of a session, in the order they were registered: that order is the order of the header's tool list, so it
/// never depends on a hash (R23). A tool's schema is classified against the engine's subset when it is registered and
/// again when the engine changes ([`Registry::retarget`]).
#[derive(Clone)]
pub struct Registry {
    subset: SchemaSubset,
    entries: Vec<Entry>,
}

impl Registry {
    /// An empty registry that classifies schemas against `subset`.
    #[must_use]
    pub fn new(subset: SchemaSubset) -> Self {
        Self {
            subset,
            entries: Vec::new(),
        }
    }

    /// Adds `tool` after the tools already there.
    ///
    /// A schema outside the engine's subset does not refuse the tool: it makes it `constrainable: false`, which keeps
    /// it out of the `tool_choice` retry and out of nothing else (design §7.2).
    ///
    /// # Errors
    ///
    /// [`ToolError::DuplicateTool`] when a tool of that name is already registered.
    pub fn register(&mut self, tool: Arc<dyn Tool>) -> Result<(), ToolError> {
        let name = tool.spec().name().as_str();
        if self
            .entries
            .iter()
            .any(|entry| entry.tool.spec().name().as_str() == name)
        {
            return Err(ToolError::DuplicateTool {
                name: name.to_owned(),
            });
        }
        let constrainable = tool.spec().schema().fits(&self.subset);
        self.entries.push(Entry {
            tool,
            constrainable,
        });
        Ok(())
    }

    /// The subset this registry classifies schemas against.
    #[must_use]
    pub fn subset(&self) -> SchemaSubset {
        self.subset
    }

    /// Classifies every schema again against `subset`: the engine changed.
    pub fn retarget(&mut self, subset: SchemaSubset) {
        self.subset = subset;
        for entry in &mut self.entries {
            entry.constrainable = entry.tool.spec().schema().fits(&subset);
        }
    }

    /// The specs, in registration order.
    pub fn specs(&self) -> impl Iterator<Item = &ToolSpec> {
        self.entries.iter().map(|entry| entry.tool.spec())
    }

    /// How many tools are registered.
    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether no tool is registered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The tool called `name`.
    ///
    /// # Errors
    ///
    /// [`ToolError::UnknownTool`].
    pub fn get(&self, name: &str) -> Result<&Arc<dyn Tool>, ToolError> {
        self.entries
            .iter()
            .map(|entry| &entry.tool)
            .find(|tool| tool.spec().name().as_str() == name)
            .ok_or_else(|| ToolError::UnknownTool {
                name: name.to_owned(),
                known: self
                    .specs()
                    .map(|spec| spec.name().as_str().to_owned())
                    .collect(),
            })
    }

    /// Whether the engine's subset can constrain calls to `name`; `None` for a name that is not registered.
    #[must_use]
    pub fn constrainable(&self, name: &str) -> Option<bool> {
        self.entries
            .iter()
            .find(|entry| entry.tool.spec().name().as_str() == name)
            .map(|entry| entry.constrainable)
    }

    /// Looks up `name`, checks `arguments` against its schema and asks the tool to plan the call.
    ///
    /// # Errors
    ///
    /// [`ToolError::UnknownTool`], [`ToolError::BadArguments`] for arguments that break the schema, and whatever
    /// the tool's own [`Tool::plan`] refuses.
    pub fn plan(
        &self,
        name: &str,
        arguments: &str,
        cx: &ToolCx,
    ) -> Result<(Arc<dyn Tool>, Plan), ToolError> {
        let tool = self.get(name)?;
        tool.spec().schema().check(name, arguments)?;
        let plan = tool.plan(arguments, cx)?;
        Ok((Arc::clone(tool), plan))
    }
}
