use std::fmt;

use serde_json::value::RawValue;

use super::error::McpError;
use super::name::{McpToolName, ServerName};
use super::protocol::RemoteTool;
use super::text::ListedText;
use crate::tools::ToolError;
use crate::units::Bytes;

// PIN(2026-12-10): design value; a model cannot choose among more, and with the two limits below the start holds and
// builds at most 256 x (8 KiB + 32 KiB) = 10 MiB of tool text [d] after its last await.
pub(super) const MAX_TOOLS: usize = 256;

// PIN(2026-12-10): design value; 8 KiB is about 2k tokens at 4 bytes a token [d]. A description is a sentence or a
// paragraph; past this it is documentation sent with every request.
const MAX_DESCRIPTION: Bytes = Bytes::new(8 * 1024);

// PIN(2026-12-10): design value; 32 KiB is about 8k tokens at 4 bytes a token [d]. A schema past it is generated, not
// written, and costs more of every request than the tool is worth.
const MAX_SCHEMA: Bytes = Bytes::new(32 * 1024);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolPart {
    Description,
    InputSchema,
}

impl ToolPart {
    #[must_use]
    pub const fn limit(self) -> Bytes {
        match self {
            Self::Description => MAX_DESCRIPTION,
            Self::InputSchema => MAX_SCHEMA,
        }
    }

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Description => "description",
            Self::InputSchema => "input schema",
        }
    }
}

impl fmt::Display for ToolPart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skipped {
    Misnamed {
        server: ServerName,
        tool: ListedText,
    },
    TooLarge {
        server: ServerName,
        tool: McpToolName,
        part: ToolPart,
        bytes: Bytes,
    },
    Unusable {
        tool: McpToolName,
        error: ToolError,
    },
}

impl Skipped {
    #[must_use]
    pub fn tool(&self) -> &str {
        match self {
            Self::Misnamed { tool, .. } => tool.as_str(),
            Self::TooLarge { tool, .. } | Self::Unusable { tool, .. } => tool.as_str(),
        }
    }

    #[must_use]
    pub fn error(&self) -> ToolError {
        match self {
            Self::Misnamed { server, tool } => ToolError::Mcp(McpError::BadToolName {
                server: server.clone(),
                tool: tool.clone(),
            }),
            Self::TooLarge {
                server,
                tool,
                part,
                bytes,
            } => ToolError::Mcp(McpError::ToolTooLarge {
                server: server.clone(),
                tool: tool.clone(),
                part: *part,
                bytes: *bytes,
            }),
            Self::Unusable { error, .. } => error.clone(),
        }
    }
}

impl fmt::Display for Skipped {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.error(), f)
    }
}

pub(super) struct Fitting {
    pub(super) name: McpToolName,
    pub(super) description: Option<String>,
    pub(super) schema: Box<RawValue>,
}

pub(super) enum Offered {
    Fits(Fitting),
    Skip(Skipped),
}

pub(super) fn offer(server: &ServerName, tool: RemoteTool) -> Offered {
    let RemoteTool {
        name,
        description,
        input_schema,
    } = tool;
    let Ok(own) = McpToolName::new(server, name.as_str()) else {
        return Offered::Skip(Skipped::Misnamed {
            server: server.clone(),
            tool: ListedText::new(name.as_str()),
        });
    };
    let sizes = [
        (
            ToolPart::Description,
            Bytes::of_len(description.as_deref().map_or(0, str::len)),
        ),
        (
            ToolPart::InputSchema,
            Bytes::of_len(input_schema.get().len()),
        ),
    ];
    if let Some((part, bytes)) = sizes
        .into_iter()
        .find(|(part, bytes)| *bytes > part.limit())
    {
        return Offered::Skip(Skipped::TooLarge {
            server: server.clone(),
            tool: own,
            part,
            bytes,
        });
    }
    Offered::Fits(Fitting {
        name: own,
        description,
        schema: input_schema,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(name: &str, description: Option<&str>, schema: &str) -> RemoteTool {
        let listed = serde_json::json!({
            "name": name,
            "description": description,
            "inputSchema": serde_json::from_str::<serde_json::Value>(schema).unwrap(),
        });
        serde_json::from_str(&listed.to_string()).unwrap()
    }

    fn server() -> ServerName {
        ServerName::new("s").unwrap()
    }

    #[test]
    fn a_description_or_schema_at_its_limit_fits_and_one_byte_over_is_skipped_by_name() {
        let at_description = "d".repeat(8 * 1024);
        assert!(
            matches!(
                offer(&server(), remote("t", Some(&at_description), "{}")),
                Offered::Fits(_)
            ),
            "a description of exactly 8 KiB fits"
        );
        let over_description = format!("{at_description}d");
        assert!(
            matches!(
                offer(&server(), remote("t", Some(&over_description), "{}")),
                Offered::Skip(Skipped::TooLarge { part: ToolPart::Description, bytes, .. }) if bytes == Bytes::new(8 * 1024 + 1)
            ),
            "one byte over is skipped, naming the part and its size"
        );
        let schema_at = format!(r#"{{"p":"{}"}}"#, "s".repeat(32 * 1024 - 8));
        assert!(
            matches!(
                offer(&server(), remote("t", None, &schema_at)),
                Offered::Fits(_)
            ),
            "a schema of exactly 32 KiB fits"
        );
        let schema_over = format!(r#"{{"p":"{}"}}"#, "s".repeat(32 * 1024 - 7));
        assert!(
            matches!(
                offer(&server(), remote("t", None, &schema_over)),
                Offered::Skip(Skipped::TooLarge { part: ToolPart::InputSchema, bytes, .. }) if bytes == Bytes::new(32 * 1024 + 1)
            ),
            "one byte over is skipped, naming the part and its size"
        );
    }

    #[test]
    fn a_name_that_is_not_a_tool_name_is_skipped_as_text_and_a_checked_one_as_a_name() {
        let misnamed = offer(&server(), remote("Bad.Name", None, "{}"));
        let Offered::Skip(skip) = misnamed else {
            panic!("a capital and a dot are not a tool name");
        };
        assert_eq!(
            (skip.tool(), skip.error().name()),
            ("Bad.Name", "mcp_bad_tool_name"),
            "the name stays text and the reason is the bad name"
        );
        let long = "n".repeat(10 * 1024 * 1024);
        let Offered::Skip(skip) = offer(&server(), remote(&long, None, "{}")) else {
            panic!("ten megabytes is not a tool name");
        };
        assert!(
            skip.tool().len() < 128,
            "a name of ten megabytes is kept as its head: {} bytes",
            skip.tool().len()
        );
        assert!(
            skip.error().to_string().len() < 512,
            "and so is the error that names it"
        );
    }
}
