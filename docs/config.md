# Making tongs yours: settings, the config file and `/set`

A setting is a choice, not a task: which engine, how the chat looks, what it shows, how long a run may take. It has one
place in the config file, and where a flag or a variable exists for it, they win over the file in that order: **flag,
then environment variable, then config file, then the built-in default**. One rule resolves every setting, so a flag and a
key never disagree about which wins. A folder can hold a file of its own for nine of the keys, and it is over yours
and under a flag: [a folder's config file](#a-folders-config-file).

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
  "idle_timeout": 300,
  // before a turn ends, run the project's own checks for the files they name
  "stop_checks": [ { "name": "check", "command": "cargo check", "when": "**/*.rs" } ],
  "show": {
    // the end-of-turn line says how long the turn took and how long the first token took, and no more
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
| `engines.NAME.cache_release` | `off` (the default) or `end`: whether `tongs chat` asks the server to drop a session's cache when it leaves the session | read at start |
| `engines.NAME.effort` | `off`, `low`, `medium`, `high`, `xhigh` or `max`: what this engine's requests ask for when `--effort` says none | session |
| `engines.NAME.effort_levels` | a list of `low`, `medium`, `high`, `xhigh` and `max`: the `reasoning_effort` values this server takes | session |
| `engines.NAME.effort_field` | `reasoning_effort`, `thinking`, `template_kwargs` or `reasoning_budget`: how this server takes an effort, declared and never guessed; with none, an engine whose server declares at `/props` that it takes a thinking budget (`reasoning_budget` as `request`, read at each start), or whose kept facts say so (`tongs doctor --save` of such a server), is read as `reasoning_budget`, and a field written here always wins over the fact; where nothing says it, the first start asks the server once (`ask_budget`) and keeps the answer, and where that settles nothing no budget is sent and a start says so once | session |
| `engines.NAME.effort_budgets` | with `reasoning_budget` or `budget_field`: the tokens each level asks for, an object of `low`, `medium`, `high`, `xhigh` and `max` (a whole number or `-1` for no cap); the defaults are low 1024, medium 4096, high 16384, xhigh 32768, max -1 | session |
| `engines.NAME.budget_field` | the JSON request field name that carries a thinking budget on the wire (default `reasoning_budget`, e.g. `reasoning_budget_tokens` for Strata; a `.` nests it, so `reasoning.max_tokens` is sent as `"reasoning":{"max_tokens":N}`); accepted with `effort_field` `reasoning_budget` or omitted | session |
| `engines.NAME.extra_body` | an object of request fields this server reads and tongs does not write itself, added as they stand to every chat request sent to the engine (e.g. a router's `provider` pin); [extra request fields](#extra-request-fields) | session |
| `system` | `default`, `none` or the path of a text file: the system text of a new session | session |
| `language` | the language the model answers in, free text such as `Korean`, `한국어` or `Brazilian Portuguese` (one line, at most 40 characters): a new session's system text says to answer in it | session |
| `memory` | `on` or `off`: whether a new session is told the notes earlier sessions saved | session |
| `skills` | `on` or `off`: whether Agent Skills are discovered and offered to new sessions | session |
| `skills_off` | a list of skill names a new session is not offered | structured |
| `overview` | `on` or `off`: whether a new session with tools is shown the work folder's top level in its first note | session |
| `todo` | `on` or `off`: whether a new session with tools lists the `todo` tool, the model's checklist (`docs/chat.md`) | session |
| `todo_nudge` | `off` or `once`: whether a run the model ends with todo items left asks it once more | session |
| `sandbox` | `work-folder` or `off`: what holds a command the model runs | session |
| `max_turns` | the most model turns of `tongs run PROMPT` (the chat has no such bound) | session |
| `timeout` | the seconds `tongs run PROMPT` may take, counted from its first request | session |
| `idle_timeout` | the seconds a stream that began may say nothing before the request is sent again (default 300; `tongs run PROMPT` only) | session |
| `theme` | `dark`, `light`, or a curated scheme (`forge`, `tokyo-night`, `catppuccin`, `rose-pine`, `mono`, with optional `-dark` or `-light`) | read at start |
| `reduced_motion` | `true` turns reduced motion on | read at start |
| `notify` | `bell`, `osc9` or `off`: how the chat calls you back to a window you left | read at start |
| `keyboard_probe` | `off`, or the milliseconds the chat waits at start for the terminal's answer about the keyboard protocol, 1 to 10000 (`$TONGS_KEYBOARD_PROBE` wins) | read at start |
| `history` | `on` or `off`: whether the chat keeps the prompts you send | read at start |
| `effort` | `off`, `low`, `medium`, `high`, `xhigh` or `max`: the reasoning effort of an engine whose entry declares it takes it | session |
| `ask_budget` | `on` or `off`: whether a start that has no other word on whether its server takes a thinking budget may ask it once (`$TONGS_ASK_BUDGET` wins) | session |
| `shell_env` | a list of variable names of tongs's own environment the shell and the MCP servers get besides the default ones | structured |
| `add_dirs` | a list of folders, `PATH` or `PATH:ro`, the file tools reach beside the work folder | structured |
| `checks` | an object of file extensions to the command that parses files of that kind, which tongs runs on a file after a write or an edit (see below) | structured |
| `stop_checks` | a list of checks, each a command tongs runs before a model's turn ends when a file its glob names changed or a `shell` or MCP call ran (see below) | structured |
| `hooks` | lifecycle hooks run at eight session boundaries, or `"off"` (`docs/hooks.md`) | structured |
| `trusted_project_hooks` | per-folder SHA-256 trust decisions for repository hook files (`docs/hooks.md`) | structured |
| `trusted_folder_configs` | per-folder SHA-256 trust decisions for a folder's `.tongs/config.json` ([a folder's config file](#a-folders-config-file)) | structured |
| `show.speed` | `all`, `off` or a list of `decode`, `prompt` and `first_token` | shown |
| `show.meter` | `true` or `false`: the reuse meter row after every turn | hidden |
| `show.thinking` | `full`, `line` or `off` (`true` and `false` are `line` and `off`): how the model's reasoning is drawn | shown |
| `show.notes` | `true` or `false`: the dim rows that say what tongs told the model | shown |
| `show.splash` | `true` or `false`: the drawing that opens a chat | shown |
| `show.eyes` | `true` or `false`: Gleed's eyes at the left of the status rule | shown |
| `show.endpoint` | `true` or `false`: the line that says the engine is not on this machine | shown |
| `show.todo` | `true` or `false`: the todo checklist above the status rule, and the `todo from before` row | shown |
| `show.surfaces` | `true` or `false`: subtle background tints on truecolour terminals | shown |
| `show.title` | `true` or `false`: the terminal's window or tab title, `tongs · <session name>`, and the terminal's own title put back at exit | shown |
| `show.jobs` | `true` or `false`: a row above the status rule for each running background job; the rule's `N jobs` count stays | shown |
| `engines` | the named engines | structured |
| `mcpServers` | the named MCP servers | structured |
| `permissions` | the `allow` and `deny` rules and `frozen` globs | structured |
| `show` | the table of the `show.*` keys | structured |

What a session sends is recorded with the session already (its header holds the system text and the tools), so a session
reopened later is read as it was made. `max_turns` and `idle_timeout` change no byte of any request: they bound the run, and
the run's result reports `max_turns`. `timeout` bounds the run too, and the result reports it; when it is set the run also tells the model: a `deadline` note when the run starts and one when a quarter of
the time is left, and one line with the time left at the end of the last tool result of each turn, all appended after the messages before them (a run with no `timeout` sends what it always did). No `show` key changes a byte of a request either: they decide what is drawn, not what is
sent. `effort` changes a request only when it is set (the engine's entry declares how it is sent; with none set the
request is the one it always was), with one exception: an engine whose `effort_field` is `reasoning_budget` (or that sets `budget_field`) asks for
`medium` when no flag, engine key or file key sets an effort, and tongs says so once (`budget 4096 (medium, unconfirmed; --effort max lifts it)`; with `budget_field` set, the line names that field instead; for an engine that takes a budget by `/props` or its kept facts and not its entry, the line says whose word it rests on and never claims the server confirmed it). The tokens
are the table `low 1024, medium 4096, high 16384, xhigh 32768, max -1` (-1 is no cap), which `engines.NAME.effort_budgets` changes level by level. `shell_env` and `add_dirs` change what the shell is handed and which folders the file
tools reach: a session records the names and the folders, never a value.

## Reply language

A small local model drifts to English in a long session: the tool results, the errors and tongs's own notes are English,
and after a compaction the summary replaces most of what you wrote. `language` names the language the model answers in.

```sh
tongs config set language Korean      # for every chat and run from now on
tongs chat --language "Brazilian Portuguese"   # for this one (the flag wins)
tongs run --language 한국어 "fix the failing test"
```

The value is free text you write, one line of 1 to 40 characters with no control character (a line break, a tab, an
escape); white space around it is cut. A value that is empty, too long or holds a control character is refused by the
key or the flag before any request, and is never cut or replaced by another. tongs takes no language from `LANG` or the
locale: a wrong guess is worse than none.

With a language set, a new session's system text has this sentence in place of the built-in text's `Answer in the user's
language.`:

> Answer the user in Korean, whatever language the files, tool results and notes are in. Keep code, commands, file contents, identifiers and quoted output as they are.

- **Unset changes nothing.** With no `language` the system text, and so every request, is the bytes it always was.
- **Decided once.** The sentence is written into the session's header with the rest of the system text, so the prompt
  cache's prefix does not move, and a session opened again keeps the language it was made with even when the file or the
  flag says another now. A new chat takes what the settings say then, and `/new` in a running chat takes the language the chat
  started with.
- **Compaction** does not change it: the system text is outside the span a compaction summarizes, so the next request
  after one still carries the sentence. The instruction the summary is written under is not changed by the setting.
- **Your own system file.** With `system` a path, your file replaces the built-in text and is not edited; the sentence is
  added after it as a last line. A blank file is no text of its own (see `none`).
- **`system` `none`** is no text of its own, so there is nowhere to put a sentence: the language adds nothing, and says
  so. `tongs config` prints a `language_ignored` line, the chat's first screen says that the language is not sent, and
  `tongs run PROMPT` says it once on standard error as `language_ignored: Korean is not sent, because the system setting is
  none and the language is a sentence of the system text` (`--quiet` keeps it to itself). `--language` beside `--system none`
  on one command line is refused by name.
- **A session opened again** (`--session`, `-c`) keeps the language it was made with. `--language` given beside either is
  not used, and `tongs run PROMPT` says so once on standard error as `language_ignored: --language English is not used,
  because a session that is opened again keeps the language it was made with` (`--quiet` keeps it to itself).
- **Where it applies.** `tongs chat` and `tongs run PROMPT`. A `tongs run -p` run is a measurement whose request bytes are
  pinned, and a script writes its own `system` line: neither is told a language (`--language` is refused with them, and
  the file's `language` is not read).

The chat's first screen shows `reply language: Korean` for a new session, and `tongs config` lists `language` and
`language_source`. `tongs config --system` prints the system text with the sentence in it.

## Checks after a write

After a `write` or an `edit` succeeds, tongs reads the file once and appends what it is sure of to the tool's result, after
a line that starts `note: check `. Two readers do it, and neither blocks or undoes the edit.

- **The built-in scan** needs nothing on the machine. It counts brackets, strings and comments with the rules of the
  file's language (chosen by its extension: JavaScript, TypeScript, JSON, CSS, C, C++, Java, Go, Rust, Python, shell, and
  HTML, whose `<script>` and `<style>` bodies are read as their own language) and says only an opener that is never closed,
  a closer with no opener, or a string or comment that runs to the end of the file. A kind it does not know, or a construct
  it cannot be sure of, is silent.
- **A parser**, when its program is on this machine: `node --check` for `.js`, `.mjs`, `.cjs` and the scripts of `.html`
  (the line numbers are the page's), a Python `compile` for `.py`, `sh -n` for `.sh`, `bash -n` for `.bash`, and tongs's own
  JSON reader for `.json`. A parser that ran replaces the scan's verdict for that file. The parser is only started, never
  installed: a program that is not found is skipped, once for the session, and the scan speaks. It runs in the shell's
  sandbox with the shell's environment, for two seconds at most, and its output is read, never pasted.

## Stop checks

Before tongs accepts the end of a model's turn it checks the work (the stop check, experimental in 0.1.0: its default may change; `docs/design.md`, §7.10). Each check of `stop_checks` whose `when` glob names a file
the session wrote or edited since the last check, and every check after a `shell` or MCP call ran since the last
check (what such a call changed is not known), runs its command, once, before the turn ends:

```json
{ "stop_checks": [ { "name": "check", "command": "cargo check", "when": "**/*.rs" }, { "name": "test", "command": "cargo test", "when": "**/*.rs", "timeout": 300 } ] }
```

- **How it runs.** As a `shell` call of the model's does: `sh -c` in the work folder, in the sandbox, with the shell's
  environment (never your whole one), for `timeout` seconds (120 unless written; 600 at most, the limit of a `shell`
  call). It runs only where a `shell` call would run without asking: in mode `all`, under an allow rule such as
  `shell(cargo check)`, or under an "always" you answered to a `shell` call with the very same command. In `ask` and
  `edits` a row no rule allows is not run: the turn ends with `not checked: check: …` and the ways to allow it, said
  once and not again while the reason is the same, and you are asked nothing. A deny rule or plan mode holds it the same way.
- **What it says.** Exit 0 ends the turn with the row `✓ stop check check (cargo check)  12.3 s` in the chat (`checked: check (cargo check) exited 0 in 12.3 s` in `tongs run`). Any other exit, a signal
  or the timeout is a finding: it goes back to the model as a note with the end of the command's output (the last 8 KiB;
  a longer output is cut and the cut is said), at most twice in your turn, and then the turn ends with a red row, `✗ stop check check (cargo check)  exit 101  3.2 s` (`failing: …` in `tongs run`). The
  pages and the checks share those two returns. `tongs config` lists each check as `stop_checks
  NAME=COMMAND after WHEN; TIMEOUT s`.
- **What it costs.** A check runs at the end of a turn in which a file it names changed, and again after each return,
  so the most a turn waits is three times the sum of the timeouts of the checks that were due, and once more for each time that
  tongs then sends the model on for a job that still runs, an open todo or a `stop` hook. `tongs run --timeout` and
  a signal end a running check with the run. Keep the checks incremental.
- **What makes it due.** A check is due when a file its `when` glob names was written or edited since the last
  check, or when a `shell` command or an MCP call of the model ran: what such a call wrote is not known, so then every
  check is due, whatever its glob (a call that was refused, cancelled or not run does not count, and a turn of reads
  alone runs nothing). The person named these commands, so one run a working turn is what they asked for; the known
  cost is that after a shell call every named check runs.
- **It is your rule.** The command runs files the model wrote (tests, build scripts) each time the model edits a file
  the glob names: name a check only with a command you would let the model run, and allow it by a rule that names that
  command (`SECURITY.md`).

The `checks` key adds a row or takes one away. A member is an extension (letters and digits, no dot) and the command that
parses files of it; tongs adds the file's path after the command's last word and reads the output for a `path:LINE:
message` line. An empty array takes the built-in row away, so the scan alone reads that kind:

```json
{ "checks": { "lua": ["luac", "-p"], "sh": [] } }
```

The block holds at most five findings, each as `path:line: message` and the line's text, in about 600 bytes. A check
reports what is new against the file's last check in the session, and how many are still open; the same findings after
three checks in a row add a line, `same findings remain since N edits`. A clean scan adds nothing; a parser's pass adds one
line (`passed`), and so does a fix (`no findings now; N were open`). The check is recorded with the call in the journal (the
`check` field of the tool's line). `tongs config` lists the rows the file adds as `checks`.

## What is shown

`show` is a closed table: a key or a value it does not list is refused by name, with the keys and values it does. Every
key defaults to showing what has always been shown, so a file without `show` draws what it did before it existed, with
two changes. Since 0.1.8 the reuse meter row is hidden (`show.meter` `false`). Since 0.1.1 the model's reasoning is drawn whole by default (`show.thinking` `full`; `line` is the one row a
thought that was always shown, `true` in an older file).

| key | what it removes when it is off | what it never removes |
|---|---|---|
| `speed` | the parts of the speed figures after `done in` on the end-of-turn line and in the summary of `tongs run`: `off` leaves `done in 17s`; a list keeps the parts it names, and the chat's line has the first token's time only where a list names it | the time itself; `/stats` and `--json` carry every figure whatever this says |
| `meter` | the reuse meter row after a turn; off is the default | the share kept, on the status line; a turn whose reuse fell below the floor the engine promised is drawn as `missed` whatever this says, and the row that reads a move of the conversation |
| `thinking` | the model's reasoning: `full` (the default) draws its text as it arrives, in dim rows under a head row (`· thinking 12s`), and folds it to one summary row (`· thought for 3s`) when it ends, `ctrl+e` keeping every row in the scrollback; `line` is one row a thought; `off` none | the answer; the elapsed time on the status rule keeps counting; the whole of every thought is in `/inspect` |
| `notes` | the dim `note:` rows that say what tongs told the model (the place it works in has no row: it is in `/inspect`) | the model is still told: a note is journaled whether it is drawn or not |
| `splash` | the drawing that opens a chat: it opens with the one-row header instead | the header |
| `eyes` | Gleed's eyes at the left of the status rule: the rule is drawn as a narrow terminal's is, its words from the first cell, at every width | the words, and the rule's own glow |
| `endpoint` | the line, at the start of a chat or `tongs run PROMPT` and after a move to another engine, that says the engine is not on this machine (`SECURITY.md` says how an address is told) | the engine is still sent the conversation; nothing is said for an engine on this machine either way |
| `surfaces` | subtle adaptive background tints on truecolour terminals (code blocks, diffs, selected rows and badges): leaves every background transparent | foreground roles, syntax hues, diff marks and selection indicators |
| `todo` | the todo checklist above the status rule while a run works on the list, and the `todo from before` row when a run starts with a list left (`docs/chat.md`) | the todo rows the transcript keeps: a call's `✓ todo 1/4 done · doing: …`, what `/todo` lists, and the row a run's end writes (`todo: 2 left`, `todo: stopped at "…" · 2 left`) |

No key hides a refusal, an error, an approval card, the warning that the sandbox is off, the wait before a retry, or the
outcome of a tool call. Those are not choices.

## Changing a setting

- **`tongs config get KEY`** prints the value in force alone on standard output, and on standard error what set it.
- **`tongs config set KEY VALUE`** writes the key in the config file, **`tongs config unset KEY`** removes it. This works
  for top-level keys, `show.*` keys and every documented key of an engine (`engines.NAME.KEY`, such as
  `engines.glm.context`, `engines.glm.compact_at`, `engines.glm.effort`, `engines.glm.model`, `engines.glm.effort_field`,
  `engines.glm.effort_levels` and `engines.glm.effort_budgets`, as well as one budget level at
  `engines.NAME.effort_budgets.LEVEL`). The change is made in the text of the file: a comment, the order and the spacing
  of the rest stay exactly as they were, a key a comment line only mentions is not a key, and a file that does not exist
  yet is made. The file is checked again as the typed parser reads it before anything is written, and replaced by a
  rename of a finished file, so a refusal leaves the old file. Two that write at the same time, two
  `tongs config set` or a chat that keeps a trust decision, take turns, and each keeps what the other wrote; one that waits over 5 s, or cannot lock the file it writes first, is refused as `config_edit_blocked` with that file's name. A key that holds several values (`engines` or
  `engines.NAME` as a whole, `mcpServers`, `permissions`, `shell_env`, `add_dirs`, `checks`, `stop_checks`, `hooks`, `trusted_project_hooks`, `trusted_folder_configs`, `show` as a
  whole), an unknown key (whose refusal names the closest valid keys), a file whose top level is not one object and a
  file that is a symbolic link are refused by name.
- A VALUE is read as JSON when it is a boolean or a whole number and as text otherwise; `show.speed` and
  `engines.NAME.effort_levels` take words separated by commas (`decode,first_token`, `low,high`), and
  `engines.NAME.effort_budgets` takes comma-separated `level=tokens` pairs (`low=2048,max=-1`) or a JSON object. `speed`
  is also `show.speed`, as the chat takes it.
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
| `--language` | `language` |
| `--theme` | `theme` |
| `--reduced-motion` | `reduced_motion` |
| `--sandbox` | `sandbox` |
| `--no-memory` | `memory` |
| `--no-skills` | `skills` |
| `--no-hooks` | `hooks` |
| `--trust-project-hooks` | none |
| `--trust-folder-config` | none |
| `--max-turns` | `max_turns` |
| `--timeout` | `timeout` |
| `--idle-timeout` | `idle_timeout` |
| `--shell-env` | `shell_env` |
| `--add-dir` | `add_dirs` |
| `--freeze` | `permissions.frozen` |
| `--freeze-detect-only` | none |
| `--effort` | `effort` |
| `--config` | none |
| `--script` | none |
| `--prompt` | none |
| `--show` | none |
| `--events` | none |
| `--json` | none |
| `--json-deltas` | none |
| `--quiet` | none |
| `--output-schema` | none |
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
| `--hosted-cache` | none |
| `--inbox` | none |
| `--outbox` | none |
| `--to` | none |
| `--from` | none |
| `--format` | none |
| `--head` | none |

## A folder's config file

Your config file is yours, for every folder. A folder can also hold one, `.tongs/config.json` in the work folder (the
one `--work` names, or the folder tongs was started in), for what should hold for everybody who works there: it is a
file to commit. It has the same form as yours, and `tongs chat`, `tongs run` and `tongs config` read it.

```json
{
  // this repository's skills cover the browser, so the starter skill is off here
  "skills_off": ["browser-check"],
  "language": "en",
  "max_turns": 60
}
```

**Order: flag, then environment variable, then the folder's file, then your file, then the built-in default.**
`skills_off` adds up: a skill either file names is off. The three bounds (`max_turns`, `timeout`, `idle_timeout`)
take the lower of the two files when both set one: a bound in your file is a ceiling the folder's file tightens and
never raises.

**At once it sets eleven keys**: `effort`, `idle_timeout`, `language`, `max_turns`, `overview`, `skills_off`,
`timeout`, `todo`, `todo_nudge`, and in `permissions` its `deny` rules and `frozen` globs, which add to yours (its
globs go before yours, and a `!` glob, which would thaw a path, is left out and named). Each of these runs no command
and opens nothing, and the rules and globs only narrow a session: a repository you cloned cannot,
through them, start a program, reach another server, widen what a session may touch or turn the sandbox off. What they
can do is get in the way (a deny rule can refuse a tool you use) and cost time and tokens: raise `effort`, and raise a bound your file does not set above the built-in default
(set the bound in your file to cap it). `language` is up to 40 characters that go into the system text, as a folder's
`AGENTS.md` does. An `effort` the engine does not declare is left out without a row, as it is from your file.

**Once you trust it, it sets seven more**: `checks`, `stop_checks`, `mcpServers`, `permissions.allow`, `add_dirs`,
`shell_env` and `sandbox`. These run a command or widen a session, so they wait until you have read the file and
said yes to its exact content:

```
$ cd the-repository
$ tongs config trust
  {
    "stop_checks": [ { "name": "test", "command": "cargo test", "when": "**/*.rs" } ]
  }
trusted /…/the-repository/.tongs/config.json at sha256 4f1c…: stop_checks now apply in this folder; a change to the file needs `tongs config trust` again
recorded under trusted_folder_configs in ~/.config/tongs/config.json
```

`tongs config trust` prints the whole file, as it is, before it records the digest in your file, under `trusted_folder_configs`
keyed by the folder's canonical path; `tongs config untrust` records it declined. `--trust-folder-config SHA256`
trusts the file for one chat or run without recording anything, as `--trust-project-hooks` does for hooks. A change to
the file changes its digest, and the seven keys wait again. When trusted, they join yours: checks for an extension and
the `sandbox` level are the folder's over yours (a flag still wins), stop checks, MCP servers, allow rules, added
folders and variables add to yours, and a stop check or an MCP server with the name of one of yours is not applied.

Every other key stays in your file: engines, the look, notifications, memory, hooks. That holds after trust too: an
engine's `extra_body` adds fields to every request and can change which server a prompt is routed to, and a folder's
file names no engine, so it sets none of them; `engines` in a folder's file is one of the keys the start names as not
applied. Hooks have a file of their own
in a folder, `.tongs/hooks.json`, with the same kind of trust step ([hooks.md](hooks.md)).

**What the start says.** Nothing stops a session: a file somebody else wrote does not decide whether tongs starts.
Each case is one row instead:

- a key the folder's file does not set: `config: PATH — not applied: KEY, KEY (…)`, and its value is not read;
- keys that wait for trust: `config: PATH holds checks, mcpServers, not applied: it is not trusted — …`, with the
  commands that trust it (or `it changed since you trusted it`, or `you declined it`);
- a stop check or an MCP server whose name one of yours has: `config: PATH — not applied: mcpServers.NAME (…)`;
- a file that is not JSON, holds a value a key cannot take, is a link, a folder or a device and not a regular file,
  or is over 256 KiB: `config: PATH was not read — …`, and none of it applies; such a path is never opened.

`tongs run --quiet` prints no start row, these included. `tongs config` prints the file as `folder_config` (`absent`
when there is none) and its trust as `folder_trust`, and the `_source` of a value it set reads
`.tongs/config.json:KEY`.

## The config file

`tongs` reads one JSON file, so a server you use every day is a name and not four flags. A line that starts with `//` is
a comment (the starter file explains its keys that way; no other form of comment is read). No file means the flags and
`$TONGS_ENDPOINT` are all there is, as before.

```
{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true },
    "hosted": { "endpoint": "https://api.example.com/v1", "model": "MODEL-NAME", "key_env": "EXAMPLE_API_KEY" }
  },
  "mcpServers": {
    "files": { "command": "some-mcp-server", "args": ["--root", "."], "env": { "LOG_LEVEL": "warn" } }
  },
  "theme": "dark",
  "reduced_motion": false,
  "notify": "bell"
}
```

```
$ tongs config --init              # writes a starter file with comments where none exists, never over one that is there
$ tongs chat                       # the default engine
$ tongs chat --engine hosted       # another one
$ tongs run --engine hosted --script s.txt --model other   # a flag beats the engine's field
$ tongs config --engine hosted     # what that resolves to, as `key value` lines, secrets left out
```

- **Where it is.** `--config FILE`, then `$TONGS_CONFIG`, then `$XDG_CONFIG_HOME/tongs/config.json`, then
  `$HOME/.config/tongs/config.json` (on macOS too). A file named by `--config` or `$TONGS_CONFIG` must exist; a missing
  file at the platform's place is simply no config. The first two are taken as typed, so a relative path is read
  against the folder tongs was started in (not `--work`). `tongs config` prints the place as `config_path`.
- **What wins.** A flag wins over the chosen engine's field. `--engine` names the engine; with none, `default` applies,
  unless the server's address was given by hand with `--endpoint` or `$TONGS_ENDPOINT`: then no engine is chosen, so
  the default engine's model and key never ride along to an address it did not name. With `--engine NAME`,
  `$TONGS_ENDPOINT` is not read at all: the engine's key goes to the engine's own address, or to one you typed as
  `--endpoint`, never to one that was only exported. `tongs config` prints `tongs_endpoint ignored (an engine is
  named)` when that happens. Another variable is `$TONGS_REDUCED_MOTION`: `1`, `true`, `on` or `yes` turns
  reduced motion on, `0`, `false`, `off` or `no` turns it off (any case), empty is as unset, and any other value is
  refused by name (exit code 78). The flag wins over it and it wins over the file, whichever engine is named;
  `tongs config` shows what set it as `reduced_motion_source`. `$TONGS_ASK_BUDGET`
  takes the same words as `$TONGS_REDUCED_MOTION` (any other value is refused by name, exit code 78), wins over the file's
  `ask_budget` and is shown as `ask_budget_source`: off makes a start send no request to find out whether its server takes a
  thinking budget. `$TONGS_KEYBOARD_PROBE` is `off` or a whole number of milliseconds from 1 to 10000 (empty is as unset,
  any other value is refused by name, exit code 78), wins over the file's `keyboard_probe` and is shown as
  `keyboard_probe_source`.
- **The keys are checked strictly.** `page_check`, `browser` and `browser_gpu` were keys up to 0.1.4 and are refused by
  name with what replaced them (the `browser-check` skill, `docs/model-context.md`). An unknown key, a wrong type, a
  repeated key or invalid JSON is refused by its key
  path (or line and column) with exit code 78, before the server is asked. The file's shape is checked then, and its
  values when a command uses them.

### Keys of the file

| key | what it is |
|---|---|
| `default` | the engine used when `--engine` is not given: a name under `engines` |
| `engines` | named engines, each with the keys of an engine below |
| `mcpServers` | named MCP servers, each with the keys of an MCP server below (`tongs chat` and `tongs run PROMPT`) |
| `permissions` | the `allow`, `deny` and `frozen` lists (`tongs chat` and `tongs run PROMPT`) |
| `system` | `default`, `none` or the path of a text file: the system text of a new session of `tongs chat` and `tongs run` (`--system` wins) |
| `language` | the language the model answers in, free text of one line and 1 to 40 characters with no control character (white space around it is cut): `Korean`, `한국어`, `Brazilian Portuguese` (`tongs chat` and `tongs run PROMPT`; `--language` wins). See "Reply language" below |
| `theme` | `dark`, `light`, or a curated scheme (`forge`, `tokyo-night`, `catppuccin`, `rose-pine`, `mono`, with optional `-dark` or `-light`), for `tongs chat` |
| `reduced_motion` | `true` turns `--reduced-motion` on, for `tongs chat` |
| `sandbox` | `work-folder` or `off`: whether a command the model runs may write only in the work folder and a temp folder (`tongs chat` and `tongs run PROMPT`; `--sandbox` wins) |
| `shell_env` | a list of variable names of tongs's own environment the shell and the MCP servers get besides the default ones (`tongs chat` and `tongs run PROMPT`; `--shell-env` names add to it) |
| `add_dirs` | a list of folders, `PATH` or `PATH:ro`, the file tools reach beside the work folder (`tongs chat` and `tongs run PROMPT`; `--add-dir` adds to it) |
| `checks` | an object of file extensions to the command that parses files of that kind: `{"lua": ["luac", "-p"], "sh": []}`; a row replaces the built-in row of its extension and an empty array takes it away (`tongs chat` and `tongs run PROMPT`) |
| `stop_checks` | (experimental in 0.1.0: its default may change) a list of the checks tongs runs before a model's turn ends, each with the keys of a stop check below: when a file the row's `when` glob names is written or edited, or a `shell` or MCP call ran, the row's command runs with `sh -c` in the work folder, under the sandbox, the environment and the permission of a `shell` call (`tongs chat` and `tongs run PROMPT`) |
| `hooks` | lifecycle hooks run at eight session boundaries, with the keys of hooks below, or `"off"` (`tongs chat` and `tongs run PROMPT`; `--no-hooks` wins; `docs/hooks.md`) |
| `trusted_project_hooks` | an object mapping canonical work folder paths to `{"sha256": "<64-hex>", "trusted": true|false}`: remembers per-folder SHA-256 trust decisions for repository hook files (`.tongs/hooks.json` or compatible read-only files), written by the startup prompt and `/hooks trust` / `/hooks untrust`; any change to a hooks file asks again (`docs/hooks.md`) |
| `trusted_folder_configs` | an object mapping canonical work folder paths to `{"sha256": "<64-hex>", "trusted": true|false}`: your trust decision for that folder's `.tongs/config.json`, written by `tongs config trust` and `tongs config untrust`; the keys of that file that wait for trust apply only while the file's SHA-256 is the trusted one |
| `effort` | `off`, `low`, `medium`, `high`, `xhigh` or `max`: the reasoning effort of an engine whose entry declares it takes it (`effort_field`, `effort_levels`); an engine's own `effort` wins, `--effort` wins over both |
| `ask_budget` | `on` (the default) or `off`: whether a start of `tongs chat` or `tongs run PROMPT` whose engine's entry declares no `effort_field`, whose server declares no thinking budget at `/props` and for whose engine no fact is kept may send the one request that asks the server whether it refuses `reasoning_budget` (sent again only while the server is busy and where an `--effort` or the entry's `effort` rests on the answer, `docs/servers.md`); `$TONGS_ASK_BUDGET` wins; no flag (`tongs run -p`, `--script` and `tongs config` never ask) |
| `notify` | `bell` (the default), `osc9` or `off`: how the chat calls you back to a window you left |
| `keyboard_probe` | `off`, or a whole number of milliseconds from 1 to 10000 (1000 when the file says nothing): how long `tongs chat` waits at start for the terminal's answer about the keyboard protocol (`$TONGS_KEYBOARD_PROBE` wins) |
| `history` | `on` (the default) or `off`: whether the chat keeps the prompts you send |
| `memory` | `on` (the default) or `off`: whether a new session is told the notes earlier sessions saved and the model can save and remove notes (`tongs chat` and `tongs run PROMPT`; `--no-memory` wins) |
| `skills` | `on` (the default) or `off`: whether Agent Skills are discovered from project and user skill folders, listed in `# Skills` and loaded through the `skill` tool (`tongs chat` and `tongs run PROMPT`; `--no-skills` wins) |
| `skills_off` | a list of skill names, each 1 to 64 of the lowercase letters, the digits and `-`: the Agent Skills a new session is not offered, whichever folder holds them; `tongs config --init` does not write a starter skill named here (`docs/model-context.md`, "Agent Skills") |
| `overview` | `on` (the default) or `off`: whether the first context note of a new session with tools shows the work folder's top level (`tongs chat` and `tongs run PROMPT`; no flag) |
| `todo` | `on` (the default) or `off`: whether a new session with tools lists the `todo` tool, the model's checklist (`docs/chat.md`); `off` leaves its definition out of every request, so the bytes are those of a session without it, and the chat draws no part of the list (`tongs chat` and `tongs run PROMPT`; no flag; a session lists the tools it was made with) |
| `todo_nudge` | `off` (the default) or `once`: whether a run the model ends with no tool call while todo items are left is asked once more to go on or to say why the task stops; never twice in a run. Off until the nudge is measured (`tongs chat` and `tongs run PROMPT`; no flag) |
| `max_turns` | a whole number of 1 or more: the most model turns of `tongs run PROMPT` (`--max-turns` wins); the chat has no such bound |
| `timeout` | a whole number of seconds, 1 or more: how long `tongs run PROMPT` may take from its first request (`--timeout` wins) |
| `idle_timeout` | a whole number of seconds, 1 or more: how long a stream that began may say nothing between two pieces before tongs stops the request and sends it again under the retry rule, with a `waiting` row (`--idle-timeout` wins); read by `tongs run PROMPT` only: the chat, `-p` and `--script` stop a silent stream at the default, 300 s. The wait before the first piece is not under it. A server that stays silent ends the run after the five retries (exit 75) |
| `show` | what the chat and the summary of `tongs run PROMPT` show, with the keys below; every key is optional |

### Keys of show

| key | what it is |
|---|---|
| `speed` | `all` (the default), `off`, or a list of `decode`, `prompt` and `first_token`: which parts of the speed figures stand after `done in` on the end-of-turn line and in the summary of `tongs run` (the chat's line has the first token's time only where a list names it); `/stats` and `--json` always carry every figure |
| `meter` | `true` or `false` (the default): the reuse meter row after every turn; the status line has the share kept either way, and a turn whose reuse fell below the floor is drawn whatever this says |
| `thinking` | `full` (the default), `line` or `off` (`true` and `false` in a file written before `full` existed are `line` and `off`): the model's reasoning, whole while it is thought and one summary row (`thought for 3s`) in the scrollback after, all its rows if `ctrl+e` opened them; one row a thought; or none. `/thinking` moves to the next for this chat only |
| `notes` | `true` (the default) or `false`: the dim rows that say what tongs told the model |
| `splash` | `true` (the default) or `false`: the drawing that opens a chat; `false` opens it with the one-row header |
| `eyes` | `true` (the default) or `false`: Gleed's eyes at the left of the status rule; `false` draws the rule as a narrow terminal has it, the words from its first cell |
| `endpoint` | `true` (the default) or `false`: the line, once at the start and after a move to another engine, that says the engine is not on this machine and gets the whole conversation and every file the model reads; never said for an engine on this machine |
| `surfaces` | `true` (the default) or `false`: subtle background tints for code blocks, diffs, selected rows and badges on truecolour terminals; `false` leaves every background transparent |
| `title` | `true` (the default) or `false`: the terminal's window or tab title, which names the chat and the session, marks a run that works or waits for you, and is put back at exit; `false` writes nothing to it |
| `jobs` | `true` (the default) or `false`: a row above the status rule for each running background job, with its number, command, time and last line of output; the rule's `N jobs` count stays whatever this says |
| `todo` | `true` (the default) or `false`: the todo checklist above the status rule while a run works on the list, and the `todo from before` row when a run starts with a list left; the todo rows the transcript keeps are drawn whatever it says |

No `show` key hides a refusal, an error, an approval, the warning that the sandbox is off, or the wait before a retry.

### Keys of an engine

| key | what it is |
|---|---|
| `endpoint` | the server's address, as `--endpoint` |
| `model` | the model to ask for, as `--model` |
| `reuse` | the reuse rule, as `--reuse` |
| `exclusive` | `true` when tongs is the server's only client, as `--exclusive` |
| `key_env` | the name of the variable that holds the bearer key, as `--key-env`; never the key |
| `context` | the server's context window in tokens (1 to 1000000000), for `tongs chat` and `tongs run PROMPT` |
| `compact_at` | percent of `context` (1 to 99) or `"off"`: when the chat compacts by itself, a run compacts its own tool loop, and a `tongs run PROMPT` after its answer; 75 if absent |
| `reasoning` | `send` (the default) or `drop`: whether the model's reasoning text goes back to the server, for sessions started on this engine |
| `effort_levels` | a list of `low`, `medium`, `high`, `xhigh` and `max`: the `reasoning_effort` values this server is known to take (only you can say); with none listed `--effort` is refused by name |
| `effort` | `off` or one of those levels: what this engine's requests ask for when `--effort` says none; wins over the file's `effort`, and must be a value the engine declares it takes |
| `effort_field` | `reasoning_effort`, `thinking`, `template_kwargs` or `reasoning_budget`: how this server takes an effort, declared and never guessed from the address; `reasoning_effort` sends that request field for each level in `effort_levels`, `thinking` sends `"thinking":{"type":"disabled"}` for `off`, `template_kwargs` writes `{"enable_thinking":false}` as the session's render settings for `off`, in its first header, so only a session's start can ask for it, and `reasoning_budget` sends `"reasoning_budget":N`, a cap on the thinking in tokens, for every level (`effort_levels` is not read: the number is the level's) and writes the same render settings for `off`; with none declared `--effort` is refused by name (with why nothing says the server takes a budget, and the way out), unless the connected server declares at `/props` that it takes a thinking budget (`reasoning_budget` as `request`), the kept facts of the connected engine say it does (`tongs doctor --save`, or the one request a start made, see `ask_budget`), or that request was just answered without a refusal, which then reads as `reasoning_budget`; an entry that declares a field keeps it |
| `effort_budgets` | for `effort_field` `reasoning_budget` (or when `budget_field` is set): an object that gives a level its own tokens, a whole number from 0 up or `-1` for no cap (`low`, `medium`, `high`, `xhigh`, `max`; the defaults are low 1024, medium 4096, high 16384, xhigh 32768, max -1); the whole table must rise with the level, and `-1` is allowed only on the last |
| `budget_field` | the JSON request field name that carries a thinking budget on the wire (names of ASCII letters, digits, `_` or `-`, 1 to 64 characters in all, the first not a reserved request key; `reasoning_budget` by default): set per engine for a server that reads another name (for example `"budget_field": "reasoning_budget_tokens"` for Strata). A `.` between two names puts the budget inside an object, one object a `.`: `"budget_field": "reasoning.max_tokens"` sends `"reasoning":{"max_tokens":N}`, the form OpenRouter documents. Accepted when `effort_field` is `reasoning_budget` or omitted (omitted reads as taking a thinking budget under this field), and refused by name when `effort_field` names another mechanism |
| `extra_body` | an object of request fields this server reads and tongs does not write itself, added as they stand to the top level of every chat request sent to this engine, in the same bytes each time and recorded in the journal; a name tongs writes itself, or the one `budget_field` is written in, is refused by name; at most 4096 bytes; [extra request fields](#extra-request-fields) |
| `vision` | `true` or `false`: whether the engine takes images; `false` is final, `true` is believed unless the server declares it takes none (`/props` `modalities.vision`), and with none written the server's declaration decides |
| `cache_release` | `off` (the default) or `end`: with `end`, `tongs chat` asks the server to drop what it keeps of a session (its prompt-cache states and its slot) when the chat leaves the session: on quit, on `/new` and on opening another session; only a server whose `/props` declares `cache_release` is asked; [cache release](servers.md#cache-release) |

### Extra request fields

Some servers read a request field that is not part of the chat protocol and that tongs has no key for: a router that
picks one of several providers for each request reads which ones it may pick. `extra_body` in an engine's entry is an
object of such fields, and tongs adds each of them, as it stands, to the top level of every chat request it sends to that
engine:

```json
{
  "engines": {
    "router": {
      "endpoint": "https://router.example.com/api/v1",
      "model": "MODEL-NAME",
      "key_env": "ROUTER_API_KEY",
      "extra_body": { "provider": { "only": ["PROVIDER-NAME"], "allow_fallbacks": false } }
    }
  }
}
```

- **Why a pin matters to tongs.** A server reuses the prompt it has read only where the next request reaches the same
  cache. A router that sends each request to another provider gives every request a cold one, and each request reads the
  whole conversation again. `docs/servers.md`, "A router in front of several providers", has the numbers of one such
  route.
- **Which requests.** Every one that goes to the engine: the turns of `tongs chat` and `tongs run` (a script too), a
  compaction's summary, the one request a start may make about a thinking budget (`ask_budget`), and the requests of
  `tongs doctor`, which names the fields under its header (``every request also carries `provider` (the entry's `extra_body`)``; `--json` has
  them whole as `extra_body`), so that its `cached` and `reuse` rows measure the route a session uses. An engine named by `--endpoint` alone has no entry and so none.
- **Where in the request, and the bytes.** After the fields tongs writes (`model`, `max_tokens`, `temperature`,
  `tool_choice`, `parallel_tool_calls`, the effort or budget field) and before `stream`, in the order of their names,
  each object inside with its keys in order too, with no space: the same bytes in every request, whatever order the file
  has them in. An entry without `extra_body` sends the bytes it sent before the key existed, and no message moves either
  way, so the key is no change to the prefix (`tests/golden/extra_body` is the M0 script's requests with a pin, each one
  the golden of `tests/golden/m0` with that one field added).
- **What it may not name.** A field tongs writes itself is refused when the file is read, by its name: `model`,
  `messages`, `tools`, `stream`, `stream_options`, `max_tokens`, `temperature`, `tool_choice`, `parallel_tool_calls`,
  `reasoning_effort`, `thinking`, `reasoning_budget` and `chat_template_kwargs`. So is the field the entry's
  `budget_field` is written in (`reasoning`, for `reasoning.max_tokens`): a request has one field of a name. `extra_body`
  adds and never replaces; the entry's other keys and the flags say those. A name is 1 to 64 ASCII letters, digits, `_`
  or `-`, a value is any JSON, and the whole object is at most 4096 bytes. Every other name passes through as written,
  and tongs does not know what it means to the server: `max_completion_tokens`, `n`, `stop`, `seed`, `response_format`
  and the like are sent, and one of them may say again, or against, what tongs sends (`max_completion_tokens` beside
  tongs's `max_tokens`; an `n` over 1, of which tongs reads one answer). What the server does with the two is yours to
  check.
- **The journal.** Each request's entry records the fields with the rest of what the request asked for
  (`request.fields.extra`), and `tongs sessions export ID --format json` and `--format atif` have them with each answer
  (`extra_body`, in ATIF the step's `extra.extra_body`), so a session says what was sent. Write no key or other
  secret here: it would be in every journal and in `tongs config`'s output.
- **A reopened session** sends the fields of the entry it is opened on, not the ones its last request had: an entry
  whose pin you changed or took out is what the next request follows, and a `/model` move to another engine leaves this
  engine's fields behind and takes that one's.
- **A thinking budget is not written here.** It changes with `--effort`, and a compaction lowers it, so it has its own
  key: `budget_field`, whose name may be a path into an object (`reasoning.max_tokens`). A session's journal records
  that name with each request, and a tongs from before the path existed refuses a name with a `.`: it reads such a
  journal as damaged (`malformed`, naming the line) and does not open the session. This build reads both.

`tongs config set engines.NAME.extra_body '{"provider":{"only":["PROVIDER-NAME"]}}'` writes the object, and `tongs config`
prints the one in force as `extra_body`.

### Keys of an MCP server

| key | what it is |
|---|---|
| `command` | the program to start (required) |
| `args` | an array of strings passed to it |
| `env` | an object of variable names and the values it is started with |

### Keys of permissions

| key | what it is |
|---|---|
| `allow` | an array of rules: a call one of them matches runs without asking |
| `deny` | an array of rules: a call one of them matches is refused |
| `frozen` | an array of work-folder globs (`tests/**`, `*.lock`, `!tests/tmp/**`, last match wins): matching paths ask one-shot in every mode including `all` and under allow rules or hooks; on macOS Seatbelt denies shell writes to frozen globs too, and on every OS tongs detects and undoes unapproved post-call changes from a bounded baseline (10,000 files / 64 MiB; pass `--freeze-detect-only` for hash-only detection above those bounds; failed restore exits 82); in unattended `tongs run`, matching writes/moves are refused to the model as `frozen: <path> is read-only in this run` and shell/tool violations as `frozen: the command changed <path>; it was put back` (`--freeze` appends after the file's) |

### Keys of a stop check

| key | what it is |
|---|---|
| `name` | what a line and a note call the check by: 1 to 32 of letters, digits, `_` and `-`, once in the file (required) |
| `command` | the command tongs runs with `sh -c` in the work folder (required) |
| `when` | a glob of the files whose change makes the check due, relative to the work folder, as `grep` takes its glob: `src/**`, `**/*.rs`, `Cargo.toml` (required) |
| `timeout` | a whole number of seconds, 1 to 600, the command may run before it is ended; 120 when absent |

### Keys of hooks

Each key maps to an array of at most 16 hook objects, run sequentially in config order (`docs/hooks.md`). Setting `"hooks": "off"` disables all configured hooks (as `--no-hooks` does for one command).

| key | what it is |
|---|---|
| `session_start` | hooks run when a new, resumed or freshly compacted session starts its turn; may add context |
| `user_prompt` | hooks run before a user prompt enters the journal; may add context or block |
| `pre_tool` | hooks run after a tool call is planned and before the approval gate; may deny, force an ask, rewrite arguments (re-planned through the normal permission path), or pass (never widen admission) |
| `post_tool` | hooks run after a tool call finishes; may attach bounded feedback or filter tool output to equal or shorter length |
| `stop` | hooks run before accepting the end of a model turn; may send the model back at most twice per run |
| `pre_compact` | hooks run before a compaction summary request is built; may add one bounded instruction line |
| `session_end` | observe-only hooks run when a headless run finishes or a chat exits or switches sessions |
| `notify` | detached observe-only hooks fired when tongs waits for the person (approval, question, unfocused turn end, or headless run end); default timeout 5 s, output ignored |

### Keys of a hook

| key | what it is |
|---|---|
| `name` | what rows and events call the hook by: 1 to 32 characters with no control characters; defaults to `<event>[<index>]` |
| `matcher` | only on `pre_tool` and `post_tool`: a tool rule in the same grammar as `permissions` (or `*` for every tool); omitted matches every tool |
| `command` | an array of strings, program first then arguments (required); started directly with no shell |
| `timeout` | a whole number of seconds, 1 to 60, the hook may run before its process group is ended; 10 when absent (5 on `notify`) |
| `env` | an object of extra environment variable names and values passed alongside tongs's allow-listed shell environment (`tongs config` prints variable names only, never values) |

- **`keyboard_probe`** is `off`, or a whole number of milliseconds from 1 to 10000; 1000 when the file says nothing.
  At start `tongs chat` asks the terminal whether it speaks the kitty keyboard protocol (`CSI ? u`, then the primary
  device attributes `CSI c`) and waits for the answer at most this long. The device answer ends the wait at once: a
  terminal that has the protocol sends its flags first, and one that has not sends only the device answer. A terminal
  that has said nothing when the time is up is read as one without the protocol, whose keys are the legacy ones
  (`ctrl+j` adds a line, where `shift+enter` does with the protocol). The number is a choice, not a measurement: raise it
  for a slow link (a phone under ssh), lower it for a terminal that never answers. `off` asks nothing and writes
  nothing to the terminal before the first frame. Keys typed while the question waits are kept and read in order;
  bytes of an answer cut by the time are dropped and never reach the input. Another value is refused by key path.
  `tongs config` prints the value as `keyboard_probe`, and where it came from as `keyboard_probe_source`.
- **`history`** is `on` (the default) or `off`: whether `tongs chat` keeps the prompts you send, in plain text, in a
  history file of the folder under the state directory and reads them back in the next chat of the folder. Another word
  is refused by key path. `tongs config` prints the value as `history`.
- **`memory`** is `on` (the default) or `off`: `off` is `--no-memory` for every command: no note, no `remember` or
  `forget` tool, and no notes file read or written. Another word is refused by key path. `tongs config` prints the
  value as `memory`. See `docs/model-context.md`, "Memory".
- **`skills`** is `on` (the default) or `off`: `off` is `--no-skills` for every command: no skill directory is scanned,
  no `# Skills` block is added to a new session's system text, and no `skill` tool is registered. Another word is
  refused by key path. `tongs config` prints the value as `skills` and `skills_source`. See `docs/model-context.md`,
  "Agent Skills".
- **`skills_off`** is a list of skill names. A skill of a name in the list is not offered to a new session: it is in no
  `# Skills` block and the `skill` tool does not load it, in whichever folder it lies (yours or a project's). `/skills`
  lists it as off. A name that no skill has is kept and does nothing; a name that is not a skill name is refused by key
  path. `tongs config` prints the list as `skills_off` (`-` when it is empty).
- **`notify`** is `bell` (the default), `osc9` or `off`: how `tongs chat` calls you back to a window you left. `osc9`
  writes `ESC ] 9 ; <text> BEL` with the fixed text `tongs: turn ended` or `tongs: approval needed`, for terminals
  that show it as a desktop notification; tongs does not detect the terminal. Another word is refused by key path.
  `tongs config` prints the value as `notify`.
- **`context` and `compact_at`**, in an engine's entry, are for `tongs chat` and `tongs run PROMPT`. `context` is the
  server's context window in tokens (1 to 1000000000). With none written, the chat reads the window the server loaded
  from its `/props` (`llama-server` and `bloomery-serve` both declare it there), from Ollama's `/api/ps` or `/api/show`,
  or from LM Studio's `/api/v1/models`, and uses it for the meter and for compaction without a start row (the status line's meter shows it and `tongs doctor`
  names the number and where it was read); a server that names none leaves the window unknown, said in one start row (and
  again after a `/model` switch), and it is never guessed.
  A `context` in the file is your own word, except above what the server loaded: then the start is one warning with
  both numbers (and for Ollama the server setting to change), and tongs plans against the loaded number, which is the
  one the server refuses requests over. A `context` below the loaded number stands, and the chat names both.
  Where the server names no loaded window, the start says so once, with what to set, and the file's number stands. The window lets the status line show the share of the
  window the last prompt took, and it is what makes automatic compaction possible. `compact_at` is the percent of that
  window (1 to 99) at which the chat compacts by itself between turns, or `"off"`; with none written it is 75. A run, in
  the chat and in `tongs run PROMPT`, also compacts its own tool loop between two rounds at the same line
  (`docs/commands.md`). A `tongs run PROMPT` compacts once more after a whole answer, before it exits, and settles the
  window as the chat does: the loaded window where it is below the file's `context`, else the file's, else the loaded
  one. A percent with no `context` in the file is refused by key path, since it would be a share of nothing the file names. With no window known at all, nothing compacts by
  itself; `/compact` and the server's own refusal (which names what can succeed) are left. `tongs config` prints both
  as `context` and `compact_at` (what the file says: the server's number is read when a chat or a run connects).
- **`reuse` and `exclusive`**, in an engine's entry, are the flags of the same names written once. `"reuse":
  "live-append:1"` with `"exclusive": true` is the rule `tongs run --help` gives for `llama-server` and `bloomery-serve`,
  with tongs as their only client; a server that is shared reads `exclusive` off. With no `reuse`, a request that
  reports counts gets `no_floor`. `tongs config --init` writes both on its `local` engine.
- **`reasoning`**, in an engine's entry, is `send` (the default) or `drop`: whether a model's reasoning text goes back to
  the server with the answer it came in, for sessions started on that engine. `drop` is for a server that refuses the
  field; a session keeps the rule it started with. Another word is refused by key path.
- **`vision`**, in an engine's entry, is `true` or `false`: whether the engine takes images. `false` is final; `true` is
  believed unless the server declares that it takes none at `/props` (`modalities.vision`), which it knows better; with
  none written, the server's declaration decides, and with neither no image is sent and `read` says how to set the key.
  A server that is believed to take images and says in its own words that it takes none fails the run `image_refused` with
  that message (any other 400 keeps its own error and gains one hint); set `vision = false` for that engine and
  branch before the call that made the picture. `tongs config` prints the value as
  `vision`, `-` when none is written.
- **`cache_release`**, in an engine's entry, is `off` (the default) or `end`. With `end`, `tongs chat` sends the server
  one `POST /cache/release` naming the session's key when it leaves a session: on quit, on `/new` and on opening another
  session, after the session's jobs are stopped, never during a turn, waiting at most 2 s and never again. It is sent
  only where the server's `/props` declares `cache_release` (`bloomery-serve` from 0.4.12), so a server that does not is
  sent nothing. A release that fails is one row in the chat and changes nothing else. It is off by default because a
  chat you leave may be continued (`tongs chat -c`), and the server's cache is what makes that continuation fast.
  `tongs run` releases at its end whatever this says. Another word is refused by key path; `tongs config` prints the
  value as `cache_release`.
- **No secret in the file.** `key_env` names the environment variable that holds the key. An MCP server's `env` is
  written in the file as values: tongs has no form yet that takes a server's variable from your environment by name,
  so a secret a server needs is in the file in plain text if you put it there, which is your choice until there is
  one. `tongs config` prints the names of a server's variables, never their values.
- **`permissions`** has two lists of rules, `allow` and `deny`: `"read"`, `"shell(git status)"`,
  `"shell(cargo test *)"`, `"mcp__files__*"`. A deny rule refuses the call and the model is told which rule; an allow
  rule lets it run without asking, but a shell command with an operator (`;` `&` `|` `` ` `` `$` and the like) never
  matches one. Plan mode and deny rules come before allow rules. A rule that does not parse stops the chat before it
  starts, naming the rule and its column. Rules match text and are not a sandbox. The grammar and the order are in
  `docs/permissions.md`.
  What does hold a command is the operating system: a command the model runs with `shell`, in `tongs chat` and in
  `tongs run PROMPT`, can write only in the work folder and a temp folder made for the session (Landlock on Linux 6.2
  or later, `sandbox-exec` on macOS), unless you set `sandbox` to `off`; it limits writes, not reads or the network, and
  where the machine cannot enforce it the session says so by name (`docs/permissions.md`, "The sandbox").
- **`mcpServers`** lists MCP servers that speak stdio: a name, the `command` and its `args` (run without a shell), and
  the `env` that is set for that server beside the variables a `shell` command gets. `tongs chat` starts them all at
  once before the first session, and `tongs run PROMPT` before its session, in the folder the tools work in (`--work`,
  else the current one), so a path a server takes as `.` is that folder. The model sees each tool as `mcp__NAME__TOOL`,
  and every call asks unless the mode or a rule of the config file decides it first (`docs/permissions.md`). A
  `tongs run PROMPT` has nobody to ask, so it refuses a call that would ask, by name. A server's name is 1 to 32 of
  `a-z`, `0-9` and `_` (it becomes part of a tool name, so no `-`). `--no-mcp` starts none and says nothing;
  `--no-tools` starts none either. A server that fails to start is named (`mcp_start_failed`) and the chat or the run
  goes on without it. `tongs run -p` and `tongs run --script` have no tools, so they start no server. Details,
  including how the servers are ended, are in `docs/mcp.md`.
