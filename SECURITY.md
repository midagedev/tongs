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
  it, and it cannot read tongs's own environment either (the next item). A name you give reaches the MCP servers too, and
  tongs tells the model which extra names the shell has (names, not values). Its standard input is closed and it runs in its own process group. In the mode `ask` (the default) every
  command asks before it runs; the modes `all` and an `allow` rule of your config file let one run without asking
  (`docs/permissions.md`). There is no `shell` on Windows, and no Windows build.
- **tongs's own environment is not readable from a `shell` command; everything else that holds it still is.** A command
  is a child of tongs, and a process of the same user can read its parent's environment through the system
  (`/proc/PID/environ` on Linux, `sysctl(KERN_PROCARGS2)`, which `ps eww` uses, on macOS): that would hand the model the
  key `--key-env` names and every variable of your shell, and with a hosted engine send them on. So the first thing tongs
  does is start itself again, once, in place (`exec`: the same process, terminal and process group, not a child) with a small
  environment (`PATH`, `HOME`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR`, `USER`, `COLORTERM`, `NO_COLOR`, `SSL_CERT_FILE`,
  `SSL_CERT_DIR`, `RUST_BACKTRACE`, and `TONGS_LAUNCH`, which names a descriptor and holds no secret). The rest, the key
  included, is read once from an anonymous memory file or socket (no name, never on disk) and held in memory. On Linux the process also gives up being dumpable
  (`PR_SET_DUMPABLE`), so a process of the same user can read neither its `/proc/PID/environ` nor its memory
  (`/proc/PID/mem`), and no core file holds the key. What this does not hold: root and a process with `CAP_SYS_PTRACE`;
  a debugger of the same user (on macOS `lldb` with Developer Tools access may attach to a program that is not signed
  with the hardened runtime, which a binary built from source is not; the release's macOS binaries are signed with it
  (the signing step sets it and the release workflow's `verify-mac` job checks that the flag is on), and whether that keeps
  a debugger of the same user out was not tested here; tongs does not set `PT_DENY_ATTACH`); swap and a hibernation image; and
  **every other process that holds your environment**: the shell you started tongs from, your terminal, and the programs
  you start from inside tongs yourself (a `!` line, `$EDITOR`), which get your whole environment. A command of the model can
  read such a process's environment while it runs, as it can read any file of yours. An environment that the system's
  memory or socket buffers cannot take (more than the 8 MiB macOS allows a socket, far over what one `exec` can start
  with) is refused by name (`launch_environment_too_large`), never cut, and a `TONGS_LAUNCH` that you set by hand is
  refused by name. `docs/design.md`, section 7.5, has the design.
- **The work folder binds the file tools, not a process a `shell` command starts.** A path the model names is resolved,
  symlinks followed, and must lie under the work folder; the file tools (`read`, `list`, `grep`, `write`, `edit`,
  `move`) then open it through a descriptor of the granted folder, one directory at a time with no link followed, so a
  directory swapped for a link between the check and the use is refused (`path_changed`), never a place outside
  (`docs/design.md`, section 7.4); the file an approval card previews is opened the same way. Frozen globs (`--freeze`,
  `permissions.frozen`) extend beyond the file tools: on macOS Seatbelt denies shell writes to frozen paths before they
  happen, and on every OS (Linux, macOS as a second line, `--sandbox off`, MCP tools, and stop checks) tongs captures a
  bounded baseline at run start (10,000 files / 64 MiB; `--freeze-detect-only` opts into hash-only detection past those
  bounds), detects post-call changes via `beneath::Dir` without following symlinks, restores modified/deleted files and
  removes newly created frozen files, and fails the run loudly with exit 82 (`frozen_restore`) if a restore fails.
  Limits of frozen paths: under detect-and-undo (where the kernel did not prevent the write up front), reads made inside
  the same command after it mutated a frozen file see the changed bytes before tongs puts them back; `.git` history and
  refs can still be rewritten by `git` commands; and `--freeze-detect-only` reports changes without restoring them. What
  the work-folder check itself does not hold: a hard link, a bind mount, a swap of a folder above the work folder by
  someone who can write there, and the folder a `shell` command starts in. `--work` defaults to the current folder:
  started from your home folder, the model can read everything under it.
- **A page tongs opens runs its scripts in a real browser.** The `page` tool and the check before a turn ends open a
  work-folder file, or a `localhost`, `127.0.0.1` or `[::1]` address, in a Chrome-family browser found on your machine,
  headless. What holds it:
  - **Its own profile, thrown away.** Each look gets a fresh profile folder, removed afterwards, with extensions, sync
    and default apps off (`--disable-extensions`, `--disable-sync`, `--disable-default-apps`). The folder is made by
    the look itself, with mode 0700 and 48 random bits in its name, in your temp folder or, where that is too deep for
    the socket the browser makes below it (a macOS temp folder is), in `/tmp`; a name that exists there, a link
    included, is never used or followed, and `/tmp`'s sticky bit keeps other users from moving it. `HOME`, `TMPDIR`,
    `MAC_CHROMIUM_TMPDIR`, `XDG_CONFIG_HOME` and `XDG_CACHE_HOME` point at that folder, so your own browser's profile, cookies and saved
    passwords are not opened, and the system's keychain or keyring is not asked for keys. Downloads are refused.
  - **What it can write.** On Linux, with the sandbox on, the browser runs under the rules a `shell` command runs
    under, narrowed to its profile folder: it can write there and to `/dev/null`, and not in the work folder or anywhere
    else, with one addition that is off by default: with the config key `browser_gpu` set to `on` (or `TONGS_BROWSER_GPU=on`),
    a look that asks the browser to draw on the machine's graphics card also lets it open the graphics device nodes
    found at the look's start (`/dev/dri/*` and `/dev/nvidia*`, one node at a time) for writing and truncating, and
    nothing that creates, removes or renames a file, and no folder. A page's shaders then run in the browser's GPU
    process against the graphics driver's interface to the device, as in any browser on a machine with a card; the
    default, `off`, keeps the browser to the profile and `/dev/null`, and it draws in software. `docs/permissions.md`
    ("The page tool's browser and the graphics card") says what the grant opens and what stays closed. On macOS, or with
    the sandbox off, tongs does not confine it: its own files go to the profile, and nothing stops it writing elsewhere.
  - **What it can read.** The browser itself can read every file you can: the sandbox holds writes, not reads, as it
    does for `shell`. What a page can load from disk is held by tongs: every `file://` request outside the work folder
    is refused (through the browser's request interception) and listed in the result as refused; a `localhost` page
    cannot load `file://` at all (Chrome's own rule). Chrome has no switch that holds `file://` to a folder; it has one
    that widens it (`--allow-file-access-from-files`), which tongs does not pass. A test in the real browser checks the
    refusal.
  - **The network is open.** A page's scripts may load from and send to any address, a CDN and your local network
    included.
  - **Bounds.** The browser has 30 s to answer and a look then ends 20 s after that answer, and at once when the
    browser's process ends (with what it wrote to its standard error); the browser runs in its own process
    group, which is killed at the end. Run as root, tongs starts the browser with `--no-sandbox`, since Chrome's sandbox
    refuses root, and the result says so.
  - **The browser's own sandbox stays on.** Chrome keeps a page's scripts in renderer processes that cannot read your
    files or start programs. Where that sandbox cannot start (on Ubuntu 23.10 and later, AppArmor keeps a program it has
    no profile for from making user namespaces, and a downloaded Chromium has no setuid helper), the browser ends at
    start; tongs names it (`browser_no_sandbox`, with the cause and the fix, when the browser's error line reaches
    it; with nothing on the browser's standard error the look can end as `did not answer in time`, a known gap in
    0.1.0) and does not start it again with `--no-sandbox`. tongs's own confinement does not replace it: on Linux it
    holds the browser's writes, not its reads or the network, so a page that broke out of a renderer could read your
    files and send them. To use `page` there, give the browser an AppArmor profile that allows user namespaces or
    install its setuid sandbox helper.
  - **When it asks.** A `page` call asks in the modes `ask` and `edits`, and runs without asking in `all` or under an
    allow rule `page`. The check before a turn ends opens a page only where a `page` call would run without asking;
    elsewhere it says `not checked` and how to allow it, and puts no question to you. It asks in `edits` because of the
    network: a page the model wrote can send what the model has read (in `edits`, any file of the work folder, read
    without asking) to any address, which no edit can do. `--no-page-check` or `page_check` `off` turns the check off.
  - **Where it was tested.** The confinement above was tested on Linux, as root and as an unprivileged user (where
    the browser's sandbox could not start and was named); on macOS nothing here was run.
- **`read`, `list` and `grep` inside the work folder do not ask.** A file such as `.env` is not excluded. With a hosted
  engine, whatever the model reads is sent to that engine.
- **A stop check runs a command you named, as a `shell` call of the model's.** With `stop_checks` in the config file
  (`docs/config.md`, "Stop checks"), tongs runs each row's command before it accepts the end of a model's turn, once a
  file the row's `when` glob names is written, edited or moved. It runs as the model's `shell` calls do: `sh -c` under
  your user, in the work folder, with the sandbox where this machine can enforce it and the shell's environment (never
  your whole one), for the row's `timeout` (120 s unless written, 600 s at most), and only where a `shell` call would run
  without asking: in mode `all`, under an allow rule that names it (for example `shell(cargo test)`), or under an
  "always" you answered to a `shell` call with the very same command. In `ask` and `edits` a row no rule allows never
  runs: the turn ends with `not checked:` and the ways to allow it, and you are asked nothing; a deny rule or plan mode
  holds it the same way. **The rule is your explicit grant, and it does more than it looks to:** it turns
  `shell(cargo test)` into a run that the model's own edits trigger, and that command runs files the model wrote (tests,
  build scripts), which can read and send whatever you can, as any `shell` command can. Name a check only with a command
  you would let the model run, keep its glob to the files that command reads, and expect its output to reach the
  engine: what a check hands back goes into the next request. What a check cannot do: run with your environment, run
  outside the sandbox a `shell` call gets, outlive its time or the run (a signal or `--timeout` ends it with the run), or
  know what a `shell` or MCP call wrote: a row is due after any such call ran, whatever its glob, so the allow rule
  runs the row's command after the model's shell calls too, not only after its file edits.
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
- **Project skills are instructions from the repository you opened.** Just like `AGENTS.md` and `CLAUDE.md`, project
  skills under `<work folder>/.tongs/skills`, `.agents/skills` and `.claude/skills` come from the work folder itself:
  their names and descriptions enter a new session's system text, and the model can load their bodies through the
  `skill` tool without asking. `--no-project-file` drops all three project skill folders along with `AGENTS.md` and
  `CLAUDE.md` (keeping your user skills); `--no-skills` (or `"skills": "off"` in config) disables skill discovery
  altogether. When the model loads a skill whose folder lies outside the work folder (such as a user skill under
  `~/.agents/skills`), the `skill` tool grants **read-only** access to that skill's folder so `read`, `list` and `grep`
  can open its companion files; `write`, `edit` and `move` into it are refused (`read_only`), and the OS sandbox's
  writable roots are never widened.
- **Lifecycle hooks run outside the work-folder sandbox with your own user permissions.** Hooks from your user config
  file (`hooks`) and trusted repository hooks (`.tongs/hooks.json`, or read-only `.claude/settings.local.json` /
  `.claude/settings.json`) execute their command argv directly (compatible repository hook entries written as shell
  strings are wrapped explicitly as `["/bin/sh", "-c", "..."]` and shown verbatim in the trust prompt before you
  decide), using tongs's allow-listed environment plus per-hook `env` (repository hooks may not set `env`) and Unix
  process-group kill on timeout or cancellation (`docs/hooks.md`). They are not confined by the work-folder sandbox:
  once trusted, a hook can read, write, or reach the network with your own rights. Repository hooks never run before
  explicit per-folder SHA-256 trust (saved under `trusted_project_hooks` in `tongs chat`, or passed per run with
  `--trust-project-hooks=<sha256>` in `tongs run`); that SHA-256 verifies the hooks file itself, not external scripts
  inside the repository that a hook's command invokes. Hooks can never widen tool permissions, and `--no-hooks` (or
  `"hooks": "off"`) disables them altogether.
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
