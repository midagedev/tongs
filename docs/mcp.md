# MCP servers in tongs

tongs-core is an MCP client over stdio (`tongs_core::mcp`). A host starts a server with `mcp::connect`, and each tool
the server lists becomes a tool of the session. There is no MCP SDK: the wire is newline-delimited JSON-RPC 2.0 over the
child's stdin and stdout, written with serde_json and tokio.

## In `tongs chat` and `tongs run PROMPT`

`tongs chat` and `tongs run PROMPT` start the servers the config file's `mcpServers` lists (`docs/config.md`, "The config file"). The
rest of this page is the client in `tongs-core` that they use; this section is what the binary does with it. `tongs run -p`
and `--script` have no tools, so they start no server. A prompt run starts them as the chat does (before its session, all
at once, in the work folder) and ends them when the run is over, also after a signal or `--timeout`: it leaves no server
behind. Nobody can answer an MCP call's approval, so under `--mode ask` and `edits` a call to an MCP tool is refused by
name (`needs_approval: … run with --mode all or an allow rule for mcp__NAME__TOOL`) unless an allow rule of the config
file covers it; `--no-mcp` starts none.

**Where servers come from.** Only from the config file the person named (`--config`, `$TONGS_CONFIG`, or the platform's
default place). Never from the work folder (a `.mcp.json` there is not read), never from a project file (`AGENTS.md`), never
from a session's journal: a folder you open cannot start a program on your machine. A test starts the chat in a work folder
that holds a `.mcp.json` and checks that nothing starts. A server gets the variables the `shell` tool gets (`PATH`, `HOME`,
`LANG`, `LC_ALL`, `TERM`, `TMPDIR`, `USER` and the toolchain folders `SECURITY.md` lists, where set, and each name given by `--shell-env` or the file's `shell_env`) and the
`env` of its own entry, nothing else of tongs's environment.
A server's stderr is a pipe tongs reads, so what the server writes there never reaches the terminal; a start that fails
may carry the last kilobyte of it in the error row, where control characters are drawn inert. That is a statement about
the pipe: a program the server starts can open the terminal device itself and write to it, and tongs does not stop that.

**When they start.** Once per process, all at the same time, after the config file is read and before the first session
is made: the tool list is part of a session's header, so the servers' tools must be known by then. `/new` and a session
chosen in the list reuse the running servers and the same list, which is frozen: a server that dies, or announces a
different list later, changes nothing of it. `--no-mcp` starts none and says nothing. `--no-tools` lists no tool at all, so
it starts no server either, and `/mcp` names the flag.

**While they start.** The terminal is not taken yet, so one plain line on the screen names the servers:
`tongs: starting MCP servers: files, notes (ctrl+c cancels them)`, never wider than the terminal. It is erased when the
start ends. The terminal is not the chat's yet, so it is cooked: what is typed meanwhile is echoed after that line and
waits in the terminal's input, and the chat reads it as keys once it opens, so it is in the composer as typed. An `enter`
among those keys arrives as a line break in the composer (`ctrl+j`), never as the key that sends, so nothing is sent without a
look; its echo moves the cursor off the start line, which the erase then leaves on the screen with what was typed after
it. The first `ctrl+c`
cancels the starts under way: each one is reported by name (`mcp_start_failed: NAME: mcp_start_cancelled: …`) and the
chat opens without them. A second signal, and a first SIGTERM, SIGHUP or SIGQUIT, end the chat with that signal's exit; the
servers still starting are ended first. `esc` is not a cancel there: no key is read before the terminal is taken. A start
that takes longer than the start timeout fails as `mcp_start_timeout`. A signal that comes while the chat connects to the
engine, before any server starts, ends the chat with its exit: the signals are listened for from the first line of the
chat's work, and the connect is one of the things a signal ends.

**A tool name two servers make.** A server's tool is registered as `mcp__SERVER__TOOL`, and two servers can make one name
(`a` with a tool `b__echo` and `a__b` with a tool `echo` both make `mcp__a__b__echo`). The tool of the server that comes
first in the config file (the servers are read in the order of their names) is offered; the other's is left out, and
that does not end the chat: a row before the first prompt, `mcp_name_clash: N tools of the MCP server NAME were left out
…`, and `/mcp` lists each left-out tool as skipped with the server whose name it is. The server's other tools are
offered. A row about a tool that is not here now never picks a server for a name more than one server could have made: it
names each of them (see "A reopened session").

**A server that fails to start.** It does not end the chat: its tools are not offered, and the transcript opens with one
named row before the first prompt, `mcp_start_failed: NAME: <the client's error>` (name and way out included, as the table
below words it; a command that was not found is said by the command and the place it is written, `mcpServers.NAME` of the
config file). The other servers serve as usual.

**What a call does.** Every MCP call asks, unless the chat's mode or a rule of the config file decides it first
(`docs/permissions.md`: mode `plan` and a deny rule refuse it before anyone is asked, an allow rule or mode `all` lets
it through unless a hook says to ask; `edits` is about files, so a call still asks), and the card shows the tool, the arguments as the model sent
them, and the server; `a` covers that one tool of that one server on the branch you are on,
whatever arguments it is given later, and is kept in the journal's `policy` entries, so a reopened session keeps the
grants of its active path. The card's head names both (`Call this MCP tool?  files · search`, `Call files · search?` where that does not
fit, and a name longer than the row keeps its end after `…`), and the choice says what it covers, `a always allow any call of this tool`, or the line
`a always allows any call of this tool` above the choices where they do not fit beside it
(`crates/tongs-tui/tests/ui/snapshots/approval_mcp_40x12.snap`). The arguments the card shows are the head of one
compact line of at most 2,048 bytes, then `… N more bytes`: a call with longer arguments is approved on that head, and
the server gets all of them. A card that shows less than all of it says so with `v shows all`. Every card that has to cut, whatever it asks about, keeps
the line `a always allows …`, which says what `a` covers, while one row of the rest and the `v` row fit beside it; where they do not, `a` is not offered and the key does nothing. At one row (`? NAME SUMMARY [y/n/v]`, no "always", for want of room to say what it covers) the choices win: a tool name
too long for the row loses its start and keeps its end (`…search`), since the end is what tells
two tools of a server apart; a built-in tool's name gives way to the command or the path it asks about. A card too small
to name what it asks about in six cells offers no `a` either, and neither does one for a command that is blank. Below 10 columns the `? ` goes, and the
choices are cut only below their own width: seven columns for `[y/n/v]`, five for `[y/n]`
(`the_one_row_card_keeps_the_tag_down_to_the_width_the_tag_itself_needs` in `crates/tongs-tui/src/approval.rs` pins
both). After the call is allowed, its row in the transcript reads `SERVER · TOOL` and the arguments (the text alone when there is one, `key: value` pairs when
there are several), cut with `…` to the width, and a bare `…` where there is no room at all, in the chat that ran it and in a reopened session alike (both make the line with `ShownArguments`;
`an_mcp_calls_row_in_a_reopened_session_shows_the_text_the_live_row_showed` pins that the text is equal). A control
character or a bidirectional override in the arguments, a tool's name or a server's name is drawn as its visible symbol
or U+FFFD, never as itself; in the row, a character of the arguments that draws nothing or turns the text is written by
its code (`\u{200f}`), and a number, a key and a nested value keep the spelling they were sent in.

**`/mcp`.** One row for each server of the config file: its name, how it stands (`running`, `failed`, `cancelled`,
`exited`; read when the command is typed, so a server that died says so), how many tools it offers, the tools skipped
(each by name with the reason), and how many `list_changed` notices were ignored; a failed or exited server adds its
reason. In a reopened session a server that has tools this session was not made with (or has fewer of its tools) adds
`this session has N`: the number of its tools the session's header lists. With no server listed it says so and that they
are listed under `mcpServers` in the config file; with a flag that turned them off it names the flag.

**A reopened session.** A session's header lists its tools in the order they were given, as bytes, and is never made
again. When a session is reopened (`--continue`, `--session`, the list): the tools it lists that the harness has now are
registered; a name the harness lacks stays in the header, and a call to it is answered `unknown_tool` (the rule is
`SessionTools::opened` in `tongs-core`, and MCP tools follow it as built-in ones do); a tool the harness has now that the
header does not list is never offered to that session (it is not an error: `/new` starts a session that has it). The
person is told which of the session's MCP tools are not here, by a named row after the transcript, one for each server:
`mcp_tools_unavailable: N tools of the MCP server NAME are not here now (…) — <why>; a call to one fails as unknown_tool; …`,
where the reason is that the server failed to start, that its start was cancelled, that it does not list them now, that no
server of that name is in the config file, or that the chat was started with `--no-mcp` or `--no-tools`. The header holds
only the joined name, so a name that two listed servers could both have made gets one row naming each of them and how it
stands, never one of them picked.

The other directions get a row as well, one for each server. A server that offers tools the session was not made with:
`mcp_tools_not_in_session: N tools of the MCP server NAME were not part of this session when it was made — /new starts
one that has them`. A tool the header lists whose description or schema is not what the server lists now (the bytes are
compared one tool at a time, as the tool's spec is written into a header): `mcp_tool_changed: N tools of the MCP server
NAME are listed differently now …`; the model keeps reading the header's text, and the server may refuse a call by its new
rules.

**Ending the servers.** Every server's process group is ended on every exit path of the process but one. One place does
it for every way out of the chat after the servers started (`ended` in `chat.rs`): the part that can fail returns its
result whatever it is, the servers are ended, and the result follows. Ending is two steps, each bounded by the spec's
shutdown grace (two seconds; `ServerSpec::with_shutdown_grace` sets it, and the chat uses the default): every server's
input is closed and each is waited for; the ones that are not gone get SIGTERM and are waited for again, then SIGKILL.
The first wait is over before the grace when the server is gone, and when its process has exited while something the
server started holds its output open (a helper that inherited the pipe): the exit is seen as it happens, and the SIGTERM
follows at once instead of after the grace ("Ending a server whose helper holds its output" below). The line `tongs:
ending MCP servers: NAME (ctrl+c ends them at once)` is written on the terminal the chat gave back when the first step
left a server that is not gone: it names each server whose process is still running once that step's grace ran out on
it, and each whose process exited while something it started holds its output open (there the line is on the screen for
only the moment the second step takes). A server that is gone at its input's close never makes it. The signals are still
listened for through all of it: a signal that comes meanwhile ends the wait at once, the groups are killed as the handles
are dropped, and the chat's exit is that signal's.

What the chat's exit is when something fails on the way out is one rule, in `settled` (`chat.rs`): an error the chat ended
with is the exit, whatever else happened; otherwise a signal's exit (the one that ended the loop, or the one that came
during the shutdown) outranks an output failure of leaving, because a terminal that is gone is the usual reason for a
SIGHUP and cannot take the last lines; otherwise a failed write is the chat's output failure (74). The line that says the
shutdown waits is a courtesy: a terminal that cannot take it never stops the second step (SIGTERM, then SIGKILL), and the
line that erases "starting MCP servers" is the same when the servers it was for exist, so they are ended as everywhere
else and the failure follows. A signal that ends the start outranks that line's failure.

| Path | What ends them |
|---|---|
| Quit, a signal that ends the chat (SIGINT, SIGTERM, SIGHUP, SIGQUIT), an error the chat ends with, or an early return after the servers started (the id seat, the tools, the harness, a session that cannot be made or opened, one another client holds) | The shutdown above. |
| A signal while the servers start | The start is dropped, and the client kills the process group of a start that is dropped. |
| A signal while the chat connects to the engine | No server exists yet. |
| A signal while the shutdown waits | The wait ends at once; the handles are dropped, which kills each group (SIGKILL). |
| A panic | The handles are dropped as the stack unwinds, and a dropped server kills its group (SIGKILL). The workspace sets no `panic = "abort"`, so a panic unwinds. |
| SIGKILL of tongs, or the machine losing power | Nothing: tongs cannot run. A server learns by reading end of file on its input, and a well-behaved one exits then; one that does not keeps running. |

These paths have a test in `crates/tongs-cli/tests/chat_pty.rs` that starts the fake server (with a child of its own where
the path kills a group) and checks that the server is gone after tongs ended: quit, each of SIGINT, SIGTERM, SIGHUP and
SIGQUIT in a running chat, a signal in the start, a signal in the connect (no server exists then; the exit is the
signal's), a session another client holds (an early return after the start: the server's input was closed, not the server
killed, which the fake shows by making `NAME.log.eof` when it reads the end of its input), a server that does not end at
its input's close (the line is on the screen, and the chat ends), a signal while that wait runs, and a panic. The ways out
through a terminal that is closed are tested with a pseudo-terminal whose master the test closes (`Chat::hang_up`): a
SIGHUP in the start (exit 129, the servers ended), a start that finishes after the terminal went (exit 74, the servers
ended by closing their input), and a server that lingers past its input's close, whose line cannot be written (the
SIGTERM still reaches it, and a SIGHUP that comes then is the exit). The one end no pty test drives is an error the chat
ends with (see "Known gaps"). Its rule, that the error is the exit whatever else happened, is pinned by the unit tests of `settled` (`chat/tests.rs`, one for each row of
its table) and its way out is the same call as a quit's (`ended` runs on whatever the loop returned). The shutdown's steps
are also tested in `tongs-core` with a server that ignores its input and a term (`FAKE_START=deaf`), through a short
grace, and with a server whose helper holds its output open (`FAKE_START=grandchild`, `shutdown`'s tests beside
`McpServer` in `crates/tongs-core/src/mcp/server.rs`): its exit ends the first step at once.

## Starting a server

The host builds a `ServerSpec` from its own config; tongs-core reads no file.

| Field | Default | Meaning |
|---|---|---|
| name | (required) | `[a-z0-9_]{1,32}`. It becomes part of every tool name, so it takes only tool-name characters. |
| command, args | (required), none | The program and its arguments, run without a shell. |
| env | empty | Variables the server gets beside the allow-list the host passes to `connect` (the one `shell` gets). Nothing else of the host's environment reaches it. |
| cwd | the host's | The folder the server starts in. `tongs chat` gives each server its work folder (`--work`, else the folder tongs was started in), so a path a server takes as `.` is that folder; a server's own `args` are taken as written. |
| start timeout | 30 s | Spawn, `initialize` and every `tools/list` page. |
| call timeout | 120 s | One `tools/call`. |
| output cap | 30,000 bytes | A result over it keeps its head and tail and names the bytes left out. |

`connect` spawns the server in its own process group, sends `initialize`, then `notifications/initialized`, then
`tools/list` (following `nextCursor`) when the answer to `initialize` declares a `tools` capability; a server that
declares none offers no tools and is not asked. It asks for revision 2025-11-25 and accepts 2025-11-25, 2025-06-18,
2025-03-26 and 2024-11-05; a server that answers another revision is refused by name (`mcp_version_refused`). The
server's stderr is read to the end and only its last kilobyte is kept, for error messages; it never reaches the
terminal.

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
the registry's own duplicate check; `tongs chat` does not stop on it: it leaves out the tool of the server that comes
later in the config file and says so in a row (`mcp_name_clash`, see "A tool name two servers make" above).

Every call asks for approval unless the mode or a rule decides it first: its plan holds one effect, `Effect::Mcp { server, tool }`,
which the policy always asks about and plan mode counts as more than a read (`ApprovalGate::judge_under` decides every tool's
call in one order, `docs/permissions.md`; the table of an MCP tool under every mode and rule is
`an_mcp_call_is_judged_by_the_one_gate_under_every_mode_and_every_rule` in `crates/tongs-core/tests/mcp.rs`). The approval card shows what the server will receive: the call's arguments as one compact line (the whitespace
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
server's input, waits up to the spec's shutdown grace (two seconds by default) for it to exit, then sends the group
SIGTERM, waits again, and kills it. A host that wants to say that it is waiting between the two steps calls
`close_input` (it returns a `Lingering` for a server that is not gone: one whose process is still running when the grace
ran out, or one whose process exited while something it started holds its output open) and `Lingering::end`; `shutdown`
is the two in one.
A server that reads nothing from its input does not hold a call past its deadline or a shutdown past three graces: the
close notice has to be put in the server's input queue, which a server that reads nothing may have full, and is waited
for one grace; the server is then waited for one grace after its input is closed; and one grace after the SIGTERM.
Normally the first of the three passes at once, so the shutdown of a server that ignores its input and a term is two
graces.

**Ending a server whose helper holds its output.** A server may start a helper that inherits its stdout and outlives it
(a package runner's child, a daemon). The pipe then stays open after the server's process is gone, and its end comes
when the helper ends, not when the server did. From the moment a shutdown closes the link, the reader waits for the server's
process beside its output. When the process exits while the output is still open, the first step is over at once and the
second (SIGTERM, one grace, SIGKILL) ends what is left of the group. Before, the first step waited out the whole grace
for an end of the output that only the SIGTERM could bring, and a `tongs run` with such a server took two seconds longer
[m: 2026-12-12, a 20-core aarch64 Linux host, 10 runs each, medians: the run 2.05 s before and 0.07 s after, its test
4.12 s before and 0.12 s after]. A server whose process exits while the link is still open is not noticed: a server may
leave its output to a helper and exit while the helper goes on answering through it, so only the end of the output ends
the connection. Whether an output is at its end or held open is asked of the kernel, through a second handle of the pipe
and without waiting: by the time the process can be waited for, the kernel has closed its end, and the runtime's driver
may not have reported that yet.

What is over when `shutdown` returns: a server that ended at the input's close or at the SIGTERM was waited for (it is
gone, not a zombie); one that had to be killed was sent SIGKILL, which is not waited for. A process of the group that kept
the server's output open is waited for as the end of that output, which closes as the process exits. None of the server's
descendants is the host's child, so none is reaped by the host: init reaps them, and for a moment after the shutdown (and
after `tongs run`) one may be finishing its exit or waiting for init. Code that looks for such a process waits for it to
be gone, bounded, and does not look once; the shutdown's tests do (`gone` in `crates/tongs-cli/tests/common/process.rs`).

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
| The arguments an approval card, and the call's row in the transcript, show | 2,048 bytes | The head, and `… N more bytes`. The server gets the arguments whole. |
| The server's stderr kept | 1 KiB | The last kilobyte; the rest is read and dropped. |
| Lines waiting for the server's input | 64 | A call waits for room until its deadline; a notification that finds no room is counted (`unsent_cancels`, `unsent_answers`). |
| The start | 30 s | `mcp_start_timeout`: the server is ended. |
| A call | 120 s | `mcp_call_timeout`: the call is cancelled at the server. |
| Each of the three waits of a shutdown | 2 s (`ServerSpec::with_shutdown_grace`) | The close notice's room in the input queue, then the server's end after the input's close (its exit with the end of its output, or its exit alone while something holds the output open), then the end after SIGTERM; at the end of each the next step is taken (SIGTERM, then SIGKILL). |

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

## Known gaps

- **The echo of an `enter` typed while servers start is not tested.** Its echo moves the cursor off the start line, which
  the erase then leaves on the screen with what was typed after it (see "While they start"). The rest of that section is
  tested, in `chat_pty`.
- **No pty test drives an error the chat ends with.** It needs a terminal that fails in the middle of a chat, and the
  chat has no seam for that; the rule for it is tested on `settled` alone (see "Ending the servers").

## How it is built

The start is a type per state: a spawned server, then one that answered `initialize`, then one whose tools are listed.
Each step consumes the one before, and a tool call can only be made on the listed state, so a step out of order does
not compile. The connection's life (open, closing, exited, gone with its reason) and each call's life (unsent, sent,
abandoned) are each one enum moved only by named transitions; the first reason a connection dies with stays. Server
names, tool names, methods, notices, revisions, request ids and content types are typed; nothing dispatches on a
string past the line reader.
