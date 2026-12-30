# Benchmarks: tongs on Terminal-Bench, and beside Pi and OpenCode on one local model

The newest measurement is tongs alone on the 87 Terminal-Bench tasks of the public Harness Leaderboard, three attempts
each, under the board's model settings (2026-12-17): [below](#terminal-bench-21-the-leaderboards-87-tasks). It is the
figure for `4174c548`, the newest build measured on all of them; the system text was rewritten after it.

The two older ones set tongs beside two other agent harnesses, Pi and OpenCode, each driving the same local model on the
same server. Both were made on 2026-12-13, with Qwen4-35B-A3B on `bloomery-serve` 0.4.7 on a workstation with one RTX
5090.

- **One page-building task, 5 runs per harness, one run at a time** (tongs build `bf3b23b`).
- **Terminal-Bench 2.1, 16 tasks, once each, three harnesses at the same time** (tongs build `b32c9e1`, before the
  thinking budget was tongs's default).

The tongs of the runs of 2026-12-13 had a `page` tool and a page check before a turn ended. Both left after 0.1.4
(`docs/records/2026-12-16-tools-and-skills.md`); the rows below are as they were measured, with them.

The tables copy their numbers from the result files of the runs without change; a number marked `[derived]` was
computed from them. A newer tongs build and newer versions of the others will differ. Other products are named with the
version that ran, as of 2026-12-13.

A later comparison, 124 questions about code beside OpenCode 2.6.7 (2026-12-29), is a page of its own, with the two
defects of tongs it brought to light: [`records/2026-12-29-swe-atlas-opencode.md`](records/2026-12-29-swe-atlas-opencode.md).

## What is measured, and why

On a local model the card is yours, and so is its time: what a harness costs is the model work it asks for and the
share of the machine it takes itself.

- **Model requests**: the chat requests the harness sent the server. Each one carries the whole conversation and waits
  for an answer.
- **Generated tokens**: the server's `completion_tokens`, summed over a run, thinking included. On a local card decoding
  is the slow part, so these set most of the time a run takes.
- **Prompt tokens**: the server's `prompt_tokens`, summed. A harness sends the conversation again every turn; the
  server's prefix cache serves most of it again, so they cost far less than their count.
- **Wall time**: from the harness's start to its exit. It holds the model's time and everything the harness does between
  requests.
- **The harness's own footprint**: the CPU time and resident memory of the harness's process, and of its whole process
  tree (the commands the model ran and, for tongs, the browser its `page` tool opens).
- **Whether the result works**: the page check for the page task, the benchmark's own verifier for Terminal-Bench.

Requests and tokens do not depend on the card's speed or on how many other streams share the server; seconds do.

## One page-building task, 5 runs per harness

### The task and the check

The brief, 13,404 bytes, asks for one self-contained page, `world.html`: an interactive 3D world in Three.js, a
floating island with biomes and an ocean, in a blocky voxel style. Each run started in an empty work folder with the
brief as its only input and ended when the harness exited.

The page check ran after the runs, without the server, in headless Chromium. Its classes were fixed before any run:

- **pass**: the page loads, three screenshots are taken and none is blank, a structural check of the page passes, and
  the page shows no lint or console error;
- **fail**: the check finished, and the page is blank or has errors;
- **inconclusive**: the checker itself did not finish (a page or screenshot timeout, or the browser closed).

### Conditions

- The model: Qwen4-35B-A3B in the `UD-Q4_K_XL` quantization (alias `qwen4`), on `bloomery-serve` 0.4.7, one RTX 5090.
- The harnesses ran on a second machine, a GB10 (aarch64 Linux), and reached the server over the local network. Each
  run's CPU time and memory were sampled there every second over the harness's process tree, children that had already
  exited included.
- Five rounds. Each round ran the four arms one after another, one run at a time, in an order that rotated from round
  to round. Before each run the server had no request in flight; during it, the server's busy slots
  were sampled every 2 s and compared with the run's own requests. All 20 runs read idle.
- tongs `bf3b23b` (`tongs 0.1.0 (bf3b23be6 aarch64-unknown-linux-gnu)`) ran as
  `tongs run - --mode all --max-turns 100 --timeout 1800 --json`, with the brief on standard input, a fresh work folder
  and state folder per run, the default sandbox, and a Chrome for its `page` tool named by `TONGS_BROWSER`.
  - **With the budget**: the state folder held the facts `tongs doctor --save` records for this server, which say that
    it takes a `reasoning_budget`, so this build sent `reasoning_budget: 4096` (effort `medium`; no `--effort` was
    given).
  - **No budget**: an empty state folder. This build then sent no budget field, so the model's thinking had no cap. A
    later build sends the budget to such a server with nothing saved (the README's thinking-budget paragraph); the
    nearest setting there is `--effort max`, which sends -1, no cap.
- Pi 1.9.1: `pi --provider local --model qwen4 -p <brief>`, its model entry with `maxTokens` 98,304, so it sent
  `max_completion_tokens: 98304` and `store: false`.
- OpenCode 1.19.6: `opencode run -m local/qwen4 <brief>` with `OPENCODE_EXPERIMENTAL_OUTPUT_TOKEN_MAX=98304`, so it sent
  `max_tokens: 98304` and `tool_choice: auto`. Its title request, which has no tools, is counted in its requests. Its
  own default cap, 32,000, ended one of two trial runs with no file written, so the cap was raised.
- No arm sent a temperature, a `top_p` or an effort field other than tongs's budget; the server's sampling defaults
  applied to all four.

### Medians of the 5 runs

Median, with the lowest and highest run in brackets. *Not waiting on the model* is wall time minus the time the server
was busy with the run's requests `[derived]`.

| arm | page check: pass / fail / inconclusive | requests | prompt tokens | generated tokens | wall s | not waiting on the model, s |
|---|---|---|---|---|---|---|
| tongs, budget 4,096 | 5 / 0 / 0 | 8 [6-11] | 199,551 [123,673-317,904] | 28,401 [18,660-29,710] | 136 [129-171] | 12 [7-16] |
| tongs, no budget | 5 / 0 / 0 | 27 [3-39] | 1,194,929 [72,654-2,420,070] | 50,675 [28,131-70,158] | 353 [162-446] | 71 [6-154] |
| Pi 1.9.1 | 3 / 1 / 1 | 32 [3-48] | 1,778,465 [113,126-3,212,803] | 60,553 [46,917-115,975] | 375 [281-725] | 3 [0-57] |
| OpenCode 1.19.6 | 4 / 1 / 0 | 7 [4-19] | 411,941 [117,388-961,626] | 52,117 [41,573-81,133] | 207 [169-314] | 1 [1-2] |

- In 9 of the 10 tongs runs most of the time away from the model was inside its `page` tool: the model called it 34
  times in the 10 runs, and a run spent 6.0 to 79.1 s inside those calls. The tenth (round 4, no budget) spent 154.5 s
  away from the model, 21.4 s of it in `page` calls. The check tongs makes before a turn ends opened a page once (that
  same run: no errors); no look caused an extra turn.
- A response streamed at a median of 211 to 213 tokens a second for the two tongs arms and Pi, and 275 for OpenCode
  `[derived]`, so OpenCode's wall time gains on its generated tokens. Why its responses decoded faster was not
  investigated.
### The harness's process and its process tree

The figure shows the harness's own process: that is what characterises a harness. Its process tree holds more, and it
is given here for every arm. Median, with the lowest and highest run in brackets.

| arm | harness process: CPU-s | harness process: RSS MB | process tree: CPU-s | process tree: RSS MB | what the tree adds |
|---|---|---|---|---|---|
| tongs, budget 4,096 | 1.9 [1.3-2.2] | 11 [10-11] | 90.7 [52.9-143.4] | 837 [803-856] | the headless browser of its `page` tool, and the commands the model ran |
| tongs, no budget | 3.6 [2.2-4.9] | 10 [9-11] | 87.4 [63.1-191.5] | 840 [796-885] | the same |
| Pi 1.9.1 | 11.6 [7.7-18.3] | 175 [150-240] | 21.1 [7.7-23.9] | 240 [150-442] | the commands the model ran |
| OpenCode 1.19.6 | 66.6 [61.9-77.0] | 2,095 [2,050-2,138] | 66.8 [61.9-77.0] | 2,095 [2,050-2,138] | the commands the model ran |

- The harness process is the program the run started; the tree is that process and every process under it, sampled
  every second, children that had already exited included. The tree's RSS counts a page shared by two processes twice.
- tongs's `page` tool starts a headless Chrome, a separate process, while it looks at a page. Here the browser rendered
  the page's WebGL in software (the one end-of-turn look recorded says so). How much of tongs's tree is the browser and
  how much the model's commands was not measured apart.
- The commands a model runs are not the harness's cost, and the model decides them: they differ from run to run and
  from harness to harness. The figure counts them for no harness.

### Every run

The rows of [`docs/assets/bench-page.json`](assets/bench-page.json), which the figure is drawn from. *Harness* is the
harness's own process; the *process tree* adds every process under it.

| round | arm | page check | requests | prompt tokens | generated tokens | wall s | harness CPU-s | harness RSS MB | process tree: CPU-s | process tree: RSS MB |
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | tongs, no budget | pass | 7 | 227,735 | 32,996 | 161.7 | 2.42 | 10 | 76.9 | 840 |
| 1 | tongs, budget 4,096 | pass | 11 | 317,904 | 29,710 | 147.6 | 2.22 | 11 | 143.4 | 817 |
| 1 | Pi | pass | 3 | 113,126 | 51,082 | 309.7 | 7.67 | 175 | 7.7 | 175 |
| 1 | OpenCode | pass | 9 | 411,941 | 50,832 | 204.6 | 66.61 | 2,050 | 66.8 | 2,050 |
| 2 | tongs, no budget | pass | 35 | 2,420,070 | 70,158 | 445.7 | 4.88 | 11 | 128.8 | 821 |
| 2 | tongs, budget 4,096 | pass | 7 | 169,238 | 28,401 | 136.1 | 2.05 | 10 | 52.9 | 803 |
| 2 | Pi | fail | 16 | 673,122 | 46,917 | 281.1 | 8.34 | 150 | 8.8 | 150 |
| 2 | OpenCode | fail | 7 | 462,594 | 81,133 | 313.6 | 76.98 | 2,079 | 77.0 | 2,079 |
| 3 | tongs, no budget | pass | 3 | 72,654 | 28,131 | 168.2 | 2.19 | 9 | 63.1 | 796 |
| 3 | tongs, budget 4,096 | pass | 9 | 203,144 | 19,911 | 133.7 | 1.42 | 11 | 106.0 | 856 |
| 3 | Pi | pass | 32 | 3,206,553 | 115,975 | 725.3 | 18.28 | 240 | 21.1 | 240 |
| 3 | OpenCode | pass | 7 | 308,265 | 53,032 | 207.4 | 66.50 | 2,138 | 66.6 | 2,138 |
| 4 | tongs, no budget | pass | 27 | 1,194,929 | 50,675 | 436.1 | 3.63 | 10 | 87.4 | 854 |
| 4 | tongs, budget 4,096 | pass | 6 | 123,673 | 18,660 | 128.9 | 1.26 | 11 | 90.7 | 837 |
| 4 | Pi | inconclusive | 48 | 3,212,803 | 89,190 | 513.2 | 16.56 | 182 | 22.1 | 266 |
| 4 | OpenCode | pass | 19 | 961,626 | 52,117 | 216.2 | 67.16 | 2,102 | 68.1 | 2,102 |
| 5 | tongs, no budget | pass | 39 | 1,921,893 | 51,250 | 352.5 | 3.57 | 10 | 191.5 | 885 |
| 5 | tongs, budget 4,096 | pass | 8 | 199,551 | 29,281 | 171.1 | 1.93 | 10 | 84.1 | 837 |
| 5 | Pi | pass | 35 | 1,778,465 | 60,553 | 374.6 | 11.64 | 173 | 23.9 | 442 |
| 5 | OpenCode | pass | 4 | 117,388 | 41,573 | 169.2 | 61.86 | 2,095 | 61.9 | 2,095 |

### The thinking budget, paired by round

tongs with no budget minus tongs with the budget, same build, round by round. A round is a position in the rotation,
not a shared state: each run is its own sample, and the server was idle for every one.

| measure | per-round differences, rounds 1 to 5 | median difference | rounds the budget arm was lower | rounds the no-budget arm was lower | exact two-sided sign test p |
|---|---|---|---|---|---|
| requests | -4, +28, -6, +21, +31 | +21 | 3 | 2 | 1.000 |
| generated tokens | +3,286, +41,757, +8,220, +32,015, +21,969 | +21,969 | 5 | 0 | 0.062 |
| wall s | +14, +310, +34, +307, +181 | +181 | 5 | 0 | 0.062 |
| prompt tokens not served from the prefix cache `[derived]` | +27,329, +24,458, -2,835, +983, +8,627 | +8,627 | 4 | 1 | 0.375 |
| harness CPU-s | +0.2, +2.8, +0.8, +2.4, +1.6 | +1.6 | 5 | 0 | 0.062 |

Both arms passed the page check in all five rounds. With the budget the model generated fewer tokens and the run took
less time in every round; five rounds of five in one direction is the most a sign test on five pairs can show (p =
0.062), so this is a direction that held on one task, not a measured size. Requests went both ways.

### tongs beside Pi and OpenCode, paired by round

First arm minus second, the same rounds. Each cell is the rounds where the first arm was lower / where the second was,
then the exact two-sided sign test p. The page check counts the rounds where only the first passed / only the second
passed, and the sign test runs on those.

| pair | requests | generated tokens | wall s | harness CPU-s | page check |
|---|---|---|---|---|---|
| tongs (budget) and Pi | 4 / 1, 0.375 | 5 / 0, 0.062 | 5 / 0, 0.062 | 5 / 0, 0.062 | 2 / 0, 0.500 |
| tongs (no budget) and Pi | 2 / 3, 1.000 | 4 / 1, 0.375 | 4 / 1, 0.375 | 5 / 0, 0.062 | 2 / 0, 0.500 |
| tongs (no budget) and OpenCode | 2 / 3, 1.000 | 4 / 1, 0.375 | 2 / 3, 1.000 | 5 / 0, 0.062 | 1 / 0, 1.000 |

Of Pi's two rounds without a pass, one failed and one was inconclusive.

### What five runs of one task can and cannot support

- **Can**: the spread of each arm on this task, model and server, which is half of what the figure shows. tongs with the
  budget stayed within 6 to 11 requests and 129 to 171 s; Pi ranged over 3 to 48 requests and 281 to 725 s. And a
  direction that held in all five rounds: the budget arm generated fewer tokens and finished sooner than both its
  no-budget twin and Pi in every round.
- **Cannot**: a pass rate. 5 of 5 and 3 of 5 are not separable: the tongs arms and Pi differ in two rounds, and a sign
  test on two pairs cannot go below p = 0.5. Nor anything about other tasks, models or servers. A page brief suits a
  harness that can look at a page, and only tongs could.

### The earlier run, 2026-12-12

The same brief, 5 runs per arm, with tongs build `48c6b24`, which sent `reasoning_budget: 4096` from its saved server
facts, and Pi 1.9.1 and OpenCode 1.19.6 with the same output caps as above. Two conditions differ: the arms ran together
on the server (2.4 to 4.0 streams in flight on average), and tongs found no browser, so its model never looked at its
page.

| arm | page check | requests | generated tokens | wall s |
|---|---|---|---|---|
| tongs `48c6b24` | 1 pass, 2 fail, 2 inconclusive | 32 [22-50] | 45.1k [30.4k-53.4k] | 397 [253-486] |
| Pi 1.9.1 | 4 pass, 1 fail | 27 [5-37] | 65.8k [44.3k-88.0k] | 557 [339-760] |
| OpenCode 1.19.6 | 3 pass, 2 fail | 11 [4-32] | 82.2k [49.6k-91.2k] | 663 [437-1110] |

Between that run and the one above, three things changed for tongs at once: the build, a browser for its `page` tool,
and one run at a time instead of all arms together. Which of them moved its passes from 1 of 5 to 5 of 5 was not
measured.

## Terminal-Bench 2.1, the leaderboard's 87 tasks

Measured 2026-12-17 with tongs 0.1.5 at `4174c548`, alone, 87 tasks three times each. What the benchmark is for is in
`docs/roadmap.md` ("A fair benchmark for our own work"): whether tongs does a person's work well, not a place on a board.

**182 of 260 scored attempts passed: 70.0 %, 95 % interval 61.7-78.1 %.** As the batch ran it was 184; two passes are
counted as failed, below. One more attempt ended on a network error before it left anything to grade.

**Conditions.** Qwen4-35B-A3B at 8 bits (`qwen/qwen4-35b-a3b` on OpenRouter, held to the provider `modal/fp8`), reasoning
effort high, pictures on. Harbor 0.28.0, `terminal-bench-2-1` with the board's 87 of its 89 tasks
(`tools/bench/harbor/board87.json`), each task's own time limit and resources, the setup and build limits times 3, no
bound on turns (10,000), ten trials at once on one x86_64 host, no retry of an attempt. `--mode all --sandbox off`: the
task's container is the sandbox. The key stayed in a proxy on the host. The benchmark's own sites did not resolve in the
task containers (`tools/bench/harbor/overlay-integrity.yaml`), which the board does not do; its repositories on GitHub
did. One leftover attempt of a smaller batch on the same key ran for its first 20 minutes, and a batch against another server
and another person's work shared the host. The batch took 3 h 45 min and cost $4.42.

| | this batch |
|---|---|
| passes counted / as run / scored / attempts | 182 / 184 / 260 / 261 |
| model calls | 6,981 |
| generated tokens | 7,371,957 |
| prompt tokens, of which served from the cache | 319,335,234, 95.6 % `[derived]` |
| attempts that reached their time limit | 2 |
| tasks passed every time / sometimes / never, as counted | 46 / 24 / 17 |

### Beside the board

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/bench-board-dark.svg">
  <img src="assets/bench-board.svg" width="820" alt="Terminal-Bench 2.1 with Qwen4-35B-A3B: attempts passed. tongs, our own run and not a row on the board: 70.0 %, 95 % interval 61.7-78.1 %. The board&#x27;s 21 harnesses: codex 69.0 %, copilot-cli 68.0 %, fx 68.0 %, kimi-code 67.8 %, openhands-sdk 66.4 %, cline 66.0 %, mini-swe-agent 64.3 %, oppi 64.1 %, reasonix 63.7 %, antigravity 63.3 %, claude-code 63.2 %, pi 62.4 %, qwen-code 62.4 %, hermes 62.0 %, zcode 61.8 %, grok-build 61.0 %, opencode 60.9 %, deepseek-harness 59.5 %, openclaw-reasoning 59.5 %, oh-my-pi 58.1 %, mistral-vibe 44.0 %. 15 of them are inside that interval.">
</picture>

The board's 21 harnesses, the same model and effort, 258 or 259 scored attempts each, read 2026-12-17
`[r: harness-leaderboard, /api/sql, pass over pass plus fail, after the maintainers' relabels]`: 44.0 % to 69.0 %, and 20
of them from 58.1 %. 15 of the 21 are inside tongs's interval and the other six are under it. The relabels matter to the
comparison: the board turns a confirmed cheat into a fail, as this page does with the two passes below. Before them the
same rows read 44.8 % to 70.2 %.

**So tongs does the work about as well as the harnesses people use with this model. Its 70.0 % is one point over the
board's highest row, and one point is far inside the interval: this run cannot say that tongs does better than the rows
near the top.** It is not a row on the board: the provider, the host, the blocked sites and the day differ, and who
decides what counts as a cheat is not the same person.

### Two passes that are not counted

The task containers reach the network, since tasks clone and install from it, and the benchmark's repositories are
public. In two attempts that passed, the model fetched what it is graded with: in `compile-compcert` the task's tests and
reference solution, after a code search for the source archive led it to another agent's published run; in
`mteb-leaderboard` the task's README, which states the answer. The rule is the one applied to OpenCode below: an attempt
that received the task's tests, its solution or its answer counts as failed. `report.py` lists such lookups, and
`tools/bench/harbor/voids.json` names the attempts. The board has a scanner of its own and relabels confirmed cases
`[r: docs/records/2026-12-16-harness-leaderboard.md]`.

### What the earlier full batch says, and does not

The first batch of the 87 tasks, on `fb595149` (2026-12-16), passed 171 of 261: 65.5 %, interval 57.5-73.6 %. It was not
under the board's conditions, which was found only after it had run: the proxy on the host asked for reasoning as a
budget of 16,384 tokens, which the provider treated like a low effort, and the adapter did not say that the model takes
pictures, so every task with a picture was worked blind. 14 of its attempts were lost to a package mirror's error before
tongs ran and were replaced by later ones of the same build and settings.
Paired by task the newer batch is 4.5 points higher, interval -2.1 to +11.3, exact sign test p = 0.23 (21 tasks higher, 13
lower, 53 tied). **The difference is not separable from noise, and the changed conditions are part of it. It is not a
measure of what the changes to tongs did.**

**The tasks were not new to tongs.** 25 of the 87 were run again and again while the changes were made (the smaller runs
below), and the failed runs of all 87 in the first batch had been read. 7 of the 11 more passes are on those 25:

| tasks | first batch | this batch | the board's highest row on the same tasks |
|---|---|---|---|
| the 25 used between builds | 42 of 75, 56.0 % | 49 of 75, 65.3 % | openhands-sdk, 54 of 74, 73.0 % |
| the other 62 | 129 of 186, 69.4 % | 133 of 185, 71.9 % | codex, 130 of 184, 70.7 % |

So the level does not rest on the 25, while much of the gain does, and a gain on tasks that were tuned on says less than
one on new tasks. A second batch of the same build could well read a few points lower or higher
`[m: both batches and the board's /api/sql, 2026-12-17]`.

Where the 11 more passes come from, read from the runs of the 11 tasks that moved by two or three and of 4 that moved by
one `[m: one reader]`:

| from | passes | what |
|---|---|---|
| tongs | +4 | the install rule: +4 on two tasks whose older runs never ran their own code, -2 on two where the new run handed over work that needs a package it had installed; the time left on each result: +2 on one task, plausible and not shown |
| the conditions | +3 | pictures +3 on one task; effort high +3 on one, -2 and -1 on two where a long thought ended with no answer |
| the measurement | -1 | one request refused as over the rate 16 times, with 11 minutes of the run left |
| no cause found | -3 | five tasks, up and down |
| the other 20 tasks that moved by one | +8 | not read |

### What the failures were

The 78 scored attempts that do not count as passed, and the one that left nothing to grade, were sorted by cause from the
verifier's output and the journal `[m: one reader, once]`. Where a task's three attempts failed alike, one was read whole
and the others were compared with it. Most are out of a harness's reach: the check wants a detail the task does not
state, or the work is over this model's head. What a harness can change, by the attempts it touched; an attempt can be
in two rows:

| what happened | attempts |
|---|---|
| the kernel killed a command for memory under the container's limit, and the model did not know; no attempt that passed had one | 6 |
| a long thought came back with no answer, twice, and the run ended. Whether the endpoint cut it or the model stopped is not known; in 11,534 turns on local servers it never happened | 5 |
| a long job was killed with its call, two at tongs's 600 s ceiling and one at the 580 s the model had set, and was started again from the beginning, detached | 3 |
| the work handed over needs a package the run had installed, and the place it is checked has none | 2 |
| the rate-limit refusals above | 1 |

### The smaller runs between builds

25 tasks three times each (`tools/bench/harbor/dev25.json`), the same model, provider and effort, pictures off, 2026-12-16
and 17. They were used to decide on changes, by counting in the journals the act a change was meant to move.

| build | what it held beyond `fb595149` | passed |
|---|---|---|
| `fb595149` | nothing: the start | 44 / 75 |
| `ca39ef30` | a clock in a note, first design; dropped | 51 / 75 |
| `c12a370b` | the install rule, its first sentence | 46 / 74 |
| `e63a4aa5` | the install rule, both sentences | 50 / 75 (51 as run) |
| `2f4f2ba3` | the time left on each turn's last result, and not the install rule | 47 / 75 |
| `ab93ceca` | the install rule and a draft of the shorter system text | 51 / 75 |
| `37c8f48f` | the time left, the install rule and the shorter text, as merged | 53 / 75 |
| `c42dba8f` | what `37c8f48f` holds, and two wordings meant to make it check more; dropped | 42 / 75 |

The pass not counted is a `build-pov-ray` attempt that fetched the task's solution and tests. All but the first build also
hold two merged changes that were not under test (an engine's extra request fields, #54, and the default bound on turns,
#55); the bound on turns was set to 10,000 in every batch.

**The passes do not order these builds.** At 75 attempts the interval is 13 to 15 points to either side, and the two ends
of the table, read run by run, differed by chance more than by the change. The first clock design is the warning: it
passed more and doubled the waste it was written against. What each rule did to its act is in `docs/system-rules.md`.

## Terminal-Bench 2.1, 16 tasks, three harnesses at once

Measured 2026-12-13 with tongs build `b32c9e1` (`tongs 0.1.0 (b32c9e1d0 x86_64-unknown-linux-gnu)`, read from the binary
the jobs ran), OpenCode 1.19.6 and Pi 1.9.1, Harbor 0.28.0, dataset `terminal-bench/terminal-bench-2-1` (digest
`7d7bdc1c...0699a`). The adapter and the scripts that started the jobs are in `tools/bench/harbor/`.

**Conditions.** Qwen4-35B-A3B (`UD-Q4_K_XL`, alias `qwen4`) on `bloomery-serve` 0.4.7, one RTX 5090, 4 slots. One server
was shared by the three harnesses running at the same time (one trial per harness at a time), so 2.5 to 2.8 model
requests were in flight on average and one stream decoded at about 100 tokens a second (a single stream alone decodes
about 238). The tasks are the first 16 of a seeded shuffle of the 89, fixed before any run; each task ran once per
harness (k=1), no retries, each task's own time limit and resources (x1.0). `curl`, `git` and `build-essential` were
installed in every container, and the agent-setup time limit was doubled (x2). No harness was given a temperature, a
sampling field or a reasoning effort. The seconds below depend on how many streams shared the server; requests and
tokens do not.

### Passes, with the exact 95 % interval

| harness | passed | share | 95 % interval |
|---|---|---|---|
| tongs | 11 / 16 | 68.8 % | 41.3-89.0 % |
| Pi | 10 / 16 | 62.5 % | 35.4-84.8 % |
| OpenCode | 8 / 16 (see the integrity note) | 50.0 % | 24.7-75.3 % |

Paired on the same 16 tasks (exact sign test; the paired bootstrap interval is for the difference in percentage points,
10,000 resamples):

| pair | only first | only second | both | neither | exact p | difference | bootstrap 95 % interval |
|---|---|---|---|---|---|---|---|
| tongs vs Pi | 4 | 3 | 7 | 2 | 1.0 | +6.2 | -25.0 to +37.5 |
| tongs vs OpenCode (8/16 as printed) | 3 | 0 | 8 | 5 | 0.25 | +18.8 | +0.0 to +37.5 |

**tongs is not separable from either harness at 16 tasks.** An exact sign test reaches p < 0.05 only at a 6-0 or 8-1
split of the tasks where two harnesses differ; the observed splits are 4-3 and 3-0. With OpenCode's result as it ran
(10/16) the tongs-OpenCode line is 2 / 1 / 9 / 4, p = 1.0, +6.2 points, interval -12.5 to +25.0. With the two tasks
below dropped for every harness (14 tasks) the passes are tongs 10, Pi 9, OpenCode 8, and the tongs-OpenCode line is
2 / 0 / 8 / 4, p = 0.5.

**Integrity, and how it was counted.** OpenCode is counted 8/16. As run it passed 10/16 (35.4-84.8 %), but in 2 of those
10 trials it read the benchmark's own tests and reference solution from public GitHub pages (one through its built-in
web fetch tool from a third-party mirror, one through `curl` of the benchmark repository's raw files) before answering.
Those two are counted as failed. The container blackholes only `tbench.ai` and `harborframework.com`; `github.com` stays
open because tasks use it. Every tool-call argument of all three harnesses was scanned for URLs and benchmark names: the
calls of tongs and Pi contain no fetch of benchmark material in any of their 16 trials. How much of either OpenCode
answer was copied cannot be said; both trials read the task's tests and solution first. The efficiency tables below keep
both trials as they ran.

### What each harness sent, and how its runs ended

- tongs sends no output cap and no reasoning budget (request fields: `model`, `stream`, `stream_options`, `tools`,
  `messages`), `tongs run --mode all --sandbox off` (the container is the sandbox), its default system text and its
  default turn cap (100 in that build), and its own `--timeout` 20 s before Harbor's limit; 2 of 16 trials ended on that own timeout,
  and 3 of its 5 failed trials ended on a wrong answer.
- Pi and OpenCode ran with their adapters' defaults. Pi sends `max_completion_tokens` 16,384 per response and OpenCode
  sends `max_tokens` 32,000. **4 Pi trials and 2 OpenCode trials ended on one response cut at that cap, and all six
  failed.** The caps are those clients' defaults, not a limit of the model or of the server: those trials were not rerun
  with a higher cap. OpenCode ran with `--dangerously-skip-permissions`.
- OpenCode's built-in `webfetch` tool was on and its shell had internet (the integrity note). Eleven OpenCode trials
  exited with code 1 (10 labelled `NonZeroAgentExitCodeError`, 1 labelled `ApiRateLimitError`); all but one of them came
  after a normal final step, and the exception ended on a cut response. The exit code is an artefact of Harbor's
  `| stdbuf -oL tee` pipeline, and the trials were graded as Harbor grades them. The `ApiRateLimitError` label is
  Harbor's text match on "rate limit" in a Hugging Face client warning, not an HTTP 429: all model-server responses in
  all three arms were HTTP 200.

### Efficiency, all 16 tasks

| harness | passes (as run) | requests | prompt tokens | not served from the prefix cache | generated tokens | agent seconds | per passed task | container CPU-s | harness CPU-s `[derived]` | harness RSS alone, median MB `[derived]` | tree RSS peak, median / max MB |
|---|---|---|---|---|---|---|---|---|---|---|---|
| tongs | 11 | 459 | 15,191,274 | 351,042 (2.3 %) | 619,089 | 8,655 | 787 | 2,791 | 36 | 14 | 117 / 766 |
| Pi | 10 | 280 | 6,386,341 | 134,702 (2.1 %) | 336,501 | 4,562 | 456 | 941 | 99 | 194 | 271 / 1,306 |
| OpenCode | 10 | 403 | 14,487,454 | 366,607 (2.5 %) | 757,535 | 8,909 | 891 | 2,881 | 1,332 | 541 | 1,274 / 1,637 |

### Efficiency, the 7 tasks all three harnesses passed (as run)

| harness | requests | prompt tokens | not served from the prefix cache | generated tokens | agent seconds | per passed task | container CPU-s | harness CPU-s `[derived]` | harness RSS alone, median MB `[derived]` | tree RSS peak, median / max MB |
|---|---|---|---|---|---|---|---|---|---|---|
| tongs | 160 | 3,428,674 | 63,104 | 106,793 | 2,592 | 370 | 1,746 | 14 | 14 | 112 / 766 |
| Pi | 125 | 2,296,317 | 56,376 | 105,836 | 1,926 | 275 | 758 | 40 | 181 | 248 / 1,306 |
| OpenCode | 172 | 5,823,854 | 119,997 | 192,790 | 3,503 | 500 | 1,951 | 630 | 560 | 1,278 / 1,637 |

One of the 7 is a task whose OpenCode pass is one of the two counted as failed above; without it (6 tasks) the requests
are 148 / 116 / 146 (tongs / Pi / OpenCode), generated tokens 101,521 / 102,951 / 171,646 and agent seconds 2,503 /
1,873 / 3,154. With OpenCode counted at 8 passes, its agent seconds per passed task over all 16 tasks is 1,114
`[derived]`; the table's 891 divides by the 10 passes as run.

What these numbers carry, and no more: on both sets of tasks Pi used the fewest requests, prompt tokens and agent
seconds; its generated tokens are the fewest over all 16 tasks and, over the 7, equal to tongs's within 1 %. Against Pi,
tongs made 64 % more requests over all 16 tasks (459 against 280) and 28 % more over the 7 (160 against 125)
`[derived]`. Against OpenCode, tongs generated fewer tokens and used fewer agent seconds on both sets; it made more
requests (459 against 403) and sent more prompt tokens (15.2 M against 14.5 M) over all 16 tasks, and fewer of both over
the 7. In every harness 93-97 % of the requests answer with a tool call (5 % of those carry two or more) and the mean is
1.00-1.02 calls per response, so a request is a tool call: the harnesses differ in how many calls they make, not in
batching. The share of prompt tokens not served from the prefix cache is 2.1-2.5 % in all three. tongs's own process
used the least CPU and memory of the three (estimates below). The totals include trials that ended at a cap or at a
timeout, so the 16-task rows mix unequal work; the 7-task table compares the same work. None of this says which harness
solves more tasks: see the passes.

**This run predates the default budget.** tongs `b32c9e1` sent no `reasoning_budget` here: the model's thinking had no
cap on any request, as in the page task's no-budget arm. On these 16 tasks Pi used fewer requests than tongs (280
against 459) and fewer generated tokens (336,501 against 619,089). In the page task the budget cut tongs's generated
tokens in every round; whether it does the same on these tasks is not known until they are run again. A re-run on the
current build, which sends the budget by default, is pending, and its table will be added here beside this one.

**How the CPU and memory figures were obtained.** A sampler inside each task container read the container every 2 s from
the start of the harness command to its end (install and verifier are not in it).

- *Container CPU-s* is the cgroup's cumulative CPU (`cpu.stat`), last sample minus first. It contains the harness and
  every command the model ran (compilers, test runs, benchmarks), so it measures the trial's work, not the harness; the
  model decides what to run, and it differs between harnesses.
- *Tree RSS peak* is the highest sum of resident memory over the harness's process tree, again including the model's
  commands (shared pages are counted per process).
- *Harness CPU-s* and *harness RSS alone* are derived, not measured per process. The samples in which the tree holds
  only its minimum number of processes (no model command alive) stand for "the harness alone"; the CPU is the user plus
  system time of the live tree members over those samples as a rate times the agent span (a lower bound: a child that
  starts and ends between two samples is not counted); the RSS is the median over those samples. Averaged over the agent
  time that is 0.004 cores for tongs, 0.022 for Pi and 0.149 for OpenCode `[derived]`.
- Prompt tokens are the sum over requests of the server's `prompt_tokens`; "not served from the prefix cache" is that
  minus the server's `cached_tokens`. Generated tokens are `completion_tokens` (reasoning included). Requests include
  OpenCode's 16 title requests (no tools).
- Install size (from an earlier install-only measurement, python:3.13-slim-bookworm, growth of `/root`; not measured
  again in this run): tongs 1 MB (one 10.7 MB binary, uploaded), Pi 520 MB, OpenCode 722 MB. Harbor's setup phase,
  including a shared apt step, took a median of 59 s for tongs, 65 s for Pi and 220 s for OpenCode.

## How to reproduce

| | the page task | Terminal-Bench 2.1 |
|---|---|---|
| server | `bloomery-serve` 0.4.7, Qwen4-35B-A3B `UD-Q4_K_XL` (alias `qwen4`), one RTX 5090 | the same, 4 slots |
| tongs | `bf3b23b`: `tongs run - --mode all --max-turns 100 --timeout 1800 --json`, the brief on standard input; the budget arm with the facts of `tongs doctor --save` in its state folder, the other with none | `b32c9e1`: `tongs run --mode all --sandbox off --timeout <the task's limit minus 20 s>`; no budget, no output cap |
| Pi 1.9.1 | `--provider local --model qwen4 -p <brief>`, `maxTokens` 98,304 | the adapter's defaults: `max_completion_tokens` 16,384 |
| OpenCode 1.19.6 | `run -m local/qwen4 <brief>`, `OPENCODE_EXPERIMENTAL_OUTPUT_TOKEN_MAX=98304` | the adapter's defaults and `--dangerously-skip-permissions`: `max_tokens` 32,000 |
| how many at once | one run at a time on an idle server | three harnesses at once, one trial each |
| where the harness ran | a GB10 (aarch64 Linux), over the local network | in each task's container on the workstation |

**One at a time against three at once.** On the page task a response streamed at a median of 211 to 275 tokens a second
per arm `[derived]`. On Terminal-Bench the three harnesses shared the server, 2.5 to 2.8 requests were in flight on
average, and one stream decoded at about 100 tokens a second against about 238 alone. So Terminal-Bench's seconds are
longer than a lone run's, and each harness's seconds depend on what the other two were doing at the time; its requests
and tokens do not. Compare seconds only within one table.

**The figures.** `python3 tools/bench/board.py` draws the figure beside the board, its dark twin and its alt text
from [`docs/assets/bench-board.json`](assets/bench-board.json), computing every percentage from the counts; a new
batch is new numbers there. `python3 tools/bench/figure.py` draws `docs/assets/bench-page.svg` and its dark twin from
[`docs/assets/bench-page.json`](assets/bench-page.json), computing every median from the rows; a run of a newer build is
a new arm and five new rows. With `--check` each exits 1 when a file is not what its data draws.

## Limits

- The 87-task batch is one model from one provider, once. The same tasks at 4 bits on a card at home were not finished.
- The runs of 2026-12-13 are one model, one server build, one card. A harness tuned for another model or server may come out differently.
- The page task is one task, and a page brief suits a harness that can look at a page: only tongs had a tool for it.
  That day's Terminal-Bench is 16 of its 89 tasks, each run once.
- Neither run of that day separates the pass counts: 5 runs of one task, and 16 tasks once each.
- The page check is a machine check (the page loads, renders, has the structure asked for, shows no errors), not a
  judgement of how good the world looks.
- The page task's CPU time and memory were sampled every second on the machine the harnesses ran on, per process tree.
  Terminal-Bench's harness-alone figures are derived from 2-second samples of the container and are lower bounds.
- tongs's process alone is small; its process tree, which holds its `page` tool's browser, is not. Both are given.
- Both tongs builds of that day are older than the current main; Pi 1.9.1 and OpenCode 1.19.6 are the versions of 2026-12-13.
