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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    AllowOnce,
    AllowAlways,
    RejectOnce { why: String },
    RejectAlways { why: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Error)]
pub enum ApprovalError {
    #[error("approval_cancelled: the approval request was cancelled — nothing was run")]
    Cancelled,
    #[error(
        "approval_transport: the approval request could not be delivered ({detail}) — check the connection to the client"
    )]
    Transport { detail: String },
}

impl ApprovalError {
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::Cancelled => "approval_cancelled",
            Self::Transport { .. } => "approval_transport",
        }
    }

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
    #[must_use]
    pub fn tool(&self) -> &ToolName {
        &self.tool
    }

    #[must_use]
    pub fn arguments(&self) -> &str {
        &self.arguments
    }

    #[must_use]
    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    #[must_use]
    pub fn always_key(&self) -> &AlwaysKey {
        &self.always_key
    }

    #[must_use]
    pub fn guard(&self) -> Option<Guard> {
        self.guard
    }

    #[must_use]
    pub const fn asked_by_hook(&self) -> bool {
        self.hook_ask.is_some()
    }

    #[must_use]
    pub fn hook_ask(&self) -> Option<(&str, Option<&str>)> {
        self.hook_ask
            .as_ref()
            .map(|(hook, reason)| (hook.as_str(), reason.as_deref()))
    }

    #[must_use]
    pub fn hook_rewrite(&self) -> Option<&str> {
        self.hook_rewrite.as_deref()
    }

    #[must_use]
    pub fn describe(&self) -> String {
        self.effects
            .iter()
            .map(Effect::describe)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

pub trait Approver: Send + Sync {
    fn label(&self) -> &'static str {
        "host"
    }

    fn decide<'a>(
        &'a self,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>>;
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ReadPolicy {
    #[default]
    Allow,
    Ask,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ApprovalPolicy {
    pub reads: ReadPolicy,
}

impl ApprovalPolicy {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Allowance {
    ByPolicy,
    ByRule(String),
    ByMode(ApprovalMode),
    Once,
    Granted,
    Always(AlwaysKey),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bar {
    DeniedByRule { rule: String },
    DeniedByHook { hook: String, reason: String },
    PlanMode,
}

impl Bar {
    pub const DENIED_BY_RULE: &'static str = "denied_by_rule";
    pub const DENIED_BY_HOOK: &'static str = "denied_by_hook";
    pub const PLAN_MODE: &'static str = "plan_mode";

    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::DeniedByRule { .. } => Self::DENIED_BY_RULE,
            Self::DeniedByHook { .. } => Self::DENIED_BY_HOOK,
            Self::PlanMode => Self::PLAN_MODE,
        }
    }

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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Allowed(Allowance),
    Rejected { why: String },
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Admission {
    Allowed(Allowance),
    Barred(Bar),
    Rejected { why: String, remembered: bool },
}

impl Admission {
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Judgment {
    Settled(Admission),
    Ask(ApprovalRequest),
}

#[derive(Debug, Default)]
struct Grants {
    allowed: BTreeSet<KeyPart>,
    rejected: BTreeMap<KeyPart, String>,
}

pub struct ApprovalGate {
    approver: Arc<dyn Approver>,
    policy: ApprovalPolicy,
    mode: Arc<ModeSeat>,
    rules: Arc<Rules>,
    protected: Arc<Protected>,
    grants: Mutex<Grants>,
}

impl ApprovalGate {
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

    #[must_use]
    pub fn with_mode(mut self, mode: Arc<ModeSeat>) -> Self {
        self.mode = mode;
        self
    }

    #[must_use]
    pub fn with_rules(mut self, rules: Arc<Rules>) -> Self {
        self.rules = rules;
        self
    }

    #[must_use]
    pub fn with_protected(mut self, protected: Arc<Protected>) -> Self {
        self.protected = protected;
        self
    }

    #[must_use]
    pub fn mode(&self) -> ApprovalMode {
        self.mode.get()
    }

    #[must_use]
    pub fn label(&self) -> &'static str {
        self.approver.label()
    }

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

    #[must_use]
    pub fn judge(&self, plan: &Plan) -> Judgment {
        self.judge_under(plan, self.mode())
    }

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

    fn guard_for(&self, effect: &Effect, mode: ApprovalMode) -> Option<Guard> {
        if mode == ApprovalMode::All {
            self.protected.is_frozen(effect).then_some(Guard::Frozen)
        } else {
            self.protected.guard(effect)
        }
    }

    fn effective_guard(&self, plan: &Plan, mode: ApprovalMode) -> Option<Guard> {
        plan.effects()
            .iter()
            .find_map(|effect| self.guard_for(effect, mode))
    }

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

    fn asks(&self, effect: &Effect, mode: ApprovalMode) -> bool {
        self.policy.asks(effect) && mode.asks(effect)
    }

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
            Decision::AllowAlways if key.is_empty() => Answer::Allowed(Allowance::Once),
            Decision::AllowAlways => {
                grants.allowed.extend(key.parts().cloned());
                Answer::Allowed(Allowance::Always(key.clone()))
            }
            Decision::RejectOnce { why } => Answer::Rejected { why },
            Decision::RejectAlways { why } if key.is_empty() => Answer::Rejected { why },
            Decision::RejectAlways { why } => {
                for part in key.parts() {
                    grants.rejected.insert(part.clone(), why.clone());
                }
                Answer::Rejected { why }
            }
        })
    }

    pub fn restore(&self, part: KeyPart) {
        self.grants
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allowed
            .insert(part);
    }

    fn remembered_reject(&self, key: &AlwaysKey) -> Option<Admission> {
        let grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        key.parts()
            .find_map(|part| grants.rejected.get(part))
            .map(|why| Admission::Rejected {
                why: why.clone(),
                remembered: true,
            })
    }

    fn remembered_grant(&self, key: &AlwaysKey) -> bool {
        // WHY: `all` over no parts is true: an empty key (a call whose effects offer no "always") is covered by nothing
        // and is asked every time.
        if key.is_empty() {
            return false;
        }
        let grants = self.grants.lock().unwrap_or_else(PoisonError::into_inner);
        key.parts().all(|part| grants.allowed.contains(part))
    }
}
