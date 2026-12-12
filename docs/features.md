# What a developer expects, and what tongs has

A survey of seven terminal agent harnesses' documentation (2026-12-10): the features a developer expects on day one,
how many of the seven document each, and where tongs stands. The count is of documented features, not of tested
behaviour, and a few cells could not be verified from the pages read. This table is the work list: a row changes to
`yes` in the commit that builds it.

Size: S is a day or less, M a few days, L a project. A `-` in the "of seven" column is a feature the first survey did not
list: its row was added when it was built (the system text, the notes, the last turn, the retries, the engine check and the connection states, the choice of what is shown, the shell's variables by name, folders beside the work folder, the reasoning effort, the served model, the size of `--json` and the empty answer asked again, 2026-12-12), and no count is
written for it.

| feature | what it is | of seven | tongs | size |
|---|---|---:|---|---|
| Config file | user and project settings file | 7 | partial (a user file, read and edited by `tongs config`, `get`, `set` and `unset`; no project file) | M |
| Project instruction file | repo file the agent reads first (AGENTS.md, CLAUDE.md, GEMINI.md, CONVENTIONS.md) | 7 | yes (AGENTS.md only, added to a new session's system text after the chosen text) | - |
| Built-in system text | a default instruction text for the model, which a person can read, replace or switch off | - | yes (a new session's header carries a built-in text, one for a session with tools and a shorter one for none; `tongs config --system` prints it; `--system` or the config key `system` is `default`, `none` or the path of a file, at most 16 KiB, that replaces it; a bad file is refused by name before any request) | - |
| Context notes | tell the model what is true only now (the work folder, the platform, the date, whether anyone can answer) without touching the cached prefix | - | yes (a `note` entry written before the message of the run that needs it: `place` once per session, `unattended` and `attended` when the attention changes, `limit` at the last turn; the date is UTC, from arithmetic with no dependency; the chat shows each as a dim row, `--json` as a `noted` event) | - |
| Last turn at the turn limit | a run that reaches its cap ends with an answer, not a cut | - | yes (default 100 turns, `--max-turns N`; at the limit the pending calls run, a note says so and one more request asks for what is done, what is not and the next step, with no call allowed; the answer is the run's last message and the exit is 79) | - |
| Retry on rate limits | wait out a hosted service's `429` or a busy server and send the request again, visibly | - | yes (a request refused before any output with 429, 529, 502, 503 or 504, or a lost connection once the run was answered, is sent again up to five times after 1, 2, 4, 8 and 16 s moved up to 20 % either way, or after `Retry-After`, seconds or a date, up to 60 s; the status row says `rate limited · retry 2 of 5 in 4s`, `tongs run` writes one stderr line and `--json` a `retry` wait with `retries` and `retry_wait_ms` in its result; the request is byte for byte the first and nothing is journaled for a refused attempt; `--timeout` counts the waits and Esc ends one; the retries gone, `rate_limited` or `engine_unavailable`, exit 75) | - |
| Messages into a running session | another program or agent sends a message while the session works | - | yes (`--inbox FILE` on `tongs run PROMPT` and `tongs chat`: a plain append-only file, one `{"from","text"}` JSON line each, read at the boundary before a request is built and never in the middle of an answer or a tool; each line reaches the model once, as a `message` note, whatever happens to the session after (the journal holds the file's offset, so `-c` and a reopen neither lose nor repeat); a run that would end looks once more and goes on if a message waits; a line that is not a message is refused by name and skipped; `tongs send` writes one whole line in one `write`; the chat draws a row apart from what the person typed) | - |
| Messages out of a running session | the model tells whoever launched the run something before it finishes | - | yes (`--outbox FILE`: the `tell` tool, listed and explained to the model only when the flag is given, so a session without it sends the bytes it always did; one `{"at","session","turn","text"}` line per call, at most 4 KiB a line and 32 a run, over the bound a named refusal as the tool's answer; no approval; `--json` carries a `posted` event) | - |
| Switch model mid-session | change model without leaving the chat | 7 | yes (`/model NAME` moves the session to another engine of the config file between turns; a reopened session continues on it) | - |
| Compaction | summarize old history to free context | 7 | yes (`/compact`, also after `context_full`, where it keeps the unfinished last turn whole; and by itself between turns when the engine's context window is known (`context` in the config file, else what the server declares at `/props`); the status line shows the last prompt's count; `tongs run PROMPT` compacts by the same policy after a whole answer, with a `context` in the config file; not in `tongs run -p` or `--script`) | - |
| Resume a session | reopen an earlier session | 7 | yes (a session belongs to the folder it was started in; `--here` opens another's) | - |
| External editor for the prompt | open `$EDITOR` for a long prompt | 7 | yes (`Ctrl-G` or `/edit`: `$VISUAL`, then `$EDITOR`; the saved text comes back to the composer and is sent only by Enter) | - |
| One-shot headless prompt | run one prompt, print, exit | 7 | yes (`tongs run -p` with no tools; `tongs run PROMPT` with the chat's tools, permission modes that refuse by name where the chat would ask, `--max-turns`, `--timeout`, documented exit codes; `-c` and `--session` go on on the engine the journal says the session last ran on; a run cut short says what it changed in the work folder) | - |
| Login and provider keys | sign in or set a key per provider | 7 | partial | M |
| Themes | colour theme choice | 7 | partial | S |
| Notifications | alert when a turn ends or needs approval | 7 | yes (a bell or an OSC 9 notification, only while the window is out of focus and the terminal reports focus (a terminal that reports none never rings), and tmux needs `focus-events on` and drops OSC 9, so `bell` there; `notify` in the config file, `off` silences it) | - |
| Logs and debug | a debug log or flag to find what went wrong | 7 | partial | S |
| Slash commands | `/command` in the composer | 6 | partial (`/help`, `/sessions`, `/tree`, `/new`, `/edit`, `/compact`, `/model`, `/mode`, `/mcp`, `/memory`, `/stats`, `/config`, `/set`, `/quit`, one typed table; no commands from files or skills) | M |
| MCP client | use tools from MCP servers | 6 | yes (`tongs chat` and `tongs run PROMPT`: stdio servers listed under `mcpServers` in the config file, started with the chat or the run, each call asks unless the mode or a rule decides it first, and a `tongs run PROMPT` refuses a call that would ask, by name; Streamable HTTP, OAuth, resources, prompts and sampling are not supported; `docs/mcp.md`) | - |
| Clear or new conversation | start empty context in place | 6 | yes (`/new`: a session in this folder, here; the one open stays saved) | - |
| Continue the last session | one flag resumes the most recent | 6 | yes (`tongs chat -c`, the last one of this folder) | - |
| Approval before effect | prompt before a write or a command | 6 | yes | - |
| Skills | reusable instruction packages the agent loads | 6 | no | L |
| Hooks | run a script at a lifecycle point | 6 | no | M |
| Plugins or extensions | add tools, commands, providers by package | 6 | no | L |
| Token usage display | tokens used in the session | 6 | partial | S |
| Permission modes | plan, auto-edit, yolo style switch | 5 | yes (`ask`, `edits`, `plan`, `all`; in the chat Shift-Tab and `/mode` switch it, recorded in the journal at the switch, and `all` needs `--allow-all`; `tongs run PROMPT` takes `--mode` and refuses what would ask, by name; writes and moves into `.git`, the config file and the state directory, and a move of a folder holding the config file or the state directory, ask in every mode but `all`; `docs/permissions.md`) | - |
| Allow and deny rules in config | persistent per-tool or per-command rules | 5 | yes (`tongs chat` and `tongs run PROMPT`: `permissions.allow` and `permissions.deny`, by tool name, `mcp__server__*` or `shell(program args *)`; no regex; `docs/permissions.md`) | - |
| `@` file mention | complete a work-folder path by typing `@`; no content is attached | 5 | yes | - |
| Multi-line input | newline without sending | 5 | yes | - |
| Prompt history | recall earlier prompts across chats of a folder, search with Ctrl-R | 5 | yes | - |
| Message queueing | type while a turn runs | 5 | yes | - |
| Shell passthrough | `!cmd` runs a command without the model | 5 | yes (`!cmd`: the shell tool's owner with the chat's own environment, no approval, journaled and read by the next request with its output enclosed as data; Esc ends its process group; refused with `--no-tools`) | - |
| Plan mode | read-only planning before edits | 5 | yes (`tongs chat` and `tongs run PROMPT --mode plan`: the mode `plan` refuses every call that does more than read and tells the model; `docs/permissions.md`) | - |
| Sub-agents | delegate to a child agent | 5 | no | L |
| Background commands | long process keeps running while the agent works | 5 | no | L |
| Custom commands or prompt templates | user-defined `/name` from a file | 5 | no | M |
| Custom key bindings | rebind keys in a file | 5 | no | M |
| IDE integration | editor companion or context sharing | 5 | no | L |
| Auto-update | binary updates itself or notifies | 5 | no | M |
| JSON or stream output | machine-readable output of a run | 5 | yes (`tongs run PROMPT --json`: one event a line on stdout and a last `result`; `--events` on stderr for `-p` and `--script`) | - |
| Git awareness | uses the repo state: diff, branch, ignore | 4 | no | M |
| Web fetch | read a URL | 4 | no | S |
| Web search | search the web | 4 | no | M |
| Image paste or attach | send an image | 4 | partial (built: the agent reads a `png` or `jpeg` file with `read`, and an engine that takes images is sent the picture itself, as the engine's `vision` key in the config file or its `/props` `modalities.vision` says, the server's `false` winning over a `true` in the file; at most 2048 px a side, 3 932 160 B a file, 20 images and 78 643 200 B a request, and a file past a bound or of another format (`gif`, `webp`, `bmp`) is refused by name, never resized; the chat and `tongs run` show the file's format and sizes, never its bytes. Not built: a person's paste or attach (a `user` entry can hold an image, nothing writes one yet), resizing, a screenshot tool, a `look` tool) | L |
| Export a session | write the session out | 4 | partial | S |
| Branch or fork a session | continue from an earlier turn | 4 | yes | - |
| Undo or rewind file edits | restore files to an earlier turn | 4 | no | L |
| Speed readout | tokens a second, prompt processing and the wait for the first token, with where each figure came from | - | yes (a turn ends with `done in 17s · 142 tok/s · pp 2.1k tok/s · first token 0.4s`, and one under a second says its line too when it measured a rate that is no sample (`done in 0.4s · 224 tok/s`): the rate the server reported where it did, else tokens over the time between the first and last piece when that is 250 ms or more, marked `~`; the prompt rate only from a server; a part not measured is left out, and so is a rate over fewer than 32 completion or 100 computed prompt tokens (a sample, which `/stats` and `--json` keep and mark; a run's rates are judged on their sums); `/stats` lists each request of the last run and the session's totals; `tongs run` adds the parts to its summary line and a `speed` object to `--json`; the figures are in the journal, so a reopened session has them; no live rate while a turn streams) | - |
| Choose what is shown | switch the figures and rows a chat or a run draws, one by one, without changing what is sent | - | yes (`show` in the config file: `speed` (all, off or a list of decode, prompt and first_token), `meter`, `thinking`, `notes`, `splash`, `eyes`; every default draws what tongs drew before the key existed; `/stats` and `--json` keep every figure whatever is chosen; `/set` changes a choice for one chat, `/config` and `tongs config` say each value and where it came from; a refusal, a note that the sandbox is off and an approval are drawn whatever is chosen) | - |
| Context meter | share of the window used | 4 | yes (the status line shows the last request's prompt as the engine counted it, and with the engine's window known (`context` in the config file, else what the server declares at `/props`) the window and the share: `44k/131k ctx (33%)`) | - |
| LSP or lint feedback | diagnostics or test output back to the agent | 4 | no | L |
| Prompt-cache care | keep the cache warm or use it | 4 | partial | M |
| Engine check | ask the server what it can do (tool calls, usage, cached counts, speed, the reuse rule, window, slots) before the first session, and say what the harness does about each gap | - | yes (`tongs doctor`: what `/props` declares, then at most four small streamed requests, one after the other and the whole run bound to one minute; each check is passed with its numbers, failed with a named reason, not declared or not checked; `--json`; `--save` writes the reuse rule and the prompt rate as probed facts, which the reopen card's seconds (an estimate) and the first-token limit read, the limit at four times the read of the request for a probed rate; exit 0 when the engine can run a tool session) | - |
| Connection states | a server that is loading, busy or refusing the key is told apart from a dead one, with its next step | - | yes (`loading`, `busy` and `key_refused`, decided from the status, the error object and `Retry-After` of the two servers' own answers; `tongs chat` shows `ADDRESS is loading the model · 48 s` and opens by itself, `tongs run` says it once on stderr and waits at most the transport's ten minutes or `--timeout`; `/model NAME` names the state and does not wait; the wait is the start's alone, and a 503 that comes back to a request is the retry policy's) | - |
| Embed, RPC or SDK | drive the agent from another program | 4 | partial | L |
| Custom provider endpoint | any OpenAI-style server | 3 | yes | - |
| Documented exit codes | named process exit codes | 3 | yes | - |
| Ignore file | keep files out of context | 3 | no | S |
| Memory across sessions | the agent keeps notes | 3 | yes (plain text files you own, one line a note, for every folder and for one folder; a new session is told them once, in a note before its first message; the model saves and removes a note with `remember` and `forget`, which ask as a file edit does; `tongs memory` and `/memory` show them, `tongs memory --edit` opens one in your editor; `memory` in the config file or `--no-memory` turns it off; a line is 400 bytes and a file 8 KiB at most; README, "Memory"; `docs/design.md` §7.7) | - |
| Project trust | ask before loading project config | 3 | no | S |
| OS sandbox | the OS limits what a command can touch | 3 | partial (the `shell` tool's writes in `tongs chat` and `tongs run PROMPT`, by Landlock on Linux or `sandbox-exec` on macOS; not the network, reads, MCP servers or `!` lines) | L |
| Vim mode | vi keys in the composer | 3 | no | M |
| Todo or task list | visible list of steps | 3 | no | M |
| Stdin pipe | piped input becomes the prompt or its context | 3 | yes (after the `-p` text; `tongs run -` takes the whole prompt from it) | - |
| Structured final output | final answer must match a JSON schema | 2 | no | S |
| ACP | Agent Client Protocol server mode | 2 | no | L |
| Shell completions | bash, zsh, fish script | 2 | no | S |
| Copy last answer | copy to clipboard | 2 | yes | - |
| Voice input | dictate a prompt | 2 | no | L |
| Share link | upload a session, get a URL | 1 | no | M |
| Repo map | compact map of the repo in the prompt | 1 | no | L |
| Auto-commit | commit after each edit | 1 | no | M |
| Shell variables by name | hand the shell and the MCP servers named variables of the harness's own environment, and no others | - | yes (`--shell-env NAME`, repeatable, and the config key `shell_env`, beside the default seven; only the name is recorded, a name that is not set is skipped and said once, and the first note names the extra names) | - |
| Folders beside the work folder | let the file tools and the sandbox reach more folders, some read-only | - | yes (`--add-dir PATH[:ro]` and the config key `add_dirs`; `read`, `list` and `grep` reach all, `write`, `edit` and `move` refuse a `:ro` folder by name, the sandbox is handed the writable ones, and the session's header records them so a saved session is granted the same) | - |
| Reasoning effort | ask the model to reason less, more or not at all | - | yes (`--effort off|low|medium|high|xhigh|max` or the config keys, sent the way the engine's entry declares in `effort_field`: `reasoning_effort` for a level, `thinking` or `template_kwargs` for `off`; any other is refused by name before the first request; unset, the request is unchanged) | - |
| Served model | say which model a server answered with when it is not the one asked for | - | yes (`model` on `turn_ended` and the journal's `assistant` entry, and one `model_served_differs` line a session) | - |
| Event stream size | a smaller `--json` stream for a long run | - | yes (`--json-deltas off` writes one event a finished text or reasoning block; the other events and the `result` are unchanged) | - |
| Empty answer asked again | a model that thinks and then ends its turn with nothing is asked once more, visibly, instead of ending the run | - | yes (an answer that ends with `stop` and holds no text and no call is kept off the path as an `empty` entry, and the run asks once more after an `empty` note, with the answer and its reasoning in no request; a second empty answer in the turn ends the run, `tongs run` exit 79 saying it was asked twice; the chat shows one row, `tongs run` an outcome line ending `empty:asked`, `empty:twice` or `empty:barred`, `--json` the same word on `turn_ended` and a `noted` event; each request counts in the speed figures; the re-ask counts toward `--max-turns`) | - |

79 rows: 43 yes, 11 partial, 0 in progress, 25 no.
