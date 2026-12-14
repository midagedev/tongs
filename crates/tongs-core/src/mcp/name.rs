use std::fmt;

use super::error::McpError;
use super::text::ListedText;
use crate::tools::ToolName;

pub const PREFIX: &str = "mcp__";

// PIN(2026-12-10): design value; 32 bytes of server name leave 25 for the tool's own name.
const MAX_SERVER_NAME: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ServerName(String);

impl ServerName {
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

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct McpToolName(String);

impl McpToolName {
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

pub(super) fn registered(server: &ServerName, tool: &str) -> String {
    format!("{PREFIX}{server}__{tool}")
}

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
