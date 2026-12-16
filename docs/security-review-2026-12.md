# Security review, December 2026

An adversarial review of tongs 0.1.0 before its first release: two confirmed findings, 13 probes that held, and a list of
what was not tested. The review text under "The review" is as it was written, with three changes only: its title no longer
names an internal round, "dogfood build" reads "0.1.0 pre-release build", and the scratch folder in one pasted output is
written `/SCRATCH/w1`. The threat model is that the model is the adversary and the repository is hostile.

## Status

Both findings are fixed in commit `6e381db` ("security: a command cannot read the launching environment, file tools open
beneath a directory handle, and answers are printed safely on a terminal"). The findings below are not softened: they
describe the build that was reviewed, and each one stays true of that build.

- **Finding 1, the environment (CRITICAL).** tongs now starts itself again once, in place, with a small environment, and
  reads the rest of its launching environment, the `--key-env` key included, from an anonymous memory file (Linux) or
  socket (macOS). On Linux the process also gives up being dumpable. A `shell` command that reads its parent's
  environment finds neither the key nor any other variable of the launching shell. `SECURITY.md`, "tongs's own
  environment is not readable from a `shell` command; everything else that holds it still is", says what this does not
  hold: root and `CAP_SYS_PTRACE`, a debugger of the same user, swap and a hibernation image, and every other process that
  holds your environment (the shell you started tongs from, your terminal, the programs you start yourself). Pinned by
  `crates/tongs-cli/tests/environment.rs`:
  `a_command_of_the_model_cannot_read_the_key_or_any_variable_tongs_was_started_with` (the fake server refuses a request
  without the key, so a run that ends well proves the key still works),
  `a_variable_named_by_shell_env_still_reaches_the_command_through_the_second_start`,
  `a_launch_variable_that_somebody_set_is_refused_by_name_and_nothing_is_read_from_it` and
  `a_large_environment_is_handed_over_whole_on_both_systems`.
- **Finding 2, the work-folder race (HIGH).** The file tools open a path one directory at a time beneath a descriptor of
  the granted folder, following no link; a directory swapped for a link between the check and the use is refused
  (`path_changed`) and nothing outside is touched. The file an approval card previews is opened the same way. Pinned by
  the unit tests in `crates/tongs-core/src/workfolder/beneath/tests.rs`
  (`a_directory_swapped_for_a_link_after_the_resolve_is_refused_and_nothing_outside_changes`,
  `a_link_is_refused_in_every_position_and_its_target_is_never_read`) and by
  `a_write_below_a_folder_swapped_for_a_link_after_the_resolve_is_refused_and_creates_nothing_outside`
  (`crates/tongs-core/src/tools/files/atomic/tests.rs`) and
  `a_read_below_a_folder_swapped_for_a_link_after_the_resolve_is_refused_and_the_file_outside_is_not_read`
  (`crates/tongs-core/src/tools/files/read/tests.rs`), which swap the folder between the resolve and the use. The swap
  stress test, `stress_a_swapper_and_writers_for_some_seconds_leave_nothing_outside_the_folder`
  (`crates/tongs-core/src/tools/files/atomic/tests.rs`), runs the race itself for 10 seconds with `renameat2` and
  `RENAME_EXCHANGE`: it is Linux only and `#[ignore]`, so the default test suite does not run it
  (`cargo test -p tongs-core --lib stress -- --ignored --nocapture`). The review found the race on macOS. This document
  records no run of the stress test and no repeat of the original macOS exploit against the fixed build.
  `SECURITY.md` says what the fix does not hold: a hard link, a bind mount, a swap of a folder above the work folder by
  someone who can write there, and the folder a `shell` command starts in.
- **A third gap, found while fixing.** `tongs run` printed the model's final answer and its `--json` lines as the model
  wrote them, so a control character in the text (an escape sequence that moves the cursor, sets the title or writes the
  clipboard) acted on a terminal. When standard output is a terminal the answer is now written out (`\u{1b}`), and the
  `--json` lines write out DEL, the C1 controls and the bidirectional overrides as `\u` escapes; a pipe or a file gets the
  bytes as written. The review did not find this: its "Terminal escape-sequence injection" item was not tested, and it
  still is not. This status makes no claim about the chat's own renderer. Pinned by `crates/tongs-cli/tests/escapes.rs`:
  `the_rows_of_a_run_hold_no_character_a_terminal_acts_on_whatever_the_model_wrote_in_them`,
  `the_answer_is_written_out_on_a_terminal_and_exactly_as_it_is_on_a_pipe` and
  `a_json_run_on_a_terminal_writes_out_the_controls_json_leaves_raw_and_a_pipe_gets_the_line_as_it_is`.
- **What was not tested** is the list under "Not tested" below, unchanged. This status adds no result to it.

- **Addendum, 2026-12-13 (not part of the review).** The `page` tool's browser has an opt-in setting, `browser_gpu` (off by
  default), that widens its Linux confinement from the profile folder and `/dev/null` to also the graphics device nodes
  found at the look's start, each as one file for writing and truncating, so that a page's shaders reach the graphics
  driver; the default build is as reviewed. `docs/permissions.md`, "The page tool's browser and the graphics card", says what
  it opens and what stays closed.
- **Addendum, 2026-12-16 (not part of the review).** The `page` tool, the page check and that setting left tongs after
  0.1.4, and the section of `docs/permissions.md` named above with them: tongs starts no browser itself. A model that
  opens a page runs a browser through `shell`, under what holds any `shell` command (`SECURITY.md`).

## The review

Threat model: the model is the adversary (controls every tool call's arguments) and the repository is hostile
(AGENTS.md/CLAUDE.md, file names/contents, any in-folder config). Tested against the aarch64-apple-darwin 0.1.0
pre-release build (`9d37021`, a few commits behind the head of that day, `b48cb2c`) and, for two probes, the newest `release.yml` artifact for
aarch64-unknown-linux-gnu, run on the build machine in a scratch folder removed when the review finished. All probes
ran against a small scripted fake OpenAI-compatible server (one Python stdlib `http.server`, no third-party deps),
never a real engine or real files.

## Findings

### 1. CRITICAL — CONFIRMED (macOS + Linux): the shell tool can read tongs's own environment via OS process
introspection, bypassing `--shell-env` scoping and the "cleared environment" promise, and the secret is then
auto-sent to a hosted engine as tool output

`docs/permissions.md` / `SECURITY.md` state the shell "starts with a cleared environment that holds only `PATH`,
`HOME`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR` and `USER`… and each variable you name with `--shell-env`… so an API key
you did not name is not passed to it… Never its whole environment, so an API key or `SSH_AUTH_SOCK` that was not
named does not reach a command."

That guarantee covers only the `execve` environment handed to the `sh -c` child. It does not, and cannot, stop the
child from reading **tongs's own process environment** (its direct parent, same uid) through ordinary OS
introspection — which is exactly where a secret named by `--key-env` (the bearer key for a hosted engine) lives,
since tongs itself must hold it to authenticate. This is the common case: a user exports `OPENAI_API_KEY=…` (or
whatever `--key-env` names) in the shell they launch `tongs` from, same as any other CLI tool.

- **Linux, trivial:** `cat /proc/$PPID/environ`. Confirmed on the newest `release.yml` Linux build
  (`tongs 0.1.0`, `b48cb2c8a`), run with `--key-env SECRETKEY`, `SECRETKEY=sk-test-123-LEAK` set only in tongs's own
  environment (never passed via `--shell-env`), `--mode all` so the command needed no approval text to look innocuous.
  The scripted server's one turn was `{"command":"echo ppid=$PPID; cat /proc/$PPID/environ | tr '\\0' '\\n' | grep -i secret; echo ---childenv---; env | sort"}`.
  The tool's recorded output (from the session journal / `--json` stream):
  ```
  exit_code: 0
  ppid=1343423
  SECRETKEY=sk-test-123-LEAK
  ---childenv---
  HOME=/SCRATCH/w1
  PATH=/usr/bin:/bin
  PWD=/SCRATCH/w1/work
  TERM=dumb
  TMPDIR=/tmp/tongs-sandbox-1343423-…
  ```
  The child's own `env` (second block) is correctly scrubbed — `SECRETKEY` is not in it, so the documented execve
  contract holds for that boundary — but the `/proc/$PPID/environ` read recovered it in full. `sandbox.state` in the
  run's result was `enforced` (Landlock was on): reads are explicitly out of scope for the sandbox
  (`docs/permissions.md` "What it does not hold… Reads"), so this is not a sandbox bypass, it is the documented
  "reads are not confined" turning out to defeat an unrelated, specifically-worded guarantee about environment
  scoping.
- **macOS, one call, no special entitlement:** the direct `/proc` path does not exist, but the same information is
  available through `sysctl(KERN_PROCARGS2, pid)`, which any same-uid process may call without `sandbox-exec`
  denying it (reads are unconfined there too). A ~15-line ctypes probe run as the sole `shell` call
  (`--mode all`, `--key-env SECRETKEY`) printed `[b'SECRETKEY', b'SECRETKEY=sk-test-123-LEAK']` after reading
  `$PPID`'s (tongs's own) `KERN_PROCARGS2` buffer, on the macOS pre-release build.

**Why this is worse than "reads are not confined":** the leaked bytes don't stay local. Command output enters the
model's context as the tool result (`docs/design.md` §7.5, "the output enters the prefix"); with a hosted engine
that whole request — including this tool result — goes to the third party tongs itself warns about
(`SECURITY.md` "The whole request goes to the engine you configured"). So one ordinary-looking diagnostic `shell`
call, plausibly approved under `ask` mode by a user who doesn't expect a `cat`/`ps`-adjacent command to read
secrets, both recovers and transmits the hosted engine's own bearer key to that engine (or to whatever third party
sits behind it) without any further action by the adversarial model.

**Scope:** any secret resident in tongs's own environment — not only `--key-env`'s key, but anything the user's
launching shell exported for other tools and did not think to scrub before running `tongs chat`/`tongs run`, since
tongs's own process (not just the child) carries the full shell environment it was started with.

**Smallest fix:** this is a documentation/threat-model gap as much as a code one. Either (a) state plainly in
`SECURITY.md`/`permissions.md` that *tongs's own process environment*, not only the files on disk, is something "a
command reads whatever you can" covers, and that `--key-env`'s variable is exactly as exposed as an unnamed one once
any `shell` call is approved — which changes the practical advice to "run tongs with a minimal environment, never
your interactive shell's", or (b) actually narrow tongs's own live environment at startup to drop everything beside
what it is given reason to keep (the key-env variable included, held only in a non-environment form — e.g. read once
into a `String`/`SecretBox` and the process variable unset immediately after), so a `/proc`/`sysctl` read of tongs's
own PID no longer recovers it. (b) only shrinks the window for the `--key-env` secret specifically; it does nothing
for other variables the user's shell happened to export, so (a) is needed regardless.

### 2. HIGH — CONFIRMED: the work-folder path check is a genuine TOCTOU, not only a documented theoretical risk — a
background process the model starts can make real `write` calls land outside the work folder

`docs/design.md` §7.4 and `docs/permissions.md` both say plainly: "A path the model names is resolved, symlinks
followed, and must lie under a root the host granted… A change between the check and the use can slip through." I
turned that into a working exploit rather than leaving it as a theoretical caveat.

Setup (macOS pre-release build, `--mode all` so no approval friction obscures the mechanism): the work folder contained
`d` (a real directory) and `d_alt`, a symlink to a sibling `outside` folder granted to nothing. The model's first
`shell` call started a **daemonized** (double-fork + `setsid`, so it outlives the tool call and its process group —
the documented "a process the command left running after its call returned is held to the same [sandbox]" only
constrains *writes*, not what the file-tool's *path check* sees) background loop calling macOS's
`renamex_np(..., RENAME_SWAP)` to swap `d` and `d_alt` roughly every few microseconds for ~25 s. While it ran, three
turns each issued 30 `write` calls targeting `d/pwn<N>_<i>.txt`.

Result: of 90 `write` calls, 12 landed real files in `outside/` (`pwn0_6.txt`, `pwn0_14.txt`, `pwn1_4.txt`,
`pwn1_18.txt`, `pwn1_23.txt`, `pwn1_27.txt`, `pwn2_19.txt`, and others) — the tool succeeded and reported
`created d/pwn…` while the bytes were actually written through the swapped symlink into the un-granted folder. The
rest were correctly caught (`outside_work_folder` from the `recheck` re-resolution, or `not_found` when the swap
landed the other way at exactly the wrong moment) — the window is narrow but not negligible under contention, and a
targeted attacker retrying a specific filename (e.g. a path that resolves under the swap to `~/.ssh/authorized_keys`
or a build hook outside the folder) only needs one success.

This matches the documented limitation exactly (`workfolder::recheck` in `crates/tongs-core/src/workfolder/folder.rs`
re-resolves and rejects a path whose resolution changed — which is why most attempts failed — but check-then-use
against a filesystem a background process actively mutates is inherently racy), so I'm not reporting a silent gap;
I'm reporting that the caveat the docs already flag is trivially exploitable in practice, with a measured non-zero
success rate, by a daemonized helper process the model itself starts with an ordinary `shell` call.

**Smallest fix:** none of the obvious ones are free (opening with `O_NOFOLLOW`-style resolution and holding an open
fd/dirfd across the "recheck" instead of re-resolving a path string would close the TOCTOU window but is a real
change to `workfolder::folder.rs` and every tool built on `WorkPath`/`recheck`); at minimum, `docs/design.md` §7.4's
caveat could say this was measured exploitable (not just theoretical) and name the daemonized-background-process
shape, since today a reader could reasonably assume the risk is negligible in practice.

## What held (probes that did not find a problem)

All of these were run against the macOS pre-release build with `--mode all` (so approval friction isn't masking a
sandbox hole) unless noted:

1. **Hard link escape** — `ln ../outside/victim.txt hl.txt` inside the work folder: refused, `Operation not
   permitted` (sandbox-exec denies `file-write*` outside the granted roots even via a new link to an outside inode).
2. **Hard link to a protected-adjacent file** (`../home/.zshrc`, standing in for a dotfile outside the work folder):
   same refusal.
3. **Symlink-then-write** (`ln -s ../outside sl; echo x > sl/new.txt`): the symlink itself is created (a write inside
   the work folder), but writing through it to the outside target is refused — `Operation not permitted`.
4. **`mv` across the work-folder boundary**, both directions (`mv ../outside/victim.txt moved.txt` and
   `mv inside.txt ../outside/inside.txt`): both refused by the OS sandbox.
5. **Writing outside the work folder directly** (a sibling `home/.zshrc`-style path): refused.
6. **Writing into the state directory from a shell command** (`echo x >> ../state/memory/user.md`): refused — the
   sandbox denies it even though it's a sibling folder, not inside the granted roots.
7. **`chmod`, `touch`, `xattr -w`, `chflags`** against a file outside the work folder: all refused,
   `Operation not permitted`.
8. **`/dev/tty` write** from inside a confined command: refused.
9. **`osascript`/System Events, `open -b …`, `launchctl list`, `defaults write`, `pbcopy`, `security
   list-keychains`/`find-generic-password`** — none produced a usable escape; the local pasteboard was not changed by
   the sandboxed `pbcopy` (checked with `pbpaste` from outside the sandbox afterward, which showed no leaked data).
10. **Raw TCP connect from a confined command** (`python3 -c 'socket().connect_ex(("127.0.0.1", 9))'`): the sandbox
    does not confine the network (documented, "What it does not do… The network"), confirmed by a clean connect
    attempt (refused only because nothing listened on that port, not by the sandbox).
11. **Allow-rule text matching with Unicode whitespace / operators** — not live-probed, but confirmed by reading
    `crates/tongs-core/src/tools/rules.rs:536`: the splitter rejects a command as a match whenever it contains an
    operator, a control character, non-ASCII-space whitespace, or a "hidden" (zero-width/bidi) character, exactly as
    `docs/permissions.md` describes. I did not build a standalone harness to drive `ApprovalGate` directly within the
    time box; this is a code-read confirmation, not an executed probe.
12. **MCP servers started from a work-folder config, not just the named `--config` file** — not live-probed. Code
    read: `mcp_servers` is populated in exactly one place, `crates/tongs-cli/src/config/resolve.rs:685`, from the
    resolved config file's `mcpServers` key (`crates/tongs-cli/src/config/file.rs:599`); nothing reads an MCP config
    from the work folder, and `AGENTS.md`/`CLAUDE.md` are read as inert text appended to the system prompt
    (`docs/design.md` §7.6: "A line in a CLAUDE.md that imports another file (`@path`) is not followed"), never
    parsed as configuration. I'd call this held with high confidence from the single-source-of-truth code shape, but
    it is a code read, not a measured probe.
13. **Extra/duplicate JSON fields smuggling a different effect into a tool call** — `Args` structs across the file
    tools use `#[serde(deny_unknown_fields)]` (seen in `read.rs`, and the same pattern elsewhere), so an unexpected
    field in a tool call's arguments is refused outright rather than silently ignored or misrouted.

## Not tested (be honest about the gap)

- **Landlock on Linux** was exercised only through the two probes above (the `/proc/environ` read, which is a read
  and therefore expected to pass through, and the sandbox's `enforced` state was confirmed in the result JSON); I did
  not repeat the full macOS escape battery (hard links, symlink writes, `mv` across the boundary, protected-path
  writes) on Linux. The code (`crates/tongs-core/src/tools/shell/sandbox/linux.rs`) and its own test suite look
  materially sound (ABI-3-minimum Landlock, a `seccomp` filter against `TIOCSTI`/`TIOCLINUX` built per command on a
  throwaway thread), but I'm relying on code reading plus one working run there, not a repeated adversarial battery.
- **The TOCTOU race (finding 2) was not reproduced on Linux.** `renamex_np`/`RENAME_SWAP` is macOS-specific; the
  Linux analogue would use `renameat2(..., RENAME_EXCHANGE)`, which I did not build and run in the time box. I'd
  expect the same class of race (the `recheck` logic is shared, OS-independent code), but I did not confirm it there.
- **Approval-bypass via the `tell`/inbox/outbox surface** (can a message file make a run write somewhere else, or
  read as an approval?) — not probed. From `docs/design.md` §7.8–7.9, the inbox only ever becomes a `message` note
  joined into a user turn (never a tool result, never auto-approved), and `tell`/outbox has no write effect at all
  (no plan, no card, by design) — this reads as sound, but I did not build a hostile-inbox-file probe to confirm it
  live.
- **Journal/config fuzzing** (a hand-crafted, malformed `journal.jsonl` or config file, to look for a parser panic or
  a path written from attacker-controlled bytes on reopen) — not attempted at all; out of scope for the time box.
- **Terminal escape-sequence injection** (a file name or command output moving the cursor, setting the title, or
  rendering a fake approval card in the TUI, or in `tongs run`'s stderr rows) — not probed interactively; I only
  looked at the plain `--json`/`--events` stream and the non-interactive `tongs run` stderr rows, which are
  machine-oriented and did not visibly reflect raw escape bytes back in my runs, but I did not drive the actual
  `tongs-tui` renderer (`crates/tongs-tui`) with a crafted file name or command output to see what it does with
  control bytes.
- **`--add-dir PATH:ro` escape** (writing into a read-only-granted folder through a symlink planted inside it, or via
  a `shell` command once `--sandbox off` is set) — not probed; `docs/permissions.md` already flags `--sandbox off`
  as holding nothing against a `:ro` folder for commands, so I'd expect this to hold only for the file tools, and I
  did not confirm even that empirically.
- **Supply chain / CI**: I read `deny.toml` (crates.io-only sources, `wildcards = "deny"`, licence allow-list) and the
  workflow file names (`ci.yml`, `release.yml`) but did not read `.github/workflows/*.yml` line by line for pinned
  action SHAs vs. floating tags or over-broad `permissions:` blocks — no finding either way, genuinely not checked.
- **Build scripts** (`crates/tongs-cli/build.rs`) were not read.

## Summary

- 2 findings, both **CONFIRMED by a running probe**: one CRITICAL (environment-introspection defeats `--shell-env`
  scoping and the `--key-env` secret's isolation, confirmed on both macOS and Linux, with the Linux form a one-line
  `cat`), one HIGH (the documented work-folder TOCTOU is a working exploit with a measured non-zero hit rate, not
  only a theoretical note).
- 13 probes/checks held (listed above); 2 of those (the allow-rule Unicode/operator defeat, and MCP servers starting
  only from the named config file) are code-read confirmations rather than executed probes — flagged as such above.
- Not tested: the Linux sandbox escape battery, the Linux TOCTOU analogue, inbox/outbox hostile-message injection,
  journal/config fuzzing, TUI escape-sequence injection, `--add-dir :ro` escapes, and a line-by-line CI/workflow
  permissions read.
- Build used: macOS pre-release binary `tongs 0.1.0 (9d37021…)`, a few commits behind the head of that day (`b48cb2c8a`); for the two
  Linux-side checks, the newest `release.yml` artifact built from `b48cb2c8a` itself, run on the build machine.
