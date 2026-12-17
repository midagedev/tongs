#!/bin/bash
# launch.sh BATCH ARM NC "task task ..." [BUILD] [extra harbor args...]
#   Starts ONE Harbor job (one arm: tongs, pi or opencode) detached. BATCH is the folder and job-name prefix (carry the tongs commit in it,
#   e.g. sealed20-b32c9e1). NC is Harbor's -n. BUILD names the tongs build: the binary is $TB_BIN/BUILD/tongs-linux-x86_64 (and
#   tongs-linux-aarch64 for an arm64 container) and `tongs --version` must contain BUILD; the tongs arm refuses to start without it.
#   env NCA=<k>: Harbor --n-concurrent-agents k (at most k agent.run() phases of this job at once; env/setup/verify of the other trials overlap them).
#   Writes $TB_ROOT/jobs/BATCH/<ARM>.{cmd,pid,log,rc}; cmd is the exact command, rc is the sentinel (written at exit).
#   Needs the arm's proxy up (proxies.sh start BATCH).
#   The task list is names in one argument, or @FILE:KEY: the list KEY of the JSON file FILE (beside this script unless absolute),
#   e.g. @board87.json:board87, @sealed20.json:sealed20, @split.json:dev1.
# Environment (README.md has the table):
#   TB_ROOT      work root on the Docker host, required: jobs/, proxy/, home/ (the HOME the job runs with) are made under it
#   TB_DATASET   the pinned dataset directory       default $TB_ROOT/ds-pinned/terminal-bench-2-1
#   TB_HARBOR    the harbor executable              default $TB_ROOT/venv/bin/harbor
#   TB_BIN       parent of the BUILD directories    default $TB_ROOT/bin
#   TB_MODEL     -m, provider/model                 default local/qwen4
#   TB_WIRE_MODEL  tongs arm only: the model id sent in requests, as written (a hosted id such as vendor/model). Default: not passed,
#                the part of TB_MODEL after its first slash
#   TB_KEY_ENV   the NAME of the variable that holds a hosted endpoint's key (proxies.sh reads it). The job is started without
#                that variable, so the key is in no process that starts a task container. Default: unset, nothing changes
#   TB_PORT_TONGS TB_PORT_PI TB_PORT_OPENCODE       the arm's proxy port, default 18201 18202 18203 (the same names in proxies.sh)
#   TB_PI_VERSION TB_OPENCODE_VERSION               default 1.9.1 and 1.19.6
#   TB_ATTEMPTS  -k, attempts per task              default 1
#   TB_SETUP_MULT  --agent-setup-timeout-multiplier, default 2
#   TB_BUILD_MULT  --environment-build-timeout-multiplier, default: not passed
#   TB_OVERLAY   0 leaves out --extra-docker-compose overlay-integrity.yaml. Default: on
#   CAP_MARGIN   tongs --timeout = the trial's agent cap minus this many seconds, default 20
#   TB_EFFORT    tongs arm only: tongs run --effort (off|low|medium|high|xhigh|max). Default: not passed, tongs's own default applies
#   TB_ATIF      tongs arm only: 0 turns off the ATIF trajectory the adapter writes after each run. Default: on, nothing passed
#   TB_ENGINE_ENTRY  tongs arm only: more keys of the engine's entry in tongs's config file, a JSON object or @FILE (beside this
#                script unless absolute, as the task list's), e.g. '{"vision":true}' (--ak engine_entry=). Checked here before
#                anything starts, by tongs_command.py and by the build's own `tongs config`: an entry either refuses stops the
#                launch (65); a binary that cannot run on this host is a line on stderr, and the launch goes on. A file is read
#                once, here, and its content is what the .cmd file records: it is kept with the results, so nothing secret
#                belongs in it. Default: not passed, and tongs is started with --endpoint, --model and --key-env as before
set -u
if [ "${BASH_VERSINFO[0]:-0}" -lt 4 ]; then echo "launch.sh: needs bash 4 or newer (associative arrays); this is ${BASH_VERSION:-not bash}" >&2; exit 64; fi
if [ $# -lt 4 ]; then echo 'usage: launch.sh BATCH ARM NC "task task ..." [BUILD] [extra harbor args...]' >&2; exit 64; fi
BATCH=$1 ARM=$2 NC=$3 TASKS=$4 BUILD=${5:-}; shift 5 2>/dev/null || shift $#
ROOT=${TB_ROOT:?set TB_ROOT to the work root (jobs/, proxy/ and home/ are made under it)}
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
DS=${TB_DATASET:-$ROOT/ds-pinned/terminal-bench-2-1}; HARBOR=${TB_HARBOR:-$ROOT/venv/bin/harbor}; BIN=${TB_BIN:-$ROOT/bin}; MODEL=${TB_MODEL:-local/qwen4}
J=$ROOT/jobs/$BATCH; mkdir -p "$J" "$ROOT/home"
declare -A PORT=([tongs]=${TB_PORT_TONGS:-18201} [pi]=${TB_PORT_PI:-18202} [opencode]=${TB_PORT_OPENCODE:-18203})
case $ARM in
  tongs)    if [ -z "$BUILD" ]; then echo "launch.sh: the tongs arm needs BUILD" >&2; exit 64; fi
            AG=(-a tb_arms:TongsArm -m "$MODEL" --ak "binary_dir=$BIN/$BUILD" --ak "expect=$BUILD" --ak "apt_extra=curl,git,build-essential" --ak "cap_margin_sec=${CAP_MARGIN:-20}")
            if [ -n "${TB_WIRE_MODEL:-}" ]; then AG+=(--ak "wire_model=$TB_WIRE_MODEL"); fi
            if [ -n "${TB_EFFORT:-}" ]; then AG+=(--ak "reasoning_effort=$TB_EFFORT"); fi
            case ${TB_ATIF:-} in
              ''|1) ;;
              0) AG+=(--ak "atif=false");;
              *) echo "launch.sh: TB_ATIF is 0 or 1, not '$TB_ATIF'" >&2; exit 64;;
            esac
            if [ -n "${TB_ENGINE_ENTRY:-}" ]; then
              HOLDS=(); if [[ ${TB_KEY_ENV:-} =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then HOLDS=(--key-env "$TB_KEY_ENV"); fi
              ENTRY=$(PYTHONDONTWRITEBYTECODE=1 python3 "$HERE/tongs_command.py" --check "$TB_ENGINE_ENTRY" --tongs "$BIN/$BUILD/tongs-linux-x86_64" ${HOLDS[@]+"${HOLDS[@]}"}) || { echo "launch.sh: TB_ENGINE_ENTRY is refused; nothing is started" >&2; exit 65; }
              AG+=(--ak "engine_entry=$ENTRY")
            fi;;
  pi)       AG=(-a tb_arms:PiArm -m "$MODEL" --ak "version=${TB_PI_VERSION:-1.9.1}");;
  opencode) AG=(-a tb_arms:OpenCodeArm -m "$MODEL" --ak "version=${TB_OPENCODE_VERSION:-1.19.6}");;
  *) echo "unknown arm $ARM"; exit 64;;
esac
if [ "$ARM" != tongs ] && [ -n "${TB_EFFORT:-}${TB_ATIF:-}${TB_ENGINE_ENTRY:-}" ]; then echo "launch.sh: TB_EFFORT, TB_ATIF and TB_ENGINE_ENTRY reach the tongs arm only; $ARM runs without them" >&2; fi
if [[ $TASKS == @* ]]; then
  LIST=${TASKS#@}; LF=${LIST%%:*}; LK=${LIST#*:}
  if [[ $LIST != *:* ]] || [ -z "$LF" ] || [ -z "$LK" ]; then echo "launch.sh: a task list from a file is @FILE:KEY, not '$TASKS'" >&2; exit 64; fi
  if [[ $LF != /* ]]; then LF=$HERE/$LF; fi
  TASKS=$(python3 -c 'import json,sys
try: v=json.load(open(sys.argv[1])).get(sys.argv[2])
except Exception as exc: sys.exit(f"launch.sh: {exc}")
if not isinstance(v,list) or not v or not all(isinstance(n,str) and n and not n.startswith("-") and not any(c.isspace() for c in n) for n in v): sys.exit(1)
print(" ".join(v))' "$LF" "$LK") || { echo "launch.sh: no list of task names under '$LK' in $LF; refusing" >&2; exit 66; }
fi
# WHY: a name is passed to harbor as written; `x*` must not become the files of this directory
set -f; INC=(); for t in $TASKS; do INC+=(-i "$t"); done; set +f
if [ ${#INC[@]} -eq 0 ]; then echo "launch.sh: the task list is empty; refusing (harbor would run every task of the dataset)" >&2; exit 64; fi
NCARGS=(); if [ -n "${NCA:-}" ]; then NCARGS=(--n-concurrent-agents "$NCA"); fi
if [ -n "${TB_BUILD_MULT:-}" ]; then NCARGS+=(--environment-build-timeout-multiplier "$TB_BUILD_MULT"); fi
case ${TB_OVERLAY:-} in
  ''|1) OVERLAY=(--extra-docker-compose "$HERE/overlay-integrity.yaml");;
  0) OVERLAY=(); echo "launch.sh: TB_OVERLAY=0: the task containers run without overlay-integrity.yaml (the benchmark's sites resolve)" >&2;;
  *) echo "launch.sh: TB_OVERLAY is 0 or 1, not '$TB_OVERLAY'" >&2; exit 64;;
esac
UNSET=()
if [ -n "${TB_KEY_ENV:-}" ]; then
  if ! [[ $TB_KEY_ENV =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then echo "launch.sh: TB_KEY_ENV must be the NAME of a variable, not its value" >&2; exit 64; fi
  if [ "$TB_KEY_ENV" = LOCAL_KEY ]; then echo "launch.sh: TB_KEY_ENV may not be LOCAL_KEY, the placeholder the containers are given" >&2; exit 64; fi
  UNSET=(-u "$TB_KEY_ENV")
fi
CMD=(env ${UNSET[@]+"${UNSET[@]}"} "HOME=$ROOT/home" HARBOR_TELEMETRY=0 LOCAL_KEY=sk-local "PYTHONPATH=$HERE"
     "$HARBOR" run -p "$DS" -k "${TB_ATTEMPTS:-1}" -n "$NC" --max-retries 0 --timeout-multiplier 1.0 --agent-setup-timeout-multiplier "${TB_SETUP_MULT:-2}" -y
     --api-key-name LOCAL_KEY --api-format openai_chat_completions
     ${OVERLAY[@]+"${OVERLAY[@]}"}
     ${NCARGS[@]+"${NCARGS[@]}"}
     --jobs-dir "$J" --job-name "$BATCH-$ARM" --base-url "http://host.docker.internal:${PORT[$ARM]}/v1"
     "${AG[@]}" "${INC[@]}" "$@")
# WHY: harbor imports the adapter from this directory; no __pycache__ in the source tree, and the recorded command stays the same
export PYTHONDONTWRITEBYTECODE=1
echo "${CMD[*]}" > "$J/$ARM.cmd"
# shellcheck disable=SC2016 # the inner shell expands these, not this one
setsid nohup bash -c 'log=$1 rc=$2; shift 2; "$@" > "$log" 2>&1 < /dev/null; echo $? > "$rc"' _ "$J/$ARM.log" "$J/$ARM.rc" "${CMD[@]}" > /dev/null 2>&1 < /dev/null &
echo $! > "$J/$ARM.pid"; echo "launched $ARM pid=$(cat "$J/$ARM.pid") cmd in $J/$ARM.cmd"
