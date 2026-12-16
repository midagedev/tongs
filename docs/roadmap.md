# Roadmap

What comes after 0.1.0, in the order it is meant to land. `docs/ideas.md` holds the larger ideas that are not scheduled;
the README and `docs/features.md` say what exists. A line here is a plan, not a promise: it moves when a measurement
says it should.

## 0.1.1

**Compaction that does not fail on a tool call.** Measured on 2026-12-13 with a local model: asked for a summary, the
model answered with a tool call in 6 of 10 tries. The fix, written and not yet landed:

- When the summary request comes back as a tool call, ask once more with tools turned off (`tool_choice: none`). In the
  same measurement that second request gave a summary 6 times of 6, and the server's prompt cache was kept.
- Do not accept a summary that is tool-call markup in text: after removing such blocks, fewer than 40 characters that
  are not white space, or a text that starts with a block, is refused. On 36 recorded answers that rule refused 2 and
  refused nothing it should have kept.
- Send the reasoning budget with the summary request too, so the model does not spend the window thinking.
- A retry shows one row on screen; if both requests fail, the run ends with a named outcome, and no summary is made up.

**A task list the model keeps (`todo`).** In 0.1.1, on by default:

- One tool, one argument: the whole list each time; three states (`pending`, `doing`, `done`), at most one `doing`, at
  most 20 items of 120 characters. The model gets back one line of counts, `unchanged: …` for a list it already sent. No
  approval: it changes nothing outside the session, `plan` included.
- No file of its own: the list is rebuilt from the session's record, so a reopened or branched session has the list of
  its own path. After compaction the current list is written back in a short block, at the summary's end.
- On screen, the list is drawn only while a run is going and the model has written or confirmed it in this run: at most
  five rows above the status line, done items folded into one row, the doing row the one bright row. When the run ends,
  the list leaves the screen in the same frame and one record row stays: `✓ todo 4/4 done`, `todo: 2 left`, or, for a
  run that was stopped, `todo: stopped at "…" · 2 left`. A list from an earlier run is never drawn as live; it shows as
  one dim row until the model takes it up again.
- `/todo` shows it; `/todo add`, `done`, `drop` and `clear` change it, and the model is told once. `todo: off` takes the
  tool out of every request, and the request bytes are then the same as without the feature.
- `todo_nudge: once` asks the model once more when it ends a run with items left; off until measured.
- Whether it helps a local model is not measured. **The todo list on and off** (below) is the run that would turn it
  off: if it costs requests without passes, a later release ships it off by default.

**Known defects of 0.1.0** (from the changelog), fixed 2026-12-14:

- On Windows, a path that starts with `~` was refused as `no_home` unless `HOME` was set: `USERPROFILE` is read when
  `HOME` is not, for the chat, for `tongs run PROMPT` and for the `~` of `tongs sessions` (`chat::home_for`).
- A reopened session showed no reason rows and no wrapped check lines: a failed call's row now says what it failed by
  and a failed `shell` call its last line of output, as live, and a `check` note is drawn as wrapped check rows, one a
  line, instead of one note row cut to the width.
- A `!` line with a job in its background (`!… &`) ends the job as a model's call does, and the person was told nothing:
  the line that says a job was stopped is now a note row before the run's end, after the command's own row (issue #19,
  2026-12-13; `Session::run_command_outcome`).

**Docs:** shorten the longest table cells.

## 0.1.2

- **Size back under 10 MB & bounded session memory (landed).** Brought the x86_64 Linux release binary back under the
  10,000,000-byte gate (`docs/size.md`) while keeping `panic = "unwind"` for RAII cleanup, via internal replacements
  for `pulldown-cmark` and `ignore`/`globset`, de-monomorphized tokio spawns, and type-erased heapsort; added bounded
  session memory via entry shedding and on-demand byte-range reload (80-byte slots); and sped up `grep`, `edit`, and
  `Session::prices`. `tools/check-size.sh` is back to 10,000,000 bytes.

## Measurements next

- **The leaderboard's ruler** (below) replaces the three-harness run that stood here: the public rows are the other
  arms.
- **Memory over hours of use.** Hours of turns against a scripted server, the chat with and without new sessions and
  left idle, sampling memory, threads and open files every 10 seconds, with the rule for "leak" written before the run.
  A run on the released 0.1.0 started on 2026-12-13.
- **The todo list on and off** (`todo`), over the same tasks; and the reminder when a run ends with items left
  (`todo_nudge: once`), the same way.

## The public leaderboard's ruler

The Harness Leaderboard publishes 23 harnesses on the same models, tasks and attempts, with every trajectory
`[r: docs/records/2026-12-16-harness-leaderboard.md]`. tongs is not on it. Beside it, tongs's passes are inside a band
of ties and shown by 16 tasks run once; its model work is behind Pi's; and its own footprint, where it leads, is a
column the board does not have. In order:

1. **Run the board's conditions.** Put the Harbor adapter of the 2026-12-13 run in `tools/bench/`, and add an ATIF
   export of a session so a run can be read by the board's viewer and by atif-scan. Then Terminal-Bench 2.1, all its
   tasks, three attempts, and deep-swe, never run by tongs, on Qwen4-35B-A3B at effort high, on the current build. The
   result is reported as the board asks: tasks every arm attempted, a bootstrap over tasks, ties called ties.
2. **Requests against Pi.** tongs sent 64 % more requests than Pi over 16 tasks, on a build with no thinking budget
   `[m: docs/benchmarks.md]`. Step 1 says how much of that the default budget removed. What is left is found by reading
   Pi's public trajectory and tongs's on the same task, side by side.
3. **The time limit.** It ended 9.4 % to 24.4 % of attempts across the board's harnesses, and 2 of tongs's 16
   `[r: the record; m: docs/benchmarks.md]`. Candidates, each off until measured: tell the model the time it has left;
   keep one last turn for finishing before the limit `[u]`.
4. **Other harnesses' failures, looked for here.** The board's guide names them: a tool description that misleads the
   model (its example: a file tool that says images can be seen, on a text-only model), broken retries, compaction that
   loses the task. Each is a signature to count in the public trajectories and then an audit of tongs's own tool
   descriptions and capability facts.
5. **More than one model.** Most harnesses hold no rank across the board's 8 configurations
   `[r: the record]`. tongs's passes are measured on one model; DeepSeek-V4.1-Flash and GLM-5.3-Flash are next, both on
   the board.
6. **A row on the board.** How a harness is added is not documented; its organisation says to open a discussion. After
   steps 1 to 3.

Steps 3 and 4 of the discovery plan below wait behind steps 1 to 3 here: passes and model work are where tongs has the
least evidence.

## Autonomous discovery beyond the evaluation bottleneck (`arXiv:2610.17184`)

Real engineering and optimization loops bottleneck on slow true evaluations (full test suites, release benchmarks, serving traces). DuoDiscover (`arXiv:2610.17184`) shows `[r: arXiv:2610.17184]` that a bottom-up fleet of coding agents beats uncoordinated agents and evolutionary search across repository benchmarks, GPU/TPU kernels, and systems code by combining three mechanisms—and its ablations show two critical failure modes that shape how tongs builds this:

- **Per-target yardsticks beat a single task-wide proxy** (`14.93×` vs `12.98×` on SWE-fficiency; `58 %` vs `21 %` validated at `4 %` vs `29 %` of true-eval time `[r: arXiv:2610.17184]`). By Amdahl's law, a target covering share $w_T \in [0, 1)$ caps whole-task gain at $1 / (1 - w_T)$ `[d]`, so each worker co-discovers a focused target and a cheap proxy evaluator (reduced inputs, profiling harness, filtered test subsuite, or static cost model) running `22×`–`53×` faster `[r: arXiv:2610.17184]`.
- **Untested yardsticks regress below baseline** (`10.33×` vs `12.85×` on SWE-fficiency `[r: arXiv:2610.17184]`) because hill-climbing exploits gaps between proxy and true objective, and `41 %`–`45 %` of validated yardsticks later drift as code evolves `[r: arXiv:2610.17184]`. Continuous fidelity testing is therefore mandatory, and every accepted gain must be confirmed by a true evaluation.
- **Prompt-cache TTL matters under slow evaluations.** True evaluations frequently idle an agent past a hosted API's 5-minute cache expiry, forcing 1-hour cache-write rates; meanwhile, pairing a fast low-cost model with structured discovery nearly matches or beats a `6.7×` pricier frontier model at `5.1×` lower run cost `[r: arXiv:2610.17184]`.

`tongs` already owns the worker primitives this pattern needs (`tongs run --json`, `--max-turns`, `--timeout`, `--inbox`/`tongs send` for prefix-preserving mid-run briefings, and `--outbox`/`tell` for progress reports). Planned in four steps:

1. **Bottom-up fleet runner (`tools/bench/discover.py`) (landed).** Pure stdlib Python implementation of Appendix A.1 + §2.2 + §3 `[r: arXiv:2610.17184]` (`docs/discover.md`): self-measured relative evaluation noise $\hat{\sigma}$ from pooled $\log f$ residuals across repeated content-hashed snapshots (95 % $\chi^2$ upper confidence bound, 1 % minimum separation floor `[d]`), restricted Kendall's $\tau$ over noise-resolved pairs ($|f(x_i) - f(x_j)| > \max(2\hat{\sigma}, 0.01)\bar{f}_{ij}$, yardstick ties excluded), exact ($n \le 7$) and deterministic Monte Carlo one-sided permutation tests in both directions ($\tau_{\min} = 0.5$, $\alpha = 0.05$, $m = 6$ benchmarks / $m = 2$ long-eval case studies `[r: arXiv:2610.17184]`), explicit `YardstickStatus` state machine (`Untested` / `Validated` / `Invalidated`, forcing a yardstick-kind switch on significantly negative $\tau$), Amdahl ceiling and speed ratio $r = c_f / c_g$, Student-$t$ 95 % lower-confidence-bound final winner selection (reporting median, never a lucky peak), append-only JSONL ledger, and a fleet orchestrator driving `tongs run --inbox --outbox --json --json-deltas off --no-skills` workers across git worktrees with all five coordination actions, KV admission control (`--max-kv-tokens`), structured exit classification (including exit 80 `completed_with_refusals`), and one-shot warm `--session` resume on `slip_limit` (`python3 tools/bench/discover.py --self-test`).
2. **Hosted API cache probing, local model records, and CLI ergonomics (landed).** Added `tongs_core::probe::probe_granular` + `tongs doctor --hosted-cache --save` (recorded live on hosted `glm-5.4`: inferred and saved `granular:4096:64` in 11 samples / 20 requests `[m: docs/records/2026-12-14-hosted-glm54.md]`), local `bloomery-serve` 0.4.7 runs on `Qwen4-35B-A3B`, `Qwen3.8-Flash-Next`, and `DeepSeek-V4.1-Flash` (`docs/records/2026-12-14-local-bloomery.md`, including a `tongs doctor` 1-token `Echo.short_by` finding on `DeepSeek-V4.1-Flash`), config-aware `tongs doctor` reporting (configured `context`, non-budget `effort_field`, short-prompt `no_reuse` guidance), `slip_limit`/`repeat_limit` saved-session resume guidance, `tongs sessions export` (`md`/`json`), `tongs completions` (`bash`/`zsh`/`fish`), `.tongsignore`, read-only paths (`--freeze` / `permissions.frozen`, enforced in mode `all` as of `0.1.3`), and two-phase `--output-schema`. Staged research modules (`fidelity`, `hashline`, `compaction::mask`) stay off `0.1.2` on feature branches until wired and measured.
3. **Branch-coupled snapshots and warm-prefix racing.** Pair `docs/ideas.md` §1 ("Files follow the branch") and §3 ("Racing branches") with the fast inner edit/score/revert loop so workers revert losing yardstick edits cleanly and share a warm prompt prefix up to target selection `[u]`.
4. **Cache-TTL-aware eval scheduling and multi-seed measurement.** Use probed cache TTLs to avoid expiring KV prefixes during slow true evaluations, and measure the full loop against plain `tongs run` over $\ge 3$ seeds on local models before promoting any default `[u]`.

## Later

- A Windows build and a musl build.
- The tap's formula written by the release workflow instead of by hand (`docs/releasing.md` §6).
- The ideas in `docs/ideas.md`: files that follow the branch, learning a hosted API's cache rule, racing branches.
