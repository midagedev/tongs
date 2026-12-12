//! `Toolbox`: the registry, the context and the approval gate, and the one order they run in: look up and plan (the
//! work-folder limit answers here, before any approval), then admit, then run (the tool resolves its paths again).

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

/// A call that was found, checked and planned, and has not been approved or run.
pub struct Prepared {
    tool: Arc<dyn Tool>,
    plan: Plan,
}

impl Prepared {
    /// What the call would do.
    #[must_use]
    pub fn plan(&self) -> &Plan {
        &self.plan
    }
}

/// What a call that ran came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Executed {
    /// What the tool returned.
    pub output: ToolOutput,
    /// How the gate let it through.
    pub allowance: Allowance,
}

/// A session's tools, the context they run in and the gate in front of them.
pub struct Toolbox {
    registry: Registry,
    cx: ToolCx,
    gate: ApprovalGate,
}

impl Toolbox {
    /// A toolbox over `registry`.
    #[must_use]
    pub fn new(registry: Registry, cx: ToolCx, gate: ApprovalGate) -> Self {
        Self { registry, cx, gate }
    }

    /// A registry holding the built-in tools in their fixed order: `read`, `list`, `grep`, `write`, `edit`, `move`,
    /// `shell`.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] or [`ToolError::DuplicateTool`] if a built-in spec stopped passing the checks (a test
    /// covers it).
    pub fn builtin_registry(subset: SchemaSubset) -> Result<Registry, ToolError> {
        Self::builtin_registry_with(subset, &CheckTable::default())
    }

    /// [`builtin_registry`](Self::builtin_registry) with `checks` as the parsers that read a file after `write` and
    /// `edit` change it. The default table is empty: the built-in scan of brackets and strings speaks, and no command is
    /// started. A host that lets a check start commands passes [`CheckTable::builtin`] and its own rows.
    ///
    /// # Errors
    ///
    /// As [`builtin_registry`](Self::builtin_registry).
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

    /// The registry.
    #[must_use]
    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// The context the tools run in.
    #[must_use]
    pub fn cx(&self) -> &ToolCx {
        &self.cx
    }

    /// The approval gate.
    #[must_use]
    pub fn gate(&self) -> &ApprovalGate {
        &self.gate
    }

    /// Finds the tool, checks the arguments against its schema and plans the call. A path outside the granted folders
    /// is refused here, before any approval.
    ///
    /// # Errors
    ///
    /// [`ToolError::UnknownTool`], [`ToolError::BadArguments`], [`ToolError::WorkFolder`] and the tool's own refusals.
    pub fn prepare(&self, name: &str, arguments: &str) -> Result<Prepared, ToolError> {
        let (tool, plan) = self.registry.plan(name, arguments, &self.cx)?;
        Ok(Prepared { tool, plan })
    }

    /// Asks the gate about a prepared call.
    ///
    /// # Errors
    ///
    /// [`ToolError::Rejected`] when the call is not allowed; [`ToolError::Cancelled`] when the token fired or the host
    /// cancelled the request; [`ToolError::Approval`] with [`ApprovalError::Transport`] when no answer could be had.
    ///
    /// # Cancel safety
    ///
    /// See [`ApprovalGate::admit`]: nothing is recorded when the token fires or the future is dropped.
    pub async fn admit(
        &self,
        prepared: &Prepared,
        cancel: &CancellationToken,
    ) -> Result<Allowance, ToolError> {
        match self.gate.admit(prepared.plan(), cancel).await {
            Ok(admission) => admission.allowed(prepared.plan().tool()),
            Err(ApprovalError::Cancelled) => Err(ToolError::Cancelled { partial: None }),
            Err(error @ ApprovalError::Transport { .. }) => Err(ToolError::Approval(error)),
        }
    }

    /// Runs an admitted call.
    ///
    /// # Errors
    ///
    /// The tool's own failures by name.
    ///
    /// # Cancel safety
    ///
    /// See [`Tool::run`].
    pub async fn run(
        &self,
        prepared: Prepared,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        prepared.tool.run(prepared.plan, &self.cx, cancel).await
    }

    /// Runs an admitted call that stands at `site` in its run: the tool reads where it stands ([`ToolCx::site`]).
    ///
    /// # Errors
    ///
    /// The tool's own failures by name.
    ///
    /// # Cancel safety
    ///
    /// See [`Tool::run`].
    pub async fn run_at(
        &self,
        prepared: Prepared,
        site: CallSite,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        prepared
            .tool
            .run(prepared.plan, &self.cx.at(site), cancel)
            .await
    }

    /// Prepares, admits and runs a call: the three steps, in that order.
    ///
    /// # Errors
    ///
    /// Any of the three steps' errors.
    ///
    /// # Cancel safety
    ///
    /// The union of [`admit`](Self::admit)'s and [`run`](Self::run)'s.
    pub async fn execute(
        &self,
        name: &str,
        arguments: &str,
        cancel: &CancellationToken,
    ) -> Result<Executed, ToolError> {
        let prepared = self.prepare(name, arguments)?;
        let allowance = self.admit(&prepared, cancel).await?;
        let output = self.run(prepared, cancel).await?;
        Ok(Executed { output, allowance })
    }
}
