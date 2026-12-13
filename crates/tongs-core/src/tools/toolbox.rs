//! `Toolbox`: the registry, the context and the approval gate, and the one order they run in: look up and plan (the
//! work-folder limit answers here, before any approval), then admit, then run (the tool resolves its paths again). Each
//! step takes the value the step before made: a [`Prepared`] is admitted into an [`Admitted`], and only an [`Admitted`]
//! is run, so a call the gate did not judge has no way to the tool.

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

/// A call the gate let through: the prepared call and how it was allowed. The fields are private. A host gets one from
/// [`Toolbox::admit`] and [`Toolbox::run`] takes nothing else; the run loop, which writes events between judging a call
/// and asking about it, makes one with `Admitted::by` once its own judgement or the host's answer allowed the call.
pub struct Admitted {
    prepared: Prepared,
    allowance: Allowance,
}

impl Admitted {
    /// The call `prepared`, allowed as `allowance` says. The one way into the type besides [`Toolbox::admit`]: the caller
    /// has the gate's answer for this very call.
    pub(crate) const fn by(prepared: Prepared, allowance: Allowance) -> Self {
        Self {
            prepared,
            allowance,
        }
    }

    /// What the call will do.
    #[must_use]
    pub fn plan(&self) -> &Plan {
        self.prepared.plan()
    }

    /// How the gate let it through.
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
    gate: Arc<ApprovalGate>,
}

impl Toolbox {
    /// A toolbox over `registry`.
    #[must_use]
    pub fn new(registry: Registry, cx: ToolCx, gate: ApprovalGate) -> Self {
        Self {
            registry,
            cx,
            gate: Arc::new(gate),
        }
    }

    /// This toolbox with `work` as the granted folders, keeping the same registry and approval gate.
    #[must_use]
    pub(crate) fn with_work(&self, work: WorkFolder) -> Self {
        Self {
            registry: self.registry.clone(),
            cx: self.cx.with_work(work),
            gate: Arc::clone(&self.gate),
        }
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

    /// Asks the gate about a prepared call. An allowed call comes back as an [`Admitted`], which [`run`](Self::run)
    /// takes; a refused one is an error and is gone.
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

    /// Runs an admitted call.
    ///
    /// A call that was only prepared is not run. This does not compile:
    ///
    /// ```compile_fail
    /// # use tokio_util::sync::CancellationToken;
    /// # use tongs_core::tools::{ToolError, Toolbox};
    /// # async fn run_unadmitted(toolbox: &Toolbox, cancel: &CancellationToken) -> Result<(), ToolError> {
    /// let prepared = toolbox.prepare("shell", r#"{"command":"ls"}"#)?;
    /// toolbox.run(prepared, cancel).await?;
    /// # Ok(())
    /// # }
    /// ```
    ///
    /// and this, which differs by the one line that asks the gate, does:
    ///
    /// ```
    /// # use tokio_util::sync::CancellationToken;
    /// # use tongs_core::tools::{ToolError, Toolbox};
    /// # async fn run_admitted(toolbox: &Toolbox, cancel: &CancellationToken) -> Result<(), ToolError> {
    /// let prepared = toolbox.prepare("shell", r#"{"command":"ls"}"#)?;
    /// let prepared = toolbox.admit(prepared, cancel).await?;
    /// toolbox.run(prepared, cancel).await?;
    /// # Ok(())
    /// # }
    /// ```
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
        admitted: Admitted,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let Admitted { prepared, .. } = admitted;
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
        let admitted = self.admit(prepared, cancel).await?;
        let allowance = admitted.allowance().clone();
        let output = self.run(admitted, cancel).await?;
        Ok(Executed { output, allowance })
    }
}
