//! The rows a person reads about the MCP servers, each in the refusal grammar `<name>: <what> — <next step>` (design §12)
//! so the chat draws them as it draws every other named row. Pure: text from names and errors.

use tongs_core::mcp::{McpError, ServerName};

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
    const HEAD: &str = "tongs: starting MCP servers: ";
    const TAIL: &str = " (Ctrl-C cancels them)";
    // One column short of the width: a line that fills the last column leaves the cursor pending on a wrap in some
    // terminals.
    let width = usize::from(cols).saturating_sub(1);
    let room = width.saturating_sub(HEAD.len() + TAIL.len());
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
    format!("{HEAD}{shown}{count}{TAIL}")
        .chars()
        .take(width)
        .collect()
}

/// The row for a server whose start ended with `error`: the server by name, then the error as the core words it, name and
/// way out included.
pub(super) fn start_failed(server: &ServerName, error: &McpError) -> String {
    format!("mcp_start_failed: {server}: {error}")
}

/// The rows for the MCP tools of a reopened session that are not here now, one for each server they belonged to (and one
/// for tools of a server the file does not list), in the order the header lists them.
pub(super) fn unavailable(servers: &Servers, names: &[String]) -> Vec<String> {
    let mut groups: Vec<(Owner<'_>, Vec<&str>)> = Vec::new();
    for tool in names.iter().filter(|name| name.starts_with("mcp__")) {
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

/// One row: which tools, whose they were, why they are not here and what the model's call to one does.
fn unavailable_row(owner: &Owner<'_>, tools: &[&str]) -> String {
    let count = tools.len();
    let plural = if count == 1 { "tool" } else { "tools" };
    let shown = tools
        .iter()
        .take(LISTED)
        .copied()
        .collect::<Vec<_>>()
        .join(", ");
    let more = match count.checked_sub(LISTED) {
        Some(rest) if rest > 0 => format!(" and {rest} more"),
        Some(_) | None => String::new(),
    };
    let calls = "a call to one fails as unknown_tool";
    match owner {
        Owner::Off(why) => format!(
            "mcp_tools_unavailable: {count} MCP {plural} of this session are not here now ({shown}{more}) — this chat was started with {}, so none is; {calls}; start the chat without it to use them",
            why.flag()
        ),
        Owner::NotListed => format!(
            "mcp_tools_unavailable: {count} MCP {plural} of this session are not here now ({shown}{more}) — no server of that name is listed under mcpServers in the config file; {calls}; list the server there to use them"
        ),
        Owner::Listed { name, how } => {
            let why = match how {
                Standing::Failed => "it failed to start (the mcp_start_failed row says why)",
                Standing::Cancelled => "its start was cancelled",
                Standing::Running => "it is running and does not list them now",
            };
            format!(
                "mcp_tools_unavailable: {count} {plural} of the MCP server {name} are not here now ({shown}{more}) — {why}; {calls}; fix the server and start the chat again to use them"
            )
        }
    }
}

#[cfg(test)]
mod tests;
