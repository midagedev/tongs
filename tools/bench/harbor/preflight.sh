#!/bin/bash
# preflight.sh BUILD : what a batch needs, checked before anything is started. It changes nothing and starts no job, proxy or server:
#   it pulls nothing and writes no file but, with TB_ENGINE_ENTRY, one config file in a temporary folder it removes. What it runs: `harbor --version` (with the HOME and HARBOR_TELEMETRY=0 launch.sh gives a
#   job), `tongs --version`, `docker info`, `containerd config dump`, `df`, `objdump` or `readelf`, two GETs to the model server and, where present, two
#   `nvidia-smi` queries. Each check prints one line, `ok NAME: ...` or `FAIL NAME: ...`; every check runs, and the exit is 1 when any failed
#   (64 for a usage error). The port check binds each proxy port for an instant and lets it go, so run it before `proxies.sh start`.
#   BUILD names the tongs build, as in launch.sh.
# Checks: bash, tools, harbor, docker, platform, disk, disk-containerd, dataset, tongs, glibc, engine-entry, server, ports. Then, when `nvidia-smi` is on this host, the card's
#   memory and processes are printed for a person to read: nothing is judged from them.
# Environment (README.md has the table; the first four are launch.sh's and proxies.sh's):
#   TB_ROOT TB_BIND UPSTREAM         required
#   TB_DATASET TB_HARBOR TB_BIN TB_PYTHON TB_PORT_TONGS TB_PORT_PI TB_PORT_OPENCODE   as in launch.sh and proxies.sh
#   TB_MIN_FREE_GB   required: free space, in GiB, that Docker's root dir must have, and containerd's root too when the containerd
#                    snapshotter is the storage driver. No default: nothing here measured what a batch takes
#   TB_CONTAINERD_ROOT  containerd's root, when it cannot be read from `containerd config dump` or /etc/containerd/config.toml
#   TB_HARBOR_VERSION  the version `harbor --version` must print, default 0.28.0 (the one tongs_harbor.py was written for)
#   TB_PLATFORM      the Docker server's platform, default linux/amd64 (the platform the task images were pulled as)
#   TB_MAX_GLIBC     the newest glibc version the tongs binary's symbols may ask for, default 2.28: the floor of the released Linux
#                    binaries (docs/install.md; tools/release/package.sh refuses above it). The host's glibc says nothing of a task image's
#   TB_KEY_ENV       the NAME of the variable holding a hosted endpoint's key. When set, the server check is GET UPSTREAM/models
#                    with that key, which must list the model (TB_WIRE_MODEL, or TB_MODEL after its first slash), and no GPU is printed
#   TB_ENGINE_ENTRY  the tongs arm's engine entry, as in launch.sh. When set, tongs_command.py reads it and the build's own
#                    `tongs config` reads the config file a trial would be given; a binary that cannot run here fails the
#                    check, where launch.sh only says so. Unset, the check says so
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

# One volume's free space against the threshold: $1 the check's name, $2 the path, $3 what the path is.
free_at() {
  local kb
  if [ ! -d "$2" ]; then fail "$1" "$3, $2, is not a directory on this host (a remote Docker server?)"; return; fi
  kb=$(df -Pk "$2" 2> /dev/null | awk 'NR==2 {print $4}')
  if ! [[ $kb =~ ^[0-9]+$ ]]; then fail "$1" "df gave no free space for $2 ($3)"
  elif [ $((kb / 1048576)) -ge "$TB_MIN_FREE_GB" ]; then ok "$1" "$((kb / 1048576)) GiB free at $2 ($3), $TB_MIN_FREE_GB asked"
  else fail "$1" "$((kb / 1048576)) GiB free at $2 ($3), below the $TB_MIN_FREE_GB asked (TB_MIN_FREE_GB)"; fi
}
# WHY: with the containerd snapshotter the images and the containers' write layers are in containerd's root, not in Docker's
if [ -z "${TB_MIN_FREE_GB:-}" ]; then
  fail disk "TB_MIN_FREE_GB is not set: give the free space, in GiB, each volume Docker fills must have"
elif ! [[ $TB_MIN_FREE_GB =~ ^[0-9]+$ ]]; then
  fail disk "TB_MIN_FREE_GB='$TB_MIN_FREE_GB' is not a whole number of GiB"
elif [ -z "$DOCKER_ROOT" ]; then
  fail disk "not read: the Docker data root is unknown"
else
  free_at disk "$DOCKER_ROOT" "Docker's root dir"
  if ! DS_JSON=$(limited docker info --format '{{.Driver}} {{json .DriverStatus}} {{json .Containerd}}' 2>&1); then
    fail disk-containerd "not read: docker info gave no storage driver, so whether containerd's root fills is unknown: $(echo "$DS_JSON" | tail -n 1)"
  elif [[ $DS_JSON != *io.containerd.snapshotter* ]]; then
    ok disk-containerd "not checked: storage driver ${DS_JSON%% *}, no containerd snapshotter, so images and layers are under Docker's root dir"
  else
    CROOT=""; CFROM=""
    if [ -n "${TB_CONTAINERD_ROOT:-}" ]; then CROOT=$TB_CONTAINERD_ROOT; CFROM="TB_CONTAINERD_ROOT"
    elif [[ $DS_JSON == *'/docker/containerd/'* ]]; then CROOT=$DOCKER_ROOT/containerd/daemon; CFROM="dockerd's own containerd, under Docker's root dir"
    else
      if command -v containerd > /dev/null 2>&1; then
        CROOT=$(limited containerd config dump 2> /dev/null | sed -n 's/^root *= *"\(.*\)" *$/\1/p' | head -n 1); CFROM="containerd config dump"
      fi
      if [ -z "$CROOT" ] && [ -r /etc/containerd/config.toml ]; then
        CROOT=$(sed -n 's/^root *= *"\(.*\)" *$/\1/p' /etc/containerd/config.toml | head -n 1); CFROM="/etc/containerd/config.toml"
      fi
      if [ -z "$CROOT" ] && [ -d /var/lib/containerd ]; then CROOT=/var/lib/containerd; CFROM="containerd's default, no root read from its config"; fi
    fi
    if [ -z "$CROOT" ]; then
      fail disk-containerd "the containerd snapshotter is in use and containerd's root cannot be determined (no config dump, no root in /etc/containerd/config.toml, no /var/lib/containerd): set TB_CONTAINERD_ROOT"
    else
      free_at disk-containerd "$CROOT" "containerd's root, where the snapshotter keeps images and layers; from $CFROM"
    fi
  fi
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

if [ -z "${TB_ENGINE_ENTRY:-}" ]; then
  ok engine-entry "none (TB_ENGINE_ENTRY is unset): tongs is started with --endpoint, --model and --key-env and learns what the engine takes from the server alone"
elif ! command -v python3 > /dev/null 2>&1; then
  fail engine-entry "not read: no python3"
else
  HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
  HOLDS=(); if [[ ${TB_KEY_ENV:-} =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then HOLDS=(--key-env "$TB_KEY_ENV"); fi
  if EE=$(PYTHONDONTWRITEBYTECODE=1 limited python3 "$HERE/tongs_command.py" --check "$TB_ENGINE_ENTRY" --tongs "$TONGS" ${HOLDS[@]+"${HOLDS[@]}"} 2>&1); then
    # WHY: launch.sh goes on past an entry tongs could not read here; this check is where that is a failure
    case $EE in
      *engine_entry_unchecked*) fail engine-entry "$(echo "$EE" | head -n 1)";;
      *) ok engine-entry "$EE (read by $TONGS config)";;
    esac
  else fail engine-entry "$(echo "$EE" | tail -n 1)"; fi
fi

if [ -z "$UP" ]; then
  fail server "UPSTREAM is not set"
elif ! command -v python3 > /dev/null 2>&1; then
  fail server "not asked: no python3"
elif [ -n "${TB_KEY_ENV:-}" ]; then
  WANT_MODEL=${TB_WIRE_MODEL:-}; if [ -z "$WANT_MODEL" ]; then M=${TB_MODEL:-local/qwen4}; WANT_MODEL=${M#*/}; fi
  if ! [[ $TB_KEY_ENV =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then
    fail server "TB_KEY_ENV must be the NAME of a variable, not its value"
  elif [ -z "${!TB_KEY_ENV:-}" ]; then
    fail server "TB_KEY_ENV names $TB_KEY_ENV, which is unset or empty here"
  elif SV=$(python3 - "$UP" "$TB_KEY_ENV" "$WANT_MODEL" << 'PY'
import json, os, sys, urllib.error, urllib.request
up, name, want = sys.argv[1].rstrip("/"), sys.argv[2], sys.argv[3]
key = os.environ[name]
class NoRedirect(urllib.request.HTTPRedirectHandler):
    # WHY: urllib sends the Authorization header on to wherever a redirect points, another host included
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None
try:
    req = urllib.request.Request(up + "/models", headers={"Authorization": "Bearer " + key, "User-Agent": "tongs-bench-preflight"})
    with urllib.request.build_opener(NoRedirect).open(req, timeout=30) as r:
        ids = [m.get("id") for m in json.load(r).get("data", []) if isinstance(m, dict)]
except urllib.error.HTTPError as exc:
    if 300 <= exc.code < 400:
        to = (exc.headers.get("Location") or "nowhere named").split("?")[0][:200]
        print(f"GET {up}/models answered {exc.code}, a redirect to {to}; not followed: the key of {name} goes to UPSTREAM only".replace(key, "[key]"))
    else:
        print(f"GET {up}/models with the key of {name} failed: {exc}".replace(key, "[key]"))
    sys.exit(1)
except Exception as exc:
    print(f"GET {up}/models with the key of {name} failed: {exc}".replace(key, "[key]"))
    sys.exit(1)
if want not in ids:
    print(f"GET {up}/models lists {len(ids)} models and {want} is not one (TB_WIRE_MODEL, or TB_MODEL after its first slash)")
    sys.exit(1)
print(f"{up}/models lists {want} ({len(ids)} models; the key is read from {name})")
PY
  ); then ok server "$SV"; else fail server "$SV"; fi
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

if [ -n "${TB_KEY_ENV:-}" ]; then
  echo "gpu: not printed: TB_KEY_ENV is set, so the upstream is a hosted endpoint and no card of this host serves the batch"
elif command -v nvidia-smi > /dev/null 2>&1; then
  echo "gpu: the card on this host, as nvidia-smi reports it (not judged; the model server may be on another host):"
  limited nvidia-smi --query-gpu=index,name,memory.used,memory.total --format=csv 2>&1 | sed 's/^/gpu:   /'
  limited nvidia-smi --query-compute-apps=pid,process_name,used_memory --format=csv 2>&1 | sed 's/^/gpu:   /'
else
  echo "gpu: no nvidia-smi on this host; nothing printed"
fi

if [ "$FAILED" -ne 0 ]; then echo "preflight: FAILED; see the FAIL lines above"; exit 1; fi
echo "preflight: ok"
