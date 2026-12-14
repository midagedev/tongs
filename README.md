# tongs

<img src="docs/assets/gleed.svg" alt="Gleed, tongs' mascot: a teardrop flame with two eyes and its tip bent to one side" width="128" align="right">

tongs is an agent harness for the terminal, written in Rust: a chat and a headless runner that let a model read and edit
files, run commands and call MCP tools in a folder you choose.
It is for people who run a local model server (`llama-server`, `bloomery-serve`, Strata), and for anyone with an
OpenAI-compatible endpoint, local or hosted.

<img src="docs/assets/chat.gif" alt="A tongs session in a terminal, at real speed: the question, the model reading a file, the line-numbered diff it asks to apply, and the meter of how much of the server's cache the turn reused" width="820">

Recorded on 2026-12-13 with tongs 0.1.0 against a local model server (Qwen4-35B-A3B on `bloomery-serve`), cut between
whole steps. Stills: [dark](docs/assets/chat-dark.png), [light](docs/assets/chat-light.png).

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
a server address to a first useful session, and [`docs/run.md`](docs/run.md) covers scripts, CI and exit codes.

## Why tongs

- One binary of 7.7 to 9.7 MB by target, with no runtime to install ([`docs/size.md`](docs/size.md)).
- Keeps the server's prompt cache warm from turn to turn, with a meter of how much was reused ([`docs/chat.md`](docs/chat.md)).
- `tongs doctor` asks a server what it does before you trust it ([`docs/doctor.md`](docs/doctor.md)).
- Asks before every change by default; an OS sandbox keeps `shell` writes inside the work folder ([`docs/permissions.md`](docs/permissions.md)).
- A thinking budget, sent by default where the server takes one ([`docs/servers.md`](docs/servers.md)).
- The conversation is a tree: edit an earlier message to branch, reopen it where it stopped ([`docs/chat.md`](docs/chat.md)).

## Measured

[`docs/benchmarks.md`](docs/benchmarks.md) holds the page-building runs and the Terminal-Bench 2.1 runs, each with its
method and its limits. [`docs/size.md`](docs/size.md) and [`docs/compared.md`](docs/compared.md) give the binary's size,
start-up and idle cost beside other agent programs. [`docs/servers.md`](docs/servers.md#which-servers-and-models-it-was-run-against)
and [`docs/records`](docs/records/) name the servers and models it was run against, with the output of each run.

## Status

The first release is 0.1.0. Before 1.0 a minor version may change the journal format, the bytes a request sends and the
API of `tongs-core` ([`CHANGELOG.md`](CHANGELOG.md)). tongs is checked against `llama-server` and `bloomery-serve`: the
answers of `llama-server` at llama.cpp commit `79fb3077` (`b13129-79fb30779`) and of `bloomery-serve` 0.4.6, captured on
2026-12-09, are what its adapter is read against, and it was run against `llama-server` at commit `59b7165`
(`b1-59b7165`) and `bloomery-serve` 0.4.6 on 2026-12-12. It was run against Strata 0.2.30 on 2026-12-13: a tool task and
the chat worked, and its thinking budget and two `tongs doctor` rows did not
([record](docs/records/2026-12-13-strata.md)). It was run on five hosted models through OpenRouter, and is
used for its own development against a hosted GLM-5.4
([`docs/servers.md`](docs/servers.md#which-servers-and-models-it-was-run-against)); another server that speaks the
OpenAI chat protocol may work and is not tested here.

Works today:

- File, search and `shell` tools, and MCP tools
- A syntax check after each write and edit
- A look at the pages it made (experimental)
- Approval first: four modes, allow and deny rules
- A conversation tree, and sessions you can reopen
- A reuse meter and speed line each turn
- Waits and retries when a server is busy
- Headless runs: bounds, JSON events, exit codes
- Notes that outlive a session, Agent Skills (`SKILL.md`), and compaction
- Lifecycle hooks in your user config file and trusted repositories ([`docs/hooks.md`](docs/hooks.md))
- A todo list the model keeps and you can edit

Does not exist yet:

- A Windows build
- An ACP or RPC mode, or sub-agents
- Plugins, background jobs
- Git awareness beyond `.gitignore`
- Web fetch and search, IDE integration
- Undoing file changes when you switch branches
- Saved or forked server cache states

[`docs/features.md`](docs/features.md) has the long form of both lists, and [`docs/ideas.md`](docs/ideas.md) what is
planned and not built.

## Security

A `shell` command runs as you: where the machine can enforce it, a sandbox holds its writes to the work folder and a
temp folder, but not its reads or the network, and the whole request, every file the model read included, goes to the
engine you configured. [`SECURITY.md`](SECURITY.md) lists the limits in full and how to report a vulnerability, and
[`docs/permissions.md`](docs/permissions.md) gives the modes, the rules and the sandbox. An adversarial review of 0.1.0
found two problems, both fixed, and lists what it did not test
([`docs/security-review-2026-12.md`](docs/security-review-2026-12.md)).

## Reference

| for | read |
|---|---|
| a first session, step by step | [`docs/guide.md`](docs/guide.md) |
| every `tongs` command and flag | [`docs/cli.md`](docs/cli.md) |
| the slash commands, the editor, `@` and `!` | [`docs/commands.md`](docs/commands.md), [`docs/chat.md`](docs/chat.md) |
| config keys, `/set`, where the file is | [`docs/config.md`](docs/config.md) |
| permission modes, rules, the sandbox | [`docs/permissions.md`](docs/permissions.md) |
| lifecycle hooks | [`docs/hooks.md`](docs/hooks.md) |
| MCP servers | [`docs/mcp.md`](docs/mcp.md) |
| attaching to a server, a hosted API, retries | [`docs/servers.md`](docs/servers.md), [`docs/doctor.md`](docs/doctor.md) |
| scripts, CI, exit codes, `AGENTS.md` | [`docs/run.md`](docs/run.md) |
| the system text, notes and memory | [`docs/model-context.md`](docs/model-context.md) |
| what is kept on disk | [`docs/sessions.md`](docs/sessions.md), [`SECURITY.md`](SECURITY.md) |
| how it is designed, and the code rules | [`docs/design.md`](docs/design.md), [`docs/rust-quality.md`](docs/rust-quality.md), [`AGENTS.md`](AGENTS.md) |
| size, optimization patterns and comparisons | [`docs/size.md`](docs/size.md), [`docs/optimization.md`](docs/optimization.md), [`docs/compared.md`](docs/compared.md) |
| installing, releasing, what changed | [`docs/install.md`](docs/install.md), [`docs/releasing.md`](docs/releasing.md), [`CHANGELOG.md`](CHANGELOG.md) |
| what comes next | [`docs/roadmap.md`](docs/roadmap.md), [`docs/ideas.md`](docs/ideas.md) |

## Contributing

The crates are `tongs-core` (the library: journal tree, run loop, tools, approval, events), `tongs-tui` (the terminal UI as
a pure crate: events in, frames out) and `tongs-cli` (the `tongs` command over both). A bug or a request goes in an issue;
the templates ask for `tongs --version`, the platform, the server and the steps. The tests run in CI on Linux (x86_64 and
aarch64) and on macOS (arm64). [`CONTRIBUTING.md`](CONTRIBUTING.md) says how a change is checked and what a pull request
must show, and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) says how we treat each other. Written with AI help (Claude),
reviewed and directed by the maintainer.

MIT.
