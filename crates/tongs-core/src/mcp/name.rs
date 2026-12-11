//! The two names an MCP tool is known by: its server's ([`ServerName`]) and its own on that server ([`McpToolName`]).
//! Each is checked once by its constructor (R8); together they make the tool name tongs registers,
//! `mcp__<server>__<tool>`, and the approval key an "always" answer covers.

use std::fmt;

use super::error::McpError;
use super::text::ListedText;
use crate::tools::ToolName;

/// What every registered MCP tool's name begins with: `mcp__<server>__<tool>`.
pub const PREFIX: &str = "mcp__";

/// The longest server name: `mcp__<server>__<tool>` must still leave room for a tool's name inside the 64 bytes a tool
/// name may have.
// PIN(2026-12-10): design value; 32 bytes of server name leave 25 for the tool's own name.
const MAX_SERVER_NAME: usize = 32;

/// A server's name: 1 to 32 lowercase ASCII letters, digits and underscores. It becomes part of every tool name the
/// server brings (`mcp__<server>__<tool>`), so it follows the tool-name rule's characters: a `-` would make every one of
/// its tools unregistrable.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerName(String);

impl ServerName {
    /// Checks `name`.
    ///
    /// # Errors
    ///
    /// [`McpError::BadServerName`] for any other text.
    pub fn new(name: &str) -> Result<Self, McpError> {
        let fits = !name.is_empty()
            && name.len() <= MAX_SERVER_NAME
            && name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if fits {
            Ok(Self(name.to_owned()))
        } else {
            Err(McpError::BadServerName {
                name: name.to_owned(),
            })
        }
    }

    /// The name as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ServerName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A tool's own name on its server, one tongs registers: not empty, and `mcp__<server>__<name>` is a tool name
/// (lowercase letters, digits and underscores, 64 bytes at most). It is the text the server listed, sent back in
/// `tools/call` as it was.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct McpToolName(String);

impl McpToolName {
    /// Checks `name` as a tool of `server`.
    ///
    /// # Errors
    ///
    /// [`McpError::BadToolName`] when `name` is empty or `mcp__<server>__<name>` is not a tool name (a capital, a `-`,
    /// a `.`, or too long with the server's name).
    pub fn new(server: &ServerName, name: &str) -> Result<Self, McpError> {
        if !name.is_empty() && ToolName::new(&registered(server, name)).is_ok() {
            Ok(Self(name.to_owned()))
        } else {
            Err(McpError::BadToolName {
                server: server.clone(),
                tool: ListedText::new(name),
            })
        }
    }

    /// The name as text, as the server listed it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for McpToolName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// The name tongs registers tool `tool` of `server` under.
pub(super) fn registered(server: &ServerName, tool: &str) -> String {
    format!("{PREFIX}{server}__{tool}")
}

/// Whether `name` is one tongs registers for an MCP server's tool (`mcp__<server>__<tool>`), as against a tool of the
/// harness itself: no built-in tool's name begins this way, so the answer needs no list of either.
#[must_use]
pub fn is_mcp_tool(name: &str) -> bool {
    name.starts_with(PREFIX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{SchemaSubset, Toolbox};

    #[test]
    fn no_built_in_tool_is_named_as_an_mcp_tool_and_every_registered_mcp_name_is() {
        let registry =
            Toolbox::builtin_registry(SchemaSubset::BLOOMERY).expect("the built-in registry");
        let names: Vec<&str> = registry.specs().map(|spec| spec.name().as_str()).collect();
        assert!(
            !names.is_empty(),
            "the registry holds the built-in tools, so the loop below looks at some"
        );
        for name in names {
            assert!(
                !is_mcp_tool(name),
                "the built-in tool {name} begins like an MCP tool's name, so an MCP server's tool could meet it"
            );
        }
        let server = ServerName::new("files").expect("a server name");
        assert!(
            is_mcp_tool(&registered(&server, "search")),
            "a name made by `registered` is one `is_mcp_tool` knows"
        );
    }

    #[test]
    fn a_server_name_takes_the_tool_name_characters_and_nothing_else() {
        for good in ["github", "fs2", "my_server", "a", &"x".repeat(32), "2fa"] {
            assert!(
                ServerName::new(good).is_ok(),
                "{good:?} can be part of a tool name"
            );
        }
        for bad in [
            "",
            "my-server",
            "GitHub",
            "a b",
            "a.b",
            "a:b",
            "naïve",
            &"x".repeat(33),
        ] {
            assert!(
                matches!(ServerName::new(bad), Err(McpError::BadServerName { .. })),
                "{bad:?} must be refused by name: it cannot be part of a tool name"
            );
        }
    }

    #[test]
    fn a_tool_name_is_checked_with_its_server_so_the_registered_name_always_fits() {
        let short = ServerName::new("s").unwrap();
        let long = ServerName::new(&"s".repeat(32)).unwrap();
        // 64 bytes in all: `mcp__` (5) + `s` (1) + `__` (2) + 56.
        let widest = "t".repeat(56);
        assert!(
            McpToolName::new(&short, &widest).is_ok(),
            "56 bytes fit beside a one-byte server name"
        );
        assert!(
            matches!(
                McpToolName::new(&short, &format!("{widest}t")),
                Err(McpError::BadToolName { .. })
            ),
            "57 bytes make the registered name 65"
        );
        assert!(
            matches!(
                McpToolName::new(&long, &widest),
                Err(McpError::BadToolName { .. })
            ),
            "the same name does not fit beside a 32-byte server name"
        );
        for bad in ["", "Bad", "a-b", "a.b", "a:b", "a b"] {
            assert!(
                matches!(
                    McpToolName::new(&short, bad),
                    Err(McpError::BadToolName { .. })
                ),
                "{bad:?} cannot be part of a tool name"
            );
        }
        let name = McpToolName::new(&short, "2fa_check").unwrap();
        assert_eq!(
            (name.as_str(), registered(&short, name.as_str())),
            ("2fa_check", "mcp__s__2fa_check".to_owned()),
            "a digit may start the tool's own name: the registered name starts with `mcp`"
        );
    }
}
