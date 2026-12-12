# Making tongs yours: settings, the config file and `/set`

A setting is a choice, not a task: which engine, how the chat looks, what it shows, how long a run may take. It has one
place in the config file, and where a flag or a variable exists for it, they win over the file in that order: **flag,
then environment variable, then config file, then the built-in default**. One rule resolves every setting, so a flag and a
key never disagree about which wins.

`tongs config` prints every setting with its value and where the value came from (`KEY` and `KEY_source`; `-` means
nothing set it and the built-in default holds). The file is JSON with whole-line `//` comments, and it is where
`tongs config --init` writes a starter. `tongs config get`, `set` and `unset` read and change one key of it, and in the
chat `/config` lists the settings and `/set` changes what the chat shows for that chat only.

## Making it yours

A file that changes how a run is bounded and what the chat shows:

```json
{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true }
  },
  "theme": "light",
  "max_turns": 40,
  "timeout": 900,
  "show": {
    // the end-of-turn line says how long the turn took and how fast the first token came, and no more
    "speed": ["first_token"],
    "meter": false,
    "splash": false
  }
}
```

## Every key

A key is **shown** when a running chat draws it differently from the next frame on, **read at start** when a running chat
keeps the value it began with, a **session** key when it changes what a session sends or does (read once, before its first
request), and **structured** when it holds several values and is edited in the file.

| key | what it is | kind |
|---|---|---|
| `default` | the engine used when `--engine` is not given | session |
| `engines.NAME.endpoint` | the server's address, as `--endpoint` | session |
| `engines.NAME.model` | the model to ask for, as `--model` | session |
| `engines.NAME.reuse` | the reuse rule, as `--reuse` | session |
| `engines.NAME.exclusive` | `true` when tongs is the server's only client, as `--exclusive` | session |
| `engines.NAME.key_env` | the name of the variable that holds the bearer key, as `--key-env` | session |
| `engines.NAME.context` | the server's context window in tokens | session |
| `engines.NAME.compact_at` | percent of `context` at which the chat compacts, or `"off"` | session |
| `engines.NAME.reasoning` | `send` or `drop`: whether the model's reasoning goes back to the server | session |
| `engines.NAME.vision` | `true` or `false`: whether the engine takes images | session |
| `engines.NAME.effort` | `off`, `low`, `medium`, `high`, `xhigh` or `max`: what this engine's requests ask for when `--effort` says none | session |
| `engines.NAME.effort_levels` | a list of `low`, `medium`, `high`, `xhigh` and `max`: the `reasoning_effort` values this server takes | session |
| `engines.NAME.effort_field` | `reasoning_effort`, `thinking`, `template_kwargs` or `reasoning_budget`: how this server takes an effort, declared and never guessed; with none, an engine whose kept facts say it takes a thinking budget (`tongs doctor --save` of a server whose `/props` declares `reasoning_budget` as `request`) is read as `reasoning_budget`, and a field written here always wins over the fact | session |
| `engines.NAME.effort_budgets` | with `reasoning_budget`: the tokens each level asks for, an object of `low`, `medium`, `high`, `xhigh` and `max` (a whole number or `-1` for no cap); the defaults are low 1024, medium 4096, high 16384, xhigh 32768, max -1 | session |
| `system` | `default`, `none` or the path of a text file: the system text of a new session | session |
| `memory` | `on` or `off`: whether a new session is told the notes earlier sessions saved | session |
| `sandbox` | `work-folder` or `off`: what holds a command the model runs | session |
| `max_turns` | the most model turns of `tongs run PROMPT` (the chat has no such bound) | session |
| `timeout` | the seconds `tongs run PROMPT` may take, counted from its first request | session |
| `theme` | `dark` or `light` | read at start |
| `reduced_motion` | `true` turns reduced motion on | read at start |
| `notify` | `bell`, `osc9` or `off`: how the chat calls you back to a window you left | read at start |
| `history` | `on` or `off`: whether the chat keeps the prompts you send | read at start |
| `effort` | `off`, `low`, `medium`, `high`, `xhigh` or `max`: the reasoning effort of an engine whose entry declares it takes it | session |
| `shell_env` | a list of variable names of tongs's own environment the shell and the MCP servers get besides the default ones | structured |
| `add_dirs` | a list of folders, `PATH` or `PATH:ro`, the file tools reach beside the work folder | structured |
| `show.speed` | `all`, `off` or a list of `decode`, `prompt` and `first_token` | shown |
| `show.meter` | `true` or `false`: the reuse meter row after a turn | shown |
| `show.thinking` | `true` or `false`: the rows of the model's reasoning | shown |
| `show.notes` | `true` or `false`: the dim rows that say what tongs told the model | shown |
| `show.splash` | `true` or `false`: the drawing that opens a chat | shown |
| `show.eyes` | `true` or `false`: Gleed's eyes at the left of the status rule | shown |
| `show.endpoint` | `true` or `false`: the line that says the engine is not on this machine | shown |
| `engines` | the named engines | structured |
| `mcpServers` | the named MCP servers | structured |
| `permissions` | the `allow` and `deny` rules | structured |
| `show` | the table of the `show.*` keys | structured |

What a session sends is recorded with the session already (its header holds the system text and the tools), so a session
reopened later is read as it was made. `max_turns` and `timeout` change no byte of any request: they bound the run, and
the run's result reports them. No `show` key changes a byte of a request either: they decide what is drawn, not what is
sent. `effort` changes a request only when it is set (the engine's entry declares how it is sent; with none set the
request is the one it always was), with one exception: an engine whose `effort_field` is `reasoning_budget` is asked for
`medium` when no flag, engine key or file key sets an effort, and tongs says so once (`thinking capped at 4096 tokens (effort medium); --effort max lifts it`; for an engine that takes a budget by its kept facts and not its entry the line says so: `(effort medium, as this engine's saved facts say it takes a budget)`). The tokens
are the table `low 1024, medium 4096, high 16384, xhigh 32768, max -1` (-1 is no cap), which `engines.NAME.effort_budgets` changes level by level. `shell_env` and `add_dirs` change what the shell is handed and which folders the file
tools reach: a session records the names and the folders, never a value.

## What is shown

`show` is a closed table: a key or a value it does not list is refused by name, with the keys and values it does. Every
key defaults to showing what has always been shown, so a file without `show` draws exactly what it did before it
existed.

| key | what it removes when it is off | what it never removes |
|---|---|---|
| `speed` | the parts of the speed figures after `done in` on the end-of-turn line and in the summary of `tongs run`: `off` leaves `done in 17s`; a list keeps the parts it names | the time itself; `/stats` and `--json` carry every figure whatever this says |
| `meter` | the reuse meter row after a turn | a turn whose reuse fell below the floor the engine promised is drawn as `missed` whatever this says, and the row that reads a move of the conversation |
| `thinking` | the rows of the model's reasoning, live and as `thought for 3s` | the answer; the elapsed time on the status rule keeps counting |
| `notes` | the dim `note:` rows that say what tongs told the model | the model is still told: a note is journaled whether it is drawn or not |
| `splash` | the drawing that opens a chat: it opens with the one-row header instead | the header |
| `eyes` | Gleed's eyes at the left of the status rule: the rule is drawn as a narrow terminal's is, its words from the first cell, at every width | the words, and the rule's own glow |
| `endpoint` | the line, at the start of a chat or `tongs run PROMPT` and after a move to another engine, that says the engine is not on this machine (`SECURITY.md` says how an address is told) | the engine is still sent the conversation; nothing is said for an engine on this machine either way |

No key hides a refusal, an error, an approval card, the warning that the sandbox is off, the wait before a retry, or the
outcome of a tool call. Those are not choices.

## Changing a setting

- **`tongs config get KEY`** prints the value in force alone on standard output, and on standard error what set it.
- **`tongs config set KEY VALUE`** writes the key in the config file, **`tongs config unset KEY`** removes it. The change
  is made in the text of the file: a comment, the order and the spacing of the rest stay exactly as they were, a key a
  comment line only mentions is not a key, and a file that does not exist yet is made. The file is checked again as the
  typed parser reads it before anything is written, and replaced by a rename of a finished file, so a refusal leaves the
  old file. A key that holds several values (`engines`, `mcpServers`, `permissions`, `shell_env`, `add_dirs`, `show` as a whole), a file whose top
  level is not one object and a file that is a symbolic link are refused by name.
- A VALUE is read as JSON when it is a boolean or a whole number and as text otherwise; `show.speed` takes words
  separated by commas (`decode,first_token`). `speed` is also `show.speed`, as the chat takes it.
- **`/config`** lists every setting with where its value came from. **`/set KEY VALUE`** changes one `show` key for this
  chat only: the screen takes it at once, the file is not written, and the next chat starts from the file. A key that is
  not a `show` key is refused by name with the reason (a session key changes what the session sends and is read once, so
  start a chat with its flag or write it with `tongs config set`).

## Flags and keys

Every flag of every command is either a key of the config file (a choice that lasts) or belongs to one command (a task,
or a choice that must be made each time). `none` says which, and why is in the program's table.

| flag | key |
|---|---|
| `--endpoint` | `engines.NAME.endpoint` |
| `--engine` | `default` |
| `--model` | `engines.NAME.model` |
| `--reuse` | `engines.NAME.reuse` |
| `--exclusive` | `engines.NAME.exclusive` |
| `--key-env` | `engines.NAME.key_env` |
| `--system` | `system` |
| `--theme` | `theme` |
| `--reduced-motion` | `reduced_motion` |
| `--sandbox` | `sandbox` |
| `--no-memory` | `memory` |
| `--max-turns` | `max_turns` |
| `--timeout` | `timeout` |
| `--shell-env` | `shell_env` |
| `--add-dir` | `add_dirs` |
| `--effort` | `effort` |
| `--config` | none |
| `--script` | none |
| `--prompt` | none |
| `--show` | none |
| `--events` | none |
| `--json` | none |
| `--json-deltas` | none |
| `--quiet` | none |
| `--session` | none |
| `--here` | none |
| `--continue` | none |
| `--new` | none |
| `--work` | none |
| `--state-dir` | none |
| `--mode` | none |
| `--allow-all` | none |
| `--no-tools` | none |
| `--no-mcp` | none |
| `--no-project-file` | none |
| `--edit` | none |
| `--user` | none |
| `--init` | none |
| `--save` | none |
| `--inbox` | none |
| `--outbox` | none |
| `--to` | none |
| `--from` | none |
