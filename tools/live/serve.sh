#!/usr/bin/env bash
# Start, stop and watch one local inference server for the live lane (design §15.4): bloomery or llama-server, bound to
# loopback, one slot, with a pid file and a log in a state directory. Generic: binaries, model, ports and state come from
# the environment. Usage and exit codes: tools/live/README.md. Needs curl; bash 3.2 is enough (macOS's own).
set -euo pipefail
umask 077
export LC_ALL=C

readonly PROG=tongs-live-serve
# Exit codes (README). Each failure prints one line `PROG: NAME: message` on stderr.
readonly EX_USAGE=64 EX_NOBIN=65 EX_NOMODEL=66 EX_RUNNING=67 EX_PORT=68 EX_STARTFAIL=69 EX_NOTRUNNING=70
readonly EX_WAIT=71 EX_STOP=72 EX_STATE=73 EX_NOTOOL=74

readonly HOST=${TONGS_LIVE_HOST:-127.0.0.1}
readonly BLOOMERY_PORT=${TONGS_LIVE_BLOOMERY_PORT:-18431} LLAMA_PORT=${TONGS_LIVE_LLAMA_PORT:-18432}
readonly CTX=${TONGS_LIVE_CTX:-16384} WAIT_S=${TONGS_LIVE_WAIT_S:-600} STOP_S=${TONGS_LIVE_STOP_S:-60}
readonly STATE=${TONGS_LIVE_HOME:-${XDG_STATE_HOME:-${HOME:-}/.local/state}/tongs-live}
readonly POLL_S=1 GRACE_S=2 LOG_LINES=8

die() { # die CODE NAME MESSAGE
  printf '%s: %s: %s\n' "$PROG" "$2" "$3" >&2
  exit "$1"
}

usage() {
  cat <<'EOF'
usage: serve.sh bloomery|llama start|stop|status|wait [-- SERVER-ARGS]
  start    launch the server in the background (pid and log in the state dir); SERVER-ARGS are added to its command line
  wait     poll GET /health until the server answers 200 (it exits 69 at once if the server died, 71 on timeout)
  status   one line: running with the pid and /health's status code, or stopped (exit 70)
  stop     SIGTERM the recorded pid and wait for it to exit; a server that is not running is already stopped
environment: TONGS_LIVE_BLOOMERY_BIN, TONGS_LIVE_LLAMA_BIN, TONGS_LIVE_MODEL (a model file), TONGS_LIVE_HOST,
  TONGS_LIVE_BLOOMERY_PORT, TONGS_LIVE_LLAMA_PORT, TONGS_LIVE_CTX, TONGS_LIVE_WAIT_S, TONGS_LIVE_STOP_S, TONGS_LIVE_HOME
EOF
}

usage_die() {
  usage >&2
  die "$EX_USAGE" usage "$1"
}

[[ $# -ge 2 ]] || usage_die "a server and a command are required"
readonly SERVER=$1 COMMAND=$2
shift 2
case $SERVER in
  bloomery) BIN=${TONGS_LIVE_BLOOMERY_BIN:-} PORT=$BLOOMERY_PORT ;;
  llama) BIN=${TONGS_LIVE_LLAMA_BIN:-} PORT=$LLAMA_PORT ;;
  *) usage_die "unknown server '$SERVER'" ;;
esac
readonly BIN PORT
readonly PID_FILE=$STATE/$SERVER.pid LOG=$STATE/$SERVER.log CACHE_DIR=$STATE/cache-files
readonly BASE_URL=http://$HOST:$PORT

if [[ $COMMAND == start ]]; then
  [[ ${1:-} != -- ]] || shift
elif [[ $# -gt 0 ]]; then
  usage_die "'$COMMAND' takes no further arguments"
fi

need_curl() {
  command -v curl >/dev/null || die "$EX_NOTOOL" no-curl "curl is not on PATH"
}

# The pid this server's file records, when that process is alive and runs the binary (so a reused pid is never signalled).
# Prints nothing for no file or a dead pid (and removes a stale file); fails for a live pid that is another program.
recorded_pid() {
  local pid command_line
  [[ -f $PID_FILE ]] || return 0
  pid=$(<"$PID_FILE")
  [[ $pid =~ ^[0-9]+$ ]] || die "$EX_STATE" bad-pid-file "$PID_FILE does not hold a pid"
  if ! kill -0 "$pid" 2>/dev/null; then
    rm -f "$PID_FILE"
    return 0
  fi
  # An empty path would match every command line, so a live pid cannot be checked without it.
  [[ -n $BIN ]] ||
    die "$EX_NOBIN" no-binary "pid $pid is alive in $PID_FILE but TONGS_LIVE_$(printf '%s' "$SERVER" | tr '[:lower:]' '[:upper:]')_BIN is unset, so it cannot be told from a reused pid: set it, nothing was signalled"
  command_line=$(ps -ww -p "$pid" -o args= 2>/dev/null || true)
  [[ $command_line == *"$BIN"* ]] ||
    die "$EX_STATE" pid-not-ours "pid $pid in $PID_FILE does not run $BIN: remove the file by hand, nothing was signalled"
  printf '%s\n' "$pid"
}

health_code() { # the HTTP status of /health, 000 when nothing answers
  curl -s -o /dev/null -m 5 -w '%{http_code}' "$BASE_URL/health" 2>/dev/null || true
}

tail_log() {
  [[ -s $LOG ]] && { printf -- '--- last lines of %s\n' "$LOG" >&2; tail -n "$LOG_LINES" "$LOG" >&2; }
  return 0
}

port_busy() { # something already accepts connections on the port
  (exec 3<>"/dev/tcp/$HOST/$PORT") 2>/dev/null
}

cmd_start() {
  local pid model=${TONGS_LIVE_MODEL:-}
  [[ -n $BIN && -x $BIN && ! -d $BIN ]] ||
    die "$EX_NOBIN" no-binary "set TONGS_LIVE_$(printf '%s' "$SERVER" | tr '[:lower:]' '[:upper:]')_BIN to an executable file"
  [[ -n $model && -f $model ]] || die "$EX_NOMODEL" no-model "set TONGS_LIVE_MODEL to a model file (the first shard of a split set)"
  mkdir -p "$STATE" "$CACHE_DIR" || die "$EX_STATE" no-state-dir "cannot create $STATE"
  pid=$(recorded_pid)
  [[ -z $pid ]] || die "$EX_RUNNING" already-running "$SERVER runs as pid $pid (stop it first)"
  if port_busy; then die "$EX_PORT" port-busy "$HOST:$PORT already accepts connections and it is not this server"; fi
  need_curl

  local -a args
  case $SERVER in
    # One slot of CTX positions; the cache routes' files go to the state dir.
    bloomery) args=(-m "$model" --host "$HOST" --port "$PORT" --ctx-size "$CTX" --parallel 1 --slot-save-path "$CACHE_DIR") ;;
    llama) args=(-m "$model" --host "$HOST" --port "$PORT" -c "$CTX" -np 1 --no-webui) ;;
  esac
  args+=("$@")

  : >"$LOG"
  nohup "$BIN" "${args[@]}" >"$LOG" 2>&1 </dev/null &
  pid=$!
  printf '%s\n' "$pid" >"$PID_FILE"
  sleep "$GRACE_S"
  if ! kill -0 "$pid" 2>/dev/null; then
    rm -f "$PID_FILE"
    tail_log
    die "$EX_STARTFAIL" start-failed "$SERVER exited within ${GRACE_S}s of its start"
  fi
  printf '%s: started pid %s on %s, log %s\n' "$SERVER" "$pid" "$BASE_URL" "$LOG"
}

cmd_wait() {
  local pid code=000
  need_curl
  pid=$(recorded_pid)
  [[ -n $pid ]] || die "$EX_NOTRUNNING" not-running "$SERVER is not running"
  SECONDS=0
  while ((SECONDS < WAIT_S)); do
    kill -0 "$pid" 2>/dev/null || {
      rm -f "$PID_FILE"
      tail_log
      die "$EX_STARTFAIL" start-failed "$SERVER (pid $pid) exited before it was ready"
    }
    code=$(health_code)
    if [[ $code == 200 ]]; then
      printf '%s: ready after %ss\n' "$SERVER" "$SECONDS"
      return 0
    fi
    sleep "$POLL_S"
  done
  tail_log
  die "$EX_WAIT" wait-timeout "$SERVER (pid $pid) was not ready in ${WAIT_S}s (last /health status $code); it is still running"
}

cmd_status() {
  local pid
  pid=$(recorded_pid)
  [[ -n $pid ]] || {
    printf '%s: stopped\n' "$SERVER"
    exit "$EX_NOTRUNNING"
  }
  need_curl
  printf '%s: running pid %s on %s, /health %s\n' "$SERVER" "$pid" "$BASE_URL" "$(health_code)"
}

cmd_stop() {
  local pid
  pid=$(recorded_pid)
  [[ -n $pid ]] || {
    printf '%s: already stopped\n' "$SERVER"
    return 0
  }
  kill -TERM "$pid"
  SECONDS=0
  while kill -0 "$pid" 2>/dev/null; do
    ((SECONDS < STOP_S)) || die "$EX_STOP" stop-timeout "pid $pid did not exit in ${STOP_S}s after SIGTERM; it is still running"
    sleep "$POLL_S"
  done
  rm -f "$PID_FILE"
  printf '%s: stopped (pid %s)\n' "$SERVER" "$pid"
}

case $COMMAND in
  start) cmd_start "$@" ;;
  wait) cmd_wait ;;
  status) cmd_status ;;
  stop) cmd_stop ;;
  *) usage_die "unknown command '$COMMAND'" ;;
esac
