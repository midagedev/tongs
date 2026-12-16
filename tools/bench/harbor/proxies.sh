#!/bin/bash
# proxies.sh start|stop|status BATCH : one recording proxy (proxy.py) per arm of TB_ARMS, bound to the Docker bridge's gateway address on the host
# (containers reach it as host.docker.internal), forwarding to the model server. Output per arm: $TB_ROOT/proxy/BATCH/<arm>/
# (proxy.jsonl + req/resp bodies, which hold every prompt and answer: never commit them). Pids: .../pids.
# Environment:
#   TB_ROOT    work root, required (the same as launch.sh)
#   TB_BIND    the address the proxies listen on, required for start: the gateway of the bridge the task containers use
#              (`docker network inspect bridge` names it)
#   UPSTREAM   the model server, required for start: http://host:port
#   TB_PYTHON  the python that runs proxy.py (standard library only), default python3
#   TB_PORT_TONGS TB_PORT_PI TB_PORT_OPENCODE   default 18201 18202 18203 (the same names in launch.sh)
#   TB_KEY_ENV the NAME of the environment variable that holds the upstream's key (a hosted endpoint). The proxy reads it on the
#              host and puts it in place of the placeholder key the containers send; its value is never an argument and never
#              recorded. Default: unset, the proxy sends no key (--no-key)
#   TB_WIRE_MODEL TB_MODEL  with TB_KEY_ENV only: the proxies answer 400 to a chat request whose model is not TB_WIRE_MODEL (when
#              unset, the part of TB_MODEL, default local/qwen4, after its first slash): the id preflight.sh looks for and the
#              tongs arm sends. Without TB_KEY_ENV no model is pinned and neither variable is read here
#   TB_MERGE_BODY  a JSON object, or @FILE, the proxy merges into every chat request (a provider pin, a reasoning setting).
#              Default: unset, requests go on as sent
#   TB_ARMS    the arms start makes a proxy for, default "tongs pi opencode"; stop and status go by what start recorded
set -u
if [ "${BASH_VERSINFO[0]:-0}" -lt 4 ]; then echo "proxies.sh: needs bash 4 or newer (associative arrays); this is ${BASH_VERSION:-not bash}" >&2; exit 64; fi
if [ $# -lt 2 ]; then echo "usage: proxies.sh start|stop|status BATCH" >&2; exit 64; fi
ROOT=${TB_ROOT:?set TB_ROOT to the work root}; BATCH=$2
HERE=$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)
declare -A PORT=([tongs]=${TB_PORT_TONGS:-18201} [pi]=${TB_PORT_PI:-18202} [opencode]=${TB_PORT_OPENCODE:-18203})
D=$ROOT/proxy/$BATCH; mkdir -p "$D" "$ROOT/home"
# True when pid $2 is alive and is the proxy this script started for arm $1 of this batch.
ours() { ps -o args= -p "$2" 2>/dev/null | grep -qF -- "proxy.py --bind" && ps -o args= -p "$2" 2>/dev/null | grep -qF -- "--out $D/$1 --upstream"; }
case $1 in
 start)
  ARMS=${TB_ARMS:-tongs pi opencode}
  for a in $ARMS; do if [ -z "${PORT[$a]:-}" ]; then echo "proxies.sh: unknown arm '$a' in TB_ARMS (tongs, pi, opencode)" >&2; exit 64; fi; done
  if [ -e "$D/pids" ]; then
    while read -r a _ pid; do
      if ours "$a" "$pid"; then echo "proxies.sh: $a of $BATCH is already running as pid $pid; stop it first" >&2; exit 73; fi
    done < "$D/pids"
    mv "$D/pids" "$D/pids.stale.$(date +%s)"
  fi
  BIND=${TB_BIND:?set TB_BIND to the docker bridge gateway address}; UP=${UPSTREAM:?set UPSTREAM to the model server, http://host:port}
  KEYARGS=(--no-key)
  if [ -n "${TB_KEY_ENV:-}" ]; then
    if ! [[ $TB_KEY_ENV =~ ^[A-Za-z_][A-Za-z0-9_]*$ ]]; then echo "proxies.sh: TB_KEY_ENV must be the NAME of a variable, not its value" >&2; exit 64; fi
    if [ -z "${!TB_KEY_ENV:-}" ]; then echo "proxies.sh: TB_KEY_ENV names $TB_KEY_ENV, which is unset or empty here" >&2; exit 64; fi
    PIN=${TB_WIRE_MODEL:-}; if [ -z "$PIN" ]; then M=${TB_MODEL:-local/qwen4}; PIN=${M#*/}; fi
    KEYARGS=(--key-env "$TB_KEY_ENV" --pin-model "$PIN")
  fi
  MERGEARGS=(); if [ -n "${TB_MERGE_BODY:-}" ]; then MERGEARGS=(--merge-body "$TB_MERGE_BODY"); fi
  for a in $ARMS; do
    mkdir -p "$D/$a"
    HOME=$ROOT/home setsid nohup "${TB_PYTHON:-python3}" "$HERE/proxy.py" --bind "$BIND" --port "${PORT[$a]}" --out "$D/$a" --upstream "$UP" "${KEYARGS[@]}" ${MERGEARGS[@]+"${MERGEARGS[@]}"} > "$D/$a/proxy.log" 2>&1 < /dev/null &
    echo "$a ${PORT[$a]} $!" >> "$D/pids"
  done; sleep 1; cat "$D/pids"
  while read -r a _ pid; do if ! ours "$a" "$pid"; then echo "proxies.sh: the proxy of $a did not stay up: $(tail -n 1 "$D/$a/proxy.log" 2>/dev/null)" >&2; fi; done < "$D/pids";;
 stop)
  if [ ! -e "$D/pids" ]; then echo "proxies.sh: no pids file for $BATCH; nothing to stop" >&2; exit 66; fi
  while read -r a _ pid; do
    if ours "$a" "$pid"; then kill -TERM "$pid" 2>/dev/null && echo "stopped $a $pid"; else echo "not signalled: $a pid=$pid is not this batch's proxy (gone, or the pid belongs to another process)"; fi
  done < "$D/pids"; : > "$D/pids.stopped"; mv "$D/pids" "$D/pids.stopped.$(date +%s)";;
 status)
  if [ ! -e "$D/pids" ]; then echo "proxies.sh: no pids file for $BATCH" >&2; exit 66; fi
  while read -r a port pid; do if ours "$a" "$pid"; then echo "$a $port pid=$pid alive rows=$(wc -l < "$D/$a/proxy.jsonl" 2>/dev/null)"; else echo "$a $port pid=$pid DEAD"; fi; done < "$D/pids";;
 *) echo "usage: proxies.sh start|stop|status BATCH" >&2; exit 64;;
esac
