# Security

## Reporting a vulnerability

Use GitHub's private vulnerability reporting: the repository's **Security** tab, then **Report a vulnerability**. Please
do not open a public issue for a vulnerability. If the Security tab does not offer a report form, open an issue that
says only that you have a security report, with no details, and a maintainer will tell you where to send it.

Include the version (`tongs --version`), the platform, and the steps that show the problem. Fixes go into the latest
release; earlier 0.x releases are not patched.

## What tongs does not protect you from

tongs is a harness that lets a model act on your machine, with your approval. Its sandbox limits where a `shell` command
can write, and nothing more. Read this before you point it at a folder or a model you do not trust.

- **`shell` runs as you.** A command is `sh -c` under your user, with no restriction on reads or the network: it can
  read and send whatever you can. Where this machine can enforce it, the operating system holds its writes to the work
  folder and a temp folder made for the session (Landlock and a seccomp filter on Linux; `sandbox-exec` on macOS, which
  Apple's manual page marks deprecated and which tongs reports as `sandbox_unavailable` if a release removes it;
  `sandbox` set to `off` in the config file, or `--sandbox off`, lifts it); where it cannot, tongs says so by name and
  the commands run unconfined, unless `work-folder` was asked for by name, when none runs (`docs/permissions.md`, "The
  sandbox"). Your own `!` lines and the MCP servers are not held. It starts with a cleared environment that holds only
  `PATH`, `HOME`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR` and `USER` where they are set, and each variable you name with
  `--shell-env NAME` (or the config file's `shell_env`) where it is set, so an API key you did not name is not passed to
  it. A name you give reaches the MCP servers too, and tongs tells the model which extra names the shell has (names, not
  values). Its standard input is closed and it runs in its own process group. In the mode `ask` (the default) every
  command asks before it runs; the modes `all` and an `allow` rule of your config file let one run without asking
  (`docs/permissions.md`). There is no `shell` on Windows, and no Windows build.
- **The work folder is a path check, not a boundary.** A path the model names is resolved, symlinks followed, and must
  lie under the work folder. A change between the check and the use can slip through (`docs/design.md`, section 7), and
  it does not bind a process a `shell` command starts. `--work` defaults to the current folder: started from your home
  folder, the model can read everything under it.
- **`read`, `list` and `grep` inside the work folder do not ask.** A file such as `.env` is not excluded. With a hosted
  engine, whatever the model reads is sent to that engine.
- **The whole request goes to the engine you configured**, `AGENTS.md` and every file the model read included. With a
  hosted API that is a third party. When the engine is not on this machine, tongs says so once at the start: in the
  chat's opening rows and on the standard error of `tongs run PROMPT` (never in its `--json` events or its answer), and
  again after `/model` moves a chat to another engine. It tells by the address as written and looks no name up.
  `localhost` and a loopback address (`127.0.0.0/8`, `::1`, `0.0.0.0`) get no line. An address in a private range
  (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `169.254.0.0/16`, `100.64.0.0/10`, `fc00::/7`, `fe80::/10`) is named
  as another machine on a private network, which is not called a hosted service. Any other address and every other name
  is named as not this machine, with the words that tongs cannot tell from a name whether it is on your network or
  hosted. An engine's address is always an `http` or `https` URL, so there is no unix-socket case. `show.endpoint` set
  to `false` hides the line.
- **MCP servers are programs from your config file.** tongs starts the servers listed under `mcpServers` and nothing it
  finds in a work folder. A server gets the variables `shell` gets and its own `env`, and its process group is ended
  with the chat or the run, but nothing confines it, and a program it starts can write to the terminal directly
  (`docs/mcp.md`).
- **Approvals are yours to read.** In the mode `ask` (the default) a write, a move, a command and an MCP call ask before
  they run, showing the exact command or path. The mode `edits` lets writes and moves inside the work folder run, the
  mode `all` lets every call run, and an `allow` rule lets the calls it matches run; the mode `plan` refuses what
  changes anything without asking. Answering `a` (always) is kept in the session's journal, for the branch you are on,
  and covers the exact same command, the same tool writing anywhere in the work folder, or that one tool of that one
  MCP server. A path that is protected (`.git`, the config file, the state directory) offers no `a`. `tongs run PROMPT`
  has nobody to ask: a call that would ask is refused by name, and with `--mode all` every call runs and no one reads it
  first.

## What tongs keeps, and where

- **Journals are plain text.** `<state>/sessions/<id>/journal.jsonl` holds every message, every file the model read and
  the output of every command, including a secret that was in one of them. A new session directory is 0700 and its
  journal and lock file 0600, and so are the state directory and `sessions/` when tongs makes them. A directory or file
  that already exists keeps its mode, so sessions made by an earlier build stay as they were (`chmod -R go-rwx` on the
  state directory closes them). The state directory is `--state-dir`, else `$XDG_DATA_HOME/tongs` or
  `~/.local/share/tongs` on Linux and `~/Library/Application Support/tongs` on macOS.
- **Prompt history** is plain text too: every prompt you send is kept in `<state>/sessions/history/<key>.jsonl` for the
  folder (`history` in the config file turns it off), with a `.1` file and a `.lock` file beside it. The directory is
  made 0700 and the files 0600.
- **Notes** are plain text too: what the model saved for later sessions (`remember`) is in
  `<state>/memory/user.md` and `<state>/memory/projects/<key>.md`, one line each, and the next session in the folder is
  shown the lines as a note. The directories are made 0700 and the files 0600. A file you can read is a file you can
  check: `tongs memory` prints them, `tongs memory --edit` opens one, `"memory": "off"` keeps none. A model that read
  hostile text can save a line that repeats it, and a later session reads that line as a note; under `ask` the card
  shows the line first.
- **API keys** are read from the environment variable that `key_env` names. The config file holds that name, not the
  key, and the `Authorization` header's value is redacted wherever it would be printed.
- **`--events`** writes the session's events to standard error as JSON lines, with tool arguments, command text and the
  model's text, and `tongs run PROMPT --json` writes them to standard output; do not send that stream anywhere you would
  not send the conversation.
- **MCP `env` values** are plain text in the config file you write.

## The release

The archives on a GitHub release are built by `.github/workflows/release.yml` from the tagged commit, and `SHA256SUMS`
lists their checksums. The `tongs` binary in each macOS archive is signed with a Developer ID Application certificate,
with the hardened runtime, and accepted by Apple's notary service before the archive is packed; a bare binary cannot be
stapled, so the notarization ticket is checked online the first time a downloaded copy is opened. The Linux binaries are
not signed. The signing secrets (the certificate and the notary key) are read by one job of the workflow, which builds
nothing, and a macOS binary that is not signed and notarized is never a release asset. Each archive and `SHA256SUMS`
carry a signed build-provenance attestation made by that workflow, over the archives as released: `gh attestation
verify` checks that a file was built by a workflow of this repository and from which commit (`docs/install.md` has the
command and the macOS checks). `install.sh` checks an archive against `SHA256SUMS`, which shows that the download is the
listed file; it does not check the attestation, and whoever can change an archive on a release can change `SHA256SUMS`
beside it. The Homebrew formula carries the SHA-256 of each archive from that file. Dependencies are pinned by
`Cargo.lock`, and `cargo deny` checks their licences, advisories, bans and sources (`deny.toml`). The crates are not
published to crates.io.
