//! The approval hook and the gate in front of every effect the policy says asks (design §7.3).
//!
//! By default a `Read` inside a granted root is allowed and every other effect asks, until the session's mode and its
//! allow and deny rules say otherwise. An "always" answer covers its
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
use super::guard::{Guard, Protected};
use super::mode::{AllPermit, ApprovalMode, ModeSeat};
use super::name::ToolName;
use super::plan::{AlwaysKey, Effect, KeyPart, Plan};
use super::rules::Rules;
use super::seam::BoxFuture;
use crate::hooks::{PreToolVerdict, hook_label};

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

/// What the host is asked to decide: one tool call, the effects that ask, what an "always" would cover, and, when the call
/// asks whatever the mode and the rules say, why.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalRequest {
    tool: ToolName,
    arguments: String,
    effects: Vec<Effect>,
    always_key: AlwaysKey,
    guard: Option<Guard>,
    hook_ask: Option<(String, Option<String>)>,
    hook_rewrite: Option<String>,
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

    /// What an "always" answer would cover. Empty for a call that offers none: a protected write ([`Guard`]) is asked
    /// every time, so an "always" for it would cover only the writes that are not protected, which is not what the
    /// card says; the gate answers an "always" to such a request as "once".
    #[must_use]
    pub fn always_key(&self) -> &AlwaysKey {
        &self.always_key
    }

    /// Why the call asks whatever the mode and the rules say, when it does: it touches a protected place.
    #[must_use]
    pub fn guard(&self) -> Option<Guard> {
        self.guard
    }

    /// Whether a `pre_tool` hook required approval for this call.
    #[must_use]
    pub const fn asked_by_hook(&self) -> bool {
        self.hook_ask.is_some()
    }

    /// Name and optional reason of the `pre_tool` hook that forced approval, when one did.
    #[must_use]
    pub fn hook_ask(&self) -> Option<(&str, Option<&str>)> {
        self.hook_ask
            .as_ref()
            .map(|(hook, reason)| (hook.as_str(), reason.as_deref()))
    }

    /// Name of the `pre_tool` hook that rewrote this call's arguments, when one did.
    #[must_use]
    pub fn hook_rewrite(&self) -> Option<&str> {
        self.hook_rewrite.as_deref()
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
            Effect::Skill { .. } => false,
            Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. } => true,
        }
    }
}

/// How a call was let through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Allowance {
    /// Nothing in the plan asks under the policy.
    ByPolicy,
    /// An allow rule matched; the rule as written.
    ByRule(String),
    /// The policy asks for something the session's mode lets through.
    ByMode(ApprovalMode),
    /// The host allowed this call.
    Once,
    /// An earlier "always" covers it.
    Granted,
    /// The host just answered "always": the loop writes this key as a `policy` entry.
    Always(AlwaysKey),
}

/// Why a call is refused before anyone is asked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bar {
    /// A deny rule matched; the rule as written.
    DeniedByRule {
        /// The rule's text.
        rule: String,
    },
    /// A `pre_tool` hook denied the call.
    DeniedByHook {
        /// Name of the denying hook.
        hook: String,
        /// Bounded reason from the hook.
        reason: String,
    },
    /// The session is in plan mode and the call is more than a read.
    PlanMode,
}

impl Bar {
    /// The name of [`Bar::DeniedByRule`]; a host that reads a refused call back from a journal knows it by this.
    pub const DENIED_BY_RULE: &'static str = "denied_by_rule";
    /// The name of [`Bar::DeniedByHook`].
    pub const DENIED_BY_HOOK: &'static str = "denied_by_hook";
    /// The name of [`Bar::PlanMode`].
    pub const PLAN_MODE: &'static str = "plan_mode";

    /// The stable name, the first word of the refusal.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::DeniedByRule { .. } => Self::DENIED_BY_RULE,
            Self::DeniedByHook { .. } => Self::DENIED_BY_HOOK,
            Self::PlanMode => Self::PLAN_MODE,
        }
    }

    /// The text a person reads: `<name>: <what> — <next step>`.
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::DeniedByRule { rule } => format!(
                "denied_by_rule: the rule {rule:?} in the config denies this call — change the rule in the config file, or ask for something else"
            ),
            Self::DeniedByHook { hook, reason } => format!(
                "denied_by_hook: hook `{hook}` denied this call: {reason} — adjust the hook in the config file, or start with --no-hooks"
            ),
            Self::PlanMode => "plan_mode: the chat is in plan mode, so nothing that changes anything runs — switch the mode with Shift-Tab or /mode".to_owned(),
        }
    }

    /// The text the model reads: what happened and what to do next.
    #[must_use]
    pub fn for_model(&self) -> String {
        match self {
            Self::DeniedByRule { rule } => format!(
                "denied_by_rule: the user's rules deny this call (the rule {rule:?}); do not repeat it, choose another way or ask the user."
            ),
            Self::DeniedByHook { hook, reason } => format!(
                "denied_by_hook: hook `{hook}` denied this call: {reason}"
            ),
            Self::PlanMode => "plan_mode: the chat is in plan mode and nothing that changes anything runs; describe in words what you would do and which calls it needs, then wait for the user to switch the mode.".to_owned(),
        }
    }

    /// Parses `(hook, reason)` back from the text written by [`Self::text`] or [`Self::for_model`] for a
    /// [`Self::DeniedByHook`] bar. Returns `None` if `text` is not a hook-denial message.
    ///
    /// Strips the standard next-step suffix (` — adjust the hook …`) and suppresses a redundant default reason
    /// (``denied by hook `<name>` ``) to `None`.
    #[must_use]
    pub fn parse_denied_by_hook(text: &str) -> Option<(String, Option<String>)> {
        let rest = text
            .strip_prefix("denied_by_hook: ")
            .unwrap_or(text)
            .strip_prefix("hook `")?;
        let (hook, after) = rest.split_once("` denied this call: ")?;
        if hook.is_empty() {
            return None;
        }
        let body = after
            .strip_suffix(" — adjust the hook in the config file, or start with --no-hooks")
            .unwrap_or(after);
        let head = body.lines().next().unwrap_or("").trim();
        let default_msg = format!("denied by hook `{hook}`");
        let reason = (!head.is_empty() && head != default_msg).then(|| head.to_owned());
        Some((hook.to_owned(), reason))
    }
}

/// What the person answered a request: the two verdicts a request can come to, which [`Admission`] has more of.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// Run the call, the way the answer gave.
    Allowed(Allowance),
    /// Do not run it.
    Rejected {
        /// The reason, in the host's words.
        why: String,
    },
}

impl From<Answer> for Admission {
    fn from(answer: Answer) -> Self {
        match answer {
            Answer::Allowed(allowance) => Self::Allowed(allowance),
            Answer::Rejected { why } => Self::Rejected {
                why,
                remembered: false,
            },
        }
    }
}

/// The gate's verdict on a plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    /// The call may run.
    Allowed(Allowance),
    /// The call must not run, and nobody was asked: a deny rule or plan mode.
    Barred(Bar),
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
            Self::Barred(bar) => Err(ToolError::Barred(bar)),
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
    /// Decided without asking: a rule or plan mode, the policy and the mode let every effect through, or earlier
    /// "always" answers cover them.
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

/// The approval gate: the policy, the mode, the rules, the protected places, the host's approver and the "always" answers given so far. One
/// gate serves one session; calls take `&self` and the grants live behind a lock that is never held across an `.await`
/// (R9, R19).
pub struct ApprovalGate {
    approver: Arc<dyn Approver>,
    policy: ApprovalPolicy,
    mode: Arc<ModeSeat>,
    rules: Arc<Rules>,
    protected: Arc<Protected>,
    grants: Mutex<Grants>,
}

impl ApprovalGate {
    /// A gate that asks `approver` under `policy`.
    #[must_use]
    pub fn new(approver: Arc<dyn Approver>, policy: ApprovalPolicy) -> Self {
        Self {
            approver,
            policy,
            mode: Arc::new(ModeSeat::new(AllPermit::Withheld)),
            rules: Arc::new(Rules::none()),
            protected: Arc::new(Protected::git_only()),
            grants: Mutex::new(Grants::default()),
        }
    }

    /// The same gate reading its mode from `mode`, a seat the host shares with the gates of its other sessions.
    #[must_use]
    pub fn with_mode(mut self, mode: Arc<ModeSeat>) -> Self {
        self.mode = mode;
        self
    }

    /// The same gate holding `rules`.
    #[must_use]
    pub fn with_rules(mut self, rules: Arc<Rules>) -> Self {
        self.rules = rules;
        self
    }

    /// The same gate asking about every write or move that touches one of `protected`'s places.
    #[must_use]
    pub fn with_protected(mut self, protected: Arc<Protected>) -> Self {
        self.protected = protected;
        self
    }

    /// The mode in force.
    #[must_use]
    pub fn mode(&self) -> ApprovalMode {
        self.mode.get()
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
            Judgment::Ask(request) => self.ask(&request, cancel).await.map(Admission::from),
        }
    }

    /// What the gate answers for `plan` without asking anyone, in the mode in force now
    /// ([`judge_under`](Self::judge_under)).
    #[must_use]
    pub fn judge(&self, plan: &Plan) -> Judgment {
        self.judge_under(plan, self.mode())
    }

    /// Combines [`judge_under`](Self::judge_under) with a `pre_tool` hook's [`PreToolVerdict`].
    ///
    /// Monotonically narrowing: a hook can never widen admission past the approval gate. A call already barred by a
    /// deny rule, barred by plan mode, or covered by a remembered rejection stays barred/rejected regardless of the hook
    /// verdict; a hook's `Ask` forces an approval prompt (with no "always" grant) even in `all` mode or under an allow
    /// rule; and a hook's `Deny` bars the call with [`Bar::DeniedByHook`].
    #[must_use]
    pub fn judge_with_hook(
        &self,
        plan: &Plan,
        mode: ApprovalMode,
        verdict: &PreToolVerdict,
    ) -> Judgment {
        let base = self.judge_under(plan, mode);
        match (base, verdict) {
            (base, PreToolVerdict::Pass) => base,
            // Already refused by rule, plan mode, or remembered reject: stricter outcome stays.
            (refused @ Judgment::Settled(Admission::Barred(_) | Admission::Rejected { .. }), _) => {
                refused
            }
            (
                _,
                PreToolVerdict::Deny {
                    hook,
                    origin,
                    reason,
                },
            ) => Judgment::Settled(Admission::Barred(Bar::DeniedByHook {
                hook: hook_label(hook, *origin),
                reason: reason.clone(),
            })),
            (
                Judgment::Ask(mut request),
                PreToolVerdict::Ask {
                    hook,
                    origin,
                    reason,
                },
            ) => {
                request.always_key = AlwaysKey::default();
                request.hook_ask = Some((hook_label(hook, *origin), reason.clone()));
                Judgment::Ask(request)
            }
            (
                Judgment::Settled(Admission::Allowed(_)),
                PreToolVerdict::Ask {
                    hook,
                    origin,
                    reason,
                },
            ) => {
                let guard = self.effective_guard(plan, mode);
                Judgment::Ask(ApprovalRequest {
                    tool: plan.tool().clone(),
                    arguments: plan.arguments().to_owned(),
                    effects: plan.effects().to_vec(),
                    always_key: AlwaysKey::default(),
                    guard,
                    hook_ask: Some((hook_label(hook, *origin), reason.clone())),
                    hook_rewrite: None,
                })
            }
            (
                base,
                PreToolVerdict::Rewrite {
                    hook, origin, ask, ..
                },
            ) => {
                let rewrite_label = hook_label(hook, *origin);
                match (base, ask) {
                    (
                        refused @ Judgment::Settled(
                            Admission::Barred(_) | Admission::Rejected { .. },
                        ),
                        _,
                    ) => refused,
                    (Judgment::Ask(mut request), None) => {
                        request.hook_rewrite = Some(rewrite_label);
                        Judgment::Ask(request)
                    }
                    (Judgment::Ask(mut request), Some((ask_hook, ask_origin, reason))) => {
                        request.always_key = AlwaysKey::default();
                        request.hook_ask =
                            Some((hook_label(ask_hook, *ask_origin), reason.clone()));
                        request.hook_rewrite = Some(rewrite_label);
                        Judgment::Ask(request)
                    }
                    (allowed @ Judgment::Settled(Admission::Allowed(_)), None) => allowed,
                    (
                        Judgment::Settled(Admission::Allowed(_)),
                        Some((ask_hook, ask_origin, reason)),
                    ) => {
                        let guard = self.effective_guard(plan, mode);
                        Judgment::Ask(ApprovalRequest {
                            tool: plan.tool().clone(),
                            arguments: plan.arguments().to_owned(),
                            effects: plan.effects().to_vec(),
                            always_key: AlwaysKey::default(),
                            guard,
                            hook_ask: Some((hook_label(ask_hook, *ask_origin), reason.clone())),
                            hook_rewrite: Some(rewrite_label),
                        })
                    }
                }
            }
        }
    }

    /// The guard active for `effect` under `mode`: frozen paths (`Guard::Frozen`) are enforced in **every** mode
    /// including `all` (checked directly via [`Protected::is_frozen`] so overlapping `.git`/config/state/hooks guards
    /// cannot mask them); all other protected places ask in every mode but `all`.
    fn guard_for(&self, effect: &Effect, mode: ApprovalMode) -> Option<Guard> {
        if mode == ApprovalMode::All {
            self.protected.is_frozen(effect).then_some(Guard::Frozen)
        } else {
            self.protected.guard(effect)
        }
    }

    /// The first active guard across `plan`'s effects under `mode`.
    fn effective_guard(&self, plan: &Plan, mode: ApprovalMode) -> Option<Guard> {
        plan.effects()
            .iter()
            .find_map(|effect| self.guard_for(effect, mode))
    }

    /// What the gate answers for `plan` under `mode` without asking anyone: refused, settled or the request the
    /// approver must decide. No side effect, no wait.
    ///
    /// **The order, stated once; the first step that applies decides:**
    ///
    /// 1. A deny rule matches: [`Bar::DeniedByRule`], whatever the mode.
    /// 2. The mode is `plan` and an effect is more than a read: [`Bar::PlanMode`].
    /// 3. A write or a move touches a protected place ([`Protected`]: at it, under it, or a move of a folder that holds
    ///    it): frozen paths ([`Guard::Frozen`]) ask in **every** mode including `all`, and all other protected places
    ///    ask in every mode but `all`, with the reason ([`ApprovalRequest::guard`]) and no "always" grant, whatever an
    ///    allow rule or an earlier answer says.
    /// 4. A remembered "reject always" covers an effect the policy asks about: [`Admission::Rejected`]. A refusal wins
    ///    in both pairs: a deny rule over an allow rule, a rejection over an allowance.
    /// 5. An allow rule matches: allowed, [`Allowance::ByRule`].
    /// 6. No effect asks under the policy and the mode: allowed, [`Allowance::ByPolicy`] or [`Allowance::ByMode`].
    /// 7. A remembered "always" covers the effects that ask: [`Allowance::Granted`].
    /// 8. Otherwise the person is asked.
    #[must_use]
    pub fn judge_under(&self, plan: &Plan, mode: ApprovalMode) -> Judgment {
        if let Some(rule) = self.rules.denying(plan) {
            return Judgment::Settled(Admission::Barred(Bar::DeniedByRule {
                rule: rule.source().to_owned(),
            }));
        }
        if mode == ApprovalMode::Plan && plan.effects().iter().any(Effect::is_beyond_reading) {
            return Judgment::Settled(Admission::Barred(Bar::PlanMode));
        }
        // Plan mode is here only with reads: a guarded effect is a write or a move, which are beyond reading and were
        // refused above (a test pins that every guarded kind is), so `plan` has no arm of its own.
        if let Some(guard) = self.effective_guard(plan, mode) {
            let asking: Vec<Effect> = plan
                .effects()
                .iter()
                .filter(|effect| self.guard_for(effect, mode).is_some() || self.asks(effect, mode))
                .cloned()
                .collect();
            return Judgment::Ask(ApprovalRequest {
                tool: plan.tool().clone(),
                arguments: plan.arguments().to_owned(),
                effects: asking,
                always_key: AlwaysKey::default(),
                guard: Some(guard),
                hook_ask: None,
                hook_rewrite: None,
            });
        }
        let covered: Vec<&Effect> = plan
            .effects()
            .iter()
            .filter(|effect| self.policy.asks(effect))
            .collect();
        if let Some(refused) = self.remembered_reject(&AlwaysKey::of(plan.tool(), covered)) {
            return Judgment::Settled(refused);
        }
        if let Some(rule) = self.rules.allowing(plan) {
            return Judgment::Settled(Admission::Allowed(Allowance::ByRule(
                rule.source().to_owned(),
            )));
        }
        let asking: Vec<Effect> = plan
            .effects()
            .iter()
            .filter(|effect| self.asks(effect, mode))
            .cloned()
            .collect();
        if asking.is_empty() {
            let by_policy = plan
                .effects()
                .iter()
                .all(|effect| !self.policy.asks(effect));
            return Judgment::Settled(Admission::Allowed(if by_policy {
                Allowance::ByPolicy
            } else {
                Allowance::ByMode(mode)
            }));
        }
        let key = AlwaysKey::of(plan.tool(), &asking);
        if self.remembered_grant(&key) {
            return Judgment::Settled(Admission::Allowed(Allowance::Granted));
        }
        Judgment::Ask(ApprovalRequest {
            tool: plan.tool().clone(),
            arguments: plan.arguments().to_owned(),
            effects: asking,
            always_key: key,
            guard: None,
            hook_ask: None,
            hook_rewrite: None,
        })
    }

    /// Whether `effect` asks under the policy and `mode`, before any rule or earlier answer is read.
    fn asks(&self, effect: &Effect, mode: ApprovalMode) -> bool {
        self.policy.asks(effect) && mode.asks(effect)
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
    ) -> Result<Answer, ApprovalError> {
        let decision = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(ApprovalError::Cancelled),
            decision = self.approver.decide(request) => decision?,
        };
        let key = &request.always_key;
        let mut grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(match decision {
            Decision::AllowOnce => Answer::Allowed(Allowance::Once),
            // A request that offers no "always" (it covers nothing) is answered once: an empty grant is no grant.
            Decision::AllowAlways if key.is_empty() => Answer::Allowed(Allowance::Once),
            Decision::AllowAlways => {
                grants.allowed.extend(key.parts().cloned());
                Answer::Allowed(Allowance::Always(key.clone()))
            }
            Decision::RejectOnce { why } => Answer::Rejected { why },
            // A request that offers no "always" is rejected once, as an "always" for it is allowed once.
            Decision::RejectAlways { why } if key.is_empty() => Answer::Rejected { why },
            Decision::RejectAlways { why } => {
                for part in key.parts() {
                    grants.rejected.insert(part.clone(), why.clone());
                }
                Answer::Rejected { why }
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

    /// The rejection an earlier "reject always" gives for `key`, if one covers a part of it.
    fn remembered_reject(&self, key: &AlwaysKey) -> Option<Admission> {
        let grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        key.parts()
            .find_map(|part| grants.rejected.get(part))
            .map(|why| Admission::Rejected {
                why: why.clone(),
                remembered: true,
            })
    }

    /// Whether earlier "always" answers cover every part of `key`. A key with no part covers nothing: a call whose effects
    /// offer no "always" (a note saved or forgotten) is asked every time, never granted by the vacuous case of `all`.
    fn remembered_grant(&self, key: &AlwaysKey) -> bool {
        if key.is_empty() {
            return false;
        }
        let grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        key.parts().all(|part| grants.allowed.contains(part))
    }
}
