//! One tool of a server as a [`Tool`]: named `mcp__<server>__<tool>`, described and typed by the server's own bytes,
//! approved on every call ([`Effect::Mcp`]), run as `tools/call` on the server's [`Ready`] state, the only one a call
//! can be made on.

use serde::Deserialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::error::McpError;
use super::name::McpToolName;
use super::protocol::{Arguments, CallError, Ready};
use super::rpc::Method;
use crate::tools::{
    BoxFuture, Capture, Effect, Plan, Tool, ToolCx, ToolError, ToolOutput, ToolSpec,
};
use crate::units::{Bytes, Millis};

/// A server's tool.
pub(super) struct McpTool {
    spec: ToolSpec,
    /// The tool's name as the server knows it.
    own: McpToolName,
    server: Ready,
    call_timeout: Millis,
    output_cap: Bytes,
}

impl McpTool {
    /// The tool `own` of `server`, registered under `spec`.
    pub(super) fn new(
        spec: ToolSpec,
        own: McpToolName,
        server: Ready,
        call_timeout: Millis,
        output_cap: Bytes,
    ) -> Self {
        Self {
            spec,
            own,
            server,
            call_timeout,
            output_cap,
        }
    }

    /// What a call does, for the approval hook: a call of this tool on its server, asked about on every call; an
    /// "always" covers this one tool of this one server ([`KeyPart::Mcp`](crate::tools::KeyPart::Mcp)).
    fn effect(&self) -> Effect {
        Effect::Mcp {
            server: self.server.server().clone(),
            tool: self.own.clone(),
        }
    }

    /// Runs `tools/call` and reads its result.
    async fn call(
        &self,
        arguments: &str,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let arguments = Arguments::parse(self.spec.name(), arguments)?;
        let deadline = Instant::now() + std::time::Duration::from_millis(self.call_timeout.get());
        let tool = self.spec.name().to_string();
        let answer = self
            .server
            .call(&self.own, &arguments, deadline, cancel)
            .await
            .map_err(|error| match error {
                CallError::Cancelled => ToolError::Cancelled { partial: None },
                CallError::TimedOut => ToolError::Mcp(McpError::CallTimeout {
                    tool: tool.clone(),
                    after: self.call_timeout,
                }),
                CallError::Orphaned(reason) => ToolError::Mcp(reason),
                CallError::Refused(refused) => ToolError::Mcp(McpError::ServerError {
                    server: self.server.server().clone(),
                    method: Method::ToolsCall,
                    code: refused.code,
                    message: refused.message,
                }),
            })?;
        let result: CallResult = serde_json::from_str(answer.get()).map_err(|error| {
            ToolError::Mcp(McpError::BadResult {
                tool: tool.clone(),
                detail: error.to_string(),
            })
        })?;
        let text = capped(&render(&result.content), self.output_cap);
        if result.is_error {
            Err(ToolError::Mcp(McpError::ToolFailed { tool, text }))
        } else {
            Ok(ToolOutput::new(text))
        }
    }
}

impl Tool for McpTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn plan(&self, arguments: &str, _cx: &ToolCx) -> Result<Plan, ToolError> {
        Arguments::parse(self.spec.name(), arguments)?;
        Ok(Plan::new(
            self.spec.name().clone(),
            arguments,
            vec![self.effect()],
        ))
    }

    fn run<'a>(
        &'a self,
        plan: Plan,
        _cx: &'a ToolCx,
        cancel: &'a CancellationToken,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        Box::pin(async move { self.call(plan.arguments(), cancel).await })
    }
}

/// The parts of a `tools/call` result tongs reads. `structuredContent` is not read: a server that sends it sends its
/// text form in `content` too.
#[derive(Deserialize)]
struct CallResult {
    content: Vec<Content>,
    #[serde(rename = "isError", default)]
    is_error: bool,
}

/// One content item, by its `type` (MCP 2025-11-25's five, and any type a later revision adds). A `text` item
/// without its text is not a content item: the result does not read.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Content {
    /// Text, shown as it is.
    Text { text: String },
    /// An image.
    Image,
    /// Audio.
    Audio,
    /// A link to a resource.
    ResourceLink,
    /// A resource embedded in the result.
    Resource,
    /// A type tongs does not know; its name is not echoed.
    #[serde(other)]
    Unknown,
}

impl Content {
    /// The line the model reads: text as it is, anything else a placeholder naming its type.
    fn line(&self) -> &str {
        match self {
            Self::Text { text } => text,
            Self::Image => "[image content not shown]",
            Self::Audio => "[audio content not shown]",
            Self::ResourceLink => "[resource_link content not shown]",
            Self::Resource => "[resource content not shown]",
            Self::Unknown => "[unknown content not shown]",
        }
    }
}

/// The text the model reads: one line per item, or `(no output)` for none.
fn render(content: &[Content]) -> String {
    if content.is_empty() {
        return "(no output)".to_owned();
    }
    content
        .iter()
        .map(Content::line)
        .collect::<Vec<_>>()
        .join("\n")
}

/// `text` under `cap` bytes: past it, the head and the tail stay and the bytes between are named, as `shell` does.
fn capped(text: &str, cap: Bytes) -> String {
    let mut capture = Capture::new(usize::try_from(cap.get()).unwrap_or(usize::MAX));
    capture.push(text.as_bytes());
    let kept = capture.finish();
    if kept.dropped_bytes == 0 {
        return kept.head;
    }
    let break_after_head = if kept.head.ends_with('\n') { "" } else { "\n" };
    format!(
        "{}{break_after_head}[... {} of {} output bytes not shown ...]\n{}",
        kept.head, kept.dropped_bytes, kept.total_bytes, kept.tail
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(json: &str) -> Vec<Content> {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn text_is_joined_and_every_other_type_is_a_named_line() {
        let items = content(
            r#"[{"type":"text","text":"one"},{"type":"image","data":"AAAA","mimeType":"image/png"},
               {"type":"audio","data":"AAAA","mimeType":"audio/wav"},{"type":"resource_link","uri":"file:///x","name":"x"},
               {"type":"resource","resource":{"uri":"file:///x","text":"secret"}},{"type":"text","text":"two"},
               {"type":"Weird Type"},{"type":"video","data":"AAAA"}]"#,
        );
        assert_eq!(
            render(&items),
            "one\n[image content not shown]\n[audio content not shown]\n[resource_link content not shown]\n\
             [resource content not shown]\ntwo\n[unknown content not shown]\n[unknown content not shown]",
            "text as is, a placeholder per other item, and a type tongs does not know is not echoed"
        );
        assert_eq!(render(&[]), "(no output)", "an empty result still says so");
        for broken in [r#"[{"type":"text"}]"#, r#"[{"text":"no type"}]"#] {
            assert!(
                serde_json::from_str::<Vec<Content>>(broken).is_err(),
                "{broken} is not a content item: the result is a named bad result, not a guess"
            );
        }
    }

    #[test]
    fn a_long_result_keeps_its_head_and_tail_and_names_the_rest() {
        let text = format!("{}{}", "a".repeat(50), "b".repeat(50));
        let out = capped(&text, Bytes::new(20));
        assert_eq!(
            out,
            format!(
                "{}\n[... 80 of 100 output bytes not shown ...]\n{}",
                "a".repeat(10),
                "b".repeat(10)
            ),
            "10 bytes of head, 10 of tail, 80 named"
        );
        assert_eq!(
            capped("short", Bytes::new(20)),
            "short",
            "a result under the cap is whole"
        );
    }
}
