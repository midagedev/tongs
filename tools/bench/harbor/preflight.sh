#!/bin/bash
# preflight.sh BUILD : what a batch needs, checked before anything is started. It changes nothing and starts no job, proxy or server:
#   it pulls nothing and writes no file. What it runs: `harbor --version` (with the HOME and HARBOR_TELEMETRY=0 launch.sh gives a
#   job), `tongs --version`, `docker info`, `df`, `objdump` or `readelf`, two GETs to the model server and, where present, two
#   `nvidia-smi` queries. Each check prints one line, `ok NAME: ...` or `FAIL NAME: ...`; every check runs, and the exit is 1 when any failed
#   (64 for a usage error). The port check binds each proxy port for an instant and lets it go, so run it before `proxies.sh start`.
#   BUILD names the tongs build, as in launch.sh.
# Checks: bash, tools, harbor, docker, platform, disk, dataset, tongs, glibc, server, ports. Then, when `nvidia-smi` is on this host, the card's
#   memory and processes are printed for a person to read: nothing is judged from them.
# Environment (README.md has the table; the first four are launch.sh's and proxies.sh's):
#   TB_ROOT TB_BIND UPSTREAM         required
#   TB_DATASET TB_HARBOR TB_BIN TB_PYTHON TB_PORT_TONGS TB_PORT_PI TB_PORT_OPENCODE   as in launch.sh and proxies.sh
#   TB_MIN_FREE_GB   required: free space the Docker data root must have, in GiB. No default: nothing here measured what a batch takes
#   TB_HARBOR_VERSION  the version `harbor --version` must print, default 0.28.0 (the one tongs_harbor.py was written for)
#   TB_PLATFORM      the Docker server's platform, default linux/amd64 (the platform the task images were pulled as)
#   TB_MAX_GLIBC     the newest glibc version the tongs binary's symbols may ask for, default 2.28: the floor of the released Linux
#                    binaries (docs/install.md; tools/release/package.sh refuses above it). The host's glibc says nothing of a task image's
#   TB_ARMS          the arms whose proxy ports are checked, default "tongs pi opencode" (the same name in proxies.sh)
set -u
FAILED=0
ok() { echo "ok $1: $2"; }
fail() { echo "FAIL $1: $2"; FAILED=1; }
# WHY: a check that hangs (a dead docker socket, a silent server) must end; `timeout` is coreutils, checked with the other tools
limited() { if command -v timeout > /dev/null 2>&1; then timeout 20 "$@"; else "$@"; fi; }

if [ $# -ne 1 ] || [ -z "$1" ]; then echo "usage: preflight.sh BUILD" >&2; exit 64; fi
BUILD=$1
ROOT=${TB_ROOT:-}; BIND=${TB_BIND:-}; UP=${UPSTREAM:-}
DS=${TB_DATASET:-$ROOT/ds-pinned/terminal-bench-2-1}; HARBOR=${TB_HARBOR:-$ROOT/venv/bin/harbor}; BIN=${TB_BIN:-$ROOT/bin}
PY=${TB_PYTHON:-python3}
WANT_HARBOR=${TB_HARBOR_VERSION:-0.28.0}; WANT_PLATFORM=${TB_PLATFORM:-linux/amd64}

if [ "${BASH_VERSINFO[0]:-0}" -ge 4 ]; then ok bash "$BASH_VERSION"; else fail bash "launch.sh and proxies.sh need bash 4 or newer; this is ${BASH_VERSION:-not bash}"; fi

MISSING=""
TOOLS="setsid nohup ps df awk timeout python3 docker"; if [ "$PY" != python3 ]; then TOOLS="$TOOLS $PY"; fi
for t in $TOOLS; do command -v "$t" > /dev/null 2>&1 || MISSING="$MISSING $t"; done
if [ -z "$MISSING" ]; then ok tools "$TOOLS"; else fail tools "not on PATH:$MISSING"; fi

if [ -z "$ROOT" ]; then fail root "TB_ROOT is not set"; elif [ -d "$ROOT" ]; then ok root "$ROOT"; else fail root "TB_ROOT=$ROOT is not a directory"; fi

if [ ! -x "$HARBOR" ]; then
  fail harbor "no executable at $HARBOR (TB_HARBOR)"
else
  HV=$(limited env "HOME=$ROOT/home" HARBOR_TELEMETRY=0 "$HARBOR" --version 2>&1 | tail -n 1)
  if [ "$HV" = "$WANT_HARBOR" ]; then ok harbor "$HV at $HARBOR"
  else fail harbor "$HARBOR --version says '$HV', not $WANT_HARBOR (TB_HARBOR_VERSION); tongs_harbor.py imports Harbor's internals"; fi
fi

DOCKER_ROOT=""
if ! command -v docker > /dev/null 2>&1; then
  fail docker "docker is not on PATH"; fail platform "not read: no docker"
elif ! DI=$(limited docker info --format '{{.ServerVersion}} {{.OSType}}/{{.Architecture}} {{.DockerRootDir}}' 2>&1); then
  fail docker "docker info failed: $(echo "$DI" | tail -n 1)"; fail platform "not read: docker info failed"
else
  read -r DV DP DOCKER_ROOT <<< "$DI"
  ok docker "server $DV"
  case $DP in */x86_64) DP=${DP%/*}/amd64;; */aarch64) DP=${DP%/*}/arm64;; esac
  if [ "$DP" = "$WANT_PLATFORM" ]; then ok platform "$DP"; else fail platform "the Docker server is $DP, not $WANT_PLATFORM (TB_PLATFORM)"; fi
fi

if [ -z "${TB_MIN_FREE_GB:-}" ]; then
  fail disk "TB_MIN_FREE_GB is not set: give the free space, in GiB, the Docker data root must have"
elif ! [[ $TB_MIN_FREE_GB =~ ^[0-9]+$ ]]; then
  fail disk "TB_MIN_FREE_GB='$TB_MIN_FREE_GB' is not a whole number of GiB"
elif [ -z "$DOCKER_ROOT" ]; then
  fail disk "not read: the Docker data root is unknown"
elif [ ! -d "$DOCKER_ROOT" ]; then
  fail disk "the Docker data root $DOCKER_ROOT is not a directory on this host (a remote Docker server?)"
else
  FREE_KB=$(df -Pk "$DOCKER_ROOT" 2> /dev/null | awk 'NR==2 {print $4}')
  if ! [[ $FREE_KB =~ ^[0-9]+$ ]]; then fail disk "df gave no free space for $DOCKER_ROOT"
  elif [ $((FREE_KB / 1048576)) -ge "$TB_MIN_FREE_GB" ]; then ok disk "$((FREE_KB / 1048576)) GiB free at $DOCKER_ROOT, $TB_MIN_FREE_GB asked"
  else fail disk "$((FREE_KB / 1048576)) GiB free at $DOCKER_ROOT, below the $TB_MIN_FREE_GB asked (TB_MIN_FREE_GB)"; fi
fi

if [ -d "$DS" ]; then ok dataset "$DS"; else fail dataset "no directory $DS (TB_DATASET)"; fi

TONGS=$BIN/$BUILD/tongs-linux-x86_64
if [ ! -x "$TONGS" ]; then
  fail tongs "no executable at $TONGS"
else
  TV=$(limited "$TONGS" --version 2>&1 | tail -n 1)
  case $TV in
    *"$BUILD"*) ok tongs "$TV (runs on this host, as the trajectory export needs)";;
    *) fail tongs "$TONGS --version says '$TV', which does not contain $BUILD";;
  esac
fi

MAX_GLIBC=${TB_MAX_GLIBC:-2.28}
if [ ! -f "$TONGS" ]; then
  fail glibc "not read: no binary at $TONGS"
elif ! [[ $MAX_GLIBC =~ ^[0-9]+(\.[0-9]+)+$ ]]; then
  fail glibc "TB_MAX_GLIBC='$MAX_GLIBC' is not a version"
else
  if command -v objdump > /dev/null 2>&1; then SYMS=$(objdump -T "$TONGS" 2>&1); SYM_RC=$?; SYM_TOOL="objdump -T"
  elif command -v readelf > /dev/null 2>&1; then SYMS=$(readelf --version-info "$TONGS" 2>&1); SYM_RC=$?; SYM_TOOL="readelf --version-info"
  else SYM_TOOL=""; fi
  if [ -z "$SYM_TOOL" ]; then
    fail glibc "not read: neither objdump nor readelf is on PATH, so the glibc the binary needs is unknown"
  elif [ "$SYM_RC" -ne 0 ]; then
    fail glibc "$SYM_TOOL failed on $TONGS: $(echo "$SYMS" | tail -n 1)"
  else
    NEED=$(echo "$SYMS" | grep -o 'GLIBC_[0-9][0-9.]*' | sed 's/^GLIBC_//; s/\.$//' | sort -V | tail -n 1)
    if [ -z "$NEED" ]; then fail glibc "$SYM_TOOL names no GLIBC version in $TONGS (not a glibc binary?)"
    elif [ "$(printf '%s\n%s\n' "$NEED" "$MAX_GLIBC" | sort -V | tail -n 1)" = "$MAX_GLIBC" ]; then ok glibc "the binary needs glibc $NEED, limit $MAX_GLIBC ($SYM_TOOL)"
    else fail glibc "the binary needs glibc $NEED, above $MAX_GLIBC (TB_MAX_GLIBC): a task image with an older glibc cannot start it; build it as the release does (README.md)"; fi
  fi
fi

if [ -z "$UP" ]; then
  fail server "UPSTREAM is not set"
elif ! command -v python3 > /dev/null 2>&1; then
  fail server "not asked: no python3"
else
  if SV=$(python3 - "$UP" << 'PY'
import sys, urllib.request
up, seen = sys.argv[1].rstrip("/"), []
for path in ("/health", "/v1/models"):
    try:
        with urllib.request.urlopen(up + path, timeout=10) as r:
            print(f"ok {path} answered {r.status}")
            sys.exit(0)
    except Exception as exc:
        seen.append(f"{path}: {exc}")
print("; ".join(seen))
sys.exit(1)
PY
  ); then ok server "$UP${SV#ok}"; else fail server "$UP answered neither: $SV"; fi
fi

if [ -z "$BIND" ]; then
  fail ports "TB_BIND is not set"
elif ! command -v python3 > /dev/null 2>&1; then
  fail ports "not tried: no python3"
else
  declare -A PORT=([tongs]=${TB_PORT_TONGS:-18201} [pi]=${TB_PORT_PI:-18202} [opencode]=${TB_PORT_OPENCODE:-18203})
  for a in ${TB_ARMS:-tongs pi opencode}; do
    if [ -z "${PORT[$a]:-}" ]; then fail "port-$a" "unknown arm $a (TB_ARMS)"; continue; fi
    if PV=$(python3 -c 'import socket,sys
s=socket.socket()
try: s.bind((sys.argv[1],int(sys.argv[2])))
except Exception as exc: print(exc); sys.exit(1)
finally: s.close()' "$BIND" "${PORT[$a]}" 2>&1); then ok "port-$a" "$BIND:${PORT[$a]} is free"; else fail "port-$a" "$BIND:${PORT[$a]} cannot be bound: $PV"; fi
  done
fi

if command -v nvidia-smi > /dev/null 2>&1; then
  echo "gpu: the card on this host, as nvidia-smi reports it (not judged; the model server may be on another host):"
  limited nvidia-smi --query-gpu=index,name,memory.used,memory.total --format=csv 2>&1 | sed 's/^/gpu:   /'
  limited nvidia-smi --query-compute-apps=pid,process_name,used_memory --format=csv 2>&1 | sed 's/^/gpu:   /'
else
  echo "gpu: no nvidia-smi on this host; nothing printed"
fi

if [ "$FAILED" -ne 0 ]; then echo "preflight: FAILED; see the FAIL lines above"; exit 1; fi
echo "preflight: ok"
