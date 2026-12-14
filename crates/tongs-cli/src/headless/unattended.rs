//! The approver of a run with nobody to ask. The core's gate decides, for the chat and for `tongs run PROMPT` alike,
//! which calls run, which are refused and which ask ([`ApprovalGate::judge_under`](tongs_core::tools::ApprovalGate)): this
//! is only the seat that answers an ask. The chat's answers with a card; this one answers with a refusal the model reads,
//! so the run goes on and nothing waits for a key that cannot come.
//!
//! The refusal is named (`needs_approval`) and says which mode or rule would have let the call run, in the words the
//! command line and the config file use, so the model (and the person reading the journal) can say what to change.

use tongs_core::tools::{
    ApprovalError, ApprovalMode, ApprovalRequest, Approver, BUILTIN, BoxFuture, Decision, Effect,
    Guard, Rule,
};

/// The name of a refusal for want of someone to ask: the model reads it, the summary counts it, a script matches on it.
pub(crate) const NEEDS_APPROVAL: &str = "needs_approval";

/// The name of a refusal for a frozen read-only path (`--freeze` / `permissions.frozen`) in an unattended run.
pub(crate) const FROZEN: &str = "frozen";

/// Leading prefix of an unattended frozen-path refusal (`frozen: <path> is read-only in this run`).
pub(crate) const FROZEN_PREFIX: &str = "frozen: ";

/// The most characters of a call's description the refusal quotes.
// PIN(2026-12-11): design value [d]: one line of a tool result; a long command is cut with an ellipsis and the journal
// keeps it whole.
const SHOWN: usize = 160;

/// The approver that refuses every call it is asked about.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Unattended;

impl Approver for Unattended {
    fn label(&self) -> &'static str {
        "unattended"
    }

    fn decide<'a>(
        &'a self,
        request: &'a ApprovalRequest,
    ) -> BoxFuture<'a, Result<Decision, ApprovalError>> {
        let why = refusal(request);
        Box::pin(async move { Ok(Decision::RejectOnce { why }) })
    }
}

/// What the call would do, in one line: the effects as the approval card describes them, and the protected place when it
/// touches one.
fn what(request: &ApprovalRequest) -> String {
    let effects: Vec<String> = request.effects().iter().map(Effect::describe).collect();
    let mut text = if effects.is_empty() {
        request.tool().as_str().to_owned()
    } else {
        effects.join("; ")
    };
    if text.chars().count() > SHOWN {
        text = format!("{}…", text.chars().take(SHOWN).collect::<String>());
    }
    match request.guard() {
        Some(guard) => format!("{text} ({})", guard.words()),
        None => text,
    }
}

/// The allow rule that would let this call run, in the config file's words: a command is `shell(<the command>)`, any other
/// tool is its name. `None` when no rule can cover it: a command with an operator (`;`, `&&`, a pipe, a redirect) is never
/// matched by an allow rule, and a protected place asks whatever the rules say.
fn rule_for(request: &ApprovalRequest) -> Option<String> {
    if request.guard().is_some() {
        return None;
    }
    let text = if request.tool().as_str() == "shell" {
        request.effects().iter().find_map(|effect| match effect {
            Effect::Process { command, .. } => Some(format!("shell({command})")),
            Effect::Read(_)
            | Effect::Write(_)
            | Effect::Move { .. }
            | Effect::Network { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => None,
        })?
    } else {
        request.tool().as_str().to_owned()
    };
    Rule::allow(&text, &BUILTIN).ok().map(|_| text)
}

/// The ways to let the call run, as the refusal lists them: the mode that lets its effects through without asking
/// (`edits` for a write or a move, never for a command or an MCP call), `all`, and an allow rule. A protected place has
/// `all` alone.
fn ways(request: &ApprovalRequest) -> Vec<String> {
    let mut ways = Vec::new();
    let edits = request.guard().is_none()
        && !request.effects().is_empty()
        && request
            .effects()
            .iter()
            .all(|effect| !ApprovalMode::Edits.asks(effect));
    if edits {
        ways.push("--mode edits".to_owned());
    }
    ways.push("--mode all".to_owned());
    if let Some(rule) = rule_for(request) {
        ways.push(format!("an allow rule for {rule}"));
    }
    ways
}

/// `a`, `a or b`, `a, b, or c`.
fn joined_with_or(ways: &[String]) -> String {
    match ways {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first} or {second}"),
        [init @ .., last] => format!("{}, or {last}", init.join(", ")),
    }
}

/// The target path(s) of a frozen-path refusal, formatted for the model as shown relative to the work folder.
fn frozen_target(request: &ApprovalRequest) -> String {
    let mut paths: Vec<String> = Vec::new();
    for effect in request.effects() {
        match effect {
            Effect::Write(path) => paths.push(path.shown().to_owned()),
            Effect::Move { from, to } => {
                paths.push(format!("{} -> {}", from.shown(), to.shown()));
            }
            Effect::Read(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
            | Effect::Browser { .. }
            | Effect::Host { .. }
            | Effect::Mcp { .. }
            | Effect::Memory { .. }
            | Effect::Skill { .. } => {}
        }
    }
    if paths.is_empty() {
        request.tool().as_str().to_owned()
    } else {
        let mut text = paths.join(", ");
        if text.chars().count() > SHOWN {
            text = format!("{}…", text.chars().take(SHOWN).collect::<String>());
        }
        text
    }
}

/// The refusal the model reads for a call that would have asked:
/// - for a frozen path (`Guard::Frozen`), `frozen: <path> is read-only in this run` (whatever hook verdict accompanied
///   it), so the model can take another route while the run continues;
/// - otherwise `needs_approval: <what> asks, and a headless run has no one to ask — run with <ways>`.
pub(crate) fn refusal(request: &ApprovalRequest) -> String {
    if request.guard() == Some(Guard::Frozen) {
        return format!(
            "{FROZEN_PREFIX}{} is read-only in this run",
            frozen_target(request)
        );
    }
    if let Some((hook, reason)) = request.hook_ask() {
        let detail = match reason {
            Some(why) => format!("hook {hook}: {why}"),
            None => format!("hook {hook}"),
        };
        return format!(
            "{NEEDS_APPROVAL}: {} asks ({detail}), and `tongs run` has no one to ask — run interactively with `tongs chat`, adjust the hook in your config file, or run with --no-hooks",
            what(request)
        );
    }
    format!(
        "{NEEDS_APPROVAL}: {} asks, and `tongs run` has no one to ask — run with {}",
        what(request),
        joined_with_or(&ways(request))
    )
}

#[cfg(test)]
mod tests;
