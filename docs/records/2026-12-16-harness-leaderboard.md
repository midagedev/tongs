# Records: where tongs stands beside the public Harness Leaderboard, 2026-12-16

A reading of the Hugging Face Harness Leaderboard through its trajectory viewer
(`https://huggingface.co/spaces/harness-hub/traj-analyser`, agent guide at
`https://harness-hub-traj-analyser.hf.space/llms.txt`), set beside tongs's own Terminal-Bench run of 2026-12-13
(`docs/benchmarks.md`). tongs is not on the leaderboard. Nothing here was run by tongs on this day: every leaderboard
number is `[r: harness-leaderboard, /api/sql, 2026-12-16]`, read once from a table that is refreshed as runs finish, so
the same query gives other numbers later. The queries are at the end. The plan drawn from this is in `docs/roadmap.md`.

## What the leaderboard is

- Coding-agent harnesses run with the same model and weights, several attempts a task, every trajectory public (ATIF
  v1.2 to v1.8), with the verifier's output and the patch. The guide's worked example says three attempts a task.
- On 2026-12-16 its `full` stage held 23 harness names (two are variants: `claude-code-bare`, `openclaw-reasoning`),
  8 model and effort configurations, and two benchmarks on all 8: Terminal-Bench 2.1 (87 tasks) and deep-swe (111
  tasks). A third, `featurebench` (23 tasks), has 9 harnesses on one model.
- The configurations: Qwen4-35B-A3B FP8 (high), DeepSeek-V4.1-Flash (low, high), GLM-5.3-Flash (low, high),
  Inkling-2-Mini (max), flint (default), Ripple-65B-Preview (default).
- Its exception names (`AgentTimeoutError`, `NonZeroAgentExitCodeError`, `AgentSetupTimeoutError`) are the ones Harbor
  printed in tongs's own run, so the pipeline is taken to be Harbor's `[u]`.
- An outcome is `pass`, `fail` or `infra`; a pass rate is pass over pass plus fail. Maintainers relabel a trial (a pass
  to a fail for confirmed cheating, a fail to infra for a setup fault). A scanner, atif-scan, flags candidates.
- How a harness gets onto the board is not written in the viewer's README or guide; the organisation's page says to
  open a discussion on one of its repositories.

## Qwen4-35B-A3B, effort high: the one configuration tongs has a run beside

Pass rate by benchmark, then over both benchmarks: median model calls, median output tokens, and output tokens summed
over all scored attempts divided by the passes. Sorted by Terminal-Bench.

| harness | TB 2.1 % | deep-swe % | scored attempts | calls, median | output tokens, median | output tokens per pass |
|---|---|---|---|---|---|---|
| codex | 69.0 | 44.8 | 588 | 66 | 43,850 | 92,387 |
| fx | 68.0 | 51.2 | 591 | 60 | 55,061 | 115,240 |
| copilot-cli | 68.0 | 47.0 | 591 | 55 | 55,147 | 107,498 |
| kimi-code | 67.8 | 52.1 | 588 | 59 | 54,094 | 104,504 |
| openhands-sdk | 66.4 | 57.7 | 592 | 66 | 67,282 | 127,610 |
| cline | 66.0 | 48.8 | 591 | 67 | 53,077 | 97,901 |
| mini-swe-agent | 64.3 | 52.4 | 588 | 59 | 42,161 | 83,181 |
| oppi | 64.1 | 50.3 | 591 | 64 | 45,927 | 92,108 |
| reasonix | 63.7 | 48.9 | 592 | 71 | 78,307 | 157,641 |
| antigravity | 63.3 | 51.7 | 590 | 71 | 58,743 | 118,941 |
| claude-code | 63.2 | 61.2 | 588 | 70 | 113,626 | 184,074 |
| pi | 62.4 | 45.2 | 588 | 56 | 39,848 | 84,701 |
| qwen-code | 62.4 | 57.1 | 589 | 62 | 83,168 | 165,212 |
| hermes | 62.0 | 55.2 | 588 | 60 | 94,922 | 184,356 |
| zcode | 61.8 | 57.2 | 591 | 77 | 71,941 | 138,253 |
| grok-build | 61.0 | 59.6 | 591 | 94 | 78,768 | 135,759 |
| opencode | 60.9 | 53.6 | 588 | 66 | 79,710 | 164,006 |
| openclaw-reasoning | 59.5 | 58.4 | 591 | 56 | 59,020 | 120,164 |
| deepseek-harness | 59.5 | 61.6 | 590 | 73 | 101,154 | 172,801 |
| oh-my-pi | 58.1 | 57.2 | 590 | 71 | 94,346 | 182,543 |
| mistral-vibe | 44.0 | 52.6 | 592 | 53 | 63,413 | 248,127 |

- **Passes are close.** 20 of the 21 harnesses are between 58.1 % and 69.0 % on Terminal-Bench. No interval was computed
  here; the guide's own example calls a harness "statistically tied with 6–7 others" in each configuration.
- **Cost is not close.** Output tokens per pass run from 83,181 to 184,356 among those 20, a factor of 2.2 `[d]`.
- **The two benchmarks order the harnesses differently.** codex is first on Terminal-Bench and last on deep-swe;
  claude-code and deepseek-harness are the reverse.
- 96.1 % to 99.2 % of input tokens were served from the cache in every harness, so the prompt cache does not separate
  them on this server.

## Every configuration

Terminal-Bench 2.1 only: a harness's rank within each of the 8 configurations, best and worst, and its lowest and
highest pass rate. oppi ran one configuration.

| harness | best rank | worst rank | mean rank | lowest % | highest % |
|---|---|---|---|---|---|
| copilot-cli | 1 | 5 | 2.4 | 46.4 | 77.9 |
| mini-swe-agent | 1 | 9 | 4.6 | 44.6 | 81.5 |
| kimi-code | 3 | 14 | 6.4 | 43.5 | 78.2 |
| openhands-sdk | 1 | 17 | 6.8 | 38.7 | 78.3 |
| cline | 2 | 12 | 7.6 | 43.3 | 76.6 |
| codex | 1 | 19 | 7.9 | 45.2 | 77.7 |
| grok-build | 1 | 18 | 8.0 | 30.0 | 78.2 |
| pi | 3 | 18 | 9.3 | 39.0 | 76.7 |
| claude-code | 2 | 14 | 9.9 | 40.6 | 78.4 |
| fx | 2 | 20 | 10.8 | 20.8 | 76.6 |
| opencode | 4 | 21 | 15.6 | 25.7 | 69.9 |
| openclaw | 19 | 22 | 21.0 | 11.8 | 55.9 |

Twelve of the 23 rows are shown. A rank among harnesses that are tied is noise in part, and no interval was computed;
what the table carries is that most harnesses hold no place across models, and one (copilot-cli) does.

How attempts ended, over both benchmarks and all 8 configurations, as a share of all attempts (infra included):

| harness | attempts | ended on the agent time limit % | of those, passed % | another exception % |
|---|---|---|---|---|
| openclaw | 6,936 | 24.4 | 5.8 | 8.1 |
| claude-code | 6,503 | 21.5 | 6.9 | 5.5 |
| opencode | 12,482 | 19.7 | 5.6 | 12.5 |
| mini-swe-agent | 5,200 | 17.0 | 14.5 | 8.0 |
| pi | 8,782 | 13.8 | 9.2 | 2.0 |
| copilot-cli | 4,891 | 12.2 | 8.2 | 1.9 |
| codex | 9,267 | 11.0 | 9.5 | 11.3 |
| openhands-sdk | 5,604 | 9.4 | 13.0 | 17.7 |

- Over all 23 harnesses the agent time limit ended 9.4 % to 35.2 % of attempts (9.4 % to 24.4 % without
  `claude-code-bare`), and 5.1 % to 22.0 % of those passed. It is the largest single way an attempt ends without a
  pass.
- Another exception ended 0.2 % to 19.2 %. The commonest is `NonZeroAgentExitCodeError` (6,385 attempts, 22
  harnesses). tongs's own run found that label on OpenCode trials that had ended normally (`docs/benchmarks.md`), so it
  is not a count of crashes.

## tongs beside it

| | the leaderboard, Qwen4 FP8, effort high | tongs's run, 2026-12-13 `[m: docs/benchmarks.md]` |
|---|---|---|
| tasks and attempts | 87 tasks, about three attempts | 16 tasks, one attempt |
| model build | FP8 | `UD-Q4_K_XL` |
| reasoning | effort high | no effort or budget sent (tongs `b32c9e1`) |
| tongs | not on the board | 11 / 16, 68.8 % (41.3-89.0 %) |
| Pi | 62.4 % (1.2.0) | 10 / 16, 62.5 % (1.9.1) |
| OpenCode | 60.9 % (2.2.6) | 8 / 16, 50.0 %; 10 / 16 as run (1.19.6) |

- **Not comparable.** The quantization, the tasks, the attempts, the reasoning setting and the harness versions all
  differ. Pi and OpenCode as run land near their leaderboard rows, which says only that the two set-ups are not far
  apart.
- **Passes: inside the band, not shown.** 68.8 % from 16 tasks has an interval wider than the whole leaderboard's
  spread on this model.
- **Model work: behind Pi, measured.** On those 16 tasks tongs sent 64 % more requests than Pi and generated more
  tokens, on a build that sent no thinking budget. On the leaderboard Pi is among the cheapest two harnesses per pass.
- **Its own footprint: ahead, and not on the board.** The leaderboard records calls, tokens, cost and seconds. It has no
  column for a harness's own CPU, memory or install size, which is where tongs's measured lead is.
- **Not measured at all:** tongs on deep-swe; tongs's passes on any model but Qwen4-35B-A3B; tongs's trajectories under
  atif-scan. tongs writes no ATIF, and the Harbor adapter of the 2026-12-13 run is not in this tree.

## Which tasks separate harnesses

Terminal-Bench 2.1 on Qwen4-35B-A3B at effort high, every harness pooled, about 63 scored attempts a task
(median). By the share of attempts that passed:

| share of attempts passed | tasks |
|---|---|
| 95 % or more | 17 |
| 80 % to 95 % | 16 |
| 20 % to 80 % | 43 |
| 5 % to 20 % | 5 |
| under 5 % | 6 |

23 tasks come out the same whatever the harness. Of the 43 in the middle, 25 have a median agent time of at most
800 s on the board; their medians sum to 9,226 s, against 64,768 s for all 87 `[d]`. The board's set is the pinned
dataset's 89 tasks less `qemu-alpine-ssh` and `qemu-startup`, by its task names and by its trial configs.

deep-swe is Datacurve's DeepSWE v1.1, 113 tasks of which the board runs 111, in Harbor's format, with prebuilt amd64
images of a median 0.88 GB compressed; it is not in Harbor 0.28.0's registry and was not run here. A harness is added
to the board by a manifest and an evaluation its maintainers run; a run made elsewhere is not taken
`[r: the leaderboard's Space repository and trial configs, 2026-12-16]`.

## What a harness builder is told to look for

The guide lists the failure kinds that pay off when read in trajectories: a tool description or system text that
misleads the model, broken retries, compaction that loses the task, what an agent does just before a time limit (loops,
giant outputs, waiting on a server, sleeping), and whether it runs the tests at all. Its worked example is one tool
description: on a text-only model a file tool said "You see image files as images", the model tried to view an image,
the server refused, and the harness ended the attempt: 38 of 261 attempts, 37 failed.

## The queries

All against `POST /api/sql` with `stage='full'`; `scored` is attempts with outcome pass or fail, `attempts` adds infra.

```sql
SELECT harness,
       avg(CASE WHEN benchmark='terminal-bench-2.1' THEN (outcome='pass')::int END) tb,
       avg(CASE WHEN benchmark='deep-swe' THEN (outcome='pass')::int END) dswe,
       count(*) n, median(n_calls), median(tok_output),
       sum(tok_cached)/sum(tok_input), sum(tok_output)/sum((outcome='pass')::int)
FROM scored WHERE stage='full' AND model LIKE 'Qwen/%' GROUP BY 1;

WITH r AS (SELECT model, effort, harness, avg((outcome='pass')::int) p FROM scored
           WHERE stage='full' AND benchmark='terminal-bench-2.1' GROUP BY 1,2,3),
     k AS (SELECT *, rank() OVER (PARTITION BY model, effort ORDER BY p DESC) rk FROM r)
SELECT harness, min(rk), max(rk), avg(rk), min(p), max(p) FROM k GROUP BY 1;

SELECT harness, count(*) n,
       avg((coalesce(exception,'')='AgentTimeoutError')::int),
       avg(CASE WHEN coalesce(exception,'')='AgentTimeoutError' THEN (outcome='pass')::int END),
       avg((exception IS NOT NULL AND exception<>'AgentTimeoutError')::int)
FROM attempts WHERE stage='full' AND benchmark<>'featurebench' GROUP BY 1;
SELECT task, count(*) n, avg((outcome='pass')::int) p, median(t_agent)
FROM scored WHERE stage='full' AND benchmark='terminal-bench-2.1' AND model LIKE 'Qwen/%' GROUP BY 1;
```

## Limits

- One reading of a live table; a rerun, a relabel or a new harness changes every row.
- No interval was computed for any leaderboard number here. The rank table in particular orders harnesses that the
  leaderboard's author calls tied.
- Rows pooled over configurations mix harnesses with unequal coverage (oppi has one configuration; pi, codex and
  opencode have more attempts than the rest).
- The viewer's README and guide were read, and the table was queried; no trajectory was read for this record.
