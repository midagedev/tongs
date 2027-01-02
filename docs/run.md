# Running tongs without a person: scripts, CI and the first hour

## Scripts and CI

`tongs run "PROMPT"` (or `-` for a prompt on standard input) runs one task with the same tools, config, MCP servers,
journal and sessions as the chat, and nobody to ask. The session it writes opens in `tongs chat -c`, and
`tongs run -c "PROMPT"` goes on in it, on the engine the journal says it last ran on, as the chat does. `--engine`,
`--endpoint` or `--model` on the command line name what serves, and the session's journal then says so before the first
request, in the chat and in a run, for a new session as for a reopened one, as `/model` would. In a run, an engine the
config file no longer has is refused by name (`session_engine_unavailable`, exit 78) with the prompt not sent; the chat
draws a row and goes on. A session made with `--endpoint URL` records the engine that served, never the address: a later
start that names none of the three and only gives an address (`$TONGS_ENDPOINT`) goes on there when the same model
answers and writes nothing when the engine is the same; another model answering there is that refusal in a run, and in
the chat a row, after which the chat goes on there and writes the entry. A `!` line the chat left is part of the next
request, never run again.

```
$ tongs run --endpoint http://127.0.0.1:8080 --mode edits "fix the failing test in src/lib.rs"
✓ read src/lib.rs  N ms
✓ edit src/lib.rs  N ms
⊘ shell cargo test  needs approval
tongs: partial_result: as far as it got, the run edited src/lib.rs — the session holds the run so far; `tongs run --session ID` goes on from it
<the model's final text>
stop end_turn · turns T · tool calls 3 · refusals 1 (needs_approval 1) · tokens prompt P, cached C, completion K · cache no_floor T · session ID
$ echo $?
80
```

Each row is the chat's own row without colour (an MCP call reads `SERVER · TOOL` and its arguments, as there): a mark (`✓` done, `✗` a command that exited with a code, `⊘` a call that
was refused), the tool, its argument, then the time, or for a call that did not run the reason and no time. The last
line is the totals (N is milliseconds, T the model turns taken, P, C and K token counts, `-` where the server reported
none; with no `--reuse` every verdict is `no_floor`). On a server that releases a session's cache (`docs/servers.md`,
"Cache release") the totals say what it let go, `released 3 states (179 MiB), 1 slot`, before `session ID`. The
`tongs: partial_result` line, before the final text and the totals, comes
with every exit but 0 of a run that began: here a call was refused, so the run says what it changed.

- **Nobody to ask.** A call that would ask in the chat is not run and not waited for: the model reads
  `needs_approval: … — run with --mode edits, --mode all, or an allow rule for <rule>` as its result, the run goes on,
  and the summary counts it. `--mode ask` (the default) asks for everything but reading, `edits` lets file writes and
  moves inside the work folder run, `plan` runs nothing that changes anything, `all` runs everything; a write into
  `.git`, the config file or the state directory is refused in every mode but `all`. The config file's allow and deny
  rules apply as in the chat (`docs/permissions.md` has the order).
- **The sandbox.** A command the model runs with `shell` is held by the operating system to writing in the work folder
  and a temp folder made for the run, as in the chat (Landlock on Linux, `sandbox-exec` on macOS; `docs/permissions.md`,
  "The sandbox"); `--sandbox off` or the file's `sandbox` key turns it off. It is settled once, before the first request,
  by the rule the chat uses. Where this machine cannot enforce it and nothing was asked, the run says so once on stderr
  (`no sandbox: …`, with `--quiet` too: it is not progress) and goes on, and the `result` of `--json` has it in its
  `sandbox` key; with `work-folder` asked for by name the run ends before its first request with exit 78. The network,
  reads and the MCP servers are not confined. `tongs run -p` and `--script` have no tools, so nothing is confined there.
- **Output.** Stdout is the final text and nothing else: the last turn's, and where the run answered while jobs it
  started still ran and was told so, that answer first, then a blank line and what the model said about the jobs. Stderr is one row a tool call, a row for an MCP server that
  did not start or whose tools were left out, the named line of a failure, a timeout or an answer that is not whole
  (`tongs: …`), and a last line of totals. `--json` makes stdout one JSON object a line, the events of the run and a
  last `result` object (`tongs run --help` lists its keys); `--quiet` prints the final text alone, and only the named
  line (and the `no sandbox` line above, when it applies) still reaches stderr. Both together are refused.
- **Structured final output (`--output-schema FILE`).** Validates the final answer of `tongs run PROMPT` against a
  UTF-8 JSON Schema file (up to 256 KiB, checked before the first request; a missing, unreadable, oversized, or invalid
  schema file fails before any request with exit 78). Tools run unconstrained in phase 1, and when the model ends its
  turn tongs checks the final answer, the last turn's alone (stripping a surrounding Markdown code fence when present) against the schema. If
  it does not match, tongs sends at most one bounded repair turn naming the validation error; if the answer still fails
  validation, the run exits 79 (`incomplete`) as `schema_mismatch`. When validation succeeds, stdout holds the validated
  JSON (and `--json` carries it in `result.text`).
- **The stop check** (experimental in 0.1.0: its default may change). Before a run's turn ends (`docs/design.md`, §7.10), a check of the config file's `stop_checks` whose `when` glob names
  a file the run wrote or edited, or after any `shell` or MCP call of the model's ran, runs its command first
  (`docs/config.md`, "Stop checks"): after a shell call every named check runs. The lines come on stderr before
  the totals: `checked: …` for a command that exited 0, `failing: …` for findings that stayed after two
  returns to the model, `not checked: …` with the reason (the mode would ask, a command no rule allows), then a line for each file whose last syntax check after a write or edit left findings open. `--json`
  carries each as a `checked` event and the last in the `check` key of `result`. The commands share the two
  returns. They run where a `shell` call runs without asking (`--mode all`, or an allow rule that names the command).
  The exit code does not change.
- **A run cut short** (a bound, `--timeout`, a signal, a refused call) ends with a line before the totals that says what
  it changed in the work folder so far: `tongs: partial_result: as far as it got, the run wrote out.txt; edited a.txt;
  moved b.txt to c.txt — …`, read from its own tool calls and not from a scan of the folder (a shell command or an MCP
  call is counted, not listed). `--json` carries it as the `changed` key of `result`. The exit code does not change.
- **Bounds.** `--max-turns N` (default 500) and `--timeout
  SECONDS`, counted from the first request, or from the question whether the server takes a thinking budget where an effort
  rests on its answer (the config file's `max_turns` and `timeout` give the same bounds, and a flag wins); the repeat and slip guards stop a model that repeats the same call with the same result or keeps slipping, not one that loops with calls that differ: without a `--timeout` the turn bound is that run's only stop, so give a run left alone a `--timeout` too. A run with a `--timeout` tells the model: its first note says how long the run has and the UTC time it ends at, the last tool result of each turn ends with the time left (`[tongs: 51 minutes left of this run's 60 minutes]`, part of the result's text in the journal and in an export), and one more note, when a quarter or less is left, says how much remains and to start nothing that cannot finish in it (`deadline` notes; `--json` carries them as `noted` events). A run with no timeout is told nothing of time. When the last turn
  still called tools, those calls run and the model is asked once more, with no call allowed, to say what is done, what
  is not and the next step: that answer is the run's last message, the run ends at its limit (exit 79), and its summary
  line counts that request, so a run that reached the limit shows N + 1 turns. A signal (SIGINT, SIGTERM, SIGHUP or SIGQUIT) or the
  timeout cancels the request and any running tool (its whole process group), writes what happened to the journal and
  exits with its own code. No MCP server or tool process is left behind.
- **Exit codes.** Exit 0 when the answer is whole and no call was refused; exit 80 (`refused`) when it is whole and a
  non-frozen call was refused, so a script can tell work it did not do; exit 79 (`incomplete`) at a bound or an answer
  that is cut or empty; exit 81 (`timed_out`); exit 82 (`frozen_restore`) when a command changed a frozen path and
  tongs could not put it back; for a signal that stopped the run, 130 (SIGINT), 143 (SIGTERM), 129 (SIGHUP) or 131
  (SIGQUIT); the rest as `tongs run --help` lists them.

## The first hour

```
$ tongs chat -c                                      # go on from the session used last
$ tongs run --endpoint http://127.0.0.1:8080 "what does src/lib.rs do?"   # with the chat's tools
$ git diff | tongs run --endpoint http://127.0.0.1:8080 -p "review this diff"
$ tongs config                                       # its last line says whether AGENTS.md is found here
```

- **`AGENTS.md`.** When `tongs chat`, `tongs run PROMPT` or `tongs run -p` starts a new session it reads `AGENTS.md`
  from the work folder's root (`--work` for the chat and a PROMPT, the current folder for `run -p`) and adds its text,
  as it is, to the session's system text, after the text `system` chose (see `docs/model-context.md`, "What the model is told"). It is read once:
  a reopened session (`--session`, `-c`) keeps the system text its journal holds, even if the file has changed. Where
  the folder has no `AGENTS.md`, its `CLAUDE.md` is read instead, under the heading `# Project instructions (from
  CLAUDE.md)`, and the first screen of a chat and the standard error of a run say that it is the `CLAUDE.md` that was
  read; when both are there `AGENTS.md` is read and the first screen names the `CLAUDE.md` as not read. A line in a
  `CLAUDE.md` that imports another file (`@path`) is not followed: the model gets the line and not the file. Only those
  two names are read: no other harness's file, no file in a parent folder, no file in your home folder. The name may be
  a link, which is read through. A link to nothing, a name that is not a file, a file over 32768 bytes and one that is
  not UTF-8 are refused by name (exit 78), never cut, and an `AGENTS.md` that is refused does not hand the session to
  the `CLAUDE.md`; no file is no refusal. `--no-project-file` leaves both unread. A script run (`tongs run --script`)
  never reads it, because a script measures and what it sends must not depend on the folder it is run from; a script
  that wants a system text writes a `system` line.
- **`tongs run -p TEXT`** (`--prompt`) runs one user turn with no tools (`tongs run PROMPT` has them). `--script` is
  then not needed, and giving both is a usage error. The answer's text goes to stdout and the outcome line to stderr, so
  `tongs run -p "..." > answer.txt` holds the answer alone. When standard input is not a terminal, it is read to its end
  (up to 1 MiB; more is refused by name) and put after the text with a blank line between. Standard input alone, with
  none of `--script`, `-p` or a PROMPT, is an error that names all three. A script run never reads standard input. The
  exit code is 0 only when the model ended its turn by itself with an answer: an answer cut by the length limit, an
  empty one, or one that ended on another finish reason is exit 79 (`incomplete`), with what arrived on stdout and the
  reason on stderr. A script and `-p` measure what the server does with the requests they name, so a cut answer ends
  them as it always did; `tongs run PROMPT` asks a cut answer to go on (`docs/design.md`, §6.3).
- **`tongs` typed alone** in a terminal is `tongs chat` with the defaults; with input or output piped it is refused
  (`no_command`, exit 64) and the text names `tongs run PROMPT` and `tongs chat`. **`tongs help COMMAND`** prints that
  command's help, as `tongs COMMAND --help` does.
- **`tongs chat -c`** (`--continue`) reopens the session of this folder used last: of the sessions started in the folder
  the chat works in (`--work`, or the current directory), the one whose journal was written last (the newest
  `LAST-ACTIVITY` of `tongs sessions`). A one-shot `tongs run -p` session counts, as one started in the current
  directory, and so does a `tongs run PROMPT` session, started in its `--work` folder. With none to go on from it says
  so, how many sessions were started in other folders or record no folder, and exits 64. It cannot be combined with
  `--session`, `--new` or `--here`.
- **`tongs chat --session ID`** opens a session in the folder it was started in. From another folder it is refused
  by name (`session_in_another_folder`, exit 64) before the terminal is taken, naming both folders: run it from its
  folder (or pass `--work FOLDER`), or pass `--here` to open it in this folder on purpose, with this folder's tools.
  A session written before folders were recorded is refused the same way (`session_folder_not_recorded`) and opens
  with `--here`. `--here` does not change the folder a journal records.
