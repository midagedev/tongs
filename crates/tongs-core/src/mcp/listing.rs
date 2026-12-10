//! What a server lists, checked before tongs keeps any of it. A server's tool list goes into every request's header and
//! its bytes are the server's choice, so the list has bounds: how many tools, how long a description and how large an
//! input schema. A tool over a bound is skipped by name ([`Skipped`]) and keeps nothing but its name; a list over its
//! count fails the start ([`McpError::TooManyTools`]), never shortened. Each tool is checked as its page arrives, so
//! what the start holds is bounded and what it does after its last await (building the tools) is bounded work.

use std::fmt;

use serde_json::value::RawValue;

use super::error::McpError;
use super::name::{McpToolName, ServerName};
use super::protocol::RemoteTool;
use super::text::ListedText;
use crate::tools::ToolError;
use crate::units::Bytes;

/// The most tools one server may list. A list over it fails the start: the model gets no shortened list.
// PIN(2026-12-10): design value; a model cannot choose among more, and with the two limits below the start holds and
// builds at most 256 x (8 KiB + 32 KiB) = 10 MiB of tool text [d] after its last await.
pub(super) const MAX_TOOLS: usize = 256;

/// The most bytes of one tool's description.
// PIN(2026-12-10): design value; 8 KiB is about 2k tokens at 4 bytes a token [d]. A description is a sentence or a
// paragraph; past this it is documentation sent with every request.
const MAX_DESCRIPTION: Bytes = Bytes::new(8 * 1024);

/// The most bytes of one tool's input schema.
// PIN(2026-12-10): design value; 32 KiB is about 8k tokens at 4 bytes a token [d]. A schema past it is generated, not
// written, and costs more of every request than the tool is worth.
const MAX_SCHEMA: Bytes = Bytes::new(32 * 1024);

/// The two parts of a listed tool that have a size limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolPart {
    /// The tool's description.
    Description,
    /// The tool's `inputSchema`.
    InputSchema,
}

impl ToolPart {
    /// The most bytes this part may have.
    #[must_use]
    pub const fn limit(self) -> Bytes {
        match self {
            Self::Description => MAX_DESCRIPTION,
            Self::InputSchema => MAX_SCHEMA,
        }
    }

    /// The part's name in a message.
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

/// A tool the server listed that tongs did not register, and why. One case a reason, each holding the name in the form
/// its check left it: a name that failed the check is text (and only its head), a name that passed is a
/// [`McpToolName`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Skipped {
    /// `mcp__<server>__<tool>` is not a tool name (a capital, a `-`, a `.`, or over 64 bytes); never renamed.
    Misnamed {
        /// The server.
        server: ServerName,
        /// The name as the server listed it (its head, when long).
        tool: ListedText,
    },
    /// A description or an input schema is over its limit.
    TooLarge {
        /// The server.
        server: ServerName,
        /// The tool.
        tool: McpToolName,
        /// The part over its limit.
        part: ToolPart,
        /// The part's size.
        bytes: Bytes,
    },
    /// The tool's name fits and its parts are within their limits, and it still cannot be registered: its
    /// `inputSchema` is unusable ([`ToolError::BadSchema`]) or the server listed the name twice
    /// ([`ToolError::DuplicateTool`]).
    Unusable {
        /// The tool.
        tool: McpToolName,
        /// Why.
        error: ToolError,
    },
}

impl Skipped {
    /// The tool's name as the server listed it (its head, when it is not a tool name and long).
    #[must_use]
    pub fn tool(&self) -> &str {
        match self {
            Self::Misnamed { tool, .. } => tool.as_str(),
            Self::TooLarge { tool, .. } | Self::Unusable { tool, .. } => tool.as_str(),
        }
    }

    /// Why the tool was skipped, as the error a person reads.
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

/// A listed tool whose name and sizes passed: what [`McpServer`](super::McpServer) builds its tool from.
pub(super) struct Fitting {
    /// The tool's own name on the server.
    pub(super) name: McpToolName,
    /// Its description, if it has one.
    pub(super) description: Option<String>,
    /// Its `inputSchema`, as the bytes the server sent.
    pub(super) schema: Box<RawValue>,
}

/// One listed tool after the checks of its name and sizes.
pub(super) enum Offered {
    /// Within every limit.
    Fits(Fitting),
    /// Over one: only its name is kept.
    Skip(Skipped),
}

/// `tool`, as listed by `server`, checked: its name first, then its description, then its schema. The first check it
/// fails is its reason, and a skipped tool drops its description and schema here.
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

    /// A tool as a page lists it, read the way a page's tools are read.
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
        // `{"p":"…"}` is 8 bytes of frame around the padding.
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
