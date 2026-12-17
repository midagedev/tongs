# Compared: size, start-up and idle cost beside other agent programs

Two result files hold measurements of tongs beside other agent programs installed on the same machine. The tables below
copy their numbers without change; the one addition is a row for the 0.1.0 build, with its own date and commit, which
holds its size and nothing else (`n/m`, not measured). Each table names the date, the machine, tongs's commit and every
program's version as the file gives them, and the conditions follow it. A newer tongs build and newer versions of the
others will differ. The files are the record: `tools/bench/results/2026-12-11-gb10-linux.md` and
`tools/bench/results/2026-12-10-m4pro.md`. The Apple table was made with `tools/bench/startup.py` (size and `--version`)
and `tools/bench/tui.py` (first screen and idle); the Linux file writes its own method and no script in this tree runs
it. A program with no version in its file is left out of the table. What the binary's bytes are is in `docs/size.md`.

The two tables were made on different days, on different machines, with the version of each program that machine had
installed that day, so a program can appear with two versions (pi 0.73.1 below, pi 1.9.0 in the Apple table). No row of
one table is to be compared with a row of the other.

## Linux, 2026-12-11

tongs commit `46991c0`, a GB10 (10 X925 cores at 3.9 GHz and 10 A725 cores at 2.8 GHz, 121 GiB), Linux 7.0 aarch64.

- Every command ran pinned to the X925 cores, in an empty network namespace with only loopback up, with a warm page
  cache and no account or API key. Cold start was not measured.
- **install bytes** is the bytes of the install prefix (`du -sb`), a hard-linked binary counted once; the node runtime a
  JS tool needs is in its own column. Package caches and each tool's state folder are left out. The tongs build here is
  the default cargo release profile at that commit, before the repository had a release profile; with the profile of
  0.1.0 the same target was 7,410,680 to 7,476,216 bytes on 2026-12-11 (`docs/size.md`; the result file itself says 7.2
  to 7.4 MB, an older figure that `docs/size.md` does not support, and the file is left as it was written), and is
  8,525,760 bytes in the released 0.1.0 (tag `v0.1.0`, commit `2c0b78b`, 2026-12-13), which is the added row below. That
  commit `46991c0` is the workspace version moved from 0.0.0 to 0.1.0, so the version column says `tongs 0.0.0`, which is what that
  binary printed; a build of 0.1.0 prints `tongs 0.1.0`.
- **--version** and **--help** times are from hyperfine 2.0.0, 3 warm-up runs and 30 runs, the sd over the runs' wall
  time. **Peak RSS** is `/usr/bin/time -v`, median of 5.
- **Idle** columns: the program started in a 120x40 pseudo-terminal; first byte is from just before the fork to the
  first output byte, quiet to the last output byte; RSS is the sum over the process tree two seconds after the output
  stopped, median of 10. The idle screens are not the same state: tongs sits in its chat composer attached to a local
  fake server; the others sit on a login, trust or provider screen, because none can reach a chat without an account.
- claude's idle screen could not be measured: offline it prints a notice and exits (`n/m`). opencode 2.5.1 starts a
  background service that outlives its terminal UI; its idle row counts both.
- The machine was shared: CPU pressure (some, avg10) was at most 0.72 during the start rows and 2.13 during the RSS
  rows, and two other processes at about 100 % ran throughout.

| tool | version | install kind | install bytes | node bin bytes | --version ms mean ± sd (min) | --help ms | peak RSS --version MiB |
|---|---|---|---|---|---|---|---|
| tongs | tongs 0.0.0 | cargo build --release (default profile), unstripped | 12474408 | - | 0.59 ± 0.05 (0.52) | 0.64 ± 0.14 (0.53) | 3.5 |
| tongs-stripped | tongs 0.0.0 | same binary after strip(1) | 9115856 | - | 0.69 ± 0.15 (0.58) | 0.69 ± 0.11 (0.55) | 4.7 |
| tongs, released 0.1.0 at `2c0b78b`, 2026-12-13 (not in the result file) | tongs 0.1.0 | the `tongs` file of the release archive, `aarch64-unknown-linux-gnu` (release profile, stripped; not an install measured with `du -sb`) | 8525760 | - | n/m | n/m | n/m |
| claude | 2.1.341 (Claude Code) | npm i -g @anthropic-ai/claude-code (one native binary, hard-linked twice, counted once) | 322117665 | - | 8.27 ± 0.74 (7.25) | 44.4 ± 0.8 (43.5) | 33.3 |
| codex | codex-cli 0.177.0 | GitHub release binary (musl) | 296758304 | - | 2.19 ± 0.14 (1.98) | 3.16 ± 0.56 (2.39) | 14.3 |
| opencode | opencode v2.5.1 | GitHub release binary (latest release; npm lags) | 267832312 | - | 69.0 ± 15.0 (49.8) | 91.5 ± 4.7 (79.8) | 86.4 |
| opencode-npm | 1.19.6 | npm i -g opencode-ai (native binary, hard-linked twice, counted once) | 212658562 | - | 264.1 ± 34.5 (242.6) | 246.9 ± 2.8 (242.5) | 132.6 |
| gemini | 0.73.0 | npm i -g @google/gemini-cli (JS bundle, needs node) | 102789262 | 153185128 | 749.9 ± 5.8 (738.4) | 748.5 ± 7.8 (731.1) | 213.3 |
| pi | 0.73.1 | npm i -g @mariozechner/pi-coding-agent (JS, needs node) | 150288707 | 153185128 | 312.9 ± 23.8 (290.5) | 311.3 ± 5.6 (295.6) | 145.2 |
| aider | aider 0.86.2 | pip into a venv (python 3.12) | 639853526 | - | 336.3 ± 17.7 (318.0) | 343.0 ± 13.2 (323.3) | 70.8 |
| crush | crush version v1.0.0 | GitHub release binary | 104464544 | - | 16.3 ± 0.9 (15.4) | 19.6 ± 2.6 (17.0) | 56.2 |
| goose | 1.63.0 | GitHub release binary | 201024008 | - | 3.69 ± 0.40 (3.34) | 4.02 ± 0.18 (3.77) | 26.7 |

| tool | version | idle RSS MiB (tree, median) | first byte ms | quiet ms | idle screen |
|---|---|---|---|---|---|
| tongs | tongs 0.0.0 | 9.2 | 25.6 | 44.2 | 10/10 reached |
| tongs-stripped | tongs 0.0.0 | 9.5 | 25.5 | 44.2 | 10/10 reached |
| claude | 2.1.341 (Claude Code) | n/m | 50.0 | n/m | 0/10 reached |
| codex | codex-cli 0.177.0 | 110.4 | 258.4 | 322.6 | 10/10 reached |
| opencode | opencode v2.5.1 | 436.8 | 53.0 | 559.5 | 10/10 reached |
| opencode-npm | 1.19.6 | 763.1 | 336.7 | 1452.7 | 10/10 reached |
| gemini | 0.73.0 | 448.0 | 790.0 | 1143.8 | 10/10 reached |
| pi | 0.73.1 | 150.2 | 303.1 | 320.1 | 10/10 reached |
| aider | aider 0.86.2 | 183.3 | 286.8 | 404.4 | 10/10 reached |
| crush | crush version v1.0.0 | 85.8 | 52.5 | 69.5 | 10/10 reached |
| goose | 1.63.0 | 31.2 | 5.8 | 5.8 | 10/10 reached |

## Apple, 2026-12-10

tongs commit `89e81c0`, an Apple M4 Pro, Darwin 27.2.0; that commit is before the workspace version moved from 0.0.0 to
0.1.0, so the version column says `tongs 0.0.0`, which is what that binary printed. The first table is `--version`,
median of 20 warm runs (max in brackets). The second is a 100x30 pseudo-terminal with a scratch HOME and 20 s idle,
median of 3 runs; its file gives no version column, so the versions here are those of the same file's first table. In
the second table each program shows whatever it shows a person on a fresh machine: for most a sign-in or first-run
screen, and tongs, which has no sign-in, is pointed at a server on the machine that answers only the model list and
shows its chat. The `--version` runs are warm: that machine cannot drop its file cache without root, so no run there is
a cold start. opencode did not start on this machine and has no version in the file, so it is not in these tables.

| harness | version | installed | counted | wall | CPU | peak memory |
|---|---|---:|---|---:|---:|---:|
| tongs | tongs 0.0.0 | 9.2 MB | one binary | 3.5 ms [4] | 2.5 ms | 6.7 MB |
| tongs, released 0.1.0 at `2c0b78b`, 2026-12-13 (not in the result file) | tongs 0.1.0 | 7.7 MB, signed (7,722,704 bytes) | the `tongs` file of the `aarch64-apple-darwin` archive | n/m | n/m | n/m |
| codex | codex-cli 0.166.0 | 426.7 MB | release folder | 9.5 ms [11] | 7.2 ms | 19.3 MB |
| grok | grok 1.0.94 (49fbe53cca3a) | 191.8 MB | one binary | 9.6 ms [11] | 7.8 ms | 21.2 MB |
| claude | 2.1.341 (Claude Code) | 313.7 MB | one binary | 10.3 ms [11] | 8.9 ms | 26.0 MB |
| crush | crush version v0.89.0 | 92.7 MB | one binary | 23.6 ms [30] | 26.2 ms | 55.6 MB |
| agy | 1.5.27 | 266.0 MB | one binary | 57.7 ms [60] | 81.7 ms | 137.1 MB |
| pi | 1.9.0 | 246.5 MB | packages + node | 121.2 ms [129] | 142.3 ms | 120.5 MB |
| aider | aider 0.85.1 | 773.6 MB | packages + python | 319.7 ms [344] | 312.7 ms | 69.3 MB |
| gemini | 0.38.2 | 237.8 MB | packages + node | 387.3 ms [418] | 437.2 ms | 241.3 MB |

| harness | version | first output | first screen drawn | idle memory | processes | idle CPU | drawn while idle |
|---|---|---:|---:|---:|---:|---:|---:|
| tongs | tongs 0.0.0 | 21 ms | 40 ms | 11.4 MB | 1 | 0 ms | 0 bytes |
| codex | codex-cli 0.166.0 | 9 ms | 316 ms | 76.9 MB | 1 | 10 ms | 0 bytes |
| crush | crush version v0.89.0 | 1515 ms | 1550 ms | 92.1 MB | 1 | 40 ms | 28 bytes |
| grok | grok 1.0.94 (49fbe53cca3a) | 96 ms | 593 ms | 93.8 MB | 1 | 10 ms | 0 bytes |
| agy | 1.5.27 | 99 ms | 99 ms | 201.5 MB | 1 | 60 ms | 1353 bytes |
| claude | 2.1.341 (Claude Code) | 63 ms | 298 ms | 148.2 MB | 1 | 20 ms | 0 bytes |
| gemini | 0.38.2 | 862 ms | 862 ms | 559.6 MB | 2 | 300 ms | 12696 bytes |
| pi | 1.9.0 | 147 ms | 286 ms | 168.4 MB | 1 | 30 ms | 0 bytes |
| aider | aider 0.85.1 | 294 ms | 296 ms | 69.6 MB | 1 | 0 ms | 273 bytes |

The released 0.1.6 (`c39a0aca`, from Homebrew) was measured alone on the same machine on 2026-12-17 with
`tools/bench/tui.py`, five runs of 10 s idle: 12.8 MB idle, one process, 0 ms of idle CPU, 3,664 bytes drawn while idle. The
machine was busy with other work (load average 23), so its start-up times are not given.

These tables measure start-up, size and idle cost. They say nothing about how well any of the programs does a task.
