use std::fmt;
use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use super::approval::{Allowance, ApprovalError, ApprovalGate};
use super::check::CheckTable;
use super::cx::{CallSite, ToolCx};
use super::error::ToolError;
use super::files::{EditTool, GrepTool, ListTool, MoveTool, ReadTool, WriteTool};
use super::output::ToolOutput;
use super::page::PageTool;
use super::plan::Plan;
use super::registry::{Registry, Tool};
use super::schema::SchemaSubset;
use super::shell::ShellTool;
use crate::workfolder::WorkFolder;

pub struct Prepared {
    tool: Arc<dyn Tool>,
    plan: Plan,
}

impl Prepared {
    #[must_use]
    pub fn plan(&self) -> &Plan {
        &self.plan
    }
}

pub struct Admitted {
    prepared: Prepared,
    allowance: Allowance,
}

impl Admitted {
    pub(crate) const fn by(prepared: Prepared, allowance: Allowance) -> Self {
        Self {
            prepared,
            allowance,
        }
    }

    #[must_use]
    pub fn plan(&self) -> &Plan {
        self.prepared.plan()
    }

    #[must_use]
    pub const fn allowance(&self) -> &Allowance {
        &self.allowance
    }
}

impl fmt::Debug for Admitted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Admitted")
            .field("plan", self.prepared.plan())
            .field("allowance", &self.allowance)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Executed {
    pub output: ToolOutput,
    pub allowance: Allowance,
}

pub struct Toolbox {
    registry: Registry,
    cx: ToolCx,
    gate: Arc<ApprovalGate>,
}

impl Toolbox {
    #[must_use]
    pub fn new(registry: Registry, cx: ToolCx, gate: ApprovalGate) -> Self {
        Self {
            registry,
            cx,
            gate: Arc::new(gate),
        }
    }

    #[must_use]
    pub(crate) fn with_work(&self, work: WorkFolder) -> Self {
        Self {
            registry: self.registry.clone(),
            cx: self.cx.with_work(work),
            gate: Arc::clone(&self.gate),
        }
    }

    pub fn builtin_registry(subset: SchemaSubset) -> Result<Registry, ToolError> {
        Self::builtin_registry_with(subset, &CheckTable::default())
    }

    pub fn builtin_registry_with(
        subset: SchemaSubset,
        checks: &CheckTable,
    ) -> Result<Registry, ToolError> {
        let mut registry = Registry::new(subset);
        registry.register(Arc::new(ReadTool::new()?))?;
        registry.register(Arc::new(ListTool::new()?))?;
        registry.register(Arc::new(GrepTool::new()?))?;
        registry.register(Arc::new(WriteTool::with_checks(checks.clone())?))?;
        registry.register(Arc::new(EditTool::with_checks(checks.clone())?))?;
        registry.register(Arc::new(MoveTool::new()?))?;
        registry.register(Arc::new(ShellTool::for_model()?))?;
        registry.register(Arc::new(PageTool::new()?))?;
        Ok(registry)
    }

    #[must_use]
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    #[must_use]
    pub fn cx(&self) -> &ToolCx {
        &self.cx
    }

    #[must_use]
    pub fn gate(&self) -> &ApprovalGate {
        &self.gate
    }

    pub fn prepare(&self, name: &str, arguments: &str) -> Result<Prepared, ToolError> {
        let (tool, plan) = self.registry.plan(name, arguments, &self.cx)?;
        Ok(Prepared { tool, plan })
    }

    pub async fn admit(
        &self,
        prepared: Prepared,
        cancel: &CancellationToken,
    ) -> Result<Admitted, ToolError> {
        match self.gate.admit(prepared.plan(), cancel).await {
            Ok(admission) => admission
                .allowed(prepared.plan().tool())
                .map(|allowance| Admitted::by(prepared, allowance)),
            Err(ApprovalError::Cancelled) => Err(ToolError::Cancelled { partial: None }),
            Err(error @ ApprovalError::Transport { .. }) => Err(ToolError::Approval(error)),
        }
    }

    pub async fn run(
        &self,
        admitted: Admitted,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let Admitted { prepared, .. } = admitted;
        prepared.tool.run(prepared.plan, &self.cx, cancel).await
    }

    pub async fn run_at(
        &self,
        admitted: Admitted,
        site: CallSite,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let Admitted { prepared, .. } = admitted;
        prepared
            .tool
            .run(prepared.plan, &self.cx.at(site), cancel)
            .await
    }

    pub async fn execute(
        &self,
        name: &str,
        arguments: &str,
        cancel: &CancellationToken,
    ) -> Result<Executed, ToolError> {
        let prepared = self.prepare(name, arguments)?;
        let admitted = self.admit(prepared, cancel).await?;
        let allowance = admitted.allowance().clone();
        let output = self.run(admitted, cancel).await?;
        Ok(Executed { output, allowance })
    }
}
