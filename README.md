# tongs

An agent harness in Rust that knows what your inference engine remembers.

A local model reads its whole prompt again whenever the server's cache does not hold it. Most harnesses hide that:
they rewrite the prompt, switch branches or resume a session, and the wait that follows is a surprise. `tongs` keeps
the request's prefix stable, records what the server reported, and shows the cost of a move before you make it.

```
$ tongs chat --endpoint http://127.0.0.1:8080

› cargo test fails. Find out why and fix it.

✓ shell cargo test 2>&1 | tail -50  1s
✓ read src/lib.rs  <1 ms
╭─ edit wants to change src/lib.rs  +3
│  @@ -2,6 +2,9 @@
│   pub fn parse(src: &str) -> Vec<u32> {
│  +    if src.trim().is_empty() {
│  +        return Vec::new();
│  +    }
╰─ y allow once   a always   n reject

███████████████████░  95% warm · 2.1k reused · 105 re-read · last of 5 requests
```

## What works today

- **`tongs chat`**: a terminal chat with tools in the work folder (`read`, `list`, `grep`, `edit`, `write`, `mv`, `shell`) against any
  OpenAI-compatible `/v1/chat/completions` server. It draws inline, so the conversation stays in your scrollback.
- **The terminal is yours again when the chat ends.** The chat takes it in one place and gives it back at the end, on
  a signal, and on a panic (before the panic's message prints, so it is readable). A `kill -9`, an abort or a stop
  sent from outside gives no program the chance to undo what it set, and leaves the terminal in the chat's modes
  until `reset`. Colour follows the environment:
  `NO_COLOR` set and not empty draws none (bold and underline mark what must be noticed), else `COLORTERM`, else
  `TERM`; a `TERM` that is unset, empty or `dumb` is refused by name, with `tongs run -p` as the way there.
  Shift-Enter adds a line where the terminal speaks the kitty keyboard protocol (the chat asks it once at the start);
  Alt-Enter and Ctrl-J work everywhere.
- **One sign for whose turn it is.** The mark at the left of the status line is an ember: it breathes while the
  model works, holds still at its brightest when the chat waits for you (an approval, a question), and cools through
  four frames when a turn ends well, then says how long the turn took (`done in 9s`; nothing under a second). The
  opening shows what the server still holds of a reopened session: a lit billet when it holds it, a cold one when it
  will read it again, a hatched one when it cannot be known. `TONGS_REDUCED_MOTION=1` keeps every sign and drops the
  movement; a counter on screen turns on the second.
- **Keys typed too early do nothing.** An approval card takes `y`, `a`, `n` and Enter only 400 ms after it showed,
  judged by when each key was typed, so type-ahead never answers a card you had not seen. Keys typed while a
  session opens or a move is drawn wait and are played on it when it is there; an Enter that would run a command is
  kept back, and when the opening fails they all come back as a draft, with nothing sent.
- **Your own editor.** `Ctrl-G` (or `/edit`, on an empty file) hands the terminal to the editor named by `$VISUAL`, then
  `$EDITOR`, on a private file holding the composer's text, and puts back what you saved: nothing is sent, Enter
  sends. With neither variable set the key says so by name and guesses no editor. An editor that fails, saves an empty
  or oversized file or ends on a signal leaves the composer as it was, with a row that says why. It opens only where
  the composer takes keys: not on an approval card, in the tree or the session list, or while a session opens. The
  rules are in `docs/commands.md`.
- **A file by `@`.** Type `@` at the start of a word and a few letters of a path: the row under the composer offers the
  files of the work folder (`.gitignore` honoured, `.git` and symbolic links left out), Tab writes the path in the
  text (Enter still sends what you typed), `Ctrl-N` and `Ctrl-P` pick another match, Esc closes the row. The path is
  plain text: what you send is the composer's text, a name that draws nothing is never offered, and tongs attaches no
  file content (the model reads the file with its own tool).
- **Earlier prompts.** Up and Down at the first and last line recall earlier prompts, including those of earlier chats
  in the same folder; `Ctrl-R` searches them (Enter takes one, Esc puts back what you typed). The prompts are kept in
  plain text in a history file of the folder under the state directory (readable by you alone on Unix), up to 4096
  bytes each; `"history": "off"` in the config file reads and writes no file.
- **A call back when you are away.** In a terminal that reports focus, a turn that ends, and an approval card that
  shows (once while you are away, not again for the next card of the turn), ring the bell when the window is out of
  focus; `notify` in the config file picks `bell` (the default), `osc9` (a desktop notification, with fixed text) or
  `off`. `TONGS_REDUCED_MOTION` does not silence it. A terminal that reports no focus (Terminal.app, say) never rings:
  the window is read as seen. In tmux the reports need `set -g focus-events on`, and `osc9` does not
  arrive at all (tmux drops it without a word): use `bell` there. Focus reports are off while your editor has
  the terminal.
- **Approval before effect.** A write shows the diff it would make and a command shows itself; `y` allows once, `a`
  allows that kind for the branch, `n` rejects. Nothing is written or run before the answer, unless the mode (`edits`,
  `all`) or an allow rule of your config lets that call through (`docs/permissions.md`).
- **The reuse meter.** After every run: how many prompt tokens the server reused and how many it read again, as the
  server reported them. With a stated reuse rule (`--reuse`), each request also gets a verdict: `met`, `missed`,
  `displaced`, `unknown`.
- **The conversation is a tree.** `Ctrl-T` opens it. Edit an earlier message and the conversation branches there;
  `r` asks for an answer again; `Enter` switches to another branch. Each place shows the most the next request would
  read again ("re-read up to 889"), and the meter of the next run shows what it really was.
- **Sessions.** Every session is an append-only journal on disk, and it belongs to the folder it was started in.
  `Ctrl-O` lists this folder's sessions and `tongs sessions` lists all of them with their folder,
  `tongs chat --session ID` opens one again where it stopped, and `tongs chat -c` (`--continue`) opens the one of this
  folder used last. A session of another folder is opened only on purpose, with `--here`.
- **Slash commands.** A line that starts with `/` and a word of letters is a command, not a message; `//` sends the
  text with one slash dropped (`//help` sends `/help`), and a path such as `/usr/bin` is a message. Type `/` and the
  hint row lists them; Tab writes out the one that matches. The rules are in `docs/commands.md`.

  | command | what it does |
  |---|---|
  | `/help` | list these commands |
  | `/sessions` | the saved sessions of this folder; Enter opens one (Ctrl-O) |
  | `/tree` | the conversation's tree; Enter goes to a node (Ctrl-T) |
  | `/new` | a new session in this folder, here; this one stays saved |
  | `/edit` | write the message in your editor (Ctrl-G) |
  | `/compact` | summarize the conversation so far to free context |
  | `/model [NAME]` | the model and engine in use; a name switches to another engine of the config |
  | `/mode [NAME]` | how much the chat may do without asking: ask, edits, plan or all (Shift-Tab cycles) |
  | `/mcp` | the MCP servers of the config file and how each started |
  | `/quit` | leave the chat (Ctrl-D) |

- **Compaction and the context meter.** The status line shows the prompt the server counted for the last request
  (`44k ctx`; with the engine's `context` named in the config file, `44k/131k ctx (33%)`). `/compact` asks the engine
  for a summary of the earlier turns and keeps the last turn whole, answered or not: one new journal entry holds the
  summary, the transcript keeps every row, and the next request is the system text, the summary and the turns after it.
  After the server refused a request as too long (`context_full`) it summarizes the turns before the one that did not
  fit and leaves that one unfinished; a row says so, and the next message goes on from it. It
  changes nothing when the summary cannot be had (the engine failed, the answer was empty, a tool call or cut short, or
  you pressed `Esc`), or when nothing stands before the last turn: a row says which. With `context` named, the chat also compacts by itself between turns once the
  prompt is at `compact_at` percent of the window (75 when the file says nothing); see "The config file" below.
  Details are in `docs/commands.md`.
- **Permission modes.** The status line says how much the chat may do without asking: `ask` (the default), `edits`
  (file writes inside the work folder run), `plan` (no call of the model's that changes anything runs; it is told and
  you are not asked) or `all`. Your own `!` lines and `/model NAME` are not the model's calls: they run in every mode.
  Shift-Tab goes `ask`, `edits`, `plan`, `ask`; `/mode NAME` sets any. `all` needs `tongs chat --allow-all` and is
  never entered by a key. A switch is written to the session at once, so a reopened one is in it (a session left in
  `all` is in `all` again only if the chat is started with the flag; otherwise `ask`). A write or a move into `.git`,
  the config file or the state directory (or a move of a folder that holds the config file or the state directory) asks
  in every mode but `all`. See `docs/permissions.md`.
- **Shell lines.** A line that starts with `!` runs as a command in the work folder, with no approval and no model turn;
  the model reads what it printed with your next message (so `!env` shows your environment to the model too). `Esc`
  stops it. A space before the `!` sends the line as a message. It runs in every permission mode, `plan` included: the
  modes judge the model's calls, not your own command. See "The shell line" in `docs/commands.md`.
- **MCP tools.** The servers under `mcpServers` in your config file start with the chat, and the model can call the
  tools they list; every call asks first, like a command does. A server that cannot start is a named row in the
  transcript and the chat goes on without it; `/mcp` shows how each one started. Servers come only from your config
  file, never from a folder you open. `--no-mcp` starts none. See `docs/mcp.md` and "The config file" below.
- **A project file.** A new session reads `AGENTS.md` from the work folder and makes it the system text; see "The
  first hour" below.
- **Stop anywhere.** `Esc` stops a run; the partial answer stays in the journal and the next message goes on from it.
- **`tongs run`**: `tongs run "PROMPT"` runs one task with the chat's tools and nobody to ask, for scripts and CI (see
  "Scripts and CI" below). `tongs run --script FILE` runs a script, one line of counts and a verdict per model turn, for
  checking a server's cache behaviour, and `tongs run -p "TEXT"` runs one prompt with no tools.
- **A config file.** Name your servers once and pick one with `--engine NAME`; see "The config file" below.

Checked against llama.cpp's `llama-server` and [bloomery](https://github.com/midagedev/bloomery)'s `bloomery-serve`.

## Scripts and CI

`tongs run "PROMPT"` (or `-` for a prompt on standard input) runs one task with the same tools, config, MCP servers,
journal and sessions as the chat, and nobody to ask. The session it writes opens in `tongs chat -c`, and `tongs run -c
"PROMPT"` goes on in it.

```
$ tongs run --endpoint http://127.0.0.1:8080 --mode edits "fix the failing test in src/lib.rs"
✓ read src/lib.rs  N ms
✓ edit src/lib.rs  N ms
⊘ shell cargo test  needs approval
<the model's final text>
stop end_turn · turns 4 · tool calls 3 · refusals 1 (needs_approval 1) · tokens prompt P, cached C, completion K · cache met 3 · session ID
$ echo $?
80
```

Each row is a mark, the tool, its argument, the outcome and the time; the last line is the totals (P, C and K are token
counts, `-` where the server reported none).

- **Nobody to ask.** A call that would ask in the chat is not run and not waited for: the model reads
  `needs_approval: … — run with --mode edits, --mode all, or an allow rule for <rule>` as its result, the run goes on,
  and the summary counts it. `--mode ask` (the default) asks for everything but reading, `edits` lets file writes and
  moves inside the work folder run, `plan` runs nothing that changes anything, `all` runs everything; a write into
  `.git`, the config file or the state directory is refused in every mode but `all`. The config file's allow and deny
  rules judge first, as in the chat (`docs/permissions.md`).
- **Output.** Stdout is the final text and nothing else; stderr is one row a tool call and a last line of totals.
  `--json` makes stdout one JSON object a line, the events of the run and a last `result` object (`tongs run --help`
  lists its keys); `--quiet` prints the final text alone. Both together are refused.
- **Bounds.** `--max-turns N` (default 24, the harness's own limit) and `--timeout SECONDS` for the whole run; the
  repeat and slip guards stop a model that loops. SIGINT and SIGTERM cancel the request and any running tool (its whole
  process group), write what happened to the journal and exit with their own code. No MCP server or tool process is
  left behind.
- **Exit codes.** 0 when the answer is whole and no call was refused; 80 (`refused`) when it is whole and a call was
  refused, so a script can tell work it did not do; 79 (`incomplete`) at a bound or an answer that is cut or empty; 81
  (`timed_out`); 130, 143, 129 and 131 for the signals; the rest as `tongs run --help` lists them.

## The first hour

```
$ tongs chat -c                                      # go on from the session used last
$ tongs run --endpoint http://127.0.0.1:8080 -p "what does src/lib.rs do?"
$ git diff | tongs run --endpoint http://127.0.0.1:8080 -p "review this diff"
$ tongs config                                       # its last line says whether AGENTS.md is found here
```

- **`AGENTS.md`.** When `tongs chat` or `tongs run -p` starts a new session it reads `AGENTS.md` from the work folder's
  root (`--work` for the chat, the current folder for `run -p`) and makes its text the session's system text, as it is.
  It is read once: a reopened session (`--session`, `-c`) keeps the system text its journal holds, even if the file has
  changed. Only that one name is read: no `CLAUDE.md`, no file in a parent folder, no file in your home folder. The
  name may be a link, which is read through. A link to nothing, a name that is not a file, a file over 32768 bytes and
  one that is not UTF-8 are refused by name (exit 78), never cut; no file is no refusal. `--no-project-file` leaves it
  unread. A script run (`tongs run --script`) never reads it, because a script measures and what it sends must not
  depend on the folder it is run from; a script that wants a system text writes a `system` line.
- **`tongs run -p TEXT`** (`--prompt`) runs one user turn. `--script` is then not needed, and giving both is a usage
  error. The answer's text goes to stdout and the outcome line to stderr, so `tongs run -p "..." > answer.txt` holds the
  answer alone. When standard input is not a terminal, it is read to its end (up to 1 MiB; more is refused by name) and
  put after the text with a blank line between. Standard input alone, with neither flag, is an error that names both.
  A script run never reads standard input. The exit code is 0 only when the model ended its turn by itself with an
  answer: an answer cut by the length limit, an empty one, or one that ended on another finish reason is exit 79
  (`incomplete`), with what arrived on stdout and the reason on stderr.
- **`tongs chat -c`** (`--continue`) reopens the session of this folder used last: of the sessions started in the
  folder the chat works in (`--work`, or the current directory), the one whose journal was written last (the newest
  `LAST-ACTIVITY` of `tongs sessions`). A one-shot `tongs run -p` session counts, as one started in the current
  directory. With none to go on from it says so, how many sessions were started in other folders or record no folder,
  and exits 64. It cannot be combined with `--session`, `--new` or `--here`.
- **`tongs chat --session ID`** opens a session in the folder it was started in. From another folder it is refused
  by name (`session_in_another_folder`, exit 64) before the terminal is taken, naming both folders: run it from its
  folder (or pass `--work FOLDER`), or pass `--here` to open it in this folder on purpose, with this folder's tools.
  A session written before folders were recorded is refused the same way (`session_folder_not_recorded`) and opens
  with `--here`. `--here` does not change the folder a journal records.

## The config file

`tongs` reads one JSON file, so a server you use every day is a name and not four flags. No file means the flags and
`$TONGS_ENDPOINT` are all there is, as before.

```
{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1" },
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
$ tongs config --init              # writes a starter file where none exists, never over one that is there
$ tongs chat                       # the default engine
$ tongs chat --engine hosted       # another one
$ tongs run --engine hosted --script s.txt --model other   # a flag beats the engine's field
$ tongs config --engine hosted     # what that resolves to, as `key value` lines, secrets left out
```

- **Where it is.** `--config FILE`, then `$TONGS_CONFIG`, then `$XDG_CONFIG_HOME/tongs/config.json`, then
  `$HOME/.config/tongs/config.json` (on macOS too). On Windows it is `%APPDATA%\tongs\config.json`. A file named by
  `--config` or `$TONGS_CONFIG` must exist; a missing file at the platform's place is simply no config. The first two
  are taken as typed, so a relative path is read against the folder tongs was started in (not `--work`).
- **What wins.** A flag wins over the chosen engine's field. `--engine` names the engine; with none, `default` applies,
  unless the server's address was given by hand with `--endpoint` or `$TONGS_ENDPOINT`: then no engine is chosen, so
  the default engine's model and key never ride along to an address it did not name. With `--engine NAME`,
  `$TONGS_ENDPOINT` is not read at all: the engine's key goes to the engine's own address, or to one you typed as
  `--endpoint`, never to one that was only exported. `tongs config` prints `tongs_endpoint ignored (an engine is
  named)` when that happens. The one other variable is `$TONGS_REDUCED_MOTION`: `1`, `true`, `on` or `yes` turns reduced
  motion on, `0`, `false`, `off` or `no` turns it off (any case), empty is as unset, and any other value is refused by
  name (exit code 78). The flag wins over it and it wins over the file, whichever engine is named; `tongs config`
  shows what set it as `reduced_motion_source`.
- **`history`** is `on` (the default) or `off`: whether `tongs chat` keeps the prompts you send, in plain text, in a history
  file of the folder under the state directory and reads them back in the next chat of the folder. Another word is refused
  by key path. `tongs config` prints the value as `history`.
- **`notify`** is `bell` (the default), `osc9` or `off`: how `tongs chat` calls you back to a window you left. `osc9`
  writes `ESC ] 9 ; <text> BEL` with the fixed text `tongs: turn ended` or `tongs: approval needed`, for terminals
  that show it as a desktop notification; tongs does not detect the terminal. Another word is refused by key path.
  `tongs config` prints the value as `notify`.
- **`context` and `compact_at`**, in an engine's entry, are for `tongs chat`. `context` is the server's context window in
  tokens (a whole number from 1 to 1000000000); no engine reports it on the wire tongs reads, so it is never guessed. It
  lets the status line show the share of the window the last prompt took, and it is what makes automatic compaction
  possible. `compact_at` is the percent of that window (1 to 99) at which the chat compacts by itself between turns, or
  `"off"`; with none written it is 75. A percent with no `context` is refused by key path, since it would be a share of
  nothing. With no `context`, nothing compacts by itself; `/compact` and the server's own refusal (which names it) are
  left. `tongs config` prints both as `context` and `compact_at`.
- **No secret in the file.** `key_env` names the environment variable that holds the key. The file's keys are checked
  strictly: an unknown key, a wrong type, a repeated key or invalid JSON is refused by its key path (or line and
  column) with exit code 78, before the server is asked. That rule is the engine's key. An MCP server's `env` (below) is
  written in the file as values: tongs has no form yet that takes a server's variable from your environment by name, so a
  secret a server needs is in the file in plain text if you put it there, which is your choice until there is one.
  `tongs config` prints the names of a server's variables, never their values.
- **`permissions`** has two lists of rules, `allow` and `deny`: `"read"`, `"shell(git status)"`, `"shell(cargo test *)"`,
  `"mcp__files__*"`. A deny rule refuses the call and the model is told which rule; an allow rule lets it run without
  asking, but a shell command with an operator (`;` `&` `|` `` ` `` `$` and the like) never matches one. Plan mode and
  deny rules come before allow rules. A rule that does not parse stops the chat before it starts, naming the rule and
  its column. Rules match text and are not a sandbox. The grammar and the order are in `docs/permissions.md`.
- **`mcpServers`** lists MCP servers that speak stdio: a name, the `command` and its `args` (run without a shell), and
  the `env` that is set for that server (written as values, see above) beside the variables a `shell` command gets. `tongs chat` starts
  them all at once before the first session, in the folder the chat works in (`--work`, else the current one), so a
  path a server takes as `.` is that folder. The model sees each tool as `mcp__NAME__TOOL`, and every call asks unless the mode or a rule of the config file decides it first (`docs/permissions.md`).
  A server's name is 1 to 32 of `a-z`, `0-9` and `_` (it becomes part of a tool name, so no `-`). `--no-mcp` starts
  none and says nothing; `--no-tools` starts none either. A server that fails to start is named (`mcp_start_failed`)
  and the chat goes on without it. `tongs chat` and `tongs run PROMPT` start them; `tongs run -p` and `--script` have no
  tools. Details, including how the servers are ended, are in `docs/mcp.md`.

## What does not exist yet

An ACP/RPC mode, the adapter that uses what a server offers beyond the OpenAI API (forked cache states,
saved states), background jobs, Windows. Tool calls that change files are not undone when you switch branches: a
branch is a branch of the conversation, not of the folder. The journal format is v1 and may still change before a
release. There is no published crate or binary; build from source.

## Build

```
cargo build --release -p tongs-cli
./target/release/tongs chat --endpoint http://127.0.0.1:8080
./target/release/tongs chat --help
```

Rust's stable toolchain is pinned in `rust-toolchain.toml`. macOS and Linux are tested in CI.

## The shape

- `tongs-core` is the library: the journal tree, the run loop, tools and their approval gate, the reuse arithmetic,
  and events as the one contract a front end reads. A desktop app links it.
- `tongs-tui` is the terminal UI as a pure crate: events in, frames out, its own renderer.
- `tongs-cli` is the `tongs` command over both.

The design is in `docs/design.md`. The working contract is `AGENTS.md`; the code-shape rules are
`docs/rust-quality.md`. What the binary's bytes are, and what was and was not cut to make it smaller, is in
`docs/size.md`.

Written with AI help (Claude), reviewed and directed by the maintainer.

MIT.
