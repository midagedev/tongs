# tongs

<img src="docs/assets/gleed.svg" alt="Gleed, tongs' mascot: a teardrop flame with two eyes and its tip bent to one side" width="128" align="right">

tongs is an agent harness for the terminal, written in Rust. It is for people who run a local model server
(`llama-server`, `bloomery-serve`) and for anyone with an OpenAI-compatible endpoint, local or hosted. `tongs chat` is a
terminal chat and `tongs run` is a headless runner. Both let a model read and edit files, run commands and call MCP tools
in a folder you choose, and by default ask you before each change. Gleed, the flame at the top of the chat, shows whose
turn it is and, when you reopen a session, whether the server still holds it.

What is different, and where to check it:

- **One binary, no runtime to install.** The `tongs` file of the 0.1.0 archives is 8.7 to 10.7 MB by target: 9,377,728
  bytes on aarch64 Linux and 10,724,056 on x86_64 Linux, 8,732,560 and 9,651,396 on the two macOS targets before signing
  (commit `b32c9e1`, 2026-12-13). On Linux it is a dynamic executable that needs glibc 2.28 or newer and links
  `libgcc_s`, `libpthread`, `libdl`, `libc` and the loader; on macOS, `Security`, `CoreFoundation`, `libiconv` and
  `libSystem`. In the comparison below, pi and gemini need node and aider needs python
  ([`docs/size.md`](docs/size.md), [Measured](#size-start-up-and-idle-cost-beside-other-programs)).
- **No implicit state machine.** Where behaviour depends on a phase, the code rules require one enum whose variants own
  that phase's data ([`docs/rust-quality.md`](docs/rust-quality.md) R40). What cancelling or dropping a run does in each
  state is a table with a test for each row ([`docs/design.md`](docs/design.md) section 6.2).
- **A prompt prefix that stays put, so the server's cache stays warm.** A server's cache holds a copy of a prefix of the
  conversation and can lose it; without it the server reads the whole prompt again. Every request can be rebuilt from the
  journal, and a change to the bytes a request sends needs a named break and re-recorded golden requests (`AGENTS.md`).
  In one session on `bloomery-serve`, the meter read 90, 98, 98 and 99 % warm over four turns; on `llama-server`, 0 of 38
  judged requests fell below the reuse floor. Both are single runs
  ([Measured](#servers-and-models-it-was-run-against)).
- **`tongs doctor` asks a server what it does before you trust it.** At most four small requests: usage counts, cached
  counts, the reuse rule, native tool calls. On `bloomery-serve` all five rows held, `reuse` included. An earlier build's
  `reuse` row failed on both real servers it met; on `bloomery-serve` the cause was a defect in the doctor, which commit
  `b48cb2c` fixed, and `llama-server` has not been run since
  ([`docs/doctor.md`](docs/doctor.md), [`docs/records`](docs/records/2026-12-12-servers.md)).
- **An operating-system sandbox, on by default where the machine can enforce it, and a published adversarial review.**
  It holds the writes of `shell` commands to the work folder. It does not confine reads or the network. The review found
  two problems, both fixed, and lists what it did not test ([Security](#security)).
- **A thinking budget, on by default where a server takes one.** `--effort` sends `reasoning_budget`, a cap on thinking in
  tokens: low 1024, medium 4096, high 16384, xhigh 32768, max -1 (no cap). `--effort off` turns thinking off. A server that
  declares `reasoning_budget: "request"` in `/props` takes it with no config and nothing to save, even from a start by
  `--endpoint` alone, and gets `medium` when no effort is set; tongs says so at the start. A server that declares nothing
  (neither `bloomery-serve` 0.4.6 nor `llama-server` does) is asked once at its first start, by one request of one answer
  token that carries the field: it is kept and the budget sent when the server does not refuse it (a server may accept the
  field and ignore it), and not sent when it does or when no answer comes, and the start says which in one row.
  `TONGS_ASK_BUDGET=off` makes no such request; naming an engine with `"effort_field": "reasoning_budget"` needs none. Why: replaying one saved first request of an agent task 8 times per
  setting on Qwen4-35B-A3B (`bloomery-serve`), the first answer was anomalous (no call, a short or cut file, or a script
  that does not parse) in 6 of 8 with no budget, 1 of 8 at 4096 and 0 of 8 with thinking off; on a hosted copy, 4 of 7
  writes were broken. It is one request and one model; syntax and completeness were judged, not quality, and no effect on
  a whole task was measured ([`docs/records/2026-12-12-thinking-budget.md`](docs/records/2026-12-12-thinking-budget.md)).

tongs is checked against `llama-server` and `bloomery-serve`, and was run once on each of five hosted models. Another
server that speaks the OpenAI chat protocol may work and is not tested here. Before 1.0 a minor version may change the
journal format, the bytes a request sends and the API of `tongs-core` ([`CHANGELOG.md`](CHANGELOG.md)). The first release
is 0.1.0.

## Install

```
brew install midagedev/tap/tongs
```

```
curl -fsSL https://raw.githubusercontent.com/midagedev/tongs/main/install.sh | sh
```

An archive by hand, checked against the release's checksums and its build provenance (needs the GitHub CLI `gh`):

```
VERSION=0.1.0
TARGET=x86_64-unknown-linux-gnu
BASE=https://github.com/midagedev/tongs/releases/download/v$VERSION
curl -fsSLO "$BASE/tongs-$VERSION-$TARGET.tar.gz"
curl -fsSLO "$BASE/SHA256SUMS"
grep " tongs-$VERSION-$TARGET.tar.gz\$" SHA256SUMS | sha256sum --check     # macOS: shasum -a 256 --check
gh attestation verify "tongs-$VERSION-$TARGET.tar.gz" --repo midagedev/tongs
tar -xzf "tongs-$VERSION-$TARGET.tar.gz"
install -m 755 "tongs-$VERSION-$TARGET/tongs" ~/.local/bin/tongs               # or any folder on your PATH
tongs --version
```

The targets are `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` (glibc 2.28 or newer), and
`aarch64-apple-darwin` and `x86_64-apple-darwin` (macOS 11 or newer). There is no Windows build. The `tongs` binary in a
macOS archive is signed with a Developer ID certificate and accepted by Apple's notary service; check a copy with
`codesign --verify --strict --verbose=2 tongs`. To build from source:

```
cargo build --release --locked -p tongs-cli
./target/release/tongs --version
```

Rust 1.93 or newer is needed, and `rust-toolchain.toml` pins 1.93.1. [`docs/install.md`](docs/install.md) has every way,
what the script does, where tongs keeps its files and how to remove it. tongs is not published to crates.io.

## First five minutes

tongs does not start a server. Start one as its own documentation says, then ask it what it can do:

```
$ tongs doctor --endpoint http://127.0.0.1:8080
server build b13129-79fb30779 · model tongs-fake · 1 slot · window 16384
declares tools yes · parallel calls yes · images yes

✓ usage   prompt 256 · completion 16 tokens
✓ cached  252 of 256 prompt tokens counted cached, in usage
✓ speed   909 tokens a second, reading 256 tokens of prompt
✓ reuse   live-append:4 · the repeat kept 252 of 256, the extension 271 of 289
✓ tools   a native call with arguments that parse · 2 calls in one turn
– budget  not declared: set "effort_field": "reasoning_budget" in the entry
```

That transcript is from `tongs-fake`, the stand-in server the tests use, so its numbers are the stand-in's. Below it
`tongs doctor` prints what tongs will do about each row, and with `--save` it keeps what it measured. A row is `✓` (held),
`✗` (tried and failed, with the reason's name) or `–` (the server declares nothing of it). Real servers' output is in
[`docs/records`](docs/records/2026-12-12-servers.md). A hosted API takes `--endpoint https://HOST/v1 --model NAME
--key-env VARIABLE`: the key is read from that environment variable and is never a flag
([`docs/servers.md`](docs/servers.md)).

Then the chat, which needs a terminal and starts in the mode `ask`, where every write and every command asks first:

```
$ tongs chat --endpoint http://127.0.0.1:8080
```

A turn of a real session (record R2: `bloomery-serve`, Qwen4-35B-A3B). The last line is the reuse meter: what the server
reused of the prompt and what it read again, as it reported them.

```
› Fix the bug in textstats.py.

✓ edit ~/demo/work/textstats.py +1 −1  4 ms
✓ shell python3 -m unittest -q 2>&1 | tail -5  42 ms

Fixed: word_count in textstats.py now uses text.split() instead of text.split(" "), so it splits on any whitespace and
drops empty tokens. All 5 tests pass.

███████████████████░  98% warm · 3.2k reused · 35 re-read · last of 3 requests
```

And one headless task. A headless run has nobody to ask, so it writes only with `--mode edits` (file writes and moves in
the work folder) or `--mode all`. Without a mode, a call that would ask is refused and the model is told
`needs_approval`; the run ends with exit 80 (`refused`) so a script can see work it did not do:

```
$ tongs run --endpoint http://127.0.0.1:8080 --mode edits "fix the failing test in src/lib.rs"
```

`tongs run -p "TEXT"` is not that. It is one turn with no tools, which is the quickest check that an address is right.
When its standard input is not a terminal it reads that input to the end, so a script that leaves input open waits:
redirect it (`< /dev/null`). [`docs/guide.md`](docs/guide.md) goes from a server address to a first useful session in
sixteen steps, and [`docs/run.md`](docs/run.md) covers scripts, CI, bounds and exit codes.

## Make it yours

A name for a server you use every day, and the settings you change most, go in one JSON file. `tongs config --init` writes
a starter file, and `tongs config` prints every setting and where it came from. A flag wins over a variable, a variable
over the file, and the file over the built-in default. This file bounds a run and quietens the end-of-turn line:

```json
{
  "default": "local",
  "engines": {
    "local": { "endpoint": "http://127.0.0.1:8080", "reuse": "live-append:1", "exclusive": true }
  },
  "theme": "light",
  "max_turns": 40,
  "timeout": 900,
  "show": {
    "speed": ["first_token"],
    "meter": false,
    "splash": false
  }
}
```

Every key, the order of precedence and `tongs config get`, `set` and `unset` are in [`docs/config.md`](docs/config.md).

## Measured

### One page-building task on one local model: requests, tokens and time, 5 runs each

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/bench-page-dark.svg">
  <img src="docs/assets/bench-page.svg" width="840" alt="One page-building task, 5 runs each, one local model. Medians: tongs bf3b23b with a thinking budget of 4,096 tokens: 5 of 5 page checks passed, 8 requests, 28.4k generated tokens, 136 s, harness process 1.9 s CPU and 11 MB; tongs bf3b23b with no thinking budget: 5 of 5 page checks passed, 27 requests, 50.7k generated tokens, 353 s, harness process 3.6 s CPU and 10 MB; Pi 1.9.1: 3 of 5 page checks passed (1 failed, 1 inconclusive), 32 requests, 60.6k generated tokens, 375 s, harness process 11.6 s CPU and 175 MB; OpenCode 1.19.6: 4 of 5 page checks passed (1 failed), 7 requests, 52.1k generated tokens, 207 s, harness process 66.6 s CPU and 2,095 MB. The harness&#x27;s own process only; commands the model runs are not counted. Every process tree: docs/benchmarks.md. tongs&#x27;s page tool starts a headless browser; with it and the model&#x27;s commands, tongs used 90.7 s CPU and 837 MB.">
</picture>

tongs, Pi 1.9.1 and OpenCode 1.19.6 each built the same single-file 3D page from a 13 KB brief five times, one run at a
time, with Qwen4-35B-A3B on `bloomery-serve` 0.4.7 and one RTX 5090 (2026-12-13, tongs build `bf3b23b`). With a thinking
budget of 4,096 tokens set, tongs passed the page check 5 of 5 times at a median of 8 model requests, 28.4k generated
tokens and 136 s, against 3 of 5, 32, 60.6k and 375 s for Pi and 4 of 5, 7, 52.1k and 207 s for OpenCode; the harness
process itself used 1.9 CPU-seconds and 11 MB (the headless browser its page tool starts is a separate process, counted
in the document). One task and five runs cannot separate 5 of 5 from 3 of 5, only tongs had a browser to look at its
page, and on 16 Terminal-Bench 2.1 tasks an earlier build that sent no budget passed 11 against Pi's 10 and OpenCode's
8, no pair separable, with Pi using the fewest requests and tokens: the method, every run and that table are in
[`docs/benchmarks.md`](docs/benchmarks.md).

### Servers and models it was run against

Source: [`docs/records/2026-12-12-servers.md`](docs/records/2026-12-12-servers.md), runs R1 to R4 and R6. 2026-12-12; R1 to R4
with tongs 0.1.0 (commit `637b712172e9`, built from source on aarch64 Linux), R6 with `b48cb2c8a`; one NVIDIA RTX 5090
(32 GB) on another machine, reached over a TCP forwarder; the model is Qwen4-35B-A3B in the `UD-Q4_K_XL` quantization; one
server at a time, one request at a time. A request is judged only where a reuse floor exists, so the first request of a
session is not.

| | `bloomery-serve` 0.4.6 (abc85f3b6ee7), MTP draft, 4 slots | `llama-server` b1-59b7165, 1 slot |
|---|---|---|
| `tongs doctor` (R1 to R4): exit, wall time | 0, 0.75 s (freshly started server) | 0, 4.19 s (first start), 1.02 s (again) |
| same: rows `usage`, `cached`, `tools` | all `✓` (2 calls in one turn) | all `✓` (2 calls in one turn) |
| same: row `reuse` | `✗ no_rule_fits` | `✗ no_rule_fits` |
| `tongs doctor --save` after the doctor fixes (R6, `bloomery-serve` 0.4.7 `648b5ef5-dirty`) | all five rows `✓`, `reuse` is `live-append:1`, 3331 tokens a second | not run |
| a chat with tools, `--reuse live-append:1 --exclusive`: the meter after each turn | 4 prompts: 90, 98, 98, 99 % warm | 3 prompts: 90, 98, 98 % warm |
| requests judged against the floor that missed it | 0 of 11 (the chat; its first request has no floor) | default flags: 0 of 38 in 5 sessions |
| same, `llama-server` started with `--no-reasoning-preserve` | not run | 6 of 39 in 5 sessions, each the first request after a new prompt |
| journal against the server's own log, per request (reread, reused, generated tokens) | 12 of 12 equal | 10 of 10 and 8 of 8 equal (two chats) |

What these runs do not show. One machine, one model and a few sessions each: not a benchmark, not a ranking of servers or
models. With the build of R1 to R4 the doctor's `reuse` row failed on both servers. On `bloomery-serve` the record traces
it to the probe: its first 32-token answer was all reasoning, so the extension request was not the sequence the server
held; sessions with the rule given by hand were judged `met`. Commit `b48cb2c` changed the probe and R6 passed, but R6 also
ran a newer server build, so it does not say which change mattered. `llama-server` was not run again, and the record gives
no cause for its failure. Only the `--no-reasoning-preserve` row has misses, and the record reads their cause as an
inference from the journal, not from the server's code.

Hosted models: the same record, run R5. 2026-12-12; tongs 0.1.0 (`9d3702136`, aarch64 macOS, CI release build) against
`https://openrouter.ai/api`. The task was one prompt, `tongs run "<fix stats.py's median for even lengths, add
test_stats.py with three asserts, run it>" --mode all`, with the sandbox on. The check ran outside tongs:
`median([1,2,3,4]) == 2.5`, `median([3,1,2]) == 2`, and the model's own test file exits 0.

| model | exit | turns | tool calls | independent check | cached of prompt |
|---|---|---|---|---|---|
| meta/muse-ember-1.1:free | 0 | 5 | 5 | pass | 10,820 of 14,086 |
| nvidia/nemotron-3.5-super-vl:free | 0 | 5 | 4 | pass | 0 of 14,706 |
| nvidia/nemotron-3-ultra-550b-a55b:free | 0 | 5 | 4 | pass | 0 of 15,438 |
| recursive/flint-v1.1:free | 0 | 6 | 6 | pass (one `shell` call `bad_arguments`, recovered) | 13,184 of 15,994 |
| liquid/lfm-3-1.7b:free | 0 | 6 | 5 | pass | 15,360 of 18,221 |

Each of the five finished the task and passed the check. Three more were not usable: `scaledown/toolcall:free` refuses a
request that has no tools (HTTP 400), `google/gemma-4-26b/31b:free` answered 429, and `nvidia/nemotron-3-nano-omni:free`
gave no answer in 90 s. One run each shows that the wire works against these models, not how good any of them is. In this
run the doctor's tool check wrongly failed for `meta/muse-ember-1.1:free`, whose answer it cut at 128 tokens; commit
`b48cb2c` gives that question room for 512 and reports a cut answer as not checked, and no run against a hosted model
since is recorded.

### Size, start-up and idle cost beside other programs

Source: [`tools/bench/results/2026-12-11-gb10-linux.md`](tools/bench/results/2026-12-11-gb10-linux.md) and
[`tools/bench/results/2026-12-10-m4pro.md`](tools/bench/results/2026-12-10-m4pro.md); the full tables and their method
are in [`docs/compared.md`](docs/compared.md). These measure size, start-up and idle cost. They say nothing about how well
any program does a task.

Linux, 2026-12-11: tongs commit `46991c0`, a GB10 (10 X925 and 10 A725 cores, 121 GiB), Linux 7.0 aarch64. Commands ran
pinned to the X925 cores, in a network namespace with only loopback, with a warm page cache and no account. tongs is the
default cargo release profile of that commit (before the repository had a release profile; with it the same target was
7,410,680 to 7,476,216 bytes on 2026-12-11, and is 9,377,728 bytes in the 0.1.0 build of 2026-12-13,
[`docs/size.md`](docs/size.md)), so its version column says 0.0.0. Idle is a 120x40 pseudo-terminal: tongs sits in its
chat composer attached to a local fake server, and the others sit on a login or provider screen. The machine was
shared. The file has two more rows: a stripped tongs and opencode from npm. The second tongs row is the 0.1.0 build,
added on 2026-12-13: its size is the `tongs` file of the release archive of commit `b32c9e1`, not an install measured
with `du -sb`, and nothing else was measured for it (`n/m`).

| tool | version | install bytes | `--version` ms (mean ± sd) | idle RSS MiB | first byte ms |
|---|---|---|---|---|---|
| tongs | tongs 0.0.0 | 12474408 | 0.59 ± 0.05 | 9.2 | 25.6 |
| tongs, 0.1.0 at `b32c9e1`, 2026-12-13 | tongs 0.1.0 | 9377728 | n/m | n/m | n/m |
| claude | 2.1.341 (Claude Code) | 322117665 | 8.27 ± 0.74 | n/m (idle screen not reached) | 50.0 |
| codex | codex-cli 0.177.0 | 296758304 | 2.19 ± 0.14 | 110.4 | 258.4 |
| opencode | opencode v2.5.1 | 267832312 | 69.0 ± 15.0 | 436.8 | 53.0 |
| gemini | 0.73.0 (needs node) | 102789262 | 749.9 ± 5.8 | 448.0 | 790.0 |
| pi | 0.73.1 (needs node) | 150288707 | 312.9 ± 23.8 | 150.2 | 303.1 |
| aider | aider 0.86.2 (python) | 639853526 | 336.3 ± 17.7 | 183.3 | 286.8 |
| crush | crush version v1.0.0 | 104464544 | 16.3 ± 0.9 | 85.8 | 52.5 |
| goose | 1.63.0 | 201024008 | 3.69 ± 0.40 | 31.2 | 5.8 |

Apple, 2026-12-10: tongs commit `89e81c0` (also a 0.0.0 build), an Apple M4 Pro, Darwin 27.2.0. `--version` is the median of
20 warm runs (max in brackets). Idle is a 100x30 pseudo-terminal with a scratch HOME, 20 s idle, median of 3: tongs is
pointed at a local server that answers only the model list, and the others show a sign-in or first-run screen. The
second tongs row is the 0.1.0 build for `aarch64-apple-darwin`, added on 2026-12-13: the `tongs` file of the release
archive of commit `b32c9e1` before signing, 8,732,560 bytes, and nothing else measured for it (`n/m`).

| harness | version | installed | `--version` wall | idle memory | first screen drawn |
|---|---|---|---|---|---|
| tongs | tongs 0.0.0 | 9.2 MB | 3.5 ms [4] | 11.4 MB | 40 ms |
| tongs, 0.1.0 at `b32c9e1`, 2026-12-13 | tongs 0.1.0 | 8.7 MB, before signing | n/m | n/m | n/m |
| codex | codex-cli 0.166.0 | 426.7 MB | 9.5 ms [11] | 76.9 MB | 316 ms |
| grok | grok 1.0.94 (49fbe53cca3a) | 191.8 MB | 9.6 ms [11] | 93.8 MB | 593 ms |
| claude | 2.1.341 (Claude Code) | 313.7 MB | 10.3 ms [11] | 148.2 MB | 298 ms |
| crush | crush version v0.89.0 | 92.7 MB | 23.6 ms [30] | 92.1 MB | 1550 ms |
| agy | 1.5.27 | 266.0 MB | 57.7 ms [60] | 201.5 MB | 99 ms |
| pi | 1.9.0 | 246.5 MB | 121.2 ms [129] | 168.4 MB | 286 ms |
| aider | aider 0.85.1 | 773.6 MB | 319.7 ms [344] | 69.6 MB | 296 ms |
| gemini | 0.38.2 | 237.8 MB | 387.3 ms [418] | 559.6 MB | 862 ms |

## What works, and what does not exist yet

Works today ([`docs/chat.md`](docs/chat.md) describes each part, [`docs/features.md`](docs/features.md) is the long form):

- **Tools in a folder you choose:** `read`, `list`, `grep`, `edit`, `write`, `move`, `shell`, and the tools of the MCP
  servers your config file lists. A `png` or `jpeg` that `read` opens is shown to an engine that takes images.
  `remember` and `forget` (notes that outlive a session) and `tell` (`--outbox`) are there when that feature is on.
- **A check of the file after `write` and `edit`:** a built-in scan for unclosed brackets, strings and comments, and the
  machine's own parser where there is one; at most five findings go back to the model in the tool's result.
- **A look at the page it made (experimental in 0.1.0: its default may change):** the `page` tool opens a work-folder
  page or a `localhost` address in a headless Chrome, Chromium, Edge or Brave that is already on the machine and
  reports errors, failed requests and a blank screen. Before a turn ends, tongs opens the pages the turn wrote, where a
  `page` call would run without asking (`--mode all`, or an allow rule `page`); elsewhere the turn says `not checked:`
  (`--no-page-check` turns the check off). It needs one of those browsers, and says so when there is none.
- **Approval before effect:** a write shows its diff and a command shows itself. Four modes (`ask`, `edits`, `plan`,
  `all`), allow and deny rules in the config file ([`docs/permissions.md`](docs/permissions.md)).
- **The conversation is a tree** in an append-only journal on disk. Edit an earlier message to branch, reopen a session
  where it stopped, and see how much a move would make the server read again before you make it.
- **The reuse meter and a speed line** after each turn: tokens the server reused and read again, decode and prompt rates
  and first-token time, each with a named source.
- **A server that says "not now" is waited for:** `429`, `529` and `502` to `504` are retried with backoff and shown; a
  server that is still loading its model is told apart from a dead one ([`docs/servers.md`](docs/servers.md)).
- **Headless runs for scripts:** bounds (`--max-turns`, `--timeout`), JSON events, named exit codes, messages into and out
  of a running session (`--inbox`, `--outbox`) ([`docs/run.md`](docs/run.md)).
- **Notes that outlive a session** in two plain text files you own, compaction when the context window fills, and
  `AGENTS.md` (else `CLAUDE.md`) read into a new session ([`docs/model-context.md`](docs/model-context.md)).

Does not exist yet: a Windows build, an ACP or RPC mode, sub-agents, skills, hooks, plugins, background jobs, git
awareness beyond `.gitignore` and one line saying whether the folder is a repository, web fetch and search, IDE
integration, and any use of what a server offers beyond the OpenAI API (forked and saved cache states). Tool calls that
change files are not undone when you switch branches: a branch is of the conversation, not of the folder.
[`docs/features.md`](docs/features.md) surveys seven terminal agents and lists 85 features a developer expects; its
count line reads 49 yes, 12 partial, 0 in progress and 24 no. [`docs/ideas.md`](docs/ideas.md) holds what is planned and
not built.

## Security

A model that acts on your machine is a risk, and the limits are narrow. [`SECURITY.md`](SECURITY.md) lists them in full.

- **A `shell` command runs as you.** Its writes are held to the work folder and a temp folder by the operating system:
  Landlock on Linux 6.2 or later, `sandbox-exec` on macOS (Apple marks it deprecated). Reads and the network are not
  confined, so a command can read and send whatever you can. Your own `!` lines and MCP servers are not sandboxed. Where
  the machine cannot enforce it, tongs says so by name and the commands run unconfined, unless you asked for
  `--sandbox work-folder` by name, when none runs ([`docs/permissions.md`](docs/permissions.md), "The sandbox").
- **Approval is the default.** In `ask` every write, move, command and MCP call asks and shows what it will do. `edits`
  and `all`, and an allow rule, let calls run unasked. A rule matches text and is not a sandbox.
- **Environment.** A command starts with a cleared environment (seven names and the ones you give with `--shell-env`),
  and since commit `6e381db` it cannot read tongs's own environment, the `--key-env` key included. It can still read the
  environment of any other process of yours that holds it, such as the shell you started tongs from.
- **File tools open a path beneath a handle of the work folder and follow no link.** A folder swapped for a link between
  the check and the use is refused. A hard link, a bind mount and a swap of a folder above the work folder are not held.
- **`read`, `list` and `grep` in the work folder do not ask,** and a file such as `.env` is not excluded. The whole
  request, `AGENTS.md` and every file the model read included, goes to the engine you configured. With a hosted API that
  is a third party, and tongs says so once at the start.
- **Journals, history and notes are plain text** (the state directory is 0700, the files 0600) and hold everything the
  model read and every command's output.

An adversarial review of 0.1.0 (the model as the adversary, the repository hostile) is in
[`docs/security-review-2026-12.md`](docs/security-review-2026-12.md). It confirmed two findings: a `shell` command could
read tongs's own environment through the operating system, and the work-folder path check could be raced into a write
outside the folder (12 of 90 writes in the review's probe). Both are fixed in commit `6e381db`, with the tests that pin
them named in that file. A third gap, terminal control characters in printed answers, was found while fixing. Thirteen
probes held, two of them by reading the code and not by running it. The review lists what it did not test, including the
Linux sandbox battery, journal and config fuzzing, and the chat's own renderer. Report a vulnerability through GitHub's
private reporting ([`SECURITY.md`](SECURITY.md)).

## Reference

| for | read |
|---|---|
| a first session, step by step | [`docs/guide.md`](docs/guide.md) |
| every `tongs` command and flag | [`docs/cli.md`](docs/cli.md) |
| the slash commands, the editor, `@` and `!` | [`docs/commands.md`](docs/commands.md), [`docs/chat.md`](docs/chat.md) |
| config keys, `/set`, where the file is | [`docs/config.md`](docs/config.md) |
| permission modes, rules, the sandbox | [`docs/permissions.md`](docs/permissions.md) |
| MCP servers | [`docs/mcp.md`](docs/mcp.md) |
| attaching to a server, a hosted API, retries | [`docs/servers.md`](docs/servers.md), [`docs/doctor.md`](docs/doctor.md) |
| scripts, CI, exit codes, `AGENTS.md` | [`docs/run.md`](docs/run.md) |
| the system text, notes and memory | [`docs/model-context.md`](docs/model-context.md) |
| what is kept on disk | [`docs/sessions.md`](docs/sessions.md), [`SECURITY.md`](SECURITY.md) |
| how it is designed, and the code rules | [`docs/design.md`](docs/design.md), [`docs/rust-quality.md`](docs/rust-quality.md), [`AGENTS.md`](AGENTS.md) |
| size and the comparison tables | [`docs/size.md`](docs/size.md), [`docs/compared.md`](docs/compared.md) |
| installing, releasing, what changed | [`docs/install.md`](docs/install.md), [`docs/releasing.md`](docs/releasing.md), [`CHANGELOG.md`](CHANGELOG.md) |

## Contributing

The crates are `tongs-core` (the library: journal tree, run loop, tools, approval, events), `tongs-tui` (the terminal UI as
a pure crate: events in, frames out) and `tongs-cli` (the `tongs` command over both). A bug or a request goes in an issue;
the templates ask for `tongs --version`, the platform, the server and the steps. The tests run in CI on Linux (x86_64 and
aarch64) and on macOS (arm64). [`CONTRIBUTING.md`](CONTRIBUTING.md) says how a change is checked and what a pull request
must show, and [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md) says how we treat each other. Written with AI help (Claude),
reviewed and directed by the maintainer.

MIT.
