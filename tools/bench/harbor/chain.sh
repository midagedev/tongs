#!/bin/bash
# chain.sh ARM BUILD [NAME] : the sealed20 tasks for one arm, as two Harbor jobs. Job 1 = the first 16 of sealed20.json, job 2 = the last 4,
#   started by a detached watcher that waits for job 1's .rc FILE (no pgrep). NAME defaults to sealed20.
#   job 1: jobs/NAME-BUILD/NAME-BUILD-ARM ; job 2: jobs/NAMEb-BUILD/NAMEb-BUILD-ARM ; both use the proxy batch NAME-BUILD (the ports are the same).
#   Harbor runs a job's tasks in alphabetical order (observed 2026-12-13, Harbor 0.28.0), so each job's order is alphabetical; the split into
#   two jobs is what puts the 4 long-cap tasks last. Watcher pid: jobs/NAMEb-BUILD/ARM.watcher.pid
#   Refuses when no task names can be read. Job 2 is not scheduled when job 1 does not start; when job 2 does not start, its .rc holds launch.sh's exit.
#   Environment: launch.sh's (TB_ROOT required). Each job runs with -n 2 and NCA=1, as on 2026-12-13.
set -u
if [ $# -lt 2 ]; then echo "usage: chain.sh ARM BUILD [NAME]" >&2; exit 64; fi
ARM=$1 BUILD=$2 NAME=${3:-sealed20}; ROOT=${TB_ROOT:?set TB_ROOT to the work root}
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
B1=$NAME-$BUILD; B2=${NAME}b-$BUILD
T1=$(python3 -c "import json,sys;print(' '.join(json.load(open(sys.argv[1]))['sealed20'][:16]))" "$HERE/sealed20.json")
T2=$(python3 -c "import json,sys;print(' '.join(json.load(open(sys.argv[1]))['sealed20'][16:]))" "$HERE/sealed20.json")
if [ -z "$T1" ] || [ -z "$T2" ]; then echo "chain.sh: no task names read from $HERE/sealed20.json; refusing" >&2; exit 66; fi
NCA=1 bash "$HERE/launch.sh" "$B1" "$ARM" 2 "$T1" "$BUILD" || { rc=$?; echo "chain.sh: job 1 did not start (launch.sh exit $rc); job 2 not scheduled" >&2; exit "$rc"; }
mkdir -p "$ROOT/jobs/$B2"
# shellcheck disable=SC2016 # the inner shell expands these, not this one
setsid nohup bash -c 'while [ ! -e "$1" ]; do sleep 15; done; NCA=1 bash "$2" "$3" "$4" 2 "$5" "$6" || echo $? > "$7"' _ \
  "$ROOT/jobs/$B1/$ARM.rc" "$HERE/launch.sh" "$B2" "$ARM" "$T2" "$BUILD" "$ROOT/jobs/$B2/$ARM.rc" > "$ROOT/jobs/$B2/$ARM.watcher.log" 2>&1 < /dev/null &
echo $! > "$ROOT/jobs/$B2/$ARM.watcher.pid"
echo "watcher $ARM pid=$(cat "$ROOT/jobs/$B2/$ARM.watcher.pid")"
