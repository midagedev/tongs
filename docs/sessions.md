# Sessions on disk

Everything tongs keeps is under one state directory: `--state-dir DIR`, else `$XDG_DATA_HOME/tongs`, else
`$HOME/.local/share/tongs` on Linux, and `$HOME/Library/Application Support/tongs` on macOS (a variable that is unset,
empty or not an absolute path is skipped).

```
STATE/sessions/ID/journal.jsonl   the session: one JSON object a line, only ever appended to
STATE/sessions/ID/lock            held while a chat or a run has the session open
STATE/sessions/ID/logs/shell-N.log the whole output of a shell call whose result was cut
STATE/sessions/history/           the prompt history, a file for each work folder
STATE/memory/user.md              the notes for every folder (plain text, yours to edit)
STATE/memory/projects/KEY.md      the notes of one work folder; KEY names the folder as its prompt history's does
STATE/tmp/                        the files of your editor while Ctrl-G or /edit has it
```

- The journal is the truth: every request is made from it, a branch is a path in it, and `tongs chat --session ID`
  reads it back. Its first line records the folder the session was started in. A journal line carries its format
  version `v`; this build reads v1 and refuses another by name (`unknown_version`). A reopened session can carry a
  reasoning budget the first run did not send (when the server declares or saved facts record one and the session was
  not started with thinking off); that changes a top-level request field, not the message prefix.
- A `shell` result over the output cap keeps its head and tail and names the file that holds all of it,
  `logs/shell-N.log` in the session's folder; the model reads it with `read` or `grep`, which take that folder though it
  is outside the work folder, and with nothing else of the state directory. Output that fits the cap writes nothing to
  disk, stopped or not. N counts on across a reopen and a branch. A file holds at most 64 MiB. Removing the session's
  folder removes its logs.
- A session is open in one chat or run at a time. A second one is refused as `locked`. `tongs sessions` reads the
  journals without taking their locks, so it works beside an open chat.
- `tongs sessions` prints one line for each session, in the order they were made: `ID LAST-ACTIVITY (UTC) TURNS HEADS
  LAST-VERDICT FOLDER TITLE`. A journal that cannot be read is listed with the reason.
- `tongs sessions export ID` writes one session out instead: the path of one head (the active one, or the one `--head`
  names), as a Markdown document (`--format md`, the default), as one JSON object (`--format json`) or as an ATIF
  trajectory (`--format atif`). It reads the journal the way the list does, without its lock, and writes nothing to the
  state directory, so it works beside an open chat. `docs/cli.md` has the flags.
  Where an engine's entry added request fields (`extra_body`, [config.md](config.md#extra-request-fields)), `--format
  json` has them with each answer as `extra_body` and `--format atif` as the step's `extra.extra_body`; the Markdown
  document does not.
- `--format atif` writes schema version `ATIF-v1.8` of the Agent Trajectory Interchange Format (Harbor's
  `rfcs/0001-trajectory-format.md`), from the journal alone: no server is asked.
  - The root has `schema_version`, `session_id` (the session's id), `agent` (`tongs`, its version, the model of the last
    answer and the tools of the last header as `tool_definitions`, left out when that header lists none), `steps`,
    `final_metrics` and `extra` (the head, the folder, the turns). Tools that are not a list of JSON objects are written
    as their text in `agent.extra.tool_definitions_text` instead, since ATIF's list holds objects alone. A path with no
    entry that is a step is refused as `no_steps` and nothing is written, because a trajectory needs one step.
  - A step is numbered from 1 and has its time in UTC. The header that starts the session, and one that changes the
    system prompt, is a `system` step whose message is the prompt. A user's words are a `user` step. An answer is an
    `agent` step: its text as `message`, its reasoning as `reasoning_content`, its calls as `tool_calls` (arguments that
    are not a JSON object are kept as text in the call's `extra.arguments_text` beside an empty object), `model_name`,
    and `llm_call_count` 1.
  - A tool's result is not a step: it is an entry of `observation.results` in the step of the answer that called it,
    with the call's id as `source_call_id`, the text as `content`, and how it ended (`output`, `error`, `rejected`,
    `cancelled`, `not_run`, `interrupted`), the exit status and any image in `extra`. The text is the journal's, so a
    run under a time limit shows the line with the time left that ends each turn's last result (`[tongs: … left of
    this run's …]`).
  - `metrics` holds `prompt_tokens`, `cached_tokens` and `completion_tokens` as the server reported them, and is left
    out when it reported none; `final_metrics` holds their sums over the agent steps and `total_steps`. A server may
    report a prompt and no cached count, so the two sums need not be over the same steps. The tokens of a
    compaction's summary request are not in those sums, since a `system` step has no metrics: they are in the step's
    `extra.usage`, and their sums in `final_metrics.extra.compaction`.
  - Two counts a reader may look for are not written, because the journal does not have them. The reasoning share of
    an answer's tokens: the journal keeps `completion_tokens` (or the server's `predicted_n`) alone, so
    `completion_tokens` includes the reasoning, and neither `metrics.extra.reasoning_tokens` nor
    `final_metrics.extra.total_reasoning_tokens` is written. A cost: tongs has no table of money prices (the price of
    a tree's entry is tokens to read again, not money) and the journal records none, so `cost_usd` and
    `total_cost_usd` are never written, not as 0 either: a zero would say the run was priced and was free. The Harness
    Leaderboard's scanner (atif-scan 0.7.3) reports the first as `integrity.output_token_ratio` unknown
    (`reasoning_tokens_not_split`) and the second as `integrity.cost_missing`, and it counts the calls of `list`,
    `remember`, `forget` and `todo` as `unrecognized_tool_calls`, since those names are not in its table of tools; the
    export writes the names the model called.
  - What ATIF has no place for goes in `extra` with a `kind`: a note and a hook's text are `system` steps, a command the
    person ran with `!` is a `user` step with its output as an observation, a cut answer that was kept is an `agent`
    step with no metrics, and a compaction is a `system` step whose observation is the summary, with
    `extra.context_management` (`compaction`, `truncate`), `extra.kept_from_step`, the step the kept tail starts at, and
    `extra.kept_opening_steps`, the steps of the prompt that opened the tail's turn when the tail starts at an answer.
    The requests after it are built from the system prompt, the summary, those opening steps and the steps from
    `kept_from_step` on. The boundary is `truncate` and not ATIF's `replace`, because `replace` says no step before the
    boundary is in the context, and the kept tail is.
    An image is its hash, its type and its size in `extra.images`, because an ATIF image is a file path and the export
    writes one document.
  - Left out: the entries that are not on the path (an answer that was cut, refused or empty and asked again), the
    reuse verdict and the speed of a turn, and the journal's bookkeeping. `--format json` has the path's entries as the
    journal holds them.
- The journals hold every message, every file the model read and the output of every command, as plain text; so does
  the history, and so do the notes files. `SECURITY.md` says who can read them and what that means.
