use std::io;
use std::path::Path;

use tongs_core::mcp::{ListedText, McpError, ServerName, is_mcp_tool};
use tongs_core::tools::{Rule, Sense};

use super::servers::{Owner, Servers, Standing};

// PIN(2026-12-11): design value; a row stays a few lines on an 80-column terminal (about 8 names of 25 bytes), and the
// count after the names says how many more there are.
const LISTED: usize = 8;

pub(crate) const STARTING_ERASED: &str = "\r\x1b[K";

pub(crate) fn starting_line(names: &[&str], cols: u16) -> String {
    named_line(
        "tongs: starting MCP servers: ",
        names,
        " (Ctrl-C cancels them)",
        cols,
    )
}

pub(crate) fn ending_line(names: &[&str], cols: u16) -> String {
    named_line(
        "tongs: ending MCP servers: ",
        names,
        " (Ctrl-C ends them at once)",
        cols,
    )
}

fn named_line(head: &str, names: &[&str], tail: &str, cols: u16) -> String {
    let width = usize::from(cols).saturating_sub(1);
    let room = width.saturating_sub(head.len() + tail.len());
    let mut shown = String::new();
    let mut left = 0;
    for (at, name) in names.iter().enumerate() {
        let rest = names.len() - at - 1;
        let more = if rest == 0 {
            String::new()
        } else {
            format!(" and {rest} more")
        };
        let joined = if shown.is_empty() {
            (*name).to_owned()
        } else {
            format!("{shown}, {name}")
        };
        if !shown.is_empty() && joined.len() + more.len() > room {
            left = names.len() - at;
            break;
        }
        shown = joined;
    }
    let count = if left == 0 {
        String::new()
    } else {
        format!(" and {left} more")
    };
    format!("{head}{shown}{count}{tail}")
        .chars()
        .take(width)
        .collect()
}

pub(super) fn start_failed(server: &ServerName, error: &McpError, file: Option<&Path>) -> String {
    if let McpError::Spawn { command, kind, .. } = error {
        let place = file.map_or_else(
            || "the config file".to_owned(),
            |file| file.display().to_string(),
        );
        let (what, step) = if *kind == io::ErrorKind::NotFound {
            (
                format!("the command `{command}` was not found"),
                "install it, give its full path, or remove the server",
            )
        } else if *kind == io::ErrorKind::PermissionDenied {
            (
                format!("the command `{command}` cannot be run (permission denied)"),
                "make it executable, give another command, or remove the server",
            )
        } else {
            (
                format!("the command `{command}` could not be started ({kind})"),
                "check that it runs by hand, or remove the server",
            )
        };
        return format!(
            "mcp_start_failed: {server}: {what} — it is the command of `mcpServers.{server}` in {place}: {step}"
        );
    }
    format!("mcp_start_failed: {server}: {error}")
}

pub(super) fn unavailable(servers: &Servers, names: &[String]) -> Vec<String> {
    let mut groups: Vec<(Owner<'_>, Vec<&str>)> = Vec::new();
    for tool in names.iter().filter(|name| is_mcp_tool(name)) {
        let owner = servers.owner_of(tool);
        match groups.iter_mut().find(|(known, _)| *known == owner) {
            Some((_, tools)) => tools.push(tool),
            None => groups.push((owner, vec![tool.as_str()])),
        }
    }
    groups
        .iter()
        .map(|(owner, tools)| unavailable_row(owner, tools))
        .collect()
}

fn shown_name(name: &str) -> String {
    ListedText::new(name).as_str().to_owned()
}

fn listed(names: &[&str]) -> String {
    let shown = names
        .iter()
        .take(LISTED)
        .map(|name| shown_name(name))
        .collect::<Vec<_>>()
        .join(", ");
    match names.len().checked_sub(LISTED) {
        Some(rest) if rest > 0 => format!("{shown} and {rest} more"),
        Some(_) | None => shown,
    }
}

fn unavailable_row(owner: &Owner<'_>, tools: &[&str]) -> String {
    let count = tools.len();
    let plural = if count == 1 { "tool" } else { "tools" };
    let shown = listed(tools);
    let calls = "a call to one fails as unknown_tool";
    match owner {
        Owner::Off(why) => format!(
            "mcp_tools_unavailable: {count} MCP {plural} of this session are not here now ({shown}) — this chat was started with {}, so none is; {calls}; start the chat without it to use them",
            why.flag()
        ),
        Owner::NotListed => format!(
            "mcp_tools_unavailable: {count} MCP {plural} of this session are not here now ({shown}) — no server of that name is listed under mcpServers in the config file; {calls}; list the server there to use them"
        ),
        Owner::Listed { name, how } => format!(
            "mcp_tools_unavailable: {count} {plural} of the MCP server {name} are not here now ({shown}) — {}; {calls}; fix the server and start the chat again to use them",
            how.why()
        ),
        Owner::Several(heads) => {
            let each = heads
                .iter()
                .map(|(name, how)| format!("{name} {}", how.short()))
                .collect::<Vec<_>>()
                .join(", ");
            format!(
                "mcp_tools_unavailable: {count} MCP {plural} of this session are not here now ({shown}) — each name could be a tool of any of the servers {each}, so the row cannot say whose; {calls}; fix the servers and start the chat again to use them"
            )
        }
    }
}

impl Standing {
    const fn why(self) -> &'static str {
        match self {
            Self::Failed => "it failed to start (the mcp_start_failed row says why)",
            Self::Cancelled => "its start was cancelled",
            Self::Running => "it is running and does not list them now",
        }
    }

    const fn short(self) -> &'static str {
        match self {
            Self::Failed => "(it failed to start)",
            Self::Cancelled => "(its start was cancelled)",
            Self::Running => "(it is running and does not list them now)",
        }
    }
}

pub(super) const RULE_ROWS: usize = 5;

pub(super) fn rule_matches_no_tool(sense: Sense, rule: &Rule) -> String {
    let (word, effect) = match sense {
        Sense::Deny => (
            "deny",
            "so it protects nothing: the tool it was written for is not held back",
        ),
        Sense::Allow => ("allow", "so it allows nothing"),
    };
    format!(
        "rule_matches_no_tool: {word} rule {} matches no tool this chat has, {effect} — check its name against /mcp, or the server's name under mcpServers in the config file",
        rule.shown()
    )
}

pub(super) fn more_rules(count: usize) -> String {
    format!(
        "rule_matches_no_tool: {count} more rules match no tool this chat has — check the rules in the config file against /mcp"
    )
}

pub(super) fn name_clash(server: &ServerName, registered: &[&str]) -> String {
    let count = registered.len();
    let (plural, were) = if count == 1 {
        ("tool", "was")
    } else {
        ("tools", "were")
    };
    format!(
        "mcp_name_clash: {count} {plural} of the MCP server {server} {were} left out because the name each registers under is already a tool of a server that comes first in the config file ({}) — rename one of the two servers under mcpServers in the config file; the other tools of {server} are offered",
        listed(registered)
    )
}

pub(super) fn clash_reason(registered: &str, holder: &ServerName) -> String {
    format!(
        "mcp_name_clash: the name {} is already a tool of the MCP server {holder}, which comes first in the config file — rename one of the two servers under mcpServers in the config file",
        shown_name(registered)
    )
}

pub(super) fn not_in_session(server: &ServerName, count: usize) -> String {
    let (tools, was, it) = if count == 1 {
        ("tool", "was", "it")
    } else {
        ("tools", "were", "them")
    };
    format!(
        "mcp_tools_not_in_session: {count} {tools} of the MCP server {server} {was} not part of this session when it was made — /new starts one that has {it}"
    )
}

pub(super) fn tool_changed(server: &ServerName, tools: &[&str]) -> String {
    let count = tools.len();
    let (plural, is) = if count == 1 {
        ("tool", "is")
    } else {
        ("tools", "are")
    };
    format!(
        "mcp_tool_changed: {count} {plural} of the MCP server {server} {is} listed differently now than in this session's header ({}) — the model still reads the session's description and schema, and the server may refuse a call by its new rules; /new starts a session that has them as they are now",
        listed(tools)
    )
}

#[cfg(test)]
mod tests;
