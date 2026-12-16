# tools/bench/harbor: tongs, Pi and OpenCode on Terminal-Bench through Harbor

The adapter and the launcher scripts that ran the comparison in `docs/benchmarks.md`, "Terminal-Bench 2.1, 16 tasks,
three harnesses at once" (2026-12-13, Harbor 0.28.0). They are the files of that run with the machine's paths, addresses
and ports turned into environment variables. Two more things differ: comments that pointed at private notes are gone,
and `launch.sh` has no default tongs build (the tongs arm refuses to start without one). No job output, trajectory, proxy record or model
answer is in this tree, and none belongs in it: a proxy's `req-*` and `resp-*` files hold whole conversations.

Nothing here runs in `just check` or CI, and no test covers it. A run needs Docker, a model server and hours; it is
opt-in like the live tests.

## Files

| file | what it is |
|---|---|
| `tongs_harbor.py` | The Harbor installed-agent adapter for tongs (`tongs_harbor:Tongs`): uploads a tongs binary from the host, runs `tongs run - --json` on the task's instruction, maps tongs's exit to Harbor's error classes and reads tokens from the last `result` event. Its `--ak` options are in its first lines. |
| `tb_arms.py` | The three arms as Harbor agent classes: `TongsArm`, `PiArm`, `OpenCodeArm`. Pi and OpenCode are Harbor's built-in adapters with one shared `apt-get install` step in front. |
| `measured_harbor.py` | Wraps an agent class so `resmon.sh` runs beside the harness in the container. |
| `resmon.sh` | The in-container sampler (POSIX sh and awk): the container's cgroup memory, CPU and OOM counters and the harness's process tree, one JSON line every 2 s to `<trial>/agent/resmon.jsonl`. |
| `proxy.py` | A recording reverse proxy, standard library only: one line per model request in `proxy.jsonl`, and the request and response bodies gzipped beside it. |
| `overlay-integrity.yaml` | The compose overlay every task container gets: `host.docker.internal` resolves to the Docker host, and the benchmark's own sites resolve to `0.0.0.0`. |
| `proxies.sh` | Starts, stops and lists one proxy per arm. |
| `launch.sh` | Starts one Harbor job (one arm) detached, and writes the exact command to `jobs/BATCH/ARM.cmd`. |
| `chain.sh` | The 20 tasks of `sealed20.json` for one arm as two jobs: the first 16, then the last 4 when the first job has ended. |
| `split.json` | The seeded shuffle of the dataset's 89 task names (seed and rule inside) and its groups. |
| `sealed20.json` | The first 20 of the group `sealed`. Its first 16 are the tasks of `docs/benchmarks.md`. |

`tongs_harbor.py` builds no trajectory: a trial's record of a tongs run is the `--json` event stream
(`<trial>/agent/tongs.jsonl`) and the session journal under `<trial>/agent/tongs-state`. A later change will add the
trajectory from `tongs sessions export --format atif`.

## What a host needs

- Linux with Docker, and the task images pulled (each task's `task.toml` names its `docker_image`; the run pulled them
  as `linux/amd64` beforehand). No script here pulls them.
- Harbor 0.28.0 in a Python environment (the run's was Python 3.12). `tongs_harbor.py` imports Harbor's internals and
  reads the trial's `config.json`; another Harbor version may not load it.
- The dataset `terminal-bench/terminal-bench-2-1` as a local directory of task folders, at the digest `split.json`
  names. No script here fetches or pins it.
- A tongs binary for the containers' architecture at `$TB_BIN/BUILD/tongs-linux-x86_64` (and `tongs-linux-aarch64`): the
  release archive's `tongs`, renamed. `tongs --version` must contain `BUILD`, or the trial's setup fails.
- An OpenAI-compatible model server the host can reach, and an address on the host the task containers can reach (the
  gateway of Docker's bridge). The proxies listen there without a key: keep that address off any network you do not own.
- `bash` 4 or newer, `setsid`, `python3`.

## Environment

| name | meaning | default |
|---|---|---|
| `TB_ROOT` | work root on the Docker host; `jobs/`, `proxy/` and `home/` (the `HOME` a job runs with) are made under it | none, required |
| `TB_BIND` | address the proxies listen on | none, required by `proxies.sh start` |
| `UPSTREAM` | the model server, `http://host:port` | none, required by `proxies.sh start` |
| `TB_DATASET` | the pinned dataset directory | `$TB_ROOT/ds-pinned/terminal-bench-2-1` |
| `TB_HARBOR` | the `harbor` executable | `$TB_ROOT/venv/bin/harbor` |
| `TB_BIN` | parent of the `BUILD` directories | `$TB_ROOT/bin` |
| `TB_PYTHON` | the python that runs `proxy.py` | `python3` |
| `TB_MODEL` | Harbor's `-m`; the part after the slash is sent as the model | `local/qwen4` |
| `TB_PORT_TONGS`, `TB_PORT_PI`, `TB_PORT_OPENCODE` | each arm's proxy port | `18201`, `18202`, `18203` |
| `TB_PI_VERSION`, `TB_OPENCODE_VERSION` | the versions Harbor installs | `1.9.1`, `1.19.6` |
| `CAP_MARGIN` | tongs's own `--timeout` is the trial's agent limit minus this many seconds | `20` |
| `NCA` | Harbor's `--n-concurrent-agents` | not passed |

## Running a batch

    export TB_ROOT=/srv/tb TB_BIND=<bridge gateway> UPSTREAM=http://<server>:<port>
    tools/bench/harbor/proxies.sh start sealed20-<build>
    for arm in tongs pi opencode; do tools/bench/harbor/chain.sh "$arm" <build>; done
    # a job has ended when $TB_ROOT/jobs/<batch>/<arm>.rc exists; Harbor's results are under $TB_ROOT/jobs/<batch>/<batch>-<arm>/
    tools/bench/harbor/proxies.sh stop sealed20-<build>

`chain.sh` starts all three arms at the same time against one server, which is the condition of the 2026-12-13 run.
Any other task list is one call per arm:

    NCA=1 tools/bench/harbor/launch.sh <batch> <arm> 2 "task-a task-b" <build> [extra harbor arguments]

For the whole dataset, pass every task name of `split.json`. The scripts start jobs and return; they do not wait,
retry, pull images, check free disk or grade. Stopping a job is the operator's: `<arm>.pid` holds the detached shell's
pid.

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
- The proxies ran with `--no-key` and none of `WB_FORCE_EFFORT`, `WB_FORCE_THINKING`, `WB_FORCE_KWARGS` in
  `proxies.sh`'s command, so they forwarded each request as the harness sent it.
- Job 1 of `chain.sh` (16 tasks) is what the document reports. With the defaults above and `chain.sh <arm> b32c9e1`,
  `launch.sh` writes the same six commands the run recorded, apart from the directory of these files (compared
  2026-12-16 against the run's `.cmd` files, with a stand-in for `harbor`).

## Not imported

The run's work folder also held an OpenCode config file that no script read, image-pull and disk-space helpers, a
script that greps proxy records and agent logs for benchmark material, and the analysis scripts that made the
document's tables. The overlay's comment on `github.com` refers to that grep. They are not in this tree.
