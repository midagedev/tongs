# The `tongs` command: every command and flag

## Commands and flags

`tongs --help` and the help of each command (`tongs run --help`) print the same words and more: the exit codes, the
script format, the event names and the places the config file and the state directory can be. A word that is not a flag
is refused by name, a flag the command does not have is refused by name, and a value may follow a flag as the next
argument or after `=`.

| command | what it does |
|---|---|
| `tongs chat` | a terminal chat with tools in a work folder |
| `tongs run` | one task with the chat's tools and nobody to ask (`PROMPT`); or a script, or one prompt with no tools, with an outcome line per model turn (`--script`, `-p`) |
| `tongs sessions` | the sessions in the state directory, one line each (`tongs sessions list` is the same); `tongs sessions export ID` writes one out as a Markdown document, as JSON or as an ATIF trajectory |
| `tongs memory` | the notes earlier sessions saved: where the two files are and what they hold; `--edit` opens one in your editor |
| `tongs config` | the config file and the settings it gives; `--init` writes a starter file |
| `tongs doctor` | ask a server what it can do, in at most four small requests, and say what tongs will do about each gap; `--save` keeps what it measured; `--hosted-cache` measures a hosted prompt cache's rule where the four could not |
| `tongs server` | show what the configured server reports now, with no model request: health, props, slots, metrics, cache and, on Ollama, the loaded models; `--json` one object; `--watch SECONDS` reprints until interrupted |
| `tongs send` | one message to the inbox of a run or a chat that was started with `--inbox` |
| `tongs completions` | print a shell completion script for `bash`, `zsh` or `fish` |
| `tongs --help` | the help text (`-h` and `tongs help` print it too) |
| `tongs --version` | the version (`-V`) |

`tongs` typed alone in a terminal is `tongs chat`; with input or output piped it prints one line to standard error,
`no_command`, and exits 64. Every exit code has a name, listed in each `--help`; the ones that matter in a pipeline are
0 (done), 64 (a usage error), 78 (a config or setup error), 79 (`tongs run` ended without a whole answer, or at its own
bound), 80 (`tongs run PROMPT` has a whole answer but a call was refused), 81 (its `--timeout` ran out) and 82 (a frozen
path could not be put back).

### `tongs chat`

| flag | what it does |
|---|---|
| `--endpoint URL` | the server's address; without it `$TONGS_ENDPOINT`, then the chosen engine's ("What wins" in `docs/config.md`) |
| `--engine NAME` | an entry of `engines` in the config file; with it `$TONGS_ENDPOINT` is not read |
| `--config FILE` | the config file to read |
| `--session ID` | reopen this session, in the folder it was started in |
| `--here` | with `--session`: open a session of another folder in this one, on purpose |
| `--new` | a new session (the default) |
| `-c, --continue` | reopen the session of this folder used last |
| `--work DIR` | the folder the tools may read and change; default the current directory |
| `--no-tools` | no tools: the model only talks, and no MCP server starts |
| `--no-mcp` | start none of the config file's MCP servers |
| `--no-memory` | tell a new session none of the notes earlier sessions saved, give the model no `remember` or `forget`, and read and write no notes file |
| `--no-skills` | do not discover Agent Skills, omit the `# Skills` block, and do not register the `skill` tool |
| `--no-hooks` | do not run lifecycle hooks from the config file |
| `--trust-project-hooks SHA256` | trust this repository's hooks file when its exact SHA-256 matches `SHA256` without prompting at startup |
| `--trust-folder-config SHA256` | apply the work folder's `.tongs/config.json` keys that wait for trust (`checks`, `stop_checks`, `mcpServers`, `permissions.allow`, `add_dirs`, `shell_env`, `sandbox`) when the file's exact SHA-256 matches `SHA256`, for this chat; `tongs config trust` records the trust instead ([config.md](config.md#a-folders-config-file)) |
| `--allow-all` | let mode `all` be chosen in this chat (via `/mode all` or `--mode all`) |
| `--mode MODE` | start the chat in mode `ask` (the default), `edits`, `plan` or `all` (`all` still requires `--allow-all`; command-line flag only; not with `--no-tools`; overrides a reopened session's saved mode) |
| `--no-project-file` | do not read `AGENTS.md`, `CLAUDE.md` or project skills (`.tongs/skills`, `.agents/skills`, `.claude/skills`) into a new session |
| `--system SETTING` | the system text of a new session: `default`, `none` or the path of a text file that replaces the default text |
| `--language NAME` | the language the model answers in, free text such as `Korean` or `Brazilian Portuguese` (one line, at most 40 characters); the system text of a new session says to answer in it, and the first screen shows it; the file's `language` stands behind it, and `--system none` beside it is refused |
| `--theme NAME` | `dark` or `light` |
| `--reduced-motion` | nothing moves on screen |
| `--inbox FILE` | a file whoever started the chat appends messages to, one JSON line each; the chat's model reads them between requests (see "Running tongs from another program" in `docs/guide.md`) |
| `--outbox FILE` | give the model of a new session a `tell` tool that appends one JSON line to this file |
| `--sandbox NAME` | `work-folder` or `off`: whether a command the model runs may write only in the work folder and a temp folder; default the file's `sandbox`, else `work-folder` where this machine can enforce it |
| `--shell-env NAME` | repeatable: also give the variable NAME of tongs's own environment to the commands the model runs and to the MCP servers (only the name is recorded; one that is not set is skipped and said once) |
| `--effort WORD` | how much the model is asked to reason: `off`, `low`, `medium`, `high`, `xhigh` or `max`, sent the way the engine's `effort_field` in the config file says (`reasoning_effort` for a level, `thinking` or `template_kwargs` for `off`, `reasoning_budget` for a number of tokens of thinking: low 1024, medium 4096, high 16384, xhigh 32768, max -1, where -1 is no cap, and `off` there is `{"enable_thinking":false}` in the first header); a value the entry does not declare is refused by name. An engine whose `effort_field` is `reasoning_budget` (or that declares none and whose server declares a thinking budget at `/props`, or whose kept facts say it takes one, see `tongs doctor --save`) is asked for `medium` when no effort is set anywhere, and tongs says so once; where none of those says it, the first start asks the server once (one request of one answer token that carries the field; `TONGS_ASK_BUDGET=off` or `ask_budget` `off` in the config file turns it off) and keeps the answer: a 2xx sends the budget, a 400 or 422 sends none and is kept as `refused`, with an effort asked for a busy server is asked again for at most 75 seconds, any other answer keeps nothing and sends none, a row says which (`thinking_budget_asked`, `thinking_budget_refused`, `thinking_budget_unknown`), and an `--effort` where none is sent is refused naming why (exit 64, or 75, `effort_unsettled`, where the server was busy or silent) |
| `--add-dir PATH` | repeatable: also let the file tools read, list and search the folder PATH, and write and edit in it; `PATH:ro` for reading only; recorded in the session |
| `--freeze GLOB` | repeatable: treat matching paths under the work folder as protected (`protected: frozen path`), asking one-shot on writes and moves in every mode including `all` and under allow rules or hooks (`!GLOB` unfreezes; last match wins); on macOS Seatbelt denies shell writes to frozen globs too, and on every OS tongs captures a bounded baseline at run start and undoes unapproved post-call changes; appended after the file's `permissions.frozen` |
| `--freeze-detect-only` | detect changes to frozen paths by SHA-256 without keeping restoration copies (allows frozen sets over the default 10,000-file or 64 MiB bound; changed frozen paths are reported as `frozen` and not put back) |
| `--model NAME` | the model to ask for; default the one the server serves |
| `--reuse SPEC` | the server's reuse rule, which backs each request's floor and verdict |
| `--exclusive` | tongs is the server's only client |
| `--state-dir DIR` | where the journals are kept |
| `--key-env NAME` | the environment variable that holds the bearer key |
| `-h, --help` | the help text |

### `tongs run`

| flag | what it does |
|---|---|
| `--endpoint URL` | the server's address; without it `$TONGS_ENDPOINT`, then the chosen engine's ("What wins" in `docs/config.md`) |
| `--script FILE` | the script of directives to run; not with `-p` or a PROMPT |
| `-p, --prompt TEXT` | run one user turn with no tools: the answer on stdout, the outcome line on stderr |
| `--engine NAME` | an entry of `engines` in the config file; with it `$TONGS_ENDPOINT` is not read |
| `--config FILE` | the config file to read |
| `--model NAME` | the model to ask for; default the one the server serves |
| `--reuse SPEC` | the server's reuse rule, which backs each request's floor and verdict |
| `--exclusive` | tongs is the server's only client |
| `--state-dir DIR` | where the journal is kept |
| `--key-env NAME` | the environment variable that holds the bearer key |
| `--show` | also print the answer's text to stdout (with `-p` it is always on); not with a PROMPT |
| `--events` | also print every event as a JSON line to stderr; not with a PROMPT. A character a terminal acts on that JSON leaves raw (DEL, a C1 control, a bidirectional override) is written as its `\uXXXX` escape on every stream, so the line still parses as the same text |
| `--no-project-file` | with `-p` or a PROMPT: do not read `AGENTS.md`, `CLAUDE.md` or project skills |
| `--system SETTING` | with `-p` or a PROMPT: `default`, `none` or the path of a text file for the system text; not with `--script` |
| `--language NAME` | with a PROMPT: the language the model answers in, as `tongs chat --language`; not with `-p` or `--script` |
| `--mode MODE` | with a PROMPT: `ask` (the default), `edits`, `plan` or `all`; a call that would ask is refused by name |
| `--max-turns N` | with a PROMPT: the most model turns before it stops (exit 79); default 500 |
| `--timeout SECONDS` | with a PROMPT: stop the run after this long, counted from the first request, or from the question whether the server takes a thinking budget where an effort rests on its answer (exit 81), and tell the model the limit and the UTC time it ends at in the run's first note and once more when a quarter of the time is left (`deadline` notes), and end the last tool result of each turn with the time left (`[tongs: 51 minutes left of this run's 60 minutes]`); a server still loading its model after this many seconds ends the run before it starts (exit 81); default none |
| `--idle-timeout SECONDS` | with a PROMPT: how long a stream that began may say nothing (a keep-alive comment counts as something) before the request is stopped and sent again under the retry rule (a `waiting` row; five retries, then exit 75); default 300; the wait before the first piece is not under it |
| `--json` | with a PROMPT: every event as a JSON line on stdout and a last `result`; not with `--quiet` |
| `--json-deltas WORD` | with `--json`, `on` (the default) or `off`: `on` writes a line for every streamed piece of text or reasoning; `off` writes one line a finished block, holding all of it |
| `--quiet` | with a PROMPT: the final text alone, no rows and no summary line; a refusal, a `no sandbox` line and a `shell_env_not_set` line still print |
| `--work DIR` | with a PROMPT: the folder the tools may read and change; default the current directory |
| `--session ID` | with a PROMPT: go on in this session, in the folder it was started in |
| `--here` | with `--session`: open a session of another folder in this one, on purpose |
| `-c, --continue` | with a PROMPT: go on in the session of this folder used last |
| `--no-tools` | with a PROMPT: no tools, so the model only talks and no MCP server starts; not with `--mode` |
| `--no-mcp` | with a PROMPT: start none of the config file's MCP servers |
| `--no-memory` | with a PROMPT: as `tongs chat --no-memory` |
| `--no-skills` | with a PROMPT: as `tongs chat --no-skills` |
| `--no-hooks` | with a PROMPT: as `tongs chat --no-hooks` |
| `--trust-project-hooks SHA256` | with a PROMPT: trust this repository's hooks file when its exact SHA-256 matches `SHA256`; headless runs skip untrusted repository hooks without prompting |
| `--trust-folder-config SHA256` | with a PROMPT: apply the work folder's `.tongs/config.json` keys that wait for trust when the file's exact SHA-256 matches `SHA256`, for this run; an untrusted file's start row prints the digest ([config.md](config.md#a-folders-config-file)) |
| `--inbox FILE` | with a PROMPT: a file whoever started the run appends messages to, one JSON line each; the run reads them between requests, and goes on instead of ending when one is waiting |
| `--outbox FILE` | with a PROMPT: give the model of a new session a `tell` tool that appends one JSON line to this file, for whoever started the run; not with `--no-tools` |
| `--output-schema FILE` | with a PROMPT: validate the final answer against the JSON Schema in FILE (two-phase: tools run unconstrained, then the final answer is validated with at most one bounded repair turn; exits 79 as `schema_mismatch` on mismatch) |
| `--sandbox NAME` | with a PROMPT: `work-folder` or `off`, as `tongs chat --sandbox`; `work-folder` asked for by name where this machine cannot enforce it ends the run before its first request (exit 78) |
| `--shell-env NAME` | with a PROMPT: repeatable, as `tongs chat --shell-env` |
| `--effort WORD` | with a PROMPT: as `tongs chat --effort` |
| `--add-dir PATH` | with a PROMPT: repeatable, as `tongs chat --add-dir` |
| `--freeze GLOB` | with a PROMPT: repeatable, as `tongs chat --freeze`; unattended runs refuse matching writes/moves (`frozen: <path> is read-only in this run`) and detect/undo unapproved shell or tool changes (`frozen: the command changed <path>; it was put back`), continuing and counting both under `refusals: frozen N` (failed restoration ends the run with exit 82) |
| `--freeze-detect-only` | with a PROMPT: as `tongs chat --freeze-detect-only` |
| `-h, --help` | the help text |

### `tongs sessions`

`tongs sessions` and `tongs sessions list` are the same command. `tongs sessions export ID [--format WORD] [--head NAME]`
writes one session out instead: the path of one head of the session, read without its lock (so it works beside an open
chat), to standard output. `md` (or `markdown`, the default) is a Markdown document: a title, what the journal records,
then a section a path entry in order. `json` is one JSON object with sorted keys: the session, the head, the folder, the
turns, and the entries with their id, time in UTC, kind and what each holds. `atif` is the same path as one
[ATIF](https://github.com/harbor-framework/harbor/blob/main/rfcs/0001-trajectory-format.md) trajectory, version
`ATIF-v1.8`, the JSON a Harbor agent leaves as `agent/trajectory.json` (`docs/sessions.md` says what goes where; a path
with nothing that is a step is refused as `no_steps`). An image is its hash and its size, never its bytes.

| flag | what it does |
|---|---|
| `--state-dir DIR` | where the journals are kept |
| `--format WORD` | with `export`: `md` (or `markdown`) for a Markdown document, `json` for one JSON object, `atif` for an ATIF trajectory; default `md`; refused by name with the listing |
| `--head NAME` | with `export`: the head whose path is written, default the active head; a head the session does not have is refused by name with the ones it has |
| `-h, --help` | the help text |

### `tongs memory`

| flag | what it does |
|---|---|
| `--edit` | open the notes file of this folder in `$VISUAL` or `$EDITOR`, whichever is set first; nothing is printed |
| `--user` | with `--edit`: the notes file for every folder |
| `--work DIR` | the folder whose notes are shown; default the current directory |
| `--state-dir DIR` | where the notes files are kept (in `memory/` below it) |
| `-h, --help` | the help text |

### `tongs send`

| flag | what it does |
|---|---|
| `--to ID` | the session whose inbox gets the message, found in its journal; give this or `--inbox` |
| `--inbox FILE` | the inbox file itself; give this or `--to` |
| `--from NAME` | who the model is told the message is from; default `user` |
| `--state-dir DIR` | with `--to`: where the journals are kept |
| `-h, --help` | the help text |

### `tongs config`

| flag | what it does |
|---|---|
| `--config FILE` | the config file to read, or with `--init` to write |
| `--engine NAME` | show the settings of this engine instead of the file's `default` |
| `--init` | write a starter config file where the config goes, only if there is none |
| `--system` | print the system text a new session started here would send, to stdout and nothing else |
| `--no-tools` | with `--system`: the text of a session with no tools |
| `-h, --help` | the help text |

`tongs config get KEY`, `tongs config set KEY VALUE` and `tongs config unset KEY` read, write and remove one key of the file: see `docs/config.md`, "Changing a setting".
`tongs config trust` and `tongs config untrust`, run in a work folder, record your decision on that folder's `.tongs/config.json`: see `docs/config.md`, "A folder's config file".

### `tongs doctor`

| flag | what it does |
|---|---|
| `--endpoint URL` | the server's address; without it the endpoint of the engine `--engine` names, else `$TONGS_ENDPOINT`, else the file's default engine's |
| `--engine NAME` | an entry of `engines` in the config file; without it the file's `default`; with it `$TONGS_ENDPOINT` is not read |
| `--config FILE` | the config file to read |
| `--model NAME` | the model to ask about; default the one the server serves |
| `--key-env NAME` | the environment variable that holds the bearer key |
| `--state-dir DIR` | where `--save` keeps what it measured |
| `--json` | print one JSON object with the same facts instead of the rows |
| `--save` | keep what was measured (the reuse rule, the prompt rate) as this engine's facts, source probed, and the thinking budget the server declares at `/props`, source declared; without it nothing is written |
| `--hosted-cache` | where the reuse row failed because the repeat reused nothing of its short prompt (`no_reuse`) or its counts fit no rule (`no_rule_fits`), send further pairs of one longer prompt, each repeated exactly (at most 28 requests, under the same one-minute bound), to measure a hosted prompt cache's rule `granular:MIN:STEP` (nothing under MIN tokens, then whole steps of STEP); the `reuse` row says what came of it, and `--save` keeps a rule measured |
| `-h, --help` | the help text |

### `tongs server`

| flag | what it does |
|---|---|
| `--endpoint URL` | the server's address; without it the endpoint of the engine `--engine` names, else `$TONGS_ENDPOINT`, else the file's default engine's |
| `--engine NAME` | an entry of `engines` in the config file; without it the file's `default`; with it `$TONGS_ENDPOINT` is not read |
| `--config FILE` | the config file to read |
| `--key-env NAME` | the environment variable that holds the bearer key |
| `--json` | print one JSON object with the same facts instead of the rows |
| `--watch SECONDS` | reprint the reading every SECONDS seconds (1 or more) until interrupted (`ctrl+c` exits 130); with `--json` one object a reading |
| `-h, --help` | the help text |

### `tongs completions`

| flag | what it does |
|---|---|
| `-h, --help` | the help text |

`tongs completions bash`, `tongs completions zsh` and `tongs completions fish` print a completion script generated directly from the parser's command and flag tables.
