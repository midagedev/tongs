# tools/bench/harbor: tongs, Pi and OpenCode on Terminal-Bench through Harbor

The adapter and the launcher scripts that ran the comparison in `docs/benchmarks.md`, "Terminal-Bench 2.1, 16 tasks,
three harnesses at once" (2026-12-13, Harbor 0.28.0). They are the files of that run with the machine's paths, addresses
and ports turned into environment variables. What else differs from the files that ran:

- comments that pointed at private notes are gone;
- `launch.sh` has no default tongs build (the tongs arm refuses to start without one), takes the attempts per task from
  `TB_ATTEMPTS`, and refuses an empty task list;
- `proxies.sh` ran the Harbor environment's python and now runs `python3` unless `TB_PYTHON` names another; it signals
  only the proxies it started and refuses a second start while they run;
- `proxy.py` lost another rig's default upstream host and key variable, and three environment switches that rewrote
  requests. The run set none of them: its proxy records hold no rewritten request (read 2026-12-16, 1,543 rows
  [m: the three `proxy.jsonl` files of the batch]).

No job output, trajectory, proxy record or model
answer is in this tree, and none belongs in it: a proxy's `req-*` and `resp-*` files hold whole conversations.

Added since, for the public Harness Leaderboard's conditions (`docs/roadmap.md`, "The public leaderboard's ruler"): the
ATIF trajectory of each tongs trial, `board87.json`, `TB_EFFORT` and `preflight.sh`. With the defaults `launch.sh` still
writes the commands of the 2026-12-13 run.

Nothing here runs a batch in `just check` or CI: a run needs Docker, a model server and hours, and is opt-in like the
live tests. The one thing both run is `report.py --self-test`, on batches it makes up; no other file here has a test.

## Files

| file | what it is |
|---|---|
| `tongs_harbor.py` | The Harbor installed-agent adapter for tongs (`tongs_harbor:Tongs`): uploads a tongs binary from the host, runs `tongs run - --json` on the task's instruction, maps tongs's exit to Harbor's error classes, reads tokens from the last `result` event and writes the session as `trajectory.json`. Its `--ak` options are in its first lines. |
| `tongs_command.py` | The command line the adapter runs in a task container, built without a Harbor import so `--self-test` runs anywhere: it holds that the command is unchanged, byte for byte, by a change that should not change it. `--check ENTRY` reads an engine entry as `launch.sh` and `preflight.sh` ask it to. |
| `tb_arms.py` | The three arms as Harbor agent classes: `TongsArm`, `PiArm`, `OpenCodeArm`. Pi and OpenCode are Harbor's built-in adapters with one shared `apt-get install` step in front, the same command the tongs arm runs for `apt_extra` (`apt_step`, below). |
| `measured_harbor.py` | Wraps an agent class so `resmon.sh` runs beside the harness in the container. |
| `resmon.sh` | The in-container sampler (POSIX sh and awk): the container's cgroup memory, CPU and OOM counters and the harness's process tree, one JSON line every 2 s to `<trial>/agent/resmon.jsonl`. |
| `proxy.py` | A recording reverse proxy, standard library only: one line per model request in `proxy.jsonl`, and the request and response bodies gzipped beside it. For a hosted endpoint it holds the key and can add fields to each request. |
| `overlay-integrity.yaml` | The compose overlay every task container gets: `host.docker.internal` resolves to the Docker host, and the benchmark's own sites resolve to `0.0.0.0`. |
| `proxies.sh` | Starts, stops and lists one proxy per arm. |
| `preflight.sh` | Checks what a batch needs before anything is started, and starts nothing. |
| `launch.sh` | Starts one Harbor job (one arm) detached, and writes the exact command to `jobs/BATCH/ARM.cmd`. |
| `chain.sh` | The 20 tasks of `sealed20.json` for one arm as two jobs: the first 16, then the last 4 when the first job has ended. |
| `split.json` | The seeded shuffle of the dataset's 89 task names (seed and rule inside) and its groups. |
| `sealed20.json` | The first 20 of the group `sealed`. Its first 16 are the tasks of `docs/benchmarks.md`. |
| `board87.json` | The 87 task names of the public leaderboard's Terminal-Bench 2.1 rows: the dataset's 89 without `qemu-alpine-ssh` and `qemu-startup`. |
| `dev25.json` | The development set: the 25 of those 87 that the board's harnesses pass sometimes and finish soon, each with the board's counts. |
| `voids.json` | The trials whose passes do not count, each with what it received: for `report.py --void`. |
| `report.py` | Reads a batch's trial folders and prints its table, and one batch against another, paired by task ("Reading a batch"). Standard library only; it writes nothing. |

## What a tongs trial leaves

Under `<trial>/agent/`, which is `/logs/agent` in the task container:

| file | what it is |
|---|---|
| `tongs.jsonl`, `tongs.stderr`, `tongs.rc` | the `--json` event stream, standard error and the exit of `tongs run` |
| `tongs-state/` | the state folder of the run: the session's journal |
| `trajectory.json` | the session as an ATIF trajectory (`ATIF-v1.8`, `docs/sessions.md`), when the export worked |
| `tongs-atif.rc`, `tongs-atif.stderr` | how the export ended: `0`, or `exit N` of `tongs sessions export`, or `no_session`, `invalid_session_id`, `several_sessions`, `no_binary`, `empty_output`, `timeout`, `exec_failed`; and what it said |
| `resmon.jsonl` | the sampler's lines |

The trajectory is written on the host, after the trial's agent phase. Harbor 0.28.0 calls the adapter's
`populate_context_post_run` there from the `finally` of that phase (`src/harbor/trial/single_step.py`, `_run_agent`;
`src/harbor/trial/trial.py`, `_sync_agent_output`), so it runs outside the agent's time limit and for a run Harbor
cancelled at that limit too. The adapter runs the host's own binary of `binary_dir`, `tongs sessions export ID
--state-dir <trial>/agent/tongs-state --format atif`, and moves the output to `trajectory.json` only when the export
exited 0 with output. `ID` is the session the run's first event names; without that event it is the state folder's only
journal. `<trial>/agent/trajectory.json` is the file Harbor itself reads next (it fills the result's `model_usage` from
it when the agent gave none) and the file its other installed agents write. Nothing is exported in the container.

- **A failed export changes nothing else.** The trial keeps the outcome of the run. The failure is a warning in the
  trial's log, `tongs: atif_export_failed (REASON)`, the two `tongs-atif.*` files, and `"atif": "failed: REASON"` in the
  result's `agent_result.metadata`. That key is on every trial, with or without a `result` event: `written`, `off`, or
  `failed: REASON`. A build older than `--format atif` fails this way on every trial.
- The session's id is written by the container, so it is used only when it is letters, digits, `_` and `-` and does
  not start with `-` (`invalid_session_id` otherwise), and an exception the export raises is caught and named
  (`failed: export_raised TYPE`): Harbor has no guard of its own there, and the trial would end ungraded.
- It is on by default, since it adds no argument to the recorded command lines. `TB_ATIF=0` turns it off (`--ak
  atif=false`).
- The host must be able to run the binary it uploads: `binary_dir` needs the binary of the host's own architecture, and
  the host a glibc at least as new as the binary asks for. `preflight.sh` runs `tongs --version` on the host. Where the
  host cannot run it, every trial says `failed: no_binary` or `failed: exec_failed`, and the journal under
  `tongs-state/` can be exported later on a machine that can.
- A run Harbor cancelled may still be writing in the container when the export reads the journal: the trajectory holds
  the steps the journal had at that moment.
- The export has a limit of its own (`--ak atif_timeout_sec`, 60 s by default `[u]`: not chosen from a measurement),
  and Harbor waits for it.
- With `trajectory.json` present, the trial's `result.json` gains `agent_result.model_usage`, which Harbor computes from
  the trajectory.

## What a host needs

- Linux with Docker, and the task images pulled (each task's `task.toml` names its `docker_image`; the run pulled them
  as `linux/amd64` beforehand). No script here pulls them.
- Harbor 0.28.0 in a Python environment (the run's was Python 3.12). `tongs_harbor.py` imports Harbor's internals and
  reads the trial's `config.json`; another Harbor version may not load it.
- The dataset `terminal-bench/terminal-bench-2-1` as a local directory of task folders, at the digest `split.json`
  names. No script here fetches or pins it.
- A tongs binary for the containers' architecture at `$TB_BIN/BUILD/tongs-linux-x86_64` (and `tongs-linux-aarch64`): the
  release archive's `tongs`, renamed. `tongs --version` must contain `BUILD`, or the trial's setup fails. A `cargo
  build` on the host is not that binary: "The tongs binary" below.
- An OpenAI-compatible model server the host can reach, and an address on the host the task containers can reach (the
  gateway of Docker's bridge). The proxies listen there without a key: keep that address off any network you do not own.
- `bash` 4 or newer (the scripts refuse an older one by name), `setsid`, `ps`, `python3`.

## The tongs binary

The binary runs inside every task image, so it may ask for no glibc newer than the oldest image has. A `cargo build
--release` on the Docker host links against the host's glibc: built on a host with glibc 2.39 it needed `GLIBC_2.39`
and did not start in the task images that have glibc 2.36 (`modernize-scientific-stack`, `count-dataset-tokens`,
`headless-terminal`) `[m: a three-task batch on the run's host, 2026-12-16, and objdump -T on that binary]`. The
released Linux binaries are built in a glibc 2.28 userland and refused above it (`docs/install.md`,
`tools/release/package.sh`); the same recipe makes the binary for a commit that has no release:

    git clone https://github.com/midagedev/tongs tongs-release && cd tongs-release && git checkout <commit>
    docker run --rm --env TONGS_BUILD_SHA="$(git rev-parse HEAD)" --volume "$PWD:/tongs-build" --workdir /tongs-build \
        <the manylinux_2_28_x86_64 image, by the digest .github/workflows/release.yml names> \
        bash tools/release/in-container.sh x86_64-unknown-linux-gnu
    mkdir -p "$TB_BIN/<build>"
    tar -xzf dist/tongs-<version>-x86_64-unknown-linux-gnu.tar.gz -O tongs-<version>-x86_64-unknown-linux-gnu/tongs \
        > "$TB_BIN/<build>/tongs-linux-x86_64" && chmod +x "$TB_BIN/<build>/tongs-linux-x86_64"

`<build>` is the first characters of the commit: `tongs --version` prints nine of them, from `TONGS_BUILD_SHA`. The
script installs the pinned Rust toolchain in the container, builds, stops when the binary needs a glibc symbol newer
than 2.28, packs the archive and runs its binary once. Use a clone of its own: the container writes `target/` and
`dist/` as root. Done this way on the run's host for commit `11622247`, the binary asked for glibc 2.28 at most and
printed its version in those three images, where the host-built one of the same commit stopped on `GLIBC_2.39`
`[m: objdump -T and docker run of each image, 2026-12-16]`. `preflight.sh` reads the newest glibc version the binary's symbols ask for and fails above
`TB_MAX_GLIBC`.

## Environment

| name | meaning | default |
|---|---|---|
| `TB_ROOT` | work root on the Docker host; `jobs/`, `proxy/` and `home/` (the `HOME` a job runs with) are made under it | none, required |
| `TB_BIND` | address the proxies listen on | none, required by `proxies.sh start` |
| `UPSTREAM` | the model server, `http://host:port`; for a hosted endpoint `https://host/prefix` | none, required by `proxies.sh start` |
| `TB_DATASET` | the pinned dataset directory | `$TB_ROOT/ds-pinned/terminal-bench-2-1` |
| `TB_HARBOR` | the `harbor` executable | `$TB_ROOT/venv/bin/harbor` |
| `TB_BIN` | parent of the `BUILD` directories | `$TB_ROOT/bin` |
| `TB_PYTHON` | the python that runs `proxy.py` | `python3` |
| `TB_MODEL` | Harbor's `-m`; the part after its first slash is sent as the model | `local/qwen4` |
| `TB_WIRE_MODEL` | tongs arm: the model id sent in requests, as written (`--ak wire_model=`) | not passed: `TB_MODEL` after its first slash |
| `TB_KEY_ENV` | the NAME of the variable that holds a hosted endpoint's key; never its value. With it the proxies also pin the model to `TB_WIRE_MODEL` (else `TB_MODEL` after its first slash) | unset: the proxies send no key and pin no model |
| `TB_MERGE_BODY` | a JSON object, or `@FILE`, the proxies merge into every chat request | unset: requests go on as sent |
| `TB_PORT_TONGS`, `TB_PORT_PI`, `TB_PORT_OPENCODE` | each arm's proxy port | `18201`, `18202`, `18203` |
| `TB_PI_VERSION`, `TB_OPENCODE_VERSION` | the versions Harbor installs | `1.9.1`, `1.19.6` |
| `TB_ATTEMPTS` | Harbor's `-k`, attempts per task. The public Terminal-Bench leaderboard asks for 3 | `1` |
| `CAP_MARGIN` | tongs's own `--timeout` is the trial's agent limit minus this many seconds | `20` |
| `TB_EFFORT` | tongs arm: `tongs run --effort` (`off`, `low`, `medium`, `high`, `xhigh`, `max`) | not passed: the build's own default |
| `TB_ATIF` | tongs arm: `0` turns off the trajectory export | on, nothing passed |
| `TB_ENGINE_ENTRY` | tongs arm: more keys of the engine's entry in tongs's config file, a JSON object or `@FILE` (`--ak engine_entry=`); [the engine's entry](#the-engines-entry) | not passed: tongs is started with `--endpoint`, `--model` and `--key-env` |
| `NCA` | Harbor's `--n-concurrent-agents` | not passed |
| `TB_SETUP_MULT` | Harbor's `--agent-setup-timeout-multiplier` | `2` |
| `TB_BUILD_MULT` | Harbor's `--environment-build-timeout-multiplier` | not passed |
| `TB_OVERLAY` | `0` leaves out `--extra-docker-compose overlay-integrity.yaml`; `launch.sh` says so | on |
| `TB_MIN_FREE_GB` | `preflight.sh`: the free space, in GiB, each volume Docker fills must have | none, required by `preflight.sh` |
| `TB_CONTAINERD_ROOT` | `preflight.sh`: containerd's root, when it cannot be read from containerd's config | read from the config |
| `TB_HARBOR_VERSION` | `preflight.sh`: what `harbor --version` must print | `0.28.0` |
| `TB_PLATFORM` | `preflight.sh`: the Docker server's platform | `linux/amd64` |
| `TB_MAX_GLIBC` | `preflight.sh`: the newest glibc version the tongs binary's symbols may ask for | `2.28`, the released binaries' floor (`docs/install.md`) |
| `TB_ARMS` | the arms `proxies.sh start` makes a proxy for, and whose ports `preflight.sh` checks | `tongs pi opencode` |

`TB_EFFORT`, `TB_ATIF` and `TB_ENGINE_ENTRY` reach the tongs arm only; `launch.sh` says so when they are set for another arm. Harbor has
its own `--effort` for its built-in adapters, which can be passed as an extra argument; no run here used it.

## Before a batch

    export TB_ROOT=/srv/tb TB_BIND=<bridge gateway> UPSTREAM=http://<server>:<port> TB_MIN_FREE_GB=<GiB>
    tools/bench/harbor/preflight.sh <build>

`preflight.sh` prints one line a check, `ok NAME: ...` or `FAIL NAME: ...`, runs every check, and exits 1 when one
failed. It changes nothing and starts no job, proxy or server. What it runs: `harbor --version` (with the `HOME` and
`HARBOR_TELEMETRY=0` that `launch.sh` gives a job), `tongs --version`, `docker info`, `df`, `objdump` or `readelf`,
two GETs to the model server and, where present, two `nvidia-smi` queries. The port check binds each port for an
instant, so run it before `proxies.sh start`.

| check | fails when |
|---|---|
| `bash` | bash is older than 4 |
| `tools` | `setsid`, `nohup`, `ps`, `df`, `awk`, `timeout`, `python3`, `docker` or `TB_PYTHON` is not on `PATH` |
| `root` | `TB_ROOT` is unset or not a directory |
| `harbor` | `TB_HARBOR` is not executable, or its `--version` is not `TB_HARBOR_VERSION` |
| `docker`, `platform` | `docker info` fails, or the server is not `TB_PLATFORM` |
| `disk` | `TB_MIN_FREE_GB` is unset, or Docker's root dir (`docker info`'s `DockerRootDir`) is not a directory on this host, or has less free space |
| `disk-containerd` | the containerd snapshotter is Docker's storage driver and containerd's root has less free space, is not a directory, or cannot be determined |
| `dataset` | `TB_DATASET` is not a directory |
| `tongs` | `$TB_BIN/<build>/tongs-linux-x86_64` is not executable or does not run on this host (the trajectory export runs it here), or its `--version` does not contain `<build>` |
| `glibc` | the binary's symbols ask for a glibc newer than `TB_MAX_GLIBC` (read with `objdump -T`, or `readelf --version-info`), or neither tool is on `PATH` |
| `server` | `UPSTREAM` answers neither `GET /health` nor `GET /v1/models` with a 2xx; with `TB_KEY_ENV` set, `GET <UPSTREAM>/models` with the key fails, answers a redirect (not followed: the key goes to `UPSTREAM` only) or does not list the model |
| `port-ARM` | the arm's proxy port cannot be bound on `TB_BIND` |

With the containerd snapshotter (`docker info` shows the driver type `io.containerd.snapshotter.v1`) the images and
the containers' write layers are in containerd's root, not under Docker's root dir, so both volumes are checked and
each line names its path and where the path was read from. On the 2026-12-13 host the two were different volumes, and
the one check of Docker's root dir passed while the other volume was the one filling `[r: the operator of that
host's batch, 2026-12-16; not re-read for this change]`. The `disk-containerd` check has run against stand-ins only.
containerd's root is `TB_CONTAINERD_ROOT` when set; else the `root` of `containerd config dump`, then of
`/etc/containerd/config.toml`, then `/var/lib/containerd` when that directory exists; for a containerd that dockerd
starts itself, `containerd/daemon` under Docker's root dir `[u]`: that layout was not seen on a host here. When none
gives a path the check fails by name. Without the snapshotter the line says it was not checked, and why.

`TB_MIN_FREE_GB` has no default because nothing here measured what a batch takes. When `nvidia-smi` is on the host, its
memory and process lists are printed under `gpu:` so a person can see who holds the card. Nothing is judged from them:
freeing the card is a person's decision. It does not check that the dataset is at the pinned digest, that the task
images are pulled, or the aarch64 binary.

## Running a batch

    export TB_ROOT=/srv/tb TB_BIND=<bridge gateway> UPSTREAM=http://<server>:<port>
    tools/bench/harbor/proxies.sh start sealed20-<build>
    for arm in tongs pi opencode; do tools/bench/harbor/chain.sh "$arm" <build>; done
    # a job has ended when $TB_ROOT/jobs/<batch>/<arm>.rc exists; Harbor's results are under $TB_ROOT/jobs/<batch>/<batch>-<arm>/
    tools/bench/harbor/proxies.sh stop sealed20-<build>

`chain.sh` starts all three arms at the same time against one server, which is the condition of the 2026-12-13 run.
Any other task list is one call per arm:

    NCA=1 tools/bench/harbor/launch.sh <batch> <arm> 2 "task-a task-b" <build> [extra harbor arguments]

The list is task names in one argument, or `@FILE:KEY`, the list `KEY` of a JSON file (beside the scripts unless the
path is absolute): `@board87.json:board87`, `@dev25.json:dev25`, `@sealed20.json:sealed20`, `@split.json:dev1`. A file or key that gives no
list of names is refused. For the whole dataset, pass every task name of `split.json`. The scripts start jobs and
return; they do not wait, retry or grade.

## The public leaderboard's conditions

The board's Qwen4 row is 87 tasks, about three attempts a task, effort `high`
`[r: docs/records/2026-12-16-harness-leaderboard.md]`. Its own trial configs say how it runs them
`[r: harness-leaderboard trial config, 2026-12-16]`: the dataset `github.com/harbor-framework/terminal-bench-2-1` at
`d49e28f1`, 89 tasks without `qemu-startup` and `qemu-alpine-ssh`; `timeout_multiplier` 1.0,
`agent_setup_timeout_multiplier` 3.0, `environment_build_timeout_multiplier` 3.0, `n_attempts` 3, no retries, no
compose overlay, the network on; the agent option `thinking: "high"`, and a metering proxy that sets
`reasoning_effort: high` on every call; the server SGLang with `Qwen/Qwen4-35B-A3B-FP8`, a context of 1,048,576 and no
sampling field set. The tongs arm under those conditions, 261 trials `[d]`:

    export TB_ROOT=/srv/tb TB_BIND=<bridge gateway> UPSTREAM=http://<server>:<port> TB_MIN_FREE_GB=<GiB>
    tools/bench/harbor/preflight.sh <build>
    TB_ARMS=tongs tools/bench/harbor/proxies.sh start board87-<build>
    TB_ATTEMPTS=3 TB_EFFORT=high TB_SETUP_MULT=3.0 TB_BUILD_MULT=3.0 NCA=4 tools/bench/harbor/launch.sh board87-<build> tongs 6 @board87.json:board87 <build> --ak max_turns=10000
    # ended when $TB_ROOT/jobs/board87-<build>/tongs.rc exists
    tools/bench/harbor/proxies.sh stop board87-<build>

- `board87.json` is the 89 names of `split.json` without `qemu-alpine-ssh` and `qemu-startup`. The board's
  `terminal-bench-2.1` rows hold exactly those 87 task names `[r: harness-leaderboard, /api/sql, 2026-12-16: SELECT
  DISTINCT task FROM scored WHERE benchmark='terminal-bench-2.1']`, and its trial configs leave out the same two. Why
  is not written in either. Whether the board's commit `d49e28f1` is the digest `split.json` pins was not compared.
- `TB_EFFORT=high` adds `--ak reasoning_effort=high`, so the adapter runs `tongs run --effort high`. On a stand-in
  server that declares nothing, build `e5e29fc9` then sent `reasoning_budget: 16384` in each request, and `4096` with no
  `--effort` `[m: the requests a local stand-in server recorded, 2026-12-16]`; what it sends to the run's server was not
  read. Build `b32c9e1` of the 2026-12-13 run sent no budget, so an unset `TB_EFFORT` is not that run's condition on a
  newer build.
- `--ak max_turns=10000` (an argument after `<build>` goes to Harbor as written) makes the adapter run `tongs run
  --max-turns 10000`, so the task's time limit bounds a trial and a count of turns does not. Harbor's adapters leave
  the turn bound of nearly every agent unset `[r: Harbor 0.28.0, src/harbor/agents/installed, read 2026-12-16: unset by default in its adapters for Claude Code, Pi, Goose, OpenHands, Hermes and others; 200 for trae-agent]`, and on the board's Qwen4 rows 221
  of 5,481 scored attempts (4.0 %) made more than 100 model calls, 127 of them passed, and the most was 604
  `[r: Harness Leaderboard, harness-hub/traj-analyser, 2026-12-16: its scored view, column n_calls]`. With tongs's
  bound of 100 at the time, 2 of 66 trials here stopped at it with 42 % and 72 % of the task's time limit left
  `[m: our run, 2026-12-16]`. Without the option the build's own default applies (`docs/cli.md`).
- `-n 6` and `NCA=4` are what the batch of the 87 started on 2026-12-16 runs with `[m: that job's config.json,
  n_concurrent_trials 6 and the agent's n_concurrent 4, 2026-12-16]`. They are not the board's, whose concurrency is
  not known here `[u]`, and not the 2026-12-13 run's, which was `-n 2` and `NCA=1` ("The conditions of the 2026-12-13
  run" below; `launch.sh`'s defaults are unchanged).

What such a run on the 2026-12-13 rig still does not share with the board:

| | the board | this rig |
|---|---|---|
| model build and server | `Qwen/Qwen4-35B-A3B-FP8` on SGLang | the `UD-Q4_K_XL` GGUF on bloomery-serve (`docs/benchmarks.md`) |
| where trials run | Hugging Face sandboxes | Docker on one host |
| network | on, no overlay | `overlay-integrity.yaml` stays on: the benchmark's own sites do not resolve. `TB_OVERLAY=0` removes it; the command above keeps it, as a stated difference |
| effort | `reasoning_effort: high` set on every call by the board's proxy | `tongs run --effort high`, a thinking budget (`reasoning_budget: 16384` on the stand-in above); the proxies here forward requests unchanged |
| context and sampling | 1,048,576, no sampling field set | whatever the server is started with; nothing here sets or checks it |

Afterwards, the board's scanner can be run on the trial folders: `uv tool run --from atif-scan==0.7.3 atif-scan --format
json` `[r: read from the leaderboard's trial configs, 2026-12-16; not run here]`. No script here runs it.

What stays manual: a server with the board's model build; fetching and pinning the dataset and pulling the 87 task images; choosing `TB_MIN_FREE_GB`; freeing the GPU; stopping
or resuming a batch that ends part-way (`launch.sh` starts a job once); the other arms' effort; the atif-scan run; and a
row on the board. `report.py` reads the results ("Reading a batch"). One batch under these conditions was started on
2026-12-16 and had not ended when this was written: 9 of its 261 trials had a result `[m: its trial folders,
2026-12-16]`.

`<arm>.pid` holds the pid of the detached wrapper shell, which leads its own process group with `harbor` under it. Stop
a job with a signal to the group, `kill -- -"$(cat <arm>.pid)"`. A signal to the pid alone ends the wrapper and leaves
`harbor` running. Either way no `<arm>.rc` is written, so a `chain.sh` watcher for the next job keeps waiting (its pid
is in `<arm>.watcher.pid`), and task containers may be left: the overlay labels them, `docker ps --filter
label=tongs-tb=1`.

## A hosted endpoint

The tongs arm against a hosted OpenAI-compatible endpoint, first OpenRouter. Nothing here has made a request to one:
every part below ran against stand-ins on one machine `[m: 2026-12-16]`, and the figures about OpenRouter are one
person's reading of that day `[r: the operator's requests, 2026-12-16]`.

    export TB_ROOT=/srv/tb TB_BIND=<bridge gateway> TB_MIN_FREE_GB=<GiB> TB_ARMS=tongs
    export UPSTREAM=https://openrouter.ai/api/v1 TB_KEY_ENV=OPENROUTER_API_KEY TB_WIRE_MODEL=qwen/qwen4-35b-a3b
    export TB_MERGE_BODY='{"provider":{"only":["<one fp8 provider>"],"allow_fallbacks":false},"reasoning":{"max_tokens":16384}}'
    # OPENROUTER_API_KEY is exported in this shell by other means; no script here is given its value
    tools/bench/harbor/preflight.sh <build>
    tools/bench/harbor/proxies.sh start hosted-<build>
    TB_ATTEMPTS=3 TB_EFFORT=high TB_SETUP_MULT=3.0 TB_BUILD_MULT=3.0 NCA=$N tools/bench/harbor/launch.sh hosted-<build> tongs $N @dev25.json:dev25 <build>
    # ended when $TB_ROOT/jobs/hosted-<build>/tongs.rc exists
    tools/bench/harbor/proxies.sh stop hosted-<build>

`$N` is the trials at once. No local server's slots bound it here; what does is the host's CPU and memory per task
container and the provider's rate limit. No value was measured, so none is given `[u]`.

**The key stays on the host.** A task container runs commands a model chose, so the key must never be in one.

- The container is given the placeholder `LOCAL_KEY=sk-local`, as in a local batch, and sends it to the proxy. The
  proxy, on the host, reads the key from the variable `TB_KEY_ENV` names and puts it in place of the `Authorization`
  header.
- The scripts take the variable's NAME only. `launch.sh` records `env -u NAME ...` in the `.cmd` file and starts the
  job that way, so the key is not in Harbor's environment either. A value where a name belongs is refused.
- With a key the proxy forwards only `POST /v1/chat/completions` and `GET /v1/models`, and only when the request
  target is that text exactly. A query string, a fragment, a `;` parameter, a percent-encoded byte, a dot segment, a
  trailing slash, a longer path or another host in the target is not normalized and not forwarded: no harness here
  sends one, and each is a way to name another page of the upstream. Anything else is answered 404 by the proxy and
  recorded as `refused`: whoever reaches the proxy spends the key, and a container can reach it. tongs's own probes of
  a local server's pages (`/props`, `/api/ps`) get that 404.
- The method and the target are judged before the body is read. A refused request is not read past its headers, has
  no `req-*` file, and its connection is closed. In every mode, with a key or without, a body above 32 MiB
  (`proxy.py --max-body-bytes`) is answered 413 unread, and one that does not arrive whole within 120 s
  (`--client-timeout`, also the longest silence between two requests of one connection) is answered 408. Neither
  number was measured `[u]`: no request was weighed, and 32 MiB is eight times a 1M-token context at 4 bytes a token;
  120 s is above the 90 s after which the pooled client tongs uses drops an idle connection itself.
- No header is written anywhere. The key's text is replaced by `[key]` in every row, body file and summary, and in the
  bytes sent back to the container, so an upstream that echoes the header it got does not hand the key over. The replacement looks for the key's own
  text, so the proxy does not start with a key that has a character outside printable ASCII, or a space, a quote or a
  backslash: a JSON file would hold such a key in an escaped form the replacement does not find.
- With a key the proxies pin the model: `proxies.sh` passes `proxy.py --pin-model` the id `preflight.sh` looks for
  (`TB_WIRE_MODEL`, else `TB_MODEL` after its first slash), and a chat request that names another model, or none, is
  answered 400 and recorded as `refused`. A chat request that carries `models`, `plugins`, `transforms`, `route` or `preset` is
  refused the same way unless `TB_MERGE_BODY` sets that field: each moves the request to another model or adds a paid
  step, and no harness here sends one. An arm whose harness sends another id than the pinned one gets only 400s; what
  Pi and OpenCode send for a hosted id was not looked at `[u]`. A chat body goes upstream written again from the
  object the proxy read (the same fields in the same order; a repeated field keeps its last value, a number may be
  spelled differently), so the upstream reads no second `model` the proxy did not.
- What is left: the container still chooses every other field of a request (`max_tokens`, `n`, `tools`, a field not
  named here that the upstream bills for), and can spend the key through the proxy on chat requests of its own for the
  pinned model for as long as the proxy runs, and the proxy listens on `TB_BIND` without a key. Keep that address off any network you do not own, give
  the key a spending limit, and stop the proxies when the job ends.

**Fields the proxy adds.** `TB_MERGE_BODY` is one JSON object whose fields are put at the top level of every chat
request before it goes upstream, replacing a field of the same name. With a merge, or with a key, a chat request
whose body is not one JSON object (bytes that are not UTF-8, a number too long to read, an array, no body, a body sent
chunked) is answered 400 by the proxy, recorded as `refused`, and nothing goes upstream: a body the proxy cannot read
is one it cannot merge into, and forwarding it would let the sender drop the provider pin. It may not name `model`, `messages`, `tools` or
`stream`; the proxy refuses to start otherwise. `<proxy dir>/merge.json` holds what was merged, each merged row has
`merged` (the field names) and `merge_replaced` when the harness had sent one of them, and the `req-*` file is the
request as the harness sent it, before the merge. This is how a batch pins the provider and sets `reasoning` for any
tongs build, so two builds are compared on one route.

- Unpinned, OpenRouter spread requests over about 15 providers and an exact repeat of a 10,800-token prompt reported 0
  cached tokens; pinned to one provider with `allow_fallbacks: false`, 10,752 of 10,801 prompt tokens were cached from
  the second request `[r: the operator's requests, 2026-12-16]`.
- tongs still sends its own `reasoning_budget` (`--effort high` sends 16384). OpenRouter gave no sign of reading that
  field `[r: the same]`; the merged `reasoning` object is what the route reads. The merge is the same for every
  request, so a request in which tongs lifts its own budget to `-1` is not followed: the route still gets
  `reasoning.max_tokens` 16384.

**Model and upstream.** `TB_WIRE_MODEL` is sent as the model id unchanged; `TB_MODEL` stays Harbor's label. `UPSTREAM`
may be `https` with a path prefix: the container's `/v1/chat/completions` reaches `<UPSTREAM>/chat/completions` when
the prefix ends in `/v1`. TLS certificates are verified. The proxy gives the upstream 30 s to connect and 1500 s of
silence (`proxy.py --connect-timeout`, `--read-timeout`) `[u]`. A 429 or a 5xx goes back to tongs as the upstream gave
it, `Retry-After` included, so tongs's own waiting acts; the proxy retries nothing. It follows no redirect either: a
3xx goes back as it came, and the key is sent to `UPSTREAM` and nowhere else. `preflight.sh` does not follow one in
its keyed check and names it as the failure.

**The records.** A row of `proxy.jsonl` gains, beside `status`, `prompt_tokens`, `completion_tokens` and
`cached_tokens`:

| field | what it is |
|---|---|
| `cost` | the response's `usage.cost`, in USD as the endpoint reports it; `null` when it reports none |
| `provider` | the response's top-level `provider`; `null` when there is none |
| `ttfb_s`, `total_s` | seconds from the request's arrival to the first body bytes and to the end |
| `merged`, `merge_replaced` | the field names merged into the request, and those that replaced one the harness sent |
| `refused` | why the proxy answered itself (404, 400, 408 or 413) and sent nothing upstream; `declared_bytes` is then the `Content-Length` of a body it did not read |

A request or a response of an unexpected shape (a `usage` that is not an object, a body that is an array, a stream
line that is not an object) still gets its row, with the fields that could not be read as `null` or empty; a failure
inside the proxy itself is the row's `error`, starting `proxy:`.

`summary.json`, written when the proxy is stopped, has the counts by status, the requests by provider, the cost total
and the prompt and cached token totals. The rows are the record; the summary is lost when the proxy is killed. More
than one provider in a pinned batch means the pin did not hold.

**What differs from a local batch.** The model build and server are the provider's; requests are billed; the
provider's rate limit, not the local server's slots, bounds the concurrency; `preflight.sh` asks `GET <UPSTREAM>/models`
with the key and requires the model in the list, and prints no GPU; the task containers still run on this host, with
the overlay.

## The engine's entry

tongs keeps what it is told about an engine in that engine's entry of its config file (`docs/config.md`, the
`engines.NAME` rows): `vision`, `effort_field`, `budget_field`, `effort_budgets`, `extra_body`, `context`, `reasoning`.
Started with `--endpoint` and `--model` alone, as every batch before this option was, it has no entry and knows of the
engine only what the server declares. `TB_ENGINE_ENTRY` (the adapter's `--ak engine_entry=`) is a JSON object, or
`@FILE`, of such keys. With it the adapter writes `<trial>/agent/tongs-config.json`, one engine `bench` whose
`endpoint`, `model` and `key_env` are the three values the command line carried, plus the given keys, and the command
changes in one place:

    tongs run - --endpoint URL --model NAME --key-env LOCAL_KEY --state-dir ...                    # no entry, as before
    tongs run - --config /logs/agent/tongs-config.json --engine bench --state-dir ...              # with one

Without the variable the command is the one of before, byte for byte (`tongs_command.py --self-test` holds it).

**Why: pictures.** With no entry and a server that declares nothing, tongs sends no image, and `read` of a picture
answers `cannot_see: ... this engine takes no images (vision is not known: the server declares none and the config
sets none)`. That answer was in 13 of 25 long failed trials read, on tasks with a screenshot, a chess board image or
video frames `[m: trial journals, tongs fb595149, 2026-12-16]`; the other harnesses of the public board send the same
model the picture. With `"vision": true` in the entry the same model read four digits from a PNG, and without it the
answer was `cannot_see` `[m: tongs c12a370b, hosted qwen4, 2026-12-17]`. A batch that is compared with the board
states what its engine takes.

A hosted endpoint, where the proxy answers tongs's `/props` probe 404, so the entry is the only word there is:

    export TB_ENGINE_ENTRY='{"vision":true}'

A local server whose `/props` declares `modalities.vision` needs nothing: tongs reads the declaration at each start,
and `TB_ENGINE_ENTRY` stays unset. An entry is for what the server does not say.

- **A wrong `true`.** `vision: true` is believed unless the server declares at `/props` that it takes none; `false` is
  final. A server that is believed to take images and says in its own words that it takes none fails the run
  `image_refused` with the server's message, at the first picture; any other 400 keeps its own error and gains one hint
  (`docs/config.md`, "vision"). So set `true` only for a model that takes images: a trial of a text-only model that
  reads a picture then ends as an error where it had gone on with `cannot_see`.
- **Nothing secret belongs in it.** The entry is recorded in the batch's `tongs.cmd` and in each trial's
  `agent/tongs-config.json`, which are kept with the results, and every task container reads that file. A key goes
  through `TB_KEY_ENV` and stays in the host's proxy. No scan here can tell a secret from a model's settings, and none
  tries by a value's shape. One exact rule: when `TB_KEY_ENV` is set, an entry that holds the content of that variable
  anywhere, in a name or a value, is refused by `launch.sh` and `preflight.sh` (`engine_entry_holds_key`).
- **What is refused, by name.** `endpoint`, `model`, `key_env` and `key` (`engine_entry_reserved_key`): the first
  three are the adapter's, from Harbor's `--base-url`, `-m` (or `TB_WIRE_MODEL`) and `--api-key-name`, and `key` is
  no key of an engine. tongs's engine entry has no other key that carries a secret or a request header
  (`docs/config.md`). A value that is not one JSON object (`engine_entry_not_json`, `engine_entry_not_object`); a name
  written twice in one object (`engine_entry_duplicate_key`; in text or a file, since Harbor's own reading of
  `--ak` keeps the last); more than 32 levels (`engine_entry_too_deep`); more than 16384 bytes as JSON
  (`engine_entry_too_large`: the entry is one argument of the container's `sh -c`, which a Linux container refused
  above 128 KiB `[m: the review of the change that added the option, one container, 2026-12-17]`). A key tongs does not
  know, or a value of the wrong type, is tongs's own refusal (`config_unknown_key`, `config_wrong_type`, exit 78).
- **A file.** `@FILE` is read beside these scripts unless FILE is absolute, as the task list's `@FILE:KEY` is.
  (`TB_MERGE_BODY`'s `@FILE` is `proxy.py`'s and is read against the current folder.)
- **When it is checked.** `launch.sh` runs `tongs_command.py --check` before it starts anything, and the build's own
  `tongs config` on the file a trial would be given. An entry either of them refuses stops the launch with exit 65,
  tongs's reason on stderr, and no `.cmd` file. A binary that gives no verdict on this host (none there, not this
  machine's kind, cut short) is one line on stderr, `engine_entry_unchecked` with the reason, and the launch goes on:
  the rules above still held, and an entry tongs refuses then ends each trial with exit 78. `preflight.sh` has the
  same check as `engine-entry`, and there an unchecked entry is a failure. The adapter applies the rules of the list
  above again when Harbor reads its options.
- **The record.** `launch.sh` reads an `@FILE` once and passes its content, so the batch's `tongs.cmd` holds the entry
  as JSON, and each trial's `agent/tongs-config.json` is the file tongs read.
- **Beside `TB_MERGE_BODY` and `TB_EFFORT`.** The proxy's merge is unchanged and still replaces a field of the same
  name in every request, whatever tongs was told to send. `TB_EFFORT` still becomes `--effort`, which is over the
  entry's `effort`. An entry's `extra_body` and `budget_field` make tongs itself send what the merge adds today; no
  batch has run that way `[u]`.

What ran `[m: one machine, 2026-12-17, Harbor 0.28.0's classes with no container, tongs c12a370b]`: the adapter and
`TongsArm` built both commands from Harbor's own parsing of `--ak`, and refused each case above; the command with an
entry, its paths moved to a temporary folder and its endpoint to a closed port, wrote the file and ended with exit 69
(`connect: no response`), tongs naming the endpoint as that of engine `bench` in the file; `launch.sh` and
`preflight.sh` ran with a stand-in `harbor`. One smoke trial on a Linux host then ran with `{"vision":true}`: the file
was written, pictures reached the model and no request failed `[r: the operator's run, 2026-12-17]`.

## The development set

`dev25.json` is the set a change to tongs is measured on (`docs/roadmap.md`, "A fair benchmark for our own work"). Its
rule was fixed from the board's rows alone, before tongs ran the set: the tasks of `board87.json` that, in the board's
rows for `Qwen/Qwen4-35B-A3B-FP8` at effort `high`, stage `full`, every harness pooled, passed in at least 20 % and
under 80 % of scored attempts and whose median agent time is at most 800 s. That is 25 tasks; 43 are in the pass band,
and 18 of them are slower `[r: harness-leaderboard, /api/sql, 2026-12-16; the query is in the file]`. The medians of
the 25, each rounded to a second, sum to 9,226 s `[d]`. The file keeps each task's scored attempts, passes and median
agent seconds under `board`, a key the launcher does not read.

    export TB_ROOT=/srv/tb TB_BIND=<bridge gateway> UPSTREAM=http://<server>:<port> TB_MIN_FREE_GB=<GiB>
    tools/bench/harbor/preflight.sh <build>
    TB_ARMS=tongs tools/bench/harbor/proxies.sh start dev25-<build>
    TB_ATTEMPTS=3 TB_EFFORT=high TB_SETUP_MULT=3.0 TB_BUILD_MULT=3.0 NCA=4 tools/bench/harbor/launch.sh dev25-<build> tongs 6 @dev25.json:dev25 <build>
    # ended when $TB_ROOT/jobs/dev25-<build>/tongs.rc exists
    tools/bench/harbor/proxies.sh stop dev25-<build>

75 trials `[d]`, under the settings of the board-conditions command above.

- **What it is for.** One build of tongs against another on the same tasks, on the same rig, paired by task. The
  board's rows for these tasks are a reference, not an arm: the model build, the server and where the trials run all
  differ (the table above).
- **What it cannot show.** 25 tasks three times each separate two builds only when they differ by about ten points
  `[u]`; a smaller gain is looked for in the counts (requests, generated tokens, time limits hit), not in the passes.
  They are terminal tasks: work in a large repository is not in them.
- **The list is one reading of a live table.** Five of the 25 sit within one attempt of an edge of the pass band
  (`dna-insert` at 13 of 63 and `configure-git-webserver` at 9 of 42 near 20 %; `large-scale-text-editing`,
  `sparql-university` and `sqlite-db-truncate` at 50 of 63 near 80 %), so a later reading can give another list. The
  list is kept as read on 2026-12-16, so that two builds are measured on the same tasks.
- No run of this set has been made with these files.

## Reading a batch

`report.py` turns a job's trial folders into a table, as Markdown or with `--json` as one object. It reads the job's
`config.json` and `result.json`, each trial's `result.json` and `agent/trajectory.json`, and nothing else; it writes
nothing and can be run while the batch runs. The three uses, in the order of `docs/roadmap.md`'s steps:

    # the baseline's table: the whole board set
    python3 tools/bench/harbor/report.py $TB_ROOT/jobs/board87-<build>
    # the development set's first arm: the baseline's rows for the 25 tasks, beside the board's figures
    python3 tools/bench/harbor/report.py $TB_ROOT/jobs/board87-<build> --tasks @dev25.json:dev25 --reference dev25.json:board
    # one build against another on the development set, paired by task (each difference is the first minus --against)
    python3 tools/bench/harbor/report.py $TB_ROOT/jobs/dev25-<new build> --against $TB_ROOT/jobs/dev25-<old build>

The folder is the batch folder `launch.sh` made (the job read is `<batch>-tongs` inside it; `--arm` names another) or a
Harbor job folder itself. `--tasks` takes what `launch.sh` takes: names in one argument or `@FILE:KEY`.

| what it prints | read from |
|---|---|
| trials with a result, of how many expected | the trial folders; the job's `result.json` `n_total_trials`, or with `--tasks` the job config's `n_samples` times the task names kept |
| outcomes | `verifier_result.rewards.reward` and `reward_valid`; `exception_info.exception_type` |
| time limits hit | `exception_info.exception_type` is `AgentTimeoutError` (Harbor cancelled the run), or the adapter's `metadata.exit` is `timed_out` (tongs's own `--timeout`, `CAP_MARGIN` seconds earlier) |
| agent seconds | `agent_execution.finished_at` minus `started_at` |
| model calls | the sum of the trajectory's `llm_call_count`, for every trial |
| prompt, cached and completion tokens | `agent_result.n_input_tokens`, `n_cache_tokens`, `n_output_tokens`; where they are null, the sums of `agent_result.model_usage`, which Harbor fills from the trajectory |
| lookups of the benchmark's own material | the `arguments` of the trajectory's `tool_calls`: an address that holds the name of the benchmark's sites or repositories |
| trajectories | `agent/trajectory.json` parses, names an `ATIF-` schema version and holds steps that each have a `step_id`; and the adapter's `metadata.atif` |

- **Scored and passed.** An attempt is scored when its result holds a reward and `reward_valid` is not false, and passed
  when the reward is 1. An attempt that hit the time limit is graded on what it left, so an exception class and a pass
  are counted separately: `AgentTimeoutError, pass` is a row of the outcomes.
- **The interval.** The pass rate is passes over scored attempts. Its 95 % interval is a percentile bootstrap over
  tasks: tasks are drawn with replacement and each brings all its attempts, since three attempts at one task are not
  three independent trials. 10,000 resamples and the seed 20261216 `[d]`; `--resamples` and `--seed` change them, and
  the report prints both.
- **The reference is not an arm.** `--reference FILE:KEY` reads `{task: {scored, passed, median_agent_s}}`, the shape
  `dev25.json` keeps under `board`. Each task's share is shown beside ours with the difference, and the differences are
  summed over tasks. The board's rows are another model build on another server, so they get no interval and no test.
- **One batch against another.** On the tasks both hold with a scored attempt in each: the difference in pass rate with
  a paired bootstrap over tasks, and an exact two-sided sign test over the tasks whose pass share differs. A tie is
  counted as a tie and is in no test. The same for each task's median model calls, completion tokens and agent seconds:
  the median of the per-task differences, its interval, and how many tasks went lower, higher or stayed.
- **Model calls, from one source.** The count is the trajectory's, so a trial Harbor cancelled is counted the way a
  finished one is. It is the answers the journal holds: a request cut off before its answer is not in it, and the
  adapter's `metadata.turns`, which exists only when tongs ended by itself, was one higher on the one trial here that
  ended at tongs's own `--timeout` (19 against 18) `[m: that trial's result and trajectory, 2026-12-16]`. A trial
  without a valid trajectory has no count.
- **A task's medians are over every attempt** that has a result and the field, scored or not: an attempt that crashed
  early is in the median of the agent seconds. With three attempts one such attempt does not move a median; two do.
- **A lookup is listed, and a person voids it.** The task containers reach the network, since tasks clone and install from
  it, and the benchmark's repositories are public. `overlay-integrity.yaml` takes the benchmark's own sites out of the
  container's name lookup; a reader service that fetches a page for its caller still reaches them. So the report lists
  every trial whose tool calls name such an address, with the first one. The table says what was asked for: in 3 of 4
  trials found so far the tests, the solution or the answer came back, and in the fourth only the task's own instruction
  `[m: the calls and their results, read, 2026-12-17]`. Read the trial, and when it received one of the three, name it in
  `voids.json` with the reason and pass `--void @voids.json:trials`: its pass counts as failed, and the passes as the
  batch ran are printed beside the passes counted. `--against` takes the list for both batches and prints the same for the
  other one. The pattern does not see a copy under another name, so a search that ended in one is found only by its next
  address.
- **A partial batch is said to be one.** A batch with fewer results than its config asks for prints `PARTIAL: N of M
  trials`, the folders that have no result yet and the tasks short of attempts; every figure is then over the results
  present. A `--tasks` selection that names a task the batch does not hold is partial too, and names it.
  `--require-complete` makes a partial batch an exit of 1. A field a file does not hold prints as `absent` and is in no
  sum, and each total says how many trials had the field.
- **A trial folder is a model's output.** Names that reach a table are cut to 80 characters and lose their `|` and line
  ends; a trajectory is counted, not followed. `agent/` is a folder the task container wrote in, so a file is read only
  when it is a regular file of at most 64 MiB `[d]` and no symbolic link, and a trial folder or an `agent/` that is a
  link is not entered: the trajectory counts say `unreadable: a symbolic link` and the like.

`python3 tools/bench/harbor/report.py --self-test` makes small batches in a temporary folder and checks the counts, the
pairing, the sign test against known values, that the seed fixes the bootstrap, the partial batch, the lookups and what
`--void` changes, and that the batch folders are unchanged afterwards. What it has read of real trials: nine finished trials of a running batch of the 87,
three of an ended three-task batch and one trial Harbor cancelled, with Harbor 0.28.0; its token sums for the nine
equalled the job's own `result.json` `[m: copies of those trial folders' JSON files, 2026-12-16]`. Since
then it has read two whole batches of 261 trials `[m: on the host they ran on, 2026-12-17]`.

## The conditions of the 2026-12-13 run

`docs/benchmarks.md` has the model, the server, the results and the integrity note. What these scripts fixed, as the
jobs' recorded command files show:

- `harbor run -k 1 -n 2 --n-concurrent-agents 1 --max-retries 0 --timeout-multiplier 1.0
  --agent-setup-timeout-multiplier 2`, `--api-format openai_chat_completions`, a dummy key (`LOCAL_KEY=sk-local`),
  `HARBOR_TELEMETRY=0`, and `--extra-docker-compose overlay-integrity.yaml`.
- tongs build `b32c9e1` with `--ak apt_extra=curl,git,build-essential --ak cap_margin_sec=20`, so the adapter ran
  `tongs run - --mode all --sandbox off --json --json-deltas off --timeout <limit minus 20>` with the state folder under
  the trial's log mount and every name of the container's environment passed with `--shell-env`.
- Pi 1.9.1 and OpenCode 1.19.6 through Harbor's own adapters, with the same three apt packages installed first.
- Model name `local/qwen4`; each arm's base URL was its own proxy, `http://host.docker.internal:<port>/v1`.
- The proxies ran with `--no-key` and forwarded each request as the harness sent it.
- Job 1 of `chain.sh` (16 tasks) is what the document reports. With the defaults above and `chain.sh <arm> b32c9e1`,
  `launch.sh` writes the same six commands the run recorded, apart from the directory of these files (compared
  2026-12-16 against the run's `.cmd` files, with a stand-in for `harbor`, and again after `TB_EFFORT`, `TB_ATIF` and
  `@FILE:KEY` were added).
- What the same command does has changed in two places. The adapter now writes the trajectory after each tongs
  trial; the 2026-12-13 trials have no `trajectory.json`. And the apt step is tried again when it fails; the
  2026-12-13 trials ran `apt-get update && apt-get install -y curl git build-essential` once.

## The apt step

All three arms run one shell command as root before anything else of the agent's setup (`apt_step` in
`tongs_harbor.py`): `apt-get update && apt-get install -y <packages>`, each with `-o Acquire::Retries=3`. `apt_step`
takes a list of names and refuses one that is not a Debian package name, so no caller's text reaches the shell.

- A try that fails is followed by `apt-get clean`, `rm -rf /var/lib/apt/lists/*`, a pause (10 s, then 20 s) and
  another try, three tries in all. On 2026-12-16 two trials of one batch ended ungraded with
  `NonZeroAgentExitCodeError` because `apt-get update` exited 100 on a mirror's "Hash Sum mismatch"; the step ran
  once then.
- The tries share 660 s, held by `timeout -k 10`: with the last pause and the 10 s of `-k` the step ends within
  690 s. Harbor 0.28.0 gives the whole agent setup 360 s times `--agent-setup-timeout-multiplier`
  `[r: Harbor 0.28.0, agents/base.py DEFAULT_SETUP_TIMEOUT_SEC and trial/trial.py, read 2026-12-17]`: 720 s with
  `launch.sh`'s default of 2, 1,080 s with the 3.0 the board runs use. With a multiplier under 2 Harbor's limit
  ends the step first, as `AgentSetupTimeoutError`.
- The step asks the image first which `timeout` it has and says on stderr which it used. One that refuses `-k`
  (an old busybox) holds the same 660 s without the kill after 10 s. With no usable `timeout` the tries run
  unbound, as the single try did before: no new try starts after 660 s, and a try that hangs ends at Harbor's limit.
- A step that fails every try fails the setup, as before: the command exits with the last try's code (124 when the
  time ran out), and each failed try leaves `apt setup: try N of 3 failed with exit CODE` on stderr after apt's own
  output. Nothing runs without the packages. An image with no `apt-get` fails the step at once, as before.
- Pi's and OpenCode's own installers come after this step and inside the same limit, and they run Harbor's own
  `apt-get` lines, which are tried once `[r: Harbor 0.28.0, agents/installed/base.py, read 2026-12-17]`; those are
  not changed here.
- Not run against a real mirror: the command was run under `sh`, `dash` and `bash` with a stand-in `apt-get`
  (2026-12-17: exit 0 after two failures, exit 100 after three, exit 124 on a try that outlasts the time).

## Known limits

- A row of `proxy.jsonl` carries no trial id. A row is attributed to a trial by the task's instruction text in the
  request body it points at.

- `proxy.py` reads a request body only by its `Content-Length`: a request sent with chunked transfer encoding is
  forwarded and recorded with no body, and with a key or a merge a chat request sent that way is refused (400).
- Nothing here fetches or pins the dataset, pulls the task images, resumes a batch that stopped part-way, or scans the
  records for benchmark material (the integrity note of `docs/benchmarks.md` came from such a scan). Free disk is
  checked once, by `preflight.sh`, not while a batch runs.
- What has run on the 2026-12-13 host, with Harbor 0.28.0, the build of commit `11622247` and effort `high`
  `[m: the trial folders of 2026-12-16]`: `preflight.sh`, every check `ok`; and six one-trial jobs of the tongs arm
  whose `trajectory.json` Harbor's `Trajectory` model read. Five ended by themselves (one at tongs's own `--timeout`,
  exit 81). The sixth was cancelled by Harbor at the agent limit (`AgentTimeoutError`, no `result` event, no
  `tongs.rc`): its trajectory holds the two answers and three tool calls made before the cancel, and its metadata says
  `"atif": "written"`. That trial ran the launcher's command with the agent class replaced by a test subclass that put
  tongs's own `--timeout` past Harbor's limit, since the adapter otherwise ends tongs first. The failed exports
  (`no_binary`, `exit N`, `no_session`) have run only against a local stand-in, and no batch of the 87 has ended.
- The adapter takes the agent limit from the task and the multipliers. Harbor also has `agent.max_timeout_sec`, which
  the adapter does not read: with it set, tongs's own `--timeout` can lie past Harbor's limit.
- `launch.sh` passes `--max-retries 0` whatever `TB_ATTEMPTS` is.

## Not imported

The run's work folder also held an OpenCode config file that no script read, image-pull and disk-space helpers, a
script that greps proxy records and agent logs for benchmark material, and the analysis scripts that made the
document's tables. The overlay's comment on `github.com` refers to that grep. They are not in this tree.
