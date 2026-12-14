use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::cx::ToolCx;
use super::error::ToolError;
use super::output::ToolOutput;
use super::plan::Plan;
use super::schema::SchemaSubset;
use super::seam::BoxFuture;
use super::spec::ToolSpec;

pub trait Tool: Send + Sync {
    fn spec(&self) -> &ToolSpec;

    fn plan(&self, arguments: &str, cx: &ToolCx) -> Result<Plan, ToolError>;

    fn run<'a>(
        &'a self,
        plan: Plan,
        cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>>;
}

#[derive(Clone)]
struct Entry {
    tool: Arc<dyn Tool>,
    constrainable: bool,
}

#[derive(Clone)]
pub struct Registry {
    subset: SchemaSubset,
    entries: Vec<Entry>,
}

impl Registry {
    #[must_use]
    pub fn new(subset: SchemaSubset) -> Self {
        Self {
            subset,
            entries: Vec::new(),
        }
    }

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

    #[must_use]
    pub fn subset(&self) -> SchemaSubset {
        self.subset
    }

    pub fn retarget(&mut self, subset: SchemaSubset) {
        self.subset = subset;
        for entry in &mut self.entries {
            entry.constrainable = entry.tool.spec().schema().fits(&subset);
        }
    }

    pub fn specs(&self) -> impl Iterator<Item = &ToolSpec> {
        self.entries.iter().map(|entry| entry.tool.spec())
    }

    #[must_use]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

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

    #[must_use]
    pub fn constrainable(&self, name: &str) -> Option<bool> {
        self.entries
            .iter()
            .find(|entry| entry.tool.spec().name().as_str() == name)
            .map(|entry| entry.constrainable)
    }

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
