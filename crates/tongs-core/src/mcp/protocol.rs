//! The session with one server as a type per state: [`Started`] (spawned, nothing sent), [`Initialized`] (the
//! `initialize` handshake done), [`Listed`] (the tool list read), whose [`Ready`] is the only value a tool call can be
//! made on. Each step consumes the one before, so a step out of order does not compile, and the connection under them
//! is private to this module: nothing else in `mcp` can write a request.
//!
//! tongs speaks the handshake revisions of MCP ([`Revision`], 2024-11-05 to 2025-11-25). Revision 2026-07-28 dropped
//! the handshake for per-request metadata and a `server/discover` probe, and a server that speaks only it rejects
//! `initialize` with a JSON-RPC error. That refusal is [`McpError::RevisionUnspoken`] when it shows the revision: the
//! error names the revisions the server speaks and none is one tongs speaks, or it is method-not-found (every
//! revision before 2026-07-28 has `initialize`). A server that does not answer at all is told from a hung one by
//! nothing tongs can read without speaking 2026-07-28, so it stays [`McpError::StartTimeout`].

mod connection;

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;
use serde_json::value::RawValue;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub(super) use self::connection::{AfterClose, CallError, GroupKill};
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

/// The most pages a tool list may have: a cursor that never ends is a protocol error, not a hang.
// PIN(2026-12-10): design value; the tool bound (`MAX_TOOLS`) bounds what the pages hold, and this one bounds the pages
// that hold none, so 100 is far more than 256 tools need.
const MAX_PAGES: usize = 100;

/// The first revision of MCP without the `initialize` handshake, which tongs does not speak yet
/// (<https://modelcontextprotocol.io/specification/2026-07-28/changelog>: "Make MCP stateless: remove the
/// `initialize`/`notifications/initialized` handshake").
pub(super) const STATELESS: &str = "2026-07-28";

/// A revision of MCP tongs speaks. Their tool messages are the same for what tongs reads (`tools/list` with
/// `nextCursor`; `tools/call` with `content` and `isError`); 2025-03-26 lets a server send batches, which the reader
/// takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revision {
    /// 2025-11-25, the newest with the `initialize` handshake
    /// (<https://modelcontextprotocol.io/specification/2025-11-25/basic/lifecycle>): the one tongs asks for.
    V2025_11_25,
    /// 2025-06-18.
    V2025_06_18,
    /// 2025-03-26.
    V2025_03_26,
    /// 2024-11-05.
    V2024_11_05,
}

impl Revision {
    /// The revision tongs asks for.
    pub const LATEST: Self = Self::V2025_11_25;

    /// Every revision, newest first.
    pub const ALL: [Self; 4] = [
        Self::V2025_11_25,
        Self::V2025_06_18,
        Self::V2025_03_26,
        Self::V2024_11_05,
    ];

    /// The revision's date, as MCP writes it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::V2025_11_25 => "2025-11-25",
            Self::V2025_06_18 => "2025-06-18",
            Self::V2025_03_26 => "2025-03-26",
            Self::V2024_11_05 => "2024-11-05",
        }
    }

    /// The revision a server answered, if tongs speaks it.
    fn parse(text: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|revision| revision.as_str() == text)
    }

    /// Every revision's date, newest first, for a message a person reads.
    pub(super) fn list() -> String {
        Self::ALL.map(Self::as_str).join(", ")
    }
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the server said about itself.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ServerInfo {
    /// Its name, as it reports it.
    pub name: String,
    /// Its version, as it reports it.
    pub version: String,
}

/// The parts of `initialize`'s result tongs reads.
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

/// Whether the server offers tools, as its capabilities say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToolOffer {
    /// It declared `tools`: the list is read.
    Tools,
    /// It did not: the list is empty and `tools/list` is never sent.
    Nothing,
}

/// One page of `tools/list`.
#[derive(Deserialize)]
struct ToolsPage {
    tools: Vec<RemoteTool>,
    #[serde(rename = "nextCursor", default)]
    next_cursor: Option<Cursor>,
}

/// Which page of `tools/list` to ask for.
enum Page {
    /// The first: no cursor.
    First,
    /// The one after the page that sent this cursor.
    After(Cursor),
}

/// A `tools/list` cursor, sent back as the server wrote it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
struct Cursor(String);

/// A tool's name as the server knows it: sent back in `tools/call` as it was listed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub(super) struct RemoteName(String);

impl RemoteName {
    pub(super) fn as_str(&self) -> &str {
        &self.0
    }
}

/// One tool as the server lists it: its name, its description and its parameter schema as the bytes it sent.
#[derive(Debug, Deserialize)]
pub(super) struct RemoteTool {
    pub(super) name: RemoteName,
    #[serde(default)]
    pub(super) description: Option<String>,
    #[serde(rename = "inputSchema")]
    pub(super) input_schema: Box<RawValue>,
}

/// A call's arguments: one JSON object on one line. JSON allows a line break only between tokens, where a space means
/// the same, so the text is otherwise sent as the model wrote it (R24). Built only by [`parse`](Self::parse).
pub(super) struct Arguments(String);

impl Arguments {
    /// The model's `text` for `tool` as arguments, or why it is not one JSON object.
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

/// A request tongs sends, with what its params are made of.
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

    /// The params, JSON without a newline.
    fn params(&self) -> Vec<u8> {
        match self {
            // The revision tongs asks for, no client capabilities (tongs offers neither sampling, roots nor
            // elicitation), and its name and version.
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

/// The limits of a start: one deadline for every step, the token, the start timeout for messages, and the cap a
/// server's refusal text is held to.
pub(super) struct StartLimits<'a> {
    pub(super) deadline: Instant,
    pub(super) cancel: &'a CancellationToken,
    pub(super) after: Millis,
    pub(super) output_cap: Bytes,
}

/// A spawned server nothing has been sent to.
pub(super) struct Started(Connection);

impl Started {
    /// Starts the connection's tasks over `spawned`.
    pub(super) fn new(server: ServerName, spawned: Spawned) -> Self {
        Self(Connection::start(server, spawned))
    }

    /// Runs the handshake: `initialize`, the revision checked, then `notifications/initialized`.
    ///
    /// # Cancel safety
    ///
    /// When the token fires or the deadline passes, `initialize` is withdrawn without `notifications/cancelled` (MCP
    /// forbids cancelling it) and the connection is dropped, which kills the server's group. Dropped, the same.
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

/// A server that answered the handshake.
pub(super) struct Initialized {
    connection: Connection,
    revision: Revision,
    info: Option<ServerInfo>,
    offer: ToolOffer,
}

impl Initialized {
    /// Reads every page of `tools/list`, in the server's order, when the server offers tools.
    ///
    /// # Cancel safety
    ///
    /// As [`Started::initialize`]; a page given up is cancelled at the server before the connection is dropped.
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

/// A server whose tools are read: the end of the start.
pub(super) struct Listed {
    /// The server, ready for calls.
    pub(super) ready: Ready,
    /// The revision both sides speak.
    pub(super) revision: Revision,
    /// What it said about itself, if it did.
    pub(super) info: Option<ServerInfo>,
    /// Its tools, in its order, each checked against the limits of a listed tool.
    pub(super) tools: Vec<Offered>,
}

/// A server whose tools are listed, shared by its handle and every tool of it. The server process lives while one
/// of them does; the last drop kills its group.
#[derive(Clone)]
pub(super) struct Ready(Arc<Connection>);

impl Ready {
    /// Calls tool `name` with `arguments` and waits for the result until `deadline`.
    ///
    /// # Cancel safety
    ///
    /// When `cancel` fires or the deadline passes, the call is withdrawn with `notifications/cancelled` once its line
    /// is out, and a late reply is ignored. Dropped, the same, with the reason "dropped".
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

    /// The server's name.
    pub(super) fn server(&self) -> &ServerName {
        self.0.server()
    }

    /// Whether the server still serves.
    pub(super) fn state(&self) -> ServerState {
        self.0.state()
    }

    /// Returns a weak handle that kills the server's process group without keeping the connection alive.
    pub(super) fn group_kill(&self) -> GroupKill {
        self.0.group_kill()
    }

    /// The last bytes the server wrote to stderr, as text.
    pub(super) fn stderr_tail(&self) -> String {
        self.0.stderr_tail()
    }

    /// The connection's counters.
    pub(super) fn stats(&self) -> McpStats {
        self.0.stats()
    }

    /// The first step of ending the server: see [`McpServer::close_input`](super::McpServer::close_input). How the
    /// server stood after it.
    pub(super) async fn close_input(&self, grace: Duration) -> AfterClose {
        self.0.close_input(grace).await
    }

    /// The last step, for a server that is not gone: see [`Lingering::end`](super::Lingering::end).
    pub(super) async fn end_group(&self, grace: Duration) {
        self.0.end_group(grace).await;
    }
}

/// Every page of `tools/list`, in the server's order, each tool checked as its page arrives ([`listing::offer`]). The
/// list is never shortened: one that would pass [`MAX_TOOLS`] fails the start.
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

/// Reads a result as `T`; one that does not read is a protocol error.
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

/// A failed start request as the host reads it.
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

/// The `data` of MCP's unsupported-version error: the revisions the server speaks.
#[derive(Deserialize)]
struct Supported {
    supported: Vec<String>,
}

/// What a refused `initialize` shows of a server that speaks only revisions tongs does not: the revisions it names
/// in `data.supported` when none is one tongs speaks, or no handshake at all when `initialize` is method-not-found.
/// `None` when it shows neither (it names a revision tongs speaks, or nothing): a plain refusal.
fn unspoken(refused: &RpcError) -> Option<Unspoken> {
    // `data` is the server's own shape; anything but `{"supported": [...]}` names no revision.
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
        // It names a revision tongs speaks, or shows nothing.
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
