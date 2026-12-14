use serde::Deserialize;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::error::McpError;
use super::name::McpToolName;
use super::protocol::{Arguments, CallError, Ready};
use super::rpc::Method;
use super::text::Capped;
use crate::tools::{BoxFuture, Effect, Plan, Tool, ToolCx, ToolError, ToolOutput, ToolSpec};
use crate::units::{Bytes, Millis};

pub(super) struct McpTool {
    spec: ToolSpec,
    own: McpToolName,
    server: Ready,
    call_timeout: Millis,
    output_cap: Bytes,
}

impl McpTool {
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

    fn effect(&self) -> Effect {
        Effect::Mcp {
            server: self.server.server().clone(),
            tool: self.own.clone(),
        }
    }

    async fn call(
        &self,
        arguments: &str,
        cancel: &CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        let arguments = Arguments::parse(self.spec.name(), arguments)?;
        let deadline = Instant::now() + std::time::Duration::from_millis(self.call_timeout.get());
        let tool = self.spec.name().clone();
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
                    message: Capped::new(&refused.message, self.output_cap),
                }),
            })?;
        let result: CallResult = serde_json::from_str(answer.get()).map_err(|error| {
            ToolError::Mcp(McpError::BadResult {
                tool: tool.clone(),
                detail: Capped::new(&error.to_string(), self.output_cap),
            })
        })?;
        let text = Capped::new(&render(&result.content), self.output_cap);
        if result.is_error {
            Err(ToolError::Mcp(McpError::ToolFailed { tool, text }))
        } else {
            Ok(ToolOutput::new(text.into()))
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

#[derive(Deserialize)]
struct CallResult {
    content: Vec<Content>,
    #[serde(rename = "isError", default)]
    is_error: bool,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum Content {
    Text {
        text: String,
    },
    Image,
    Audio,
    ResourceLink,
    Resource,
    #[serde(other)]
    Unknown,
}

impl Content {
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
}
