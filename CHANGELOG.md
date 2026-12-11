# Changelog

The changes of each release of tongs, newest first. A release's section is also the text of its draft on GitHub
(`tools/release/changelog-section.sh`).

Versions follow [semantic versioning](https://semver.org/) with the usual reading of 0.x: before 1.0 a minor version may
change the public API of `tongs-core`, the journal format and the bytes a request sends.

- **Journal.** A journal line carries its format `v`. This build reads v1 and refuses any other by name
  (`unknown_version`), so a journal written by a newer tongs is never read wrong.
- **Requests.** A change to a byte the wire function writes bumps the wire version and moves the cache prefix: a session
  made by an earlier release re-reads its history once on a server that cached it. Each such change is a `PREFIX_MOVES`
  entry in `crates/tongs-core/src/wire.rs`.

## 0.1.0 — unreleased

The first release. What is in it, from the rows of [`docs/features.md`](docs/features.md) that say `yes`:

### Commands

- `tongs chat`: a terminal chat with tools in a work folder, drawn inline so the conversation stays in the terminal's own
  scrollback. Multi-line input, messages typed while a turn runs are queued, the last answer can be copied, and the
  prompt can be written in `$VISUAL` or `$EDITOR` (`Ctrl-G` or `/edit`). `@` completes a path from the work folder (no
  content is attached). Each prompt sent is remembered per folder, in plain text, readable by its owner alone, and Up and
  `Ctrl-R` recall it; `"history": "off"` in the config file keeps none. A bell or an OSC 9 notification tells that a turn
  ended or needs approval while the window is out of focus (`notify` in the config file).
- `tongs run`: one session played from a script, one outcome line per model turn, and `tongs run -p` for one prompt, with
  standard input after the `-p` text.
- `tongs sessions` lists the sessions; `tongs config` shows the settings the flags, the environment and the config file
  came to.
- Named exit codes, listed in every `--help`.

### Engines

- Any server with an OpenAI-compatible `/v1/chat/completions` endpoint (`--endpoint`, or an engine in the config file).

### Sessions

- Every session is a journal on disk, and the journal is the truth: any request can be rebuilt from it.
- Resume a session of the folder (`--session ID`, or `tongs chat -c` for the last one), start a new one in place (`/new`)
  and branch from an earlier turn.
- Compaction: `/compact` summarizes old turns, it runs after `context_full`, and it runs by itself between turns when the
  engine's context window is known (`context` in the config file, else the server's `/props`). The unfinished last turn
  is kept whole, a refused tool loop with it, and a refusal names `/compact` only where it can succeed.
- `Esc` stops a run and your next message carries the text that had arrived, with a line saying you stopped it.
- A run's limit is 100 turns (`--max-turns`). The turn after the last one is one more request, told that it is the last;
  a tool call in it is refused (`turn_limit`, exit 79), so the run ends with the model's words, not with a cut.
- A new session's system text is a built-in text for the model (one for a session with tools, a shorter one for none),
  then `AGENTS.md` of the work folder, if there is one, under its own heading. `--system` or the `system` key of the
  config file (`default`, `none` or the path of a text file) chooses the text; `tongs config --system` prints it.
- The model is told, in notes the journal keeps, where the session works (the folder, the system, the shell when the
  session has a tool, the date in UTC, whether the folder is in a git repository), once, and whether a person is there
  to ask, when that changes. A journal that holds a note is not read by a tongs that does not know the `note` kind: it
  refuses it by name (`unknown_kind`) and asks for an upgrade.

### Tools and approval

- The tools `read`, `list`, `grep`, `write`, `edit`, `move` and `shell`, limited to the work folder by a path check.
- A write, a move and a command ask before they run; reading inside the work folder does not ask.
- MCP servers over stdio, listed under `mcpServers` in the config file and started with the chat, each call approved.
  Streamable HTTP, OAuth, resources, prompts and sampling are not supported (`docs/mcp.md`).

### Build and release

- `tongs --version` prints `tongs 0.1.0 (<commit> <target>)` for a build that knows its commit, else `tongs 0.1.0`.
- Release archives for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (glibc 2.28 or newer),
  `aarch64-apple-darwin` and `x86_64-apple-darwin`, each with `LICENSE`, `README.md` and `THIRD-PARTY-LICENSES`, and a
  `SHA256SUMS` file. There is no Windows build: the `shell` tool and MCP servers are not supported there.
- The release profile is fat LTO, one codegen unit, stripped symbols and overflow checks on; a panic still unwinds, so the
  terminal is given back and MCP server process groups are ended.

### Files on disk

- A new session directory is readable by its owner alone (mode 0700), and its `journal.jsonl` and lock file are 0600. So
  are the state directory and its `sessions/` directory when tongs makes them. A directory or file that already exists
  keeps its mode: sessions made by a build before this one stay as they were, and `chmod -R go-rwx` on the state
  directory closes them.

<!-- release-notes: the lead adds the lines of the branches still to merge (permission modes, `!cmd`) under the headings above. The composer's lines (`@`, history) are in already. -->
