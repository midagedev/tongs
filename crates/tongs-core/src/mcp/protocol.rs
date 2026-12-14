mod connection;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub(super) use self::connection::{AfterClose, CallError};
use self::connection::{Connection, NotifyError};
pub use self::connection::{McpStats, ServerState};
use super::child::Spawned;
use super::error::{McpError, Unspoken};
use super::listing::{self, MAX_TOOLS, Offered};
use super::name::{McpToolName, ServerName};
use super::rpc::{self, METHOD_NOT_FOUND, Method, Notice, RpcError};
use super::text::Capped;
use crate::tools::{ToolError, ToolName};
use crate::units::{Bytes, Millis};

// PIN(2026-12-10): design value; the tool bound (`MAX_TOOLS`) bounds what the pages hold, and this one bounds the pages
// that hold none, so 100 is far more than 256 tools need.
const MAX_PAGES: usize = 100;

pub(super) const STATELESS: &str = "2026-07-28";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revision {
    V2025_11_25,
    V2025_06_18,
    V2025_03_26,
    V2024_11_05,
}

impl Revision {
    pub const LATEST: Self = Self::V2025_11_25;

    pub const ALL: [Self; 4] = [
        Self::V2025_11_25,
        Self::V2025_06_18,
        Self::V2025_03_26,
        Self::V2024_11_05,
    ];

    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V2025_11_25 => "2025-11-25",
            Self::V2025_06_18 => "2025-06-18",
            Self::V2025_03_26 => "2025-03-26",
            Self::V2024_11_05 => "2024-11-05",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|revision| revision.as_str() == text)
    }

    pub(super) fn list() -> String {
        Self::ALL.map(Self::as_str).join(", ")
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
}

#[derive(Deserialize)]
struct InitializeResult {
    #[serde(rename = "protocolVersion")]
    protocol_version: String,
    #[serde(default)]
    capabilities: ServerCapabilities,
    #[serde(rename = "serverInfo", default)]
    server_info: Option<ServerInfo>,
}

#[derive(Default, Deserialize)]
struct ServerCapabilities {
    #[serde(default)]
    tools: Option<serde::de::IgnoredAny>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolOffer {
    Tools,
    Nothing,
}

#[derive(Deserialize)]
struct ToolsPage {
    tools: Vec<RemoteTool>,
    #[serde(rename = "nextCursor", default)]
    next_cursor: Option<Cursor>,
}

enum Page {
    First,
    After(Cursor),
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
struct Cursor(String);

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub(super) struct RemoteName(String);

impl RemoteName {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Deserialize)]
pub(super) struct RemoteTool {
    pub(super) name: RemoteName,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub(super) input_schema: Box<RawValue>,
}

pub(super) struct Arguments(String);

impl Arguments {
    pub(super) fn parse(tool: &ToolName, text: &str) -> Result<Self, ToolError> {
        let bad = |detail: &str| ToolError::BadArguments {
            tool: tool.to_string(),
            detail: detail.to_owned(),
        };
        let raw: &RawValue = serde_json::from_str(text)
            .map_err(|error| bad(&format!("the arguments are not valid JSON ({error})")))?;
        if !raw.get().starts_with('{') {
            return Err(bad("the arguments must be one JSON object"));
        }
        Ok(Self(raw.get().replace(['\n', '\r'], " ")))
    }

    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

enum Request<'a> {
    Initialize,
    ToolsList {
        page: &'a Page,
    },
    ToolsCall {
        name: &'a McpToolName,
        arguments: &'a Arguments,
    },
}

impl Request<'_> {
    const fn method(&self) -> Method {
        match self {
            Self::Initialize => Method::Initialize,
            Self::ToolsList { .. } => Method::ToolsList,
            Self::ToolsCall { .. } => Method::ToolsCall,
        }
    }

    fn params(&self) -> Vec<u8> {
        match self {
            Self::Initialize => rpc::object(&[
                ("protocolVersion", &rpc::string(Revision::LATEST.as_str())),
                ("capabilities", b"{}"),
                (
                    "clientInfo",
                    &rpc::object(&[
                        ("name", &rpc::string("tongs")),
                        ("version", &rpc::string(env!("CARGO_PKG_VERSION"))),
                    ]),
                ),
            ]),
            Self::ToolsList { page: Page::First } => b"{}".to_vec(),
            Self::ToolsList {
                page: Page::After(Cursor(cursor)),
            } => rpc::object(&[("cursor", &rpc::string(cursor))]),
            Self::ToolsCall { name, arguments } => rpc::object(&[
                ("name", &rpc::string(name.as_str())),
                ("arguments", arguments.as_str().as_bytes()),
            ]),
        }
    }
}

pub(super) struct StartLimits<'a> {
    pub(super) deadline: Instant,
    pub(super) cancel: &'a CancellationToken,
    pub(super) after: Millis,
    pub(super) output_cap: Bytes,
}

pub(super) struct Started(Connection);

impl Started {
    pub(super) fn new(server: ServerName, spawned: Spawned) -> Self {
        Self(Connection::start(server, spawned))
    }

    pub(super) async fn initialize(
        self,
        limits: &StartLimits<'_>,
    ) -> Result<Initialized, McpError> {
        let connection = self.0;
        let answer = connection
            .request(&Request::Initialize, limits.deadline, limits.cancel)
            .await
            .map_err(|error| start_error(&connection, error, Method::Initialize, limits))?;
        let result: InitializeResult = read(&connection, &answer, Method::Initialize)?;
        let Some(revision) = Revision::parse(&result.protocol_version) else {
            return Err(McpError::VersionRefused {
                server: connection.server().clone(),
                version: result.protocol_version,
            });
        };
        connection
            .notify(Notice::Initialized, limits.deadline)
            .await
            .map_err(|error| match error {
                NotifyError::TimedOut => McpError::StartTimeout {
                    server: connection.server().clone(),
                    after: limits.after,
                    stderr: connection.stderr_tail(),
                },
                NotifyError::Orphaned(reason) => reason,
            })?;
        let offer = match result.capabilities.tools {
            Some(_) => ToolOffer::Tools,
            None => ToolOffer::Nothing,
        };
        Ok(Initialized {
            connection,
            revision,
            info: result.server_info,
            offer,
        })
    }
}

pub(super) struct Initialized {
    connection: Connection,
    revision: Revision,
    info: Option<ServerInfo>,
    offer: ToolOffer,
}

impl Initialized {
    pub(super) async fn list(self, limits: &StartLimits<'_>) -> Result<Listed, McpError> {
        let tools = match self.offer {
            ToolOffer::Tools => list_tools(&self.connection, limits).await?,
            ToolOffer::Nothing => Vec::new(),
        };
        Ok(Listed {
            ready: Ready(Arc::new(self.connection)),
            revision: self.revision,
            info: self.info,
            tools,
        })
    }
}

pub(super) struct Listed {
    pub(super) ready: Ready,
    pub(super) revision: Revision,
    pub(super) info: Option<ServerInfo>,
    pub(super) tools: Vec<Offered>,
}

#[derive(Clone)]
pub(super) struct Ready(Arc<Connection>);

impl Ready {
    pub(super) async fn call(
        &self,
        name: &McpToolName,
        arguments: &Arguments,
        deadline: Instant,
        cancel: &CancellationToken,
    ) -> Result<Box<RawValue>, CallError> {
        self.0
            .request(&Request::ToolsCall { name, arguments }, deadline, cancel)
            .await
    }

    pub(super) fn server(&self) -> &ServerName {
        self.0.server()
    }

    pub(super) fn state(&self) -> ServerState {
        self.0.state()
    }

    pub(super) fn stderr_tail(&self) -> String {
        self.0.stderr_tail()
    }

    pub(super) fn stats(&self) -> McpStats {
        self.0.stats()
    }

    pub(super) async fn close_input(&self, grace: Duration) -> AfterClose {
        self.0.close_input(grace).await
    }

    pub(super) async fn end_group(&self, grace: Duration) {
        self.0.end_group(grace).await;
    }
}

async fn list_tools(
    connection: &Connection,
    limits: &StartLimits<'_>,
) -> Result<Vec<Offered>, McpError> {
    let mut tools = Vec::new();
    let mut page = Page::First;
    for _ in 0..MAX_PAGES {
        let answer = connection
            .request(
                &Request::ToolsList { page: &page },
                limits.deadline,
                limits.cancel,
            )
            .await
            .map_err(|error| start_error(connection, error, Method::ToolsList, limits))?;
        let read_page: ToolsPage = read(connection, &answer, Method::ToolsList)?;
        if tools.len().saturating_add(read_page.tools.len()) > MAX_TOOLS {
            return Err(McpError::TooManyTools {
                server: connection.server().clone(),
                limit: MAX_TOOLS,
            });
        }
        tools.extend(
            read_page
                .tools
                .into_iter()
                .map(|tool| listing::offer(connection.server(), tool)),
        );
        page = match (page, read_page.next_cursor) {
            (Page::First | Page::After(_), None) => return Ok(tools),
            (Page::After(previous), Some(next)) if previous == next => {
                return Err(protocol(
                    connection,
                    "sent the same tools/list cursor twice",
                ));
            }
            (Page::First | Page::After(_), Some(next)) => Page::After(next),
        };
    }
    Err(protocol(
        connection,
        &format!("listed tools on more than {MAX_PAGES} pages"),
    ))
}

fn read<'a, T: Deserialize<'a>>(
    connection: &Connection,
    answer: &'a RawValue,
    method: Method,
) -> Result<T, McpError> {
    serde_json::from_str(answer.get()).map_err(|error| {
        protocol(
            connection,
            &format!("answered {method} with a result tongs cannot read ({error})"),
        )
    })
}

fn protocol(connection: &Connection, detail: &str) -> McpError {
    McpError::Protocol {
        server: connection.server().clone(),
        detail: detail.to_owned(),
        stderr: connection.stderr_tail(),
    }
}

fn start_error(
    connection: &Connection,
    error: CallError,
    method: Method,
    limits: &StartLimits<'_>,
) -> McpError {
    let server = connection.server().clone();
    match error {
        CallError::Cancelled => McpError::StartCancelled { server },
        CallError::TimedOut => McpError::StartTimeout {
            server,
            after: limits.after,
            stderr: connection.stderr_tail(),
        },
        CallError::Orphaned(reason) => reason,
        CallError::Refused(refused) => match (method, unspoken(&refused)) {
            (Method::Initialize, Some(why)) => McpError::RevisionUnspoken { server, why },
            (Method::Initialize, None) | (Method::ToolsList | Method::ToolsCall, _) => {
                McpError::ServerError {
                    server,
                    method,
                    code: refused.code,
                    message: Capped::new(&refused.message, limits.output_cap),
                }
            }
        },
    }
}

#[derive(Deserialize)]
struct Supported {
    supported: Vec<String>,
}

fn unspoken(refused: &RpcError) -> Option<Unspoken> {
    // WHY: `data` is the server's own shape; anything but `{"supported": [...]}` names no revision.
    let named = refused
        .data
        .as_deref()
        .and_then(|data| serde_json::from_str::<Supported>(data.get()).ok())
        .map(|data| data.supported)
        .filter(|revisions| !revisions.is_empty());
    match named {
        Some(revisions) if revisions.iter().all(|name| Revision::parse(name).is_none()) => {
            Some(Unspoken::Named(revisions))
        }
        None if refused.code == METHOD_NOT_FOUND => Some(Unspoken::NoHandshake),
        Some(_) | None => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_revision_reads_back_from_its_date_and_nothing_else_does() {
        for revision in Revision::ALL {
            assert_eq!(
                Revision::parse(revision.as_str()),
                Some(revision),
                "{revision} round-trips"
            );
        }
        assert_eq!(
            Revision::parse("2026-07-28"),
            None,
            "the stateless revision is not one tongs speaks"
        );
        assert_eq!(
            Revision::list(),
            "2025-11-25, 2025-06-18, 2025-03-26, 2024-11-05"
        );
    }

    fn refusal(code: i64, data: Option<&str>) -> RpcError {
        RpcError {
            code,
            message: "m".to_owned(),
            data: data.map(|data| RawValue::from_string(data.to_owned()).unwrap()),
        }
    }

    #[test]
    fn a_refused_initialize_shows_an_unspoken_revision_only_by_its_names_or_a_missing_handshake() {
        assert_eq!(
            unspoken(&refusal(
                -32022,
                Some(r#"{"supported":["2026-07-28"],"requested":"2025-11-25"}"#)
            )),
            Some(Unspoken::Named(vec!["2026-07-28".to_owned()])),
            "the revisions it names, none of them tongs's, as received"
        );
        assert_eq!(
            unspoken(&refusal(METHOD_NOT_FOUND, None)),
            Some(Unspoken::NoHandshake),
            "no initialize at all: every revision tongs speaks has it"
        );
        assert_eq!(
            unspoken(&refusal(
                -32602,
                Some(r#"{"supported":["2026-07-28","2024-11-05"]}"#)
            )),
            None,
            "a server that names a revision tongs speaks refused for another reason"
        );
        assert_eq!(
            unspoken(&refusal(
                METHOD_NOT_FOUND,
                Some(r#"{"supported":["2025-06-18"]}"#)
            )),
            None,
            "the names outweigh the code"
        );
        for plain in [
            refusal(-32603, None),
            refusal(-32602, Some(r#""bad params""#)),
            refusal(-32602, Some(r#"{"supported":[]}"#)),
        ] {
            assert_eq!(
                unspoken(&plain),
                None,
                "a refusal that shows no revision is plain: {plain:?}"
            );
        }
    }

    #[test]
    fn arguments_go_out_on_one_line_and_must_be_an_object() {
        let tool = ToolName::new("mcp__s__t").unwrap();
        assert_eq!(
            Arguments::parse(&tool, "{\n  \"a\": \"x\\ny\"\r\n}")
                .unwrap()
                .as_str(),
            "{   \"a\": \"x\\ny\"  }",
            "line breaks between tokens become spaces; an escaped one in a string stays"
        );
        for bad in ["[1]", "\"x\"", "", "{"] {
            assert!(
                matches!(
                    Arguments::parse(&tool, bad),
                    Err(ToolError::BadArguments { .. })
                ),
                "{bad:?} is not one JSON object"
            );
        }
    }
}
