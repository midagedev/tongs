//! The approval hook and the gate in front of every effect the policy says asks (design §7.3).
//!
//! By default a `Read` inside a granted root is allowed and every other effect asks. An "always" answer covers its
//! [`AlwaysKey`]: the exact command string for a process, never a prefix or a pattern; the tool and the granted root for
//! a write or a move; the tool and the host for the network. The gate owns the grants it has been given (no global
//! state, R18) and returns each new one, so the loop can write it as a `policy` entry.

mod seats;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub use seats::{AllowAll, DenyAll, Scripted};

use super::error::ToolError;
use super::name::ToolName;
use super::plan::{AlwaysKey, Effect, KeyPart, Plan};
use super::seam::BoxFuture;

/// What a host answers to an approval request (ACP's `PermissionOptionKind`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Run this call.
    AllowOnce,
    /// Run this call and every later one the request's key covers.
    AllowAlways,
    /// Do not run this call.
    RejectOnce {
        /// Why, in the host's words; the model reads it.
        why: String,
    },
    /// Do not run this call or any later one the request's key covers.
    RejectAlways {
        /// Why, in the host's words; the model reads it.
        why: String,
    },
}

/// Why no decision came back.
#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ApprovalError {
    /// The host cancelled the pending request (ACP: the client's `Cancelled` outcome after `session/cancel`).
    #[error("approval_cancelled: the approval request was cancelled — nothing was run")]
    Cancelled,
    /// The channel to the host failed; the run ends and the call is `not_run`.
    #[error(
        "approval_transport: the approval request could not be delivered ({detail}) — check the connection to the client"
    )]
    Transport {
        /// What the transport reported.
        detail: String,
    },
}

impl ApprovalError {
    /// The stable name, the first word of its text.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Cancelled => "approval_cancelled",
            Self::Transport { .. } => "approval_transport",
        }
    }

    /// The text the model reads (a transport failure ends the run, so it rarely arrives).
    #[must_use]
    pub fn for_model(&self) -> String {
        match self {
            Self::Cancelled => {
                "approval_cancelled: the request for permission was cancelled; nothing was run."
                    .to_owned()
            }
            Self::Transport { .. } => {
                "approval_transport: permission could not be asked for; nothing was run.".to_owned()
            }
        }
    }
}

/// What the host is asked to decide: one tool call, the effects that ask, and what an "always" would cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    tool: ToolName,
    arguments: String,
    effects: Vec<Effect>,
    always_key: AlwaysKey,
}

impl ApprovalRequest {
    /// The tool the call is for.
    #[must_use]
    pub fn tool(&self) -> &ToolName {
        &self.tool
    }

    /// The call's arguments exactly as the server sent them.
    #[must_use]
    pub fn arguments(&self) -> &str {
        &self.arguments
    }

    /// The effects that ask, in the order the plan lists them.
    #[must_use]
    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    /// What an "always" answer would cover.
    #[must_use]
    pub fn always_key(&self) -> &AlwaysKey {
        &self.always_key
    }

    /// One line per effect: exactly what would happen, for a prompt.
    #[must_use]
    pub fn describe(&self) -> String {
        self.effects
            .iter()
            .map(Effect::describe)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// The host's answer seat. A desktop app shows a dialog, ACP asks the client, the CLI asks the terminal or allows all.
pub trait Approver: Send + Sync {
    /// A short name for the session's first `policy` entry (`allow_all`, `terminal`, ...).
    fn label(&self) -> &'static str {
        "host"
    }

    /// Decides one request.
    ///
    /// # Errors
    ///
    /// [`ApprovalError::Cancelled`] when the host cancelled the pending request; [`ApprovalError::Transport`] when
    /// the answer could not be had.
    ///
    /// # Cancel safety
    ///
    /// Dropped, the request is withdrawn and a late answer is ignored. The gate drops this future when its token
    /// fires.
    fn decide<'a>(
        &'a self,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>>;
}

/// Whether a `Read` inside a granted root asks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadPolicy {
    /// Reads inside a granted root run without asking (the default).
    #[default]
    Allow,
    /// Reads ask like every other effect.
    Ask,
}

/// Which effects ask.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApprovalPolicy {
    /// Whether reads ask.
    pub reads: ReadPolicy,
}

impl ApprovalPolicy {
    /// Whether `effect` asks under this policy.
    #[must_use]
    pub fn asks(&self, effect: &Effect) -> bool {
        match effect {
            Effect::Read(_) => self.reads == ReadPolicy::Ask,
            Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. } => true,
        }
    }
}

/// How a call was let through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Allowance {
    /// Nothing in the plan asks under the policy.
    ByPolicy,
    /// The host allowed this call.
    Once,
    /// An earlier "always" covers it.
    Granted,
    /// The host just answered "always": the loop writes this key as a `policy` entry.
    Always(AlwaysKey),
}

/// The gate's verdict on a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    /// The call may run.
    Allowed(Allowance),
    /// The call must not run.
    Rejected {
        /// The reason, in the host's words.
        why: String,
        /// Whether an earlier "reject always" answered, not a fresh request.
        remembered: bool,
    },
}

impl Admission {
    /// The way the call was let through, or [`ToolError::Rejected`] for `tool`.
    ///
    /// # Errors
    ///
    /// [`ToolError::Rejected`] for a rejection.
    pub fn allowed(self, tool: &ToolName) -> Result<Allowance, ToolError> {
        match self {
            Self::Allowed(how) => Ok(how),
            Self::Rejected { why, .. } => Err(ToolError::Rejected {
                tool: tool.to_string(),
                why,
            }),
        }
    }
}

/// What the gate answers before it asks anyone ([`ApprovalGate::judge`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judgment {
    /// Decided without asking: the policy lets every effect through, or earlier "always" answers cover them.
    Settled(Admission),
    /// The approver must be asked this.
    Ask(ApprovalRequest),
}

/// The grants a gate has been given.
#[derive(Debug, Default)]
struct Grants {
    allowed: BTreeSet<KeyPart>,
    rejected: BTreeMap<KeyPart, String>,
}

/// The approval gate: the policy, the host's approver and the "always" answers given so far. One gate serves one
/// session; calls take `&self` and the grants live behind a lock that is never held across an `.await` (R9, R19).
pub struct ApprovalGate {
    approver: Arc<dyn Approver>,
    policy: ApprovalPolicy,
    grants: Mutex<Grants>,
}

impl ApprovalGate {
    /// A gate that asks `approver` under `policy`.
    #[must_use]
    pub fn new(approver: Arc<dyn Approver>, policy: ApprovalPolicy) -> Self {
        Self {
            approver,
            policy,
            grants: Mutex::new(Grants::default()),
        }
    }

    /// The approver's label, for the session's first `policy` entry.
    #[must_use]
    pub fn label(&self) -> &'static str {
        self.approver.label()
    }

    /// Judges `plan`: effects the policy lets through run, effects an earlier answer covers follow it, and any other
    /// effect asks the approver once for the whole call. The work-folder limit has already run in `plan`, so a path
    /// outside never reaches this point. [`judge`](Self::judge) then [`ask`](Self::ask), for a caller that has
    /// nothing to do between them.
    ///
    /// # Errors
    ///
    /// [`ApprovalError::Cancelled`] when `cancel` fires or the host cancels the request; [`ApprovalError::Transport`]
    /// when no answer could be had.
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires the approver's future is dropped (the request is withdrawn) and no grant is recorded.
    /// Dropped, the same: nothing is recorded and a late answer is ignored.
    pub async fn admit(
        &self,
        plan: &Plan,
        cancel: &CancellationToken,
    ) -> Result<Admission, ApprovalError> {
        match self.judge(plan) {
            Judgment::Settled(admission) => Ok(admission),
            Judgment::Ask(request) => self.ask(&request, cancel).await,
        }
    }

    /// What the gate answers for `plan` without asking anyone: settled by the policy or by an earlier "always", or
    /// the request the approver must decide. No side effect, no wait.
    #[must_use]
    pub fn judge(&self, plan: &Plan) -> Judgment {
        let asking: Vec<Effect> = plan
            .effects()
            .iter()
            .filter(|effect| self.policy.asks(effect))
            .cloned()
            .collect();
        if asking.is_empty() {
            return Judgment::Settled(Admission::Allowed(Allowance::ByPolicy));
        }
        let key = AlwaysKey::of(plan.tool(), &asking);
        if let Some(settled) = self.settled(&key) {
            return Judgment::Settled(settled);
        }
        Judgment::Ask(ApprovalRequest {
            tool: plan.tool().clone(),
            arguments: plan.arguments().to_owned(),
            effects: asking,
            always_key: key,
        })
    }

    /// Asks the approver to decide `request` (one [`judge`](Self::judge) returned) and records an "always" answer.
    ///
    /// # Errors
    ///
    /// [`ApprovalError::Cancelled`] when `cancel` fires or the host cancels the request; [`ApprovalError::Transport`]
    /// when no answer could be had.
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires the approver's future is dropped (the request is withdrawn) and no grant is recorded.
    /// Dropped, the same: nothing is recorded and a late answer is ignored.
    pub async fn ask(
        &self,
        request: &ApprovalRequest,
        cancel: &CancellationToken,
    ) -> Result<Admission, ApprovalError> {
        let decision = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ApprovalError::Cancelled),
            decision = self.approver.decide(request) => decision?,
        };
        let key = &request.always_key;
        let mut grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(match decision {
            Decision::AllowOnce => Admission::Allowed(Allowance::Once),
            Decision::AllowAlways => {
                grants.allowed.extend(key.parts().cloned());
                Admission::Allowed(Allowance::Always(key.clone()))
            }
            Decision::RejectOnce { why } => Admission::Rejected {
                why,
                remembered: false,
            },
            Decision::RejectAlways { why } => {
                for part in key.parts() {
                    grants.rejected.insert(part.clone(), why.clone());
                }
                Admission::Rejected {
                    why,
                    remembered: false,
                }
            }
        })
    }

    /// Records `part` as allowed, as an "always" answer would: a grant a session's journal holds, given back to a
    /// session's new gate when it is opened again (design §7.3: each grant is a `policy` entry).
    pub fn restore(&self, part: KeyPart) {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allowed
            .insert(part);
    }

    /// The answer earlier grants already give for `key`, if they do.
    fn settled(&self, key: &AlwaysKey) -> Option<Admission> {
        let grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(why) = key.parts().find_map(|part| grants.rejected.get(part)) {
            return Some(Admission::Rejected {
                why: why.clone(),
                remembered: true,
            });
        }
        key.parts()
            .all(|part| grants.allowed.contains(part))
            .then_some(Admission::Allowed(Allowance::Granted))
    }
}
