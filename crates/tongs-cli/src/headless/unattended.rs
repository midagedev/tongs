use tongs_core::tools::{
    ApprovalError, ApprovalMode, ApprovalRequest, Approver, BUILTIN, BoxFuture, Decision, Effect,
    Guard, Rule,
};

use crate::printed::{Shell, argument};

pub(crate) const NEEDS_APPROVAL: &str = "needs_approval";

pub(crate) const FROZEN_PREFIX: &str = "frozen: ";

// PIN(2026-12-11): design value [d]: one line of a tool result; a long command is cut with an ellipsis and the journal
// keeps it whole.
const SHOWN: usize = 160;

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

fn folder_to_add(request: &ApprovalRequest) -> Option<String> {
    let [Effect::ReadOutside(path)] = request.effects() else {
        return None;
    };
    let folder = path.as_path().parent()?;
    let granted = format!("{}:ro", folder.display());
    Some(format!("--add-dir {}", argument(&granted, Shell::HOST)))
}

fn rule_for(request: &ApprovalRequest) -> Option<String> {
    let writes_shared_temp = request
        .effects()
        .iter()
        .any(|effect| matches!(effect, Effect::Write(path) if path.is_shared_temp()));
    if request.guard().is_some() || writes_shared_temp {
        return None;
    }
    let text = if request.tool().as_str() == "shell" {
        request.effects().iter().find_map(|effect| match effect {
            Effect::Process { command, .. } => Some(format!("shell({command})")),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Write(_)
            | Effect::Network { .. }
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
    if let Some(folder) = folder_to_add(request) {
        ways.push(folder);
    } else if let Some(rule) = rule_for(request) {
        ways.push(format!("an allow rule for {rule}"));
    }
    ways
}

fn joined_with_or(ways: &[String]) -> String {
    match ways {
        [] => String::new(),
        [only] => only.clone(),
        [first, second] => format!("{first} or {second}"),
        [init @ .., last] => format!("{}, or {last}", init.join(", ")),
    }
}

fn frozen_target(request: &ApprovalRequest) -> String {
    let mut paths: Vec<String> = Vec::new();
    for effect in request.effects() {
        match effect {
            Effect::Write(path) => paths.push(path.shown().to_owned()),
            Effect::Read(_)
            | Effect::ReadOutside(_)
            | Effect::Network { .. }
            | Effect::Process { .. }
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
