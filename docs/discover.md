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
    [--alpha F] [--tau-min F]
```

`--true-eval CMD` runs under `sh -c` with a snapshot's folder as its working folder and prints one number, the last
token of its output; larger is better (wrap a timing with `echo "1/$t"`). It is the slow, trusted measurement; at most
`--max-concurrent-evals` run at once.

Each worker is `tongs run --work <worktree> --mode all --json --inbox <inbox> --outbox <outbox> --max-turns N` in a
`git worktree add --detach` of `--work`, removed at exit. The worktrees, the mail, the state directories and the
snapshots are all under `--out` (default `out/discover-<stamp>`), and the mail is outside every work folder, as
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

## The ledger

`OUT/ledger.jsonl` is append-only, one JSON object a line: `snapshot`, `target`, `yardstick`, `true_eval`,
`yardstick_eval`, `fidelity` (with `transition` when the status changed), `coordinator` and the refusals
(`message_rejected`, `message_unparsed`). `check` replays it and recomputes the noise, every verdict and the
leaderboard, with `--min-states`, `--alpha` and `--tau-min` to ask what a stricter bar would have said; `--json` prints
the same as one object. `OUT/summary.json` is the final state.

## What is checked, and what is not

`--self-test` is offline, deterministic and runs in about a third of a second `[m: 7 tests, 0.31 s on macOS aarch64]`:
the noise floor from unmeasured to the exact bound and the 1 % floor; tau with the exact and Monte Carlo tests over
concordant, noisy, anti-correlated, sub-noise and tied pairs; a yardstick's `untested -> validated -> invalidated`
drift; Amdahl's bound; the LCB winner over a lucky peak; a ledger written and replayed through `check`; and the
coordinator against mock workers, where all five actions run.

What the self-test does not cover is the live path `[u]`: real `tongs run` workers, real git worktrees and a real
true evaluation were not run for this change. To check it, start with one worker, a small budget and a true evaluation
that takes seconds:

```
python3 tools/bench/discover.py run --true-eval "cat score.txt" --workers 1 --budget 120 --work . \
    --endpoint http://127.0.0.1:8080 --model qwen --out out/discover-smoke
python3 tools/bench/discover.py check --ledger out/discover-smoke/ledger.jsonl
```

Two things to know before a real run. A yardstick command is chosen by a model and the orchestrator runs it itself, on
every truly evaluated snapshot, with the rights of the orchestrator: the sandbox and the work-folder rule hold the
worker's own calls, not these. And with two resolved states the exact test cannot reach `p <= 0.05`, so `--case-study`
(`m = 2`) reports a verdict earlier but validates nothing before four `[d]`.
