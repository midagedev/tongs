# tongs

<img src="docs/assets/gleed.svg" alt="Gleed, tongs' mascot: a teardrop flame with two eyes and its tip bent to one side" width="128" align="right">

tongs is a small agent harness for the terminal, written in Rust: a chat and a headless runner that let a model read and
edit files, run commands and call MCP tools in a folder you choose. It is built for people who run their own model
server (`llama-server`, `bloomery-serve`, Strata), and it works with any OpenAI-compatible endpoint, local or hosted.

- **It is small.** One binary of 7.8 to 9.8 MB, no runtime to install, about 13 MB of memory while it waits for you, and
  a system text of 2,450 bytes. Your machine's memory is for the model ([below](#small)).
- **It shows what the server's cache kept.** After each turn the status line says how much of the prompt the server
  had kept (`99% cached`), and `tongs doctor` checks a server's usage counts, cache reuse and tool calls before your first session.
- **It asks first.** By default every write shows its line-numbered diff and every command shows itself before it
  runs, and an OS sandbox keeps a command's writes inside the work folder.
- **Hooks and skills.** Your own commands can run at eight points of a session, and a hook can never widen what a call
  may do. Agent Skills (`SKILL.md` folders) load when the model or you call them.
- **Sessions are plain files.** Each is an append-only journal that every request is made from. A reopened session
  keeps its exact system text and tool list, so a server that still holds that prefix can reuse it.

<img src="docs/assets/chat.gif" alt="A tongs session in a terminal, at real speed: the opening with the model, the server, the folder and the mode; a question about a failing test; the command and the line-numbered diff that wait for a yes; the answer; and the meter of how much of the prompt the server had kept" width="820">

Recorded on 2027-01-02 with tongs 0.1.17 against a model server on the same machine (Qwen4-35B-A3B on `bloomery-serve`
0.4.8), at real speed and with nothing cut out. A script typed the two messages and pressed `y` on each card.
Stills: [dark](docs/assets/chat-dark.png), [light](docs/assets/chat-light.png).

## Install

```
brew install midagedev/tap/tongs
```

or with the install script:

```
curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh
```

[`docs/install.md`](docs/install.md) has the release archives with their checksums and build provenance, building from
source, where tongs keeps its files, and how to remove it.

## Start

tongs does not start a server. Start one as its own documentation says, then:

```
# ask the server what it does: usage counts, cache reuse, tool calls
tongs doctor --endpoint http://127.0.0.1:8080

# the chat: by default every write and every command asks first
tongs chat --endpoint http://127.0.0.1:8080

# one turn with no tools, the quickest check that the address is right
tongs run --endpoint http://127.0.0.1:8080 -p "say hello"

# a task with nobody to ask: --mode edits lets it write files in the work folder
tongs run --endpoint http://127.0.0.1:8080 --mode edits "fix the failing test in src/lib.rs"

# reopen the session of this folder used last, where it stopped
tongs chat --endpoint http://127.0.0.1:8080 -c
```

A hosted API also takes `--model NAME --key-env VARIABLE`: the key is read from that variable and is never a flag
([`docs/servers.md`](docs/servers.md)). A server you use every day can get a name in a config file, and
`tongs config --init` writes a starter ([`docs/config.md`](docs/config.md)). [`docs/guide.md`](docs/guide.md) goes from
a server address to a first useful session.

## What you get

**Watching the model work** ([`docs/chat.md`](docs/chat.md))
- Its thinking streams in place as it arrives and stays in the scrollback when the thought ends; `/thinking` switches
  to one line or to none.
- An approval card shows the diff with line numbers, and every applied edit leaves its diff in the transcript.
- Each turn ends with a speed line, decode and prompt rates from a named source; `/stats` adds the wait for the first token.
- The model keeps a short todo list, drawn above the status line while it works; `/todo` edits it between runs.
- Gleed's eyes in the status line wink while the model works and narrow when the chat waits for you.

**Staying in control** ([`docs/permissions.md`](docs/permissions.md))
- Four modes, `ask` (the default), `edits`, `plan` and `all` (`shift+tab` cycles the first three), and allow and deny
  rules in the config file.
- `--freeze GLOB` or `permissions.frozen` marks paths such as `tests/**`: a write or move to them asks one-shot in every mode, including `all` (in unattended `tongs run`, refused to the model as `frozen: <path> is read-only in this run` while the run continues).
- Hooks can add context to a prompt, deny or ask before a tool call, rewrite its arguments, filter its result to text no
  longer than the original, and send the model back when it would stop. A hook can never widen what a call may do, and
  a repository's hooks run only after you trust the file by its SHA-256 ([`docs/hooks.md`](docs/hooks.md)).
- The conversation is a tree: `ctrl+t` opens it, editing an earlier message branches there, and each place shows the
  most the server would read again ([`docs/chat.md`](docs/chat.md)).

**Teaching it your ways** ([`docs/model-context.md`](docs/model-context.md))
- `AGENTS.md`, else `CLAUDE.md`, is read into a new session.
- Agent Skills from the project (`.tongs/skills`, `.agents/skills`, `.claude/skills`) or from your user skill folders:
  the model loads one when it needs it, and `/<name>` calls one.
- Notes that outlive a session, in two plain text files you own; the model saves one with `remember`, which asks as a
  file edit does.

**Running it unattended** ([`docs/run.md`](docs/run.md))
- `tongs run` does a task with nobody to ask: a call that would ask is refused by name and counted, `--max-turns` and
  `--timeout` bound the run, and its exit codes are named.
- `--json` writes one event a line and a last `result`; `--output-schema FILE` checks the final answer against a JSON
  Schema, with at most one repair turn ([`docs/cli.md`](docs/cli.md)).

**Knowing your server** ([`docs/doctor.md`](docs/doctor.md))
- `tongs doctor` checks usage counts, cached tokens, speed, the reuse rule and tool calls in at most four small
  requests, and prints the context window the server loaded (`llama-server`, Ollama, LM Studio) beside your `context`;
  `--save` keeps what it measured. A `context` above the loaded window is warned at the start and not planned against.
- `tongs server` (and `/server` in the chat) shows what the server reports now — health, slots, cache and
  metrics — with no model request ([`docs/servers.md`](docs/servers.md), "Seeing the server").
- A server still loading its model is waited for, and a busy or rate-limited answer is sent again with the wait on
  screen: a request-rate `429` up to 15 times over about five and a half minutes (under a `--timeout`, on until the
  limit is near), the rest up to five times; a spent quota or balance is not retried
  ([`docs/servers.md`](docs/servers.md)).

## Small

The model needs the memory; the harness should not.

- **On disk.** The 0.1.16 binary is 7,707,744 bytes on Apple silicon, 8,329,184 on aarch64 Linux, 8,827,680 on an Intel
  Mac and 9,551,352 on x86_64 Linux. A release gate stops any of them at 10,000,000.
- **Idle.** On an M4 Pro a waiting 0.1.6 chat holds 12.8 MB (2026-12-17). Eight other agent programs on the same machine
  held 69.6 to 559.6 MB on their first screens (2026-12-10; [`docs/compared.md`](docs/compared.md) has each with its
  version and conditions).
- **After a long day.** One chat held open for 97 minutes and 1,728 turns against a fake server on x86_64 Linux: a
  development build of 0.1.2, before hooks landed, held 9.0 MiB of anonymous memory, where 0.1.0 held 71.1 MiB. Memory
  still rises slowly with history (2.9 MiB per hour in that run).
- **In the prompt.** The system text is 2,450 bytes, and a test keeps it under 2,500. To add a rule, another one gets
  shorter or leaves; [`docs/system-rules.md`](docs/system-rules.md) lists each with its evidence.

## Benchmaxxed

Everyone has a benchmark number, so we got one too: **70.0 %** on Terminal-Bench 2.1 with Qwen4-35B-A3B, on the 87 tasks
of the public [Harness Leaderboard](https://huggingface.co/spaces/harness-hub/traj-analyser), three times each.
Benchmaxxing successful. The small print, in normal-sized print:

- The 95 % interval is 61.7-78.1 %, and 15 of the board's 21 harnesses are standing in it with us. It is a crowd, not a
  podium.
- We tuned on 25 of the 87 tasks. That is the "maxx" part.
- Twice the model found the answers online and passed. We counted both as failed. Nice try.
- It is our own run, not a row on the board, of a build from just before the last changes of 0.1.6 (`4174c548`,
  2026-12-17), on a hosted 8-bit copy of the model. A 4-bit copy on your card may do worse.

The useful part was reading the failures. An old rule of ours against installing software had kept the model from
running its own code; with the rule changed, runs that never ran what they wrote went from 6 of 75 to 1 of 74. The
conditions, the failures by cause and the ideas that did not work are in
[`docs/benchmarks.md`](docs/benchmarks.md#terminal-bench-21-the-leaderboards-87-tasks).

## Status

The current release is 0.1.17. Before 1.0 a minor version may change the journal format, the bytes a request sends and
the API of `tongs-core` ([`CHANGELOG.md`](CHANGELOG.md)); a session that used hooks does not open in 0.1.1 or earlier.

tongs was run against `llama-server` at llama.cpp commit `59b7165` and `bloomery-serve` 0.4.6 on 2026-12-12, against
`bloomery-serve` 0.4.7 on 2026-12-14 before hooks landed, and on five hosted models through OpenRouter. tongs 0.1.0 ran
against Strata 0.2.30 on 2026-12-13: a tool task and the chat worked, and its thinking budget and two `tongs doctor`
rows did not. Each run is in [`docs/servers.md`](docs/servers.md#which-servers-and-models-it-was-run-against) and
[`docs/records`](docs/records/); another server that speaks the OpenAI chat protocol may work and is not tested here.

Not built yet: a Windows build, an ACP or RPC mode, sub-agents, plugins, git awareness beyond
`.gitignore`, web fetch and search, IDE integration, undoing file changes when you switch branches, and saved or forked
server cache states. [`docs/features.md`](docs/features.md) has the full lists of what works and what does not, and
[`docs/ideas.md`](docs/ideas.md) what is planned.

## Security

A `shell` command runs as you: where the machine can enforce it, a sandbox holds its writes to the work folder and a
temp folder, but not its reads or the network. A hook runs as you too, outside the sandbox. The whole request, every
file the model read included, goes to the engine you configured. [`SECURITY.md`](SECURITY.md) lists the limits and how
to report a vulnerability. An adversarial review of 0.1.0 found two problems, both fixed, and lists what it did not test
([`docs/security-review-2026-12.md`](docs/security-review-2026-12.md)).

## Reference

| for | read |
|---|---|
| a first session, step by step | [`docs/guide.md`](docs/guide.md) |
| every `tongs` command and flag | [`docs/cli.md`](docs/cli.md) |
| the slash commands, the editor, `@` and `!` | [`docs/commands.md`](docs/commands.md), [`docs/chat.md`](docs/chat.md) |
| config keys, `/set`, where the file is | [`docs/config.md`](docs/config.md) |
| permission modes, rules, frozen paths, the sandbox | [`docs/permissions.md`](docs/permissions.md) |
| lifecycle hooks | [`docs/hooks.md`](docs/hooks.md) |
| MCP servers | [`docs/mcp.md`](docs/mcp.md) |
| attaching to a server, a hosted API, retries | [`docs/servers.md`](docs/servers.md), [`docs/doctor.md`](docs/doctor.md) |
| scripts, CI, exit codes, `AGENTS.md` | [`docs/run.md`](docs/run.md) |
| the system text, skills, the todo list and memory | [`docs/model-context.md`](docs/model-context.md) |
| the rules behind the system text, each with its evidence | [`docs/system-rules.md`](docs/system-rules.md) |
| what is kept on disk | [`docs/sessions.md`](docs/sessions.md), [`SECURITY.md`](SECURITY.md) |
| how it is designed, and the code rules | [`docs/design.md`](docs/design.md), [`docs/rust-quality.md`](docs/rust-quality.md), [`AGENTS.md`](AGENTS.md) |
| what is promised, and the test that holds it | [`docs/promises.md`](docs/promises.md) |
| checking every short order of events with no model | [`docs/explore.md`](docs/explore.md) |
| size, optimization patterns and comparisons | [`docs/size.md`](docs/size.md), [`docs/optimization.md`](docs/optimization.md), [`docs/compared.md`](docs/compared.md) |
| installing, releasing, what changed | [`docs/install.md`](docs/install.md), [`docs/releasing.md`](docs/releasing.md), [`CHANGELOG.md`](CHANGELOG.md) |
| a night of benchmarks and what the scores hid (Korean) | [`docs/posts/2026-12-27-deepswe-night.ko.md`](docs/posts/2026-12-27-deepswe-night.ko.md) |
| what comes next | [`docs/roadmap.md`](docs/roadmap.md), [`docs/ideas.md`](docs/ideas.md) |

## Contributing

The crates are `tongs-core` (the library: journal tree, run loop, tools, approval, events), `tongs-tui` (the terminal UI
as a pure crate: events in, frames out) and `tongs-cli` (the `tongs` command over both). A bug or a request goes in an
issue; the templates ask for `tongs --version`, the platform, the server and the steps. The tests run in CI on Linux
(x86_64 and aarch64) and on macOS (arm64). [`CONTRIBUTING.md`](CONTRIBUTING.md) says how a change is checked and what a
pull request must show, and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) says how we treat each other. Written with AI
help (Claude), reviewed and directed by the maintainer.

MIT.
