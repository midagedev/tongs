//! The rows a person reads about the MCP servers, each in the refusal grammar `<name>: <what> — <next step>` (design §12)
//! so the chat draws them as it draws every other named row. Pure: text from names and errors.

use std::io;
use std::path::Path;

use tongs_core::mcp::{ListedText, McpError, ServerName, is_mcp_tool};
use tongs_core::tools::{Rule, Sense};

use super::servers::{Owner, Servers, Standing};

/// How many tool names a row lists before it counts the rest.
// PIN(2026-12-11): design value; a row stays a few lines on an 80-column terminal (about 8 names of 25 bytes), and the
// count after the names says how many more there are.
const LISTED: usize = 8;

/// What clears the starting line: the cursor back to the line's start, then the line erased.
pub(crate) const STARTING_ERASED: &str = "\r\x1b[K";

/// The one line the chat writes while its servers start, naming them, in fewer than `cols` columns (a wrapped line could
/// not be erased by the one that clears it): the names that fit, then how many more there are, then the way out, which a
/// terminal too narrow for all of it loses first. Server names are `[a-z0-9_]`, so a character is a column. It does not
/// end in a line break.
pub(crate) fn starting_line(names: &[&str], cols: u16) -> String {
    named_line(
        "tongs: starting MCP servers: ",
        names,
        " (Ctrl-C cancels them)",
        cols,
    )
}

/// The one line the chat writes on the given-back terminal when ending its servers has to wait, naming the servers it
/// waits for, in fewer than `cols` columns, as [`starting_line`] is. It does not end in a line break.
pub(crate) fn ending_line(names: &[&str], cols: u16) -> String {
    named_line(
        "tongs: ending MCP servers: ",
        names,
        " (Ctrl-C ends them at once)",
        cols,
    )
}

/// `head`, the names that fit in fewer than `cols` columns with the count of the rest, then `tail`, which a terminal too
/// narrow for all of it loses first.
fn named_line(head: &str, names: &[&str], tail: &str, cols: u16) -> String {
    // One column short of the width: a line that fills the last column leaves the cursor pending on a wrap in some
    // terminals.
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
        // Every name after the first needs the room of its own count after it.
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

/// The row for a server whose start ended with `error`: the server by name, then the error as the core words it, name and
/// way out included. A command that could not be started is said by the command and the place the server is configured
/// (`file` is the config file, when one is in force): the core's own text repeats the server's name and names the
/// operating system's `entity not found`, which says neither which command nor where it is written.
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

/// The rows for the MCP tools of a reopened session that are not here now, one for each server they belonged to (and one
/// for tools of a server the file does not list), in the order the header lists them.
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

/// A tool's name as a row shows it: the head of at most 80 bytes ([`ListedText`], which `/mcp` cuts a skipped tool's name
/// to), so a journal's header cannot make a row of any size.
fn shown_name(name: &str) -> String {
    ListedText::new(name).as_str().to_owned()
}

/// `names` as a row lists them: at most [`LISTED`], each cut ([`shown_name`]), and the count of the rest.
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

/// One row: which tools, whose they were, why they are not here and what the model's call to one does.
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
    /// Why a server's tools are not here, as a row about one server words it.
    const fn why(self) -> &'static str {
        match self {
            Self::Failed => "it failed to start (the mcp_start_failed row says why)",
            Self::Cancelled => "its start was cancelled",
            Self::Running => "it is running and does not list them now",
        }
    }

    /// How a server stands, in the words a row that names several servers puts after each.
    const fn short(self) -> &'static str {
        match self {
            Self::Failed => "(it failed to start)",
            Self::Cancelled => "(its start was cancelled)",
            Self::Running => "(it is running and does not list them now)",
        }
    }
}

/// The most `rule_matches_no_tool` rows the chat says; the rest are one row that counts them.
pub(super) const RULE_ROWS: usize = 5;

/// The row for a rule that matches no tool this chat has: a deny rule is a warning (it protects nothing, the call it was
/// written for runs), an allow rule only says it allows nothing. The rule's text is escaped and cut ([`Rule::shown`]).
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

/// The row that counts the `rule_matches_no_tool` rows left out.
pub(super) fn more_rules(count: usize) -> String {
    format!(
        "rule_matches_no_tool: {count} more rules match no tool this chat has — check the rules in the config file against /mcp"
    )
}

/// The row for the tools of `server` that were left out because their registered names are taken by a server that comes
/// first in the config file: which, by their registered names, and the way out.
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

/// Why `/mcp` lists a tool as skipped: its registered name is `holder`'s.
pub(super) fn clash_reason(registered: &str, holder: &ServerName) -> String {
    format!(
        "mcp_name_clash: the name {} is already a tool of the MCP server {holder}, which comes first in the config file — rename one of the two servers under mcpServers in the config file",
        shown_name(registered)
    )
}

/// The row for the tools `count` of `server` that this reopened session was not made with: its header is its list, never
/// made again, so the model is not offered them here.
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

/// The row for the tools of `server` whose description or schema is not the one this reopened session's header holds: the
/// model reads the header's, and a call goes to the tool as the server lists it now.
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
