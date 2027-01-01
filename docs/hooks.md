# Lifecycle hooks

Hooks let you run your own local commands at eight boundaries of a `tongs` session — to inject context, block a prompt,
deny, force approval on, or safely rewrite a tool call, filter or annotate tool output after a tool runs, send the model
back before it stops, steer compaction summaries, observe session close, or fire detached notifications when `tongs`
waits for you.

Hooks come from your user config file (`hooks`) and, only after explicit per-folder SHA-256 trust, from a repository's
hooks file. They cost zero processes and zero request bytes when unused or disabled (`--no-hooks` or `"hooks": "off"`).
Inside a session of battle, `tongs chat` also calls `battle hook` at four of them with nothing configured
(`docs/chat.md`). At `user_prompt` it does so before your own hooks run, so battle, a program on your machine, sees a
prompt that your hook then blocks. The same two switches turn that off, and `/hooks` does not list it.

## Trust model

- **User config runs as configured.** `tongs` loads your personal hooks from your user config file (`docs/config.md`).
- **Repository hooks are gated by explicit per-folder SHA-256 trust.** A repository may carry hooks in
  `.tongs/hooks.json` or, read-only, in a compatible repository settings file (`.claude/settings.local.json`, then
  `.claude/settings.json` when it has a `"hooks"` object). `tongs` refuses a hooks file that is itself a symbolic link, and one
  larger than 256 KiB. A folder on the way to it (`.tongs`, `.claude`) may be a link: trust is for the bytes that were read.
  - **Never run before trust:** untrusted repository hooks are never loaded or executed — including `session_start`.
  - **Interactive startup prompt:** when `tongs chat` opens a folder with untrusted or changed repository hooks, it
    prints every hook's event, matcher, and full command and asks once before starting the session. Your decision is saved
    in your user config file under `trusted_project_hooks`, keyed by both the canonical work folder path and the exact
    SHA-256 digest of the file. Any edit to the hooks file changes its hash and asks again.
  - **Untrusted state & live toggle:** if you decline, `tongs` loads none of the repository's hooks and shows one start
    row: `hooks: N in this repository, not trusted (/hooks trust)`. Inside `tongs chat`, `/hooks` lists every untrusted
    repository hook with its full command and short SHA-256 (never just a count). Running `/hooks trust` re-reads the
    file from disk, prints every hook's event, matcher, full command, and short SHA-256, and asks you to confirm with
    `/hooks trust <short_hash>` — it never trusts on bare `/hooks trust`, and refuses if the file changed on disk before
    confirmation. `/hooks untrust` unloads repository hooks immediately. If saving the trust decision to your user
    config file fails, `tongs` keeps trust for the current session and shows a visible row
    (`trust kept for this session only: <reason>`).
  - **No `env` and no control/directional characters in repository hooks:** repository hooks may not set an `env`
    object (preventing hidden `PATH`, `LD_PRELOAD`, or `NODE_OPTIONS` overrides; user hooks in your personal config file
    keep `env`), and any control character or bidirectional override in a repository hook's name, matcher, or command is
    refused by name (`project_hooks_control_chars`) before trusting or running. Trust prompts also sanitize every printed
    field.
  - **Protected paths & remaining risk:** repository hook files (`.tongs/hooks.json`, `.tongs/hooks`,
    `.claude/settings.json`, `.claude/settings.local.json`, `.claude/hooks*`, `.agents/hooks*`) and their parent
    directories are protected paths (`protected: repository hooks`, like `.git`) so the model cannot edit or move them
    without asking (in every mode except `all`). **Remaining risk:** trusting a repository hooks file verifies the exact
    SHA-256 of the hooks file itself, not an external script inside the repository that a hook's command invokes; once
    trusted, a hook runs outside the work-folder sandbox with your own user permissions.
  - **Headless runs never prompt:** `tongs run` skips untrusted repository hooks and prints a notice on stderr naming the
    file and the exact `--trust-project-hooks=<sha256>` flag needed to trust that file for the run. Passing
    `--trust-project-hooks=<sha256>` trusts the file only when its SHA-256 matches that exact hex digest.
  - **Same limits, visibly marked:** trusted repository hooks run under the exact same limits as user hooks (deny, ask,
    or re-planned rewrite only; never widen permissions) and are marked `project` in `/hooks` and `(project)` in every
    transcript row they cause.
  - **Unsupported repository hook paths are never silent:** legacy or unsupported paths (`.tongs/hooks`,
    `.agents/hooks.json`, `.agents/hooks`, `.claude/hooks.json`, `.claude/hooks`) are ignored with a visible
    `project_hooks_ignored` notice.
- **Direct execution, no shell.** Each hook's `command` is an array of strings (program first, then arguments) passed
  directly to the operating system without `sh -c`. (Compatible repository hook entries written as shell strings are
  wrapped explicitly as `["/bin/sh", "-c", "..."]` and shown verbatim in the trust prompt before you decide.)
- **Allow-listed environment.** Every hook starts from a cleared environment containing only `tongs`'s allow-listed
  variables (`PATH`, `HOME`, `LANG`, `LC_ALL`, `TERM`, `TMPDIR`, `USER`, the toolchain folders `SECURITY.md` lists, plus any names you listed in `shell_env`),
  merged with the hook's own `env` entries. `tongs config` prints hook variable names only, never their values.
- **Process-group teardown.** On Unix, each hook runs in its own process group. On timeout or cancellation, `tongs`
  sends `SIGTERM` to the whole process group, waits 500 ms, and then sends `SIGKILL`, leaving no grandchild process
  behind; if the hook future is dropped abruptly, its guard sends `SIGKILL` to the process group immediately.
- **A hook that has spoken has answered when its program ends**, and so has one that failed, and any `session_end` or `notify`
  hook. A process that it left, and that still holds its output open, is given 500 ms and then ended with the hook's process
  group; what was printed until then is the answer. A hook that exits 0 and has printed nothing is waited for until its
  timeout while such a process lives, because the verdict may come from there; if none comes, the hook fails as
  `hook_timeout`. Redirect the output of a program that is to stay (`server >/dev/null 2>&1 &`). A process that left the group
  (`setsid`) is not ended.
- **Hooks never widen permissions.** A `pre_tool` hook can pass, force an approval ask, deny, or rewrite arguments (which
  are then re-planned and checked from scratch). It has no `allow` action: it cannot override a `permissions.deny` rule,
  `plan` mode, protected-path guards (`.git`, the config file, the state directory), the sandbox, or the work-folder
  boundary: a rewrite that points `read` at a file outside the work folder is `hook_bad_rewrite`, unless the model's own
  call named that file. A hook-forced approval prompt offers no "always" grant.

## Configuration

Add a `hooks` object to your user config file (`docs/config.md`):

```json
{
  "hooks": {
    "session_start": [
      {
        "name": "git-branch",
        "command": ["/path/to/git-branch-hook"]
      }
    ],
    "pre_tool": [
      {
        "name": "block-force-push",
        "matcher": "shell(git push *)",
        "command": ["/path/to/check-push"],
        "timeout": 5
      }
    ],
    "post_tool": [
      {
        "name": "trim-logs",
        "matcher": "shell",
        "command": ["/path/to/trim-logs"]
      }
    ],
    "stop": [
      {
        "name": "verify",
        "command": ["/path/to/verify-hook"],
        "timeout": 30,
        "env": { "STRICT": "1" }
      }
    ],
    "notify": [
      {
        "name": "desktop-ping",
        "command": ["/path/to/notify-hook"]
      }
    ]
  }
}
```

Disable all configured hooks in the file with `"hooks": "off"`, or for one command with `tongs chat --no-hooks` or
`tongs run --no-hooks PROMPT`. Run `tongs config` to inspect active hooks and `trusted_project_hooks` without revealing
any `env` values.

Every config error (unknown event name, unknown hook key, empty `command`, `matcher` on a non-tool event, invalid
matcher syntax, out-of-range `timeout`, more than 16 hooks on one event) fails at startup with a named refusal pointing
at the exact key path (for example `hooks.pre_tool[0].matcher`).

### Matcher grammar (shared with `permissions`)

`matcher` is allowed only on `pre_tool` and `post_tool` (omitting it matches every tool). It uses the exact same parser
as `permissions` (`docs/permissions.md`):

- `*` matches every tool.
- A built-in tool name (`read`, `list`, `grep`, `write`, `edit`, `shell`, `remember`, `forget`, `todo`, `tell`,
  `skill`) matches calls to that tool. `move` and `page`, tools up to 0.1.4, still load in a matcher and match no call.
- `shell(PROGRAM ARG)` or `shell(PROGRAM ARG *)` or `shell(*)` matches shell commands by word prefix; like a deny rule,
  a compound command (`;`, `&&`, `|`, etc.) matches if any segment matches, so a hook guarding `shell(rm *)` catches
  `echo hi; rm -rf build`.
- `mcp__SERVER__TOOL` matches one MCP tool; `mcp__SERVER__*` matches every tool of that server.

## Lifecycle events

Hooks on an event run sequentially in config order (user hooks first, then trusted repository hooks). On `user_prompt`
(`block`), `pre_tool` (`deny`), and `stop` (`continue`), the first hook that stops the chain wins and later hooks for
that event do not run. On `pre_tool`, if an earlier hook returns `ask` or `rewrite`, later hooks still run so a later
`deny` can still win; at most one rewrite is allowed per tool call (a second rewrite attempt emits `hook_bad_rewrite` and
keeps the first rewrite), and a rewritten call is **not** re-sent to earlier `pre_tool` hooks (it goes straight to
re-planning and the normal permission path).

**Fail-open on hook errors:** when a hook fails to start, exits with an error status other than 2, times out, or writes
invalid JSON, `tongs` reports the failure visibly and **lets the call or turn continue** (fail-open) — the only
exception is an invalid `pre_tool` argument rewrite, which denies the call so unrewritten arguments never run silently.
Write security guard hooks to fail closed by catching their own errors and exiting 2 (or returning `"decision": "deny"`).

| event | compat `hook_event_name` | when it fires | allowed verdicts | journal / model effect |
|---|---|---|---|---|
| `session_start` | `SessionStart` | first prompt of a new session (`new`), first new prompt after reopen (`continue`), or right after compaction (`compact`); never on passive reopen/replay | `pass`, add `context` | `hook` journal entry sent to model |
| `user_prompt` | `UserPromptSubmit` | before a user prompt enters the journal | `pass`, add `context`, `block` | `block` refuses prompt (exit 80 in `tongs run`) and writes nothing to the journal; `context` adds `hook` entry before `user`. A prompt stopped while this hook or `session_start` runs is not in the session either: the chat says so, and `tongs run` on stderr (a second signal ends it before it can, and `--json` has no line for it), and a stopped `session_start` runs again with the next prompt |
| `pre_tool` | `PreToolUse` | after a tool call is planned and before the approval gate | `pass`, `ask`, `deny`, `rewrite` (at most 1 per call) | `deny` bars call (`denied_by_hook`) and returns reason to model; `ask` forces approval (no `always`); `rewrite` re-plans from rewritten arguments through the normal permission path, journals both original and rewritten arguments (`tool_rewritten`), and denies the call on invalid schema or work-folder escape (`hook_bad_rewrite`) |
| `post_tool` | `PostToolUse` | after a tool call finishes | `pass`, `replace` (shorter or equal bytes), add `feedback` | `replace` substitutes shorter-or-equal text for the model while journaling the original (`tool_filtered`); longer output fails as `hook_filter_too_long` and keeps the original; `feedback` appends a deferred `hook` entry after all `tool` entries of the turn |
| `stop` | `Stop` | before accepting the end of a model turn | `pass`, `continue` | `continue` appends `hook` entry and sends model back, bounded to 2 returns per run (`stop_bound_reached` on further requests) |
| `pre_compact` | `PreCompact` | before building a compaction summary request (`manual` or `auto`) | `pass`, add `instruction` | single bounded line appended to the compaction summary instruction |
| `session_end` | `SessionEnd` | when a headless run finishes or an interactive chat exits or switches sessions | observe only (`pass`) | never writes to the journal; failures are shown visibly; a chat waits 5 s for these hooks, whatever their timeout, answers no key until then, and says when it ended one; a signal to `tongs run` ends this hook, and the later ones and `notify` do not run; a row on stderr says so, and the result of the run, which has ended, stays as it is |
| `notify` | `Notification` | detached when `tongs` waits for the person (`approval`, `question`, unfocused `turn_ended`, or headless `run_ended`) | observe only (stdout ignored) | runs detached from the turn with 5 s default timeout; cannot block or add context; failures and timeouts are reported visibly; one that still runs when its session is left (`/new`, a change of session) or the chat ends is ended with it, without a word |

**Replay & journal compatibility.** Opening or replaying a saved session (`tongs chat -c`, `tongs chat --session ID`,
`tongs sessions export ID`) never re-runs hooks. Context, feedback, and stop-return entries live under their own `hook`
journal entry kind, and filtered results (both original and filtered text) and argument rewrites (both original and
rewritten arguments) live under their own `hook_effect` side entry kind, replaying byte-for-byte without running any
script. Because `hook` and `hook_effect` are new entry kinds, a session that used hooks does not open in `tongs` 0.1.1
or 0.1.2 — older builds refuse those lines by name (`unknown_kind`) and prompt you to upgrade `tongs`. Sessions that
never ran hooks write neither kind and stay unchanged.

## Protocol (stdin, stdout, stderr, exit codes)

### Stdin (JSON object)

Every hook receives one UTF-8 JSON object on stdin and closes stdin immediately (a script that exits before reading
stdin does not fail on `EPIPE`). All invocations carry:

- Canonical fields: `event`, `session_id`, `work_folder`.
- Widely used compatibility aliases: `hook_event_name` (PascalCase name in the table above), `cwd` (same as
  `work_folder`).

Event-specific fields:

- `session_start`: `source` (`"new"`, `"continue"`, or `"compact"`).
- `user_prompt`: `prompt`.
- `pre_tool`: `tool_use_id`, `tool_name`, `tool_input`, `tool_arguments`, `effects` (structured summary of
  planned effects).
- `post_tool`: all `pre_tool` fields (carrying the rewritten arguments if `pre_tool` rewrote the call) plus
  `result_text` (the full tool output sent to the model — built-in `read` and `shell` default to 30,000 B caps, less
  on a window under 61,440 tokens (an eighth of it at 4 bytes a token); capped
  at 256 KiB on stdin), `result_bytes` (exact UTF-8 byte length of the full tool output — the ceiling `replace` must
  not exceed), `result_head` (first 4 KiB), `result_truncated` (whether `result_head` was cut at 4 KiB), `exit`,
  `is_error`, `error_name`, and `tool_response` (`{ "text": ..., "text_head": ..., "bytes": ..., "truncated": ...,
  "exit": ..., "is_error": ..., "error_name": ... }`). Under a `--timeout` the line of the time left that ends a turn's
  last result in the journal (`[tongs: … left of this run's …]`) is added after the hook ran: no field holds it, an
  output's or a refusal's, and a `replace` is not counted against it.
- `stop`: `stop_reason`, `stop_returns`, `stop_returns_max`, `stop_hook_active` (`true` when `stop_returns > 0`),
  `last_assistant_message` (bounded to 4 KiB).
- `pre_compact`: `trigger` (`"manual"` or `"auto"`), `summarized_turns`.
- `session_end`: `reason` (`"done"`, `"cancelled"`, `"exit"`, `"switched"`, or `"error"`).
- `notify`: `kind` (`"approval"`, `"question"`, `"turn_ended"`, or `"run_ended"`), `notification_type` (compatibility
  alias of `kind`), `session_name`, `reason` (one-line summary), and `message` (compatibility alias of `reason`).

### Exit codes and stdout / stderr

- **Exit 0, empty or whitespace-only stdout:** `pass` (draws nothing, emits no event). On `notify`, stdout is ignored
  entirely on exit 0.
- **Exit 0, plain non-JSON stdout on `session_start` and `user_prompt`:** trimmed UTF-8 text whose first non-whitespace
  character is not `{` is treated as added context, bounded to the 4 KiB UTF-8 head and journaled as a `hook` entry
  just like `{"context": "..."}`. Text starting with `{` is always parsed strictly as a JSON object (broken JSON never
  falls back silently to plain text). All other events (`pre_tool`, `post_tool`, `stop`, `pre_compact`, `session_end`)
  still require empty stdout or a JSON object.
- **Exit 0, JSON object on stdout:** structured verdict. Unknown keys are rejected by name (`hook_bad_output`) so
  typos and unsupported fields are never silently ignored. Optional boolean `suppressOutput` is accepted on all events.
  - Native tongs fields:
    - `session_start`: `{"context": "..."}`
    - `user_prompt`: `{"context": "..."}` or `{"decision": "block", "reason": "..."}`
    - `pre_tool`: `{"decision": "pass"}`, `{"decision": "ask", "reason": "..."}`, `{"decision": "deny", "reason": "..."}`,
      or `{"arguments": {...}}` (optionally combined with `"decision": "ask"` and `"reason"`)
    - `post_tool`: `{"feedback": "..."}` and/or `{"replace": "..."}` (`replace` must be shorter or equal in UTF-8 bytes
      to the tool's output; a longer string fails as `hook_filter_too_long` and leaves the original intact)
    - `stop`: `{"decision": "pass"}` or `{"decision": "continue", "reason": "..."}`
    - `pre_compact`: `{"instruction": "..."}`
    - `session_end`: `{}` (empty object)
    - `notify`: stdout ignored on exit 0
  - Compatibility shapes accepted on exit 0:
    - Top-level `additionalContext` on `session_start`, `user_prompt`, `post_tool`, and `pre_compact`.
    - Top-level `updatedInput` and `hookSpecificOutput.updatedInput` on `pre_tool` (equivalent to `arguments`; supply at
      most one rewrite field per response).
    - `hookSpecificOutput.replace` and `hookSpecificOutput.updatedMCPToolOutput` on `post_tool` (equivalent to `replace`,
      subject to the same shorter-or-equal byte bound).
    - `hookSpecificOutput` containing `hookEventName` (optional; verified against the current event), `additionalContext`
      (on `session_start`, `user_prompt`, `post_tool`, `pre_compact`), `instruction` (on `pre_compact`),
      `permissionDecision` (`"deny"`, `"ask"`, or `"allow"` on `pre_tool`), and `permissionDecisionReason`.
    - `"allow"` in `decision` or `permissionDecision` on `pre_tool` is treated strictly as `pass` — it never widens
      admission past `permissions.deny`, `plan` mode, protected paths, or the approval gate.
    - `decision: "block"` with `reason` on `user_prompt`, `pre_tool` (maps to `deny`), `post_tool` (attaches `reason` as
      feedback), and `stop` (maps to `continue`).
- **Exit 2:** uses stderr (bounded) as the reason:
  - `user_prompt`: `block`
  - `pre_tool`: `deny`
  - `stop`: `continue`
  - `post_tool`: attaches bounded feedback for the model (empty stderr is a `hook_exit` failure)
  - `session_start` / `pre_compact` / `session_end` / `notify`: recorded as a named failure (`hook_exit`) because those
    events do not block.
- **Any other non-zero exit, signal, timeout, spawn error, invalid JSON, unknown key, longer filter output, or invalid
  rewrite:** recorded as a visible named failure (`hook_exit`, `hook_signaled`, `hook_timeout`, `hook_spawn_failed`,
  `hook_bad_output`, `hook_io`, `hook_unsupported`, `hook_filter_too_long`, `hook_bad_rewrite`). Nothing a failed hook
  printed to stdout or stderr is ever sent to the model.

### Compatibility with existing hook scripts

| existing hook script feature | status in `tongs` |
|---|---|
| `hook_event_name`, `cwd`, `session_id`, `tool_name`, `tool_input`, `tool_use_id`, `tool_response` (`text`, `text_head`, `bytes`, `truncated`, `exit`, `is_error`, `error_name`), `stop_hook_active`, `last_assistant_message`, `notification_type`, `message` on stdin | **Supported** |
| Exit 0 empty stdout = pass; exit 2 + stderr = block / deny / continue / post-tool feedback | **Supported** |
| Exit 0 plain non-JSON stdout on `session_start` / `user_prompt` = added context | **Supported** (trimmed UTF-8 not starting with `{`, bounded to 4 KiB; text starting with `{` parses strictly as JSON; a script that prints a JSON array or a quoted string is plain text under this rule, by design) |
| Exit 0 JSON with `decision: "block"`, `reason`, `additionalContext`, `suppressOutput`, `hookSpecificOutput.permissionDecision` (`"deny"` / `"ask"`), `permissionDecisionReason`, `hookSpecificOutput.additionalContext` | **Supported** |
| `permissionDecision: "allow"` (or `decision: "allow"`) on `pre_tool` | **Downgraded to `pass`** (accepted so existing scripts do not error, but never widens admission past the approval gate, `plan` mode, or `permissions.deny`) |
| `updatedInput` / `hookSpecificOutput.updatedInput` on `pre_tool` | **Supported (re-planned safely)** — re-planned through the tool's schema and normal permission path; at most one rewrite per call; never skips approval, sandbox, `permissions.deny`, or work-folder rules; invalid arguments fail as `hook_bad_rewrite` and deny the call |
| `updatedMCPToolOutput` / `replace` on `post_tool` | **Supported (shorter or equal bytes only)** — longer replacement fails as `hook_filter_too_long` and keeps the original result intact |
| `Notification` event (`notify`) | **Supported** — detached, 5 s default timeout, stdout ignored |
| Repository hooks in `.tongs/hooks.json` and read-only `.claude/settings.local.json` / `.claude/settings.json` | **Supported behind per-folder SHA-256 trust** — never executed before explicit trust; incompatible paths (`.tongs/hooks`, `.agents/hooks*`, `.claude/hooks*`) are ignored with a visible notice |
| Unknown JSON keys (including `continue` / `stopReason`) in hook stdout | **Rejected explicitly** (`hook_bad_output`: never silently ignored) |
| HTTP webhook hooks, prompt-model hooks, sub-agent hooks, additional UI-only events | **Not built** (local command hooks + in-process `Hooks` trait only) |

## Bounds

| bound | value | why |
|---|---|---|
| Default hook `timeout` | 10 s (`notify`: 5 s) | Covers local policy scripts and fast linters without stalling turns; notifications stay short |
| Maximum hook `timeout` | 60 s | Bounds worst-case sequential latency while allowing slower static checks |
| Shutdown grace (`SIGTERM` → `SIGKILL`) | 500 ms (timeout / cancel); immediate `SIGKILL` on drop | Lets scripts clean up temp files on timeout or cancel before force-killing the process group; a dropped future kills the process group immediately |
| Pipe capture (`stdout` and `stderr`) | 64 KiB each (`post_tool` stdout: 256 KiB) | 64 KiB holds standard JSON payloads; 256 KiB on `post_tool` stdout accommodates JSON-escaped equal-byte result filters |
| `result_text` on `post_tool` stdin | up to 256 KiB | Carries the full tool output (`read`/`shell` default to 30,000 B caps) so filters can summarize or redact it without flooding stdin on huge custom outputs |
| Context / feedback / reason text | 4 KiB | Bounds prompt-cache growth and prevents noisy scripts from flooding context |
| `pre_compact` instruction addition | 512 B | Keeps summary instructions concise and single-line |
| `result_head` / `last_assistant_message` on stdin | 4 KiB | Gives hooks enough context without serializing multi-megabyte outputs into every child |
| Maximum hooks per event | 16 | Supports layered policies while bounding per-call sequential overhead |
| Maximum `stop` hook returns per run | 2 | Matches the `stop_checks` return cap so a rejecting hook cannot loop forever |
| Maximum argument rewrites per call (`pre_tool`) | 1 | Prevents rewrite chains and loops while keeping the planned target clear |
| Result filter output length (`post_tool`) | `<=` original bytes | Filters may cut, summarize, or redact tool output, never inflate context |
| Repository hooks file size | 256 KiB | Prevents loading oversized repository files into memory before trust |
| Hook `name` length | 32 chars | Fits cleanly in one terminal row and one JSONL event |

## Visibility

- **Start row and `/hooks`:** when hooks are configured, the opening screen shows a dim start row grouped by event
  (`hooks: 3 (2 before tools, 1 at stop)`); when none are configured, nothing is drawn. When a repository has untrusted
  hooks, one dim start row says `hooks: N in this repository, not trusted (/hooks trust)`. A `session_start` hook that
  only adds context draws no extra row of its own at start. Type `/hooks` in `tongs chat` to list every configured hook
  (name, event in plain words, matcher, command cut with an ellipsis, `project` badge for repository hooks, and a
  `failed last run` mark if it failed during the last run; `env` values are never shown). Use `/hooks trust` or
  `/hooks untrust` to manage the current repository's hooks file live.
- **Silent pass:** a hook that exits 0 with empty stdout draws nothing in `tongs chat`, prints nothing in `tongs run`,
  and emits no `hooked` JSONL event.
- **Plain-English screen rows (no internal names or raw milliseconds):**
  - Added context (`user_prompt`, `post_tool`, `pre_compact`): one dim row (`· hook env added context: branch main`),
    obeying `show.notes`.
  - Flow-changing actions (`stop` sending the model back, prompt blocked): normal tool-row weight
    (`· hook verify sent the model back (1 of 2): run cargo test before finishing`), never hidden by `show.notes`.
  - Failures: visible wrapped error rows (`! hook slow timed out after 10 s (before shell)`,
    `! hook lint exited with status 1 (at stop)`), never hidden by `show.notes` and printed on stderr even under
    `tongs run --quiet`.
  - Repository hooks carry `(project)` in every row they cause.
  - Machine-readable JSONL (`tongs run --json`): keeps stable `hook_event` and `outcome.error` identifiers on each
    `"event":"hooked"` line.
- **One row per denial, clear approval asks, filters, and rewrites:**
  - A tool call denied by `pre_tool` renders on the tool row alone
    (`⊘ shell <target> · denied by hook guard: rm forbidden`) with no second hook row and no third reason row, and is
    counted under `refusals.denied_by_hook` in `tongs run --json` (exit 80).
  - A tool call forced to ask by `pre_tool` says who asked in the approval card's first body line
    (`hook review asks: confirm push`) with no `always` choice; in headless `tongs run`, the `needs_approval` refusal
    names the hook and advises `tongs chat`, adjusting the hook, or `--no-hooks`.
  - A tool call rewritten by `pre_tool` shows the rewritten target and `rewritten by hook <name>` on both the approval
    card and the tool row.
  - A tool result filtered by `post_tool` shows `· filtered by <name>` on the tool row, and `/inspect` reports
    `filtered by hook <name>: <before> → <after> bytes`.

## Why `checks` and `stop_checks` stay separate from `hooks`

`tongs` already has per-extension write parsers (`checks`) and end-of-turn build/test checks (`stop_checks`). They are
deliberately kept separate from `hooks` rather than merged:

1. **Different security and sandbox boundaries.** `checks` and `stop_checks` execute project build/test commands against
   model-written files and therefore run inside the OS write sandbox (`Confine::Work`); `stop_checks` are also gated by
   the approval mode and `permissions` rules (so in `ask` or `edits`, an unapproved command does not run). `hooks` are
   explicitly trusted automation (your user config, or a repository file trusted by exact SHA-256): they enforce policy
   unconditionally (even in `ask` or `plan` mode) and are not sandboxed to the work folder because policy, audit, and
   notification hooks often live outside the repository.
2. **Different protocols and failure contracts.** `checks` invokes `[program, ..., path]` with closed stdin and attaches
   parsed `path:LINE: message` findings directly onto the tool result (falling back to the built-in bracket scan).
   `stop_checks` runs `sh -c` triggered by file-change globs (`when`) and sends failing command output back to the model.
   `hooks` invoke direct argv with structured JSON on stdin and stdout, split stderr for exit 2, and strictly isolate
   failed hook output so a broken hook never leaks text to the model.
3. **Shared allow-list & matcher grammar.** All three share `ShellEnv` allow-listing, and `hooks` shares the exact
   rule/matcher parser with `permissions` in `tongs-core`. (`hooks/process.rs` owns its own Unix process-group runner
   because hooks run outside the work-folder sandbox with bidirectional JSON stdin/stdout pipes.)

## Library host seam (`tongs-core`)

`tongs-core` exposes `tongs_core::hooks::Hooks` as an injectable host seat on `HarnessConfig::hooks(Arc<dyn Hooks>)`,
defaulting to `NoHooks`. The CLI plugs in `CommandHooks` (local subprocesses wrapped in a live-reloadable layer for
`/hooks trust` and `/hooks untrust`); an in-process embedder such as a desktop app or IDE can implement `Hooks` directly
in Rust with zero child processes and still receive all eight typed lifecycle events and static verdict guarantees
(including `PreToolVerdict`'s inability to widen admission).
