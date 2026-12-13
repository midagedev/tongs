# discover: a bottom-up fleet over slow true evaluations

`tools/bench/discover.py` runs a fleet of `tongs run` workers that each pick one target, build a cheap yardstick for
it and hill-climb on it, while an orchestrator alone spends true evaluations and checks that each yardstick still
tracks the truth. It follows DuoDiscover (`arXiv:2610.17184`): Appendix A.1, sections 2.2, 2.4 and 3. It needs Python 3
(written and checked on 3.14) and the standard library only.

```
python3 tools/bench/discover.py --self-test                      # offline, deterministic, under a second
python3 tools/bench/discover.py run --true-eval CMD --workers 4 --budget 3600 --work . --endpoint URL --model NAME
python3 tools/bench/discover.py check --ledger OUT/ledger.jsonl  # any time, while the fleet runs or after
```

## Why a yardstick is tested, not trusted

A yardstick that runs `22x`–`53x` faster than the true evaluation lets a worker take many more steps, but hill-climbing
finds the gap between the yardstick and the true objective: untested yardsticks scored `10.33x` where tested ones scored
`12.85x`, and `41 %`–`45 %` of validated yardsticks drift as the code changes `[r: arXiv:2610.17184]`. So nothing is
believed until it is measured against true evaluations, and it is measured again after every one of them.

## The fidelity engine

- **Snapshots.** A candidate is the worktree as it stood when the worker reported it, copied and hashed
  (`SnapshotHash`: SHA-256 over sorted relative paths and bytes, `.git` and `target` left out). The same hash is the
  same state everywhere.
- **Noise.** Every snapshot evaluated twice or more contributes its `log f` residuals. With `SS` their pooled sum of
  squares and `df` one per repeat, `sigma_hat = sqrt(SS / chi2_0.05(df))`, the 95 % upper confidence bound; the table is
  exact to `df = 30` and Wilson-Hilferty beyond `[r: arXiv:2610.17184]`. Two states are separate only when
  `|f_i - f_j| > max(2 sigma_hat, 1 %) * (f_i + f_j) / 2` `[d]`. Until one snapshot is evaluated twice the noise is
  `unmeasured` and no yardstick is validated.
- **Restricted Kendall's tau.** Over the pairs the noise separates, with the pairs the yardstick ties excluded, `tau`
  is `(n_c - n_d) / (n_c + n_d)`. Two one-sided permutation tests bound it: `p_pos` for `tau_perm >= tau` and `p_neg`
  for `tau_perm <= tau`, exact over every permutation to 7 resolved states and a seeded Monte Carlo of 2000 shuffles
  beyond (`p = (1 + count) / (1 + samples)`) `[r: arXiv:2610.17184]`.
- **Amdahl's bound.** A target with share `w_T` of the cost caps the whole-task gain at `1 / (1 - w_T)`; `w_T` outside
  `[0, 1)` is refused `[d]`. The speed ratio `r = c_f / c_g` compares the true evaluation's wall time with the
  yardstick's.

| `YardstickStatus` | when | what the worker is told |
|---|---|---|
| `untested` | noise unmeasured, or fewer than `m` resolved states (`6`, or `2` with `--case-study`), or every resolved pair tied | `evidence_needed`: what to report next |
| `validated` | `tau >= 0.5` and `p_pos <= 0.05` | keep hill-climbing on it |
| `invalidated` | the bar is met and either fails: `low_correlation`; or `tau < 0` with `p_neg <= 0.05`: `significantly_negative` | a negative one sets `must_switch_kind`: replace it with a yardstick of another kind |

A yardstick is one of four kinds `[r: arXiv:2610.17184]`: `reduced_inputs`, `profiling_harness`,
`filtered_test_subsuite`, `static_cost_model`. Each verdict is re-computed after every true evaluation, and a change
`validated -> invalidated` is a ledger event of its own.

**The winner** is not the best number. Each snapshot with two or more true evaluations gets its median, mean, sample
standard deviation and a one-sided Student-t 95 % lower confidence bound, `mean - t_0.95(df) * se` (exact table to
`df = 30`, Cornish-Fisher beyond); the highest bound wins and its **median** is reported `[r: arXiv:2610.17184]`. When
no snapshot has two evaluations the best single one is named and tagged `single_eval_fallback`.

## The fleet

```
python3 tools/bench/discover.py run --true-eval CMD --workers N --budget SECONDS --work DIR
    [--tongs BIN] [--config FILE] [--endpoint URL] [--model NAME] [--out DIR]
    [--case-study] [--max-concurrent-evals K] [--max-turns N] [--stall-seconds S] [--poll-seconds S]
    [--max-kv-tokens N] [--initial-kv-estimate N] [--with-skills] [--alpha F] [--tau-min F]
```

`--true-eval CMD` runs under `sh -c` with a snapshot's folder as its working folder and prints one number, the last
token of its output; larger is better (wrap a timing with `echo "1/$t"`). It is the slow, trusted measurement; at most
`--max-concurrent-evals` run at once.

Each worker is `tongs run --work <worktree> --mode all --json --json-deltas off --inbox <inbox> --outbox <outbox>
--state-dir <state> --max-turns N --no-skills` in a `git worktree add --detach` of `--work`, removed at exit.
`--json-deltas off` writes a finished block of text as one line instead of a piece a line, so a long run's log is
thousands of lines shorter; `--no-skills` keeps a stray skill folder from shifting the system prompt, and with it the
prefix every worker shares (`--with-skills` turns skills back on). The worktrees, the mail, the state directories and
the snapshots are all under `--out` (default `out/discover-<stamp>`), and the mail is outside every work folder, as
`--inbox` asks. The prompt is the brief: report `TARGET <id> <kind> <w_T> <desc>`, then `YARDSTICK <id> <cmd>`, then
`CANDIDATE <yardstick_id> <yardstick_score> <summary>` for each edit, each with `tell`.

The five coordinator actions (Table 5) `[r: arXiv:2610.17184]`, each a `coordinator` event in the ledger:

| action | what it does here |
|---|---|
| `spawn` / `terminate` | two workers on one target: the one with fewer candidates is stopped and replaced on a target nobody covers; a worker silent for `--stall-seconds`, or finished, is replaced too |
| `allocate_by_progress` | the true-evaluation slots go first to candidates whose yardstick is validated and whose target has the largest confirmed gain |
| `brief` | a short fleet summary and the verdicts, sent when they change with `tongs send --inbox FILE --from orchestrator TEXT`: a message appended to the conversation, so the worker's prompt prefix stays whole and cached |
| `transfer` | a worker spawned with patches starts from them (`git apply`, `--3way` on a conflict); the patches come from the best confirmed snapshot of each target |
| `combine` | two targets with confirmed gains get a worker seeded with both patches, and the combination is confirmed by a true evaluation like any candidate |

A gain is confirmed when a snapshot's true score is above the base tree's by more than the noise; the base is the
first thing evaluated.

## The KV budget

Every running worker holds a slice of the server's KV memory pool as large as its latest prompt, and a burst of
sessions whose prefixes no longer fit together makes the server evict and re-read more than the concurrency saves
`[r: Bursts That Outlast Themselves, Nov 2026]`. `--max-kv-tokens N` (default `0`, off) caps what the fleet asks of
the pool. Before a worker starts, `active_kv_tokens` is the sum of every running worker's latest prompt count
(`usage.prompt` of the last `turn_ended` line of its `--json` stream, `tokens.prompt` of its `result` when no turn was
seen; `--initial-kv-estimate N`, default `4096`, until its first turn reports one), and the spawn is deferred while
`active_kv_tokens + initial_kv_estimate > N` and at least one worker is running. A deferred spawn is a
`kv_admission_deferred` event in the ledger (`active_kv_tokens`, `limit`, `pending_target`, `estimate`), written once
a wait, and it runs on the next tick after a worker has finished and freed its tokens. A fleet with nothing running is
always admitted, so one huge session never deadlocks the fleet; the budget only delays a start, never a run.

## How a worker's exit is read

A worker's `--json` stream ends with a `result` object; with the exit code its `stop`, `session` and `refusals` decide
what the exit means `[r: live audit, tongs + glm-5.4, 2026-12]`:

| exit | `stop` | what the coordinator does |
|---|---|---|
| `0` | `end_turn` | `ok`: the worker is done and replaced |
| `80` | `end_turn` | `completed_with_refusals`: the answer is whole and the edits stand, only a call was refused (the exit is given for a whole answer alone); the `exit` event holds the refusal count, and the worker is replaced like a finished one |
| `79` | `slip_limit`, with a `session` | `resume`, once: `tongs run --session <id> <correction> ...` with the worker's other flags, the correction naming the stop, so the request carries the session's warm prefix (`99.1 %` cache hit rate on a live `--session` resume); the resumed worker is counted at that prefix in the KV budget. A second `slip_limit` is `incomplete` and stops the worker |
| `79` | `turn_limit` | `turn_limited`: not resumed, since `--max-turns` is the orchestrator's own bound |
| `79` | anything else | `incomplete`: stopped |
| other | | `failed`: stopped |

Every class but `resume` retires the worker and asks for a replacement through the budget; the `exit` action in the
ledger holds the class, the stop, the session, the refusal count and how many resumes the worker had.

## The ledger

`OUT/ledger.jsonl` is append-only, one JSON object a line: `snapshot`, `target`, `yardstick`, `true_eval`,
`yardstick_eval`, `fidelity` (with `transition` when the status changed), `coordinator` (its `action` one of the five,
plus `exit` and `resume`), `kv_admission_deferred` and the refusals (`message_rejected`, `message_unparsed`). `check`
replays it and recomputes the noise, every verdict and the leaderboard, with `--min-states`, `--alpha` and `--tau-min`
to ask what a stricter bar would have said; `--json` prints the same as one object. `OUT/summary.json` is the final
state, with the pool as the last workers held it (`kv`: the limit, the estimate, `active_kv_tokens`, the waits).

## What is checked, and what is not

`--self-test` is offline, deterministic and runs under a second `[m: 11 tests, 0.31 s on macOS aarch64]`: the noise floor from unmeasured to the exact bound and the 1 % floor; tau with
the exact and Monte Carlo tests over concordant, noisy, anti-correlated, sub-noise and tied pairs; a yardstick's
`untested -> validated -> invalidated` drift; Amdahl's bound; the LCB winner over a lucky peak; a ledger written and
replayed through `check`; the coordinator against mock workers, where all five actions run and the worker command
carries `--json-deltas off --no-skills`; the KV budget (admitted under the limit, deferred over it with
`kv_admission_deferred`, always at least one worker, admitted again once one frees its tokens); the exit classes (`0`,
`80` with its refusal count, `79` at `slip_limit` resumed once and never twice, `79` at `turn_limit` not resumed); and
the coordinator's deferral, `--session` resume and exit-`80` flow against mock workers, read from their `--json` logs.

What the self-test does not cover is the live path `[u]`: real `tongs run` workers, real git worktrees and a real
true evaluation were not run for this change, nor a real `--session` resume or an exit `80` from a real server. To
check it, start with one worker, a small budget and a true evaluation that takes seconds:

```
python3 tools/bench/discover.py run --true-eval "cat score.txt" --workers 1 --budget 120 --work . \
    --endpoint http://127.0.0.1:8080 --model qwen --out out/discover-smoke
python3 tools/bench/discover.py check --ledger out/discover-smoke/ledger.jsonl
```

Two things to know before a real run. A yardstick command is chosen by a model and the orchestrator runs it itself, on
every truly evaluated snapshot, with the rights of the orchestrator: the sandbox and the work-folder rule hold the
worker's own calls, not these. And with two resolved states the exact test cannot reach `p <= 0.05`, so `--case-study`
(`m = 2`) reports a verdict earlier but validates nothing before four `[d]`.
