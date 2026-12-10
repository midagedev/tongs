# MCP servers in tongs

tongs-core is an MCP client over stdio (`tongs_core::mcp`). A host starts a server with `mcp::connect`, and each tool
the server lists becomes a tool of the session. There is no MCP SDK: the wire is newline-delimited JSON-RPC 2.0 over the
child's stdin and stdout, written with serde_json and tokio.

## Starting a server

The host builds a `ServerSpec` from its own config; tongs-core reads no file.

| Field | Default | Meaning |
|---|---|---|
| name | (required) | `[a-z0-9_]{1,32}`. It becomes part of every tool name, so it takes only tool-name characters. |
| command, args | (required), none | The program and its arguments, run without a shell. |
| env | empty | Variables the server gets beside the allow-list the host passes to `connect` (the one `shell` gets). Nothing else of the host's environment reaches it. |
| cwd | the host's | The folder the server starts in. |
| start timeout | 30 s | Spawn, `initialize` and every `tools/list` page. |
| call timeout | 120 s | One `tools/call`. |
| output cap | 30,000 bytes | A result over it keeps its head and tail and names the bytes left out. |

`connect` spawns the server in its own process group, sends `initialize`, then `notifications/initialized`, then
`tools/list` (following `nextCursor`). It asks for revision 2025-11-25 and accepts 2025-11-25, 2025-06-18, 2025-03-26
and 2024-11-05; a server that answers another revision is refused by name (`mcp_version_refused`). The server's stderr
is read to the end and only its last kilobyte is kept, for error messages; it never reaches the terminal.

Revision 2026-07-28 drops the handshake: every request carries its revision, and a server that speaks only that
revision rejects `initialize` with a JSON-RPC error. tongs does not speak it yet. When the refusal shows it, the start
fails as `mcp_revision_unspoken`, naming the revision: the error's `data.supported` lists only revisions tongs does
not speak, or `initialize` is method-not-found (`-32601`; every earlier revision has it). A refusal that shows neither
is `mcp_server_error`.

## Tools

A server tool `search` of server `docs` is the tongs tool `mcp__docs__search`. Its description and input schema are the
server's bytes, unchanged for the session. A tool whose full name does not fit the tool-name rule (`[a-z][a-z0-9_]*`,
at most 64 bytes; `mcp_bad_tool_name`), a tool whose description or input schema is over its limit
(`mcp_tool_too_large`, see Limits), a second tool of one name, and a schema tongs cannot use (one whose `type` is not
`object`, or a malformed part) are skipped and listed by `McpServer::skipped`, never renamed. Each entry of that list
is one case: a name that failed its check is kept as text (its first 80 bytes), a name that passed is a `McpToolName`.
A server that lists more tools than the limit does not start (`mcp_too_many_tools`): the model never gets a shortened
list. Two servers whose tools register under one name (server `a__b` with tool `c`, server `a` with tool `b__c`) meet
the registry's own duplicate check.

Every call asks for approval: its plan holds one effect, `Effect::Mcp { server, tool }`, which the policy always asks
about. The approval card shows what the server will receive: the call's arguments as one compact line (the whitespace
between JSON tokens left out, nothing else changed), the server they go to, and what an "always" covers. A character
that draws nothing or reorders the text around it (a control character, a bidirectional control, a zero-width
character, a tag character) is written as its code point, `\u{202e}`, so a JSON escape the model wrote (`\u001b`) and a
raw character can be told apart. Past 2,048 bytes the card keeps the head and says `… N more bytes`. An "always" answer
is `KeyPart::Mcp`, written `mcp:<server>:<tool>` in the journal's `policy` entry, and covers that one tool of that one
server, nothing wider.

A result's `text` items are joined by newlines. Any other content item is a placeholder line: `[image content not
shown]`, `[audio content not shown]`, `[resource_link content not shown]`, `[resource content not shown]`, and
`[unknown content not shown]` for a type MCP 2025-11-25 does not have. A `text` item without its text is
`mcp_bad_result`. A result with `isError: true` is the error `mcp_tool_error`, and the model reads its text.

## The tool list is frozen at connect

tongs keeps a session's request prefix stable, so the tool list in the header never changes inside a session.
`notifications/tools/list_changed` is counted (`McpServer::stats().list_changed`) and never applied. A host that wants
the new list starts a new session with a new connection.

## Failure

Every failure has a name, and the session goes on without the server.

| Name | When |
|---|---|
| `mcp_spawn_failed` | The command could not be started. |
| `mcp_start_timeout` | The start did not finish within the start timeout. |
| `mcp_start_cancelled` | The host cancelled the start. |
| `mcp_version_refused` | The server answered a revision tongs does not speak. |
| `mcp_revision_unspoken` | The server refused `initialize` in a way that shows it speaks only 2026-07-28 or later. |
| `mcp_bad_tool_name` | A listed tool's full name is not a tool name; the tool is skipped. |
| `mcp_tool_too_large` | A listed tool's description or input schema is over its limit; the tool is skipped. |
| `mcp_too_many_tools` | The server listed more tools than the limit; the start fails and the server is ended. |
| `mcp_protocol_error` | A line that is not JSON-RPC, a reply to an id tongs never sent or had already answered, a message over 16 MiB, a request whose id is over 256 bytes. The server is ended. |
| `mcp_server_exited` | The server exited or closed its output; the error carries its exit code or signal and its stderr tail. |
| `mcp_server_error` | The server answered a request with a JSON-RPC error. Its message is capped like a tool result. |
| `mcp_call_timeout` | A call did not finish within the call timeout. |
| `mcp_tool_error` | The tool reported `isError`. Its text is capped like a tool result. |
| `mcp_bad_result` | A result that is not a `CallToolResult`. The parser's detail is capped like a tool result. |
| `mcp_closed` | The host shut the server down. |

Once the connection is dead (`McpServer::state()` is `ServerState::Dead` with the reason), every call to its tools
fails at once with the same named reason. What the model reads
never carries the server's stderr; a person's error message does.

A call that is cancelled, times out or is dropped sends `notifications/cancelled` with its request id, and a reply that
comes after is ignored and counted. Requests from the server get a JSON-RPC `-32601` error (sampling, elicitation and
roots are not offered), except `ping`, which gets an empty result.

Dropping the `McpServer` and every tool of it kills the server's process group. `McpServer::shutdown` closes the
server's input, waits up to two seconds for it to exit, then sends the group SIGTERM, waits again, and kills it. A server
that reads nothing from its input does not hold a call past its deadline or a shutdown past its two graces.

## Limits

A server chooses every byte it sends, so each size and count has a bound, written once as a pinned constant. Text a
server chose that an error carries is held to the call's output cap by its type (`Capped`) or to its head (`ListedText`),
so a text the model reads through `for_model` is never megabytes.

| Limit | Value | Over it |
|---|---|---|
| Tools one server lists | 256 | `mcp_too_many_tools`: the start fails. Every listed tool counts, those that would be skipped too. |
| A tool's description | 8 KiB | `mcp_tool_too_large`: that tool is skipped, the rest register. |
| A tool's input schema | 32 KiB | `mcp_tool_too_large`: that tool is skipped, the rest register. |
| Pages of `tools/list` | 100 | `mcp_protocol_error`: the start fails. |
| One line from the server | 16 MiB | `mcp_protocol_error`: the server is ended. A line with no newline counts the same. |
| A server request's id | 256 bytes | `mcp_protocol_error`: the server is ended. The id is echoed back byte for byte, so it is not read longer. |
| A result's text, a refusal's message, an unreadable result's detail | the output cap (30,000 bytes) | The head and tail stay and the bytes between are counted, in the text the model reads. |
| An unusable listed name an error quotes | 80 bytes | The head, and `… N more bytes`. |
| The arguments an approval card shows | 2,048 bytes | The head, and `… N more bytes`. |
| The server's stderr kept | 1 KiB | The last kilobyte; the rest is read and dropped. |
| Lines waiting for the server's input | 64 | A call waits for room until its deadline; a notification that finds no room is counted (`unsent_cancels`, `unsent_answers`). |
| The start | 30 s | `mcp_start_timeout`: the server is ended. |
| A call | 120 s | `mcp_call_timeout`: the call is cancelled at the server. |
| Each step of a shutdown | 2 s | The next step: SIGTERM, then SIGKILL. |

The tools of a server are built from at most 256 x (8 KiB + 32 KiB) = 10 MiB of text, so what the start does after its
last wait is bounded work, and the duplicate-name check is a set.

### Abandoned calls

A call that is cancelled, times out or is dropped after its line was sent stays in the connection's table as an
abandoned entry (one request id and a tag), so a reply that still comes is counted and ignored and a second reply is a
protocol error. MCP asks a server not to answer a cancelled request, so an entry usually stays until the connection
ends. The table has no bound of its own, by choice: an entry is added only when this session gives up a call it made,
so the table cannot grow faster than the session calls, and a bound that ended the connection would end a server that
does what MCP asks. A call given up before its line was written adds nothing, and an answer or a late reply removes its
entry.

## Not supported

The Streamable HTTP transport and OAuth; resources, prompts and completions; sampling, elicitation and roots; progress
notifications; the 2026-07-28 revision (per-request `_meta`, `server/discover`). A server of that revision that does
not answer `initialize` at all cannot be told from a hung one without speaking 2026-07-28, so it fails as
`mcp_start_timeout`. A refusal of `initialize` that names a revision tongs speaks is not retried with it. On Windows
`connect` refuses with `unsupported`.

## How it is built

The start is a type per state: a spawned server, then one that answered `initialize`, then one whose tools are listed.
Each step consumes the one before, and a tool call can only be made on the listed state, so a step out of order does
not compile. The connection's life (open, closing, gone with its reason) and each call's life (unsent, sent,
abandoned) are each one enum moved only by named transitions; the first reason a connection dies with stays. Server
names, tool names, methods, notices, revisions, request ids and content types are typed; nothing dispatches on a
string past the line reader.
