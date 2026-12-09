#!/usr/bin/env bash
# Self-test of tools/live against a fake server (python3): serve.sh's exit codes and its refusal to signal a pid that is
# not its server, capture.sh's series (each request extends the last one and its answer as sent), scrub, refusals and
# step list, and shapes.sh's tables. No model, no GPU, no network beyond loopback. Prints one line a check and exits 1
# if any failed. TONGS_LIVE_SELFTEST_TOOLS points it at another copy of the scripts (the mutants of the FAIL-first runs).
# shellcheck disable=SC2016 # the awk programs in single quotes use awk's own $1, $4 and $5
set -euo pipefail
export LC_ALL=C

TOOLS=${TONGS_LIVE_SELFTEST_TOOLS:-$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd -P)}
readonly TOOLS
readonly PORT=${TONGS_LIVE_SELFTEST_PORT:-18451}
TMP=$(mktemp -d)
readonly TMP
PASS=0 FAIL=0
BYSTANDER=''

cleanup() {
  local pid_file
  [[ -z $BYSTANDER ]] || kill "$BYSTANDER" 2>/dev/null || true
  # By the pid files, not through serve.sh: a broken serve.sh must not leave a server behind.
  for pid_file in "$TMP"/state/*.pid; do
    [[ ! -f $pid_file ]] || kill "$(cat "$pid_file")" 2>/dev/null || true
  done
  rm -rf "$TMP"
}
trap cleanup EXIT

# --- the fake server: the shapes of both real servers in one file, a prefix model of one unit per message ------------
write_fake() {
  cat >"$1" <<'PY'
#!/usr/bin/env python3
import json, os, sys, time
from http.server import BaseHTTPRequestHandler, HTTPServer

argv = sys.argv[1:]
def arg(name, default=""):
    return argv[argv.index(name) + 1] if name in argv else default

PORT, MODEL, T0 = int(arg("--port", "0")), arg("-m"), time.time()
READY_AFTER = float(os.environ.get("FAKE_READY_AFTER_S", "0"))
BLOOMERY = os.environ.get("FAKE_FLAVOUR") == "bloomery"
held = []  # the units of the last prompt and of its answer

def tokens(units):
    return sum(max(1, len(u) // 4) for u in units)

class Handler(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, code, body):
        data = json.dumps(body).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        if self.path == "/health":
            if time.time() - T0 < READY_AFTER:
                return self.reply(503, {"error": {"message": "loading"}})
            return self.reply(200, {"status": "ok", **({"slots_idle": 1} if BLOOMERY else {})})
        if self.path == "/v1/models":
            return self.reply(200, {"object": "list", "data": [{"id": MODEL, "object": "model"}]})
        if self.path == "/props":
            props = {"build_info": "fake-1", "n_ctx": 4096, "model_path": MODEL}
            if os.environ.get("FAKE_LEAK"):
                props["debug"] = "/root/leak"
            return self.reply(200, props)
        if self.path == "/slots":
            return self.reply(200, [{"id": 0}])
        if self.path.startswith("/cache"):
            return self.reply(200, {"object": "cache", "entries": []})
        self.reply(404, {"error": {"code": 404, "message": "not found"}})

    def do_POST(self):
        raw = self.rfile.read(int(self.headers.get("Content-Length", "0")))
        if self.path.startswith("/cache"):
            return self.reply(404 if self.path == "/cache/fork" else 200, {"fake": True})
        if self.path != "/v1/chat/completions":
            return self.reply(404, {"error": {"code": 404, "message": "not found"}})
        try:
            body = json.loads(raw)
            messages = body["messages"]
            assert isinstance(messages, list)
        except (ValueError, KeyError, AssertionError):
            return self.reply(400, {"error": {"code": 400, "type": "invalid_request_error", "message": "bad request"}})
        if os.environ.get("FAKE_BREAK_CHAT"):
            return self.reply(500, {"error": {"code": 500, "message": "broken"}})
        self.chat(body, messages)

    def chat(self, body, messages):
        global held
        units = [json.dumps(m, sort_keys=True) for m in messages]
        if body.get("tools"):
            units = [json.dumps(body["tools"], sort_keys=True)] + units  # tools render before the messages
        prompt = tokens(units)
        common = 0
        for mine, theirs in zip(units, held):
            if mine != theirs:
                break
            common += 1
        cached = min(tokens(units[:common]), prompt - 1)
        last = messages[-1]
        if body.get("tools") and last.get("role") != "tool":
            answer = {"role": "assistant", "content": "Checking.", "tool_calls": [
                {"id": "call_1", "type": "function", "function": {"name": "get_weather", "arguments": "{\"city\":\"Paris\"}"}}]}
        else:
            answer = {"role": "assistant", "content": "Answer to: " + str(last.get("content"))[:24]}
        held = units + [json.dumps(answer, sort_keys=True)]
        thinking = (body.get("chat_template_kwargs") or {}).get("enable_thinking") is True
        usage = {"prompt_tokens": prompt, "completion_tokens": 4, "total_tokens": prompt + 4,
                 "prompt_tokens_details": {"cached_tokens": cached}}
        timings = {"cache_n": cached, "prompt_n": prompt - cached, "predicted_n": 4,
                   **({"n_past": prompt + 4} if BLOOMERY else {})}
        base = {"id": "chatcmpl-fake", "created": 1, "model": MODEL}
        if not body.get("stream"):
            message = dict(answer, **({"reasoning_content": "Thinking."} if thinking else {}))
            return self.reply(200, {**base, "object": "chat.completion", "usage": usage, "timings": timings,
                                    "choices": [{"index": 0, "finish_reason": "tool_calls" if "tool_calls" in answer else "stop",
                                                 "message": message}]})
        deltas = [{"role": "assistant", "content": None}]
        if thinking:
            deltas.append({"reasoning_content": "Thinking."})
        for word in answer["content"].replace(" ", " \0").split("\0"):
            deltas.append({"content": word})
        for call in answer.get("tool_calls", []):
            deltas.append({"tool_calls": [{"index": 0, "id": call["id"], "type": "function",
                                           "function": {"name": call["function"]["name"], "arguments": ""}}]})
            deltas.append({"tool_calls": [{"index": 0, "function": {"arguments": call["function"]["arguments"]}}]})
        events = [{**base, "object": "chat.completion.chunk", "choices": [{"index": 0, "finish_reason": None, "delta": d}]}
                  for d in deltas]
        events.append({**base, "object": "chat.completion.chunk",
                       "choices": [{"index": 0, "finish_reason": "tool_calls" if "tool_calls" in answer else "stop", "delta": {}}]})
        events.append({**base, "object": "chat.completion.chunk", "choices": [], "usage": usage, "timings": timings})
        self.send_response(200)
        self.send_header("Content-Type", "text/event-stream")
        self.end_headers()
        for event in events:
            self.wfile.write(b"data: " + json.dumps(event).encode() + b"\n\n")
        self.wfile.write(b"data: [DONE]\n\n")

HTTPServer(("127.0.0.1", PORT), Handler).serve_forever()
PY
  chmod +x "$1"
}

# --- the checks ---------------------------------------------------------------------------------------------------------
pass() { PASS=$((PASS + 1)); printf 'ok    %s\n' "$1"; }
fail() { FAIL=$((FAIL + 1)); printf 'FAIL  %s: %s\n' "$1" "$2"; }

# expect_rc NAME WANTED-RC COMMAND...: the command's exit status is the wanted one (its output goes to $TMP/last.out)
expect_rc() {
  local name=$1 want=$2 rc=0
  shift 2
  "$@" >"$TMP/last.out" 2>&1 || rc=$?
  if [[ $rc == "$want" ]]; then pass "$name"; else fail "$name" "exit $rc, wanted $want: $(head -c 300 "$TMP/last.out" | tr '\n' ' ')"; fi
}

# expect NAME CONDITION-COMMAND...: the command succeeds
expect() {
  local name=$1
  shift
  if "$@" >/dev/null 2>&1; then pass "$name"; else fail "$name" "the condition does not hold: $*"; fi
}

# serve SERVER COMMAND...: serve.sh with the self-test's environment; BLOOMERY_BIN, LLAMA_BIN, MODEL (empty is unset) and
# WAIT_S override it
serve() {
  env TONGS_LIVE_HOME="$TMP/state" TONGS_LIVE_BLOOMERY_BIN="${BLOOMERY_BIN-$TMP/bin/fake-bloomery}" \
    TONGS_LIVE_LLAMA_BIN="${LLAMA_BIN-$TMP/bin/fake-llama}" TONGS_LIVE_MODEL="${MODEL-$TMP/models/m.gguf}" \
    TONGS_LIVE_BLOOMERY_PORT="$PORT" TONGS_LIVE_LLAMA_PORT="$PORT" TONGS_LIVE_WAIT_S="${WAIT_S:-20}" TONGS_LIVE_STOP_S=10 \
    "$TOOLS/serve.sh" "$@"
}

stop_quietly() { serve "$1" stop >/dev/null 2>&1 || true; }

capture() { # capture SERVER OUT: capture.sh against the fake server on PORT_A
  TONGS_LIVE_HOME=$TMP/state TONGS_LIVE_MODEL=$TMP/models/m.gguf TONGS_LIVE_BLOOMERY_PORT=$PORT TONGS_LIVE_LLAMA_PORT=$PORT \
    TONGS_LIVE_BLOOMERY_BIN=$TMP/bin/fake-bloomery TONGS_LIVE_LLAMA_BIN=$TMP/bin/fake-llama "$TOOLS/capture.sh" "$@"
}

list_files() { (cd "$1" && find . -type f | sort); }

cell() { # cell DIR STEP COLUMN: one cell of `shapes.sh counts` for a step
  "$TOOLS/shapes.sh" counts "$1" | awk -F'\t' -v step="$2" -v col="$3" '$1 == step { print $col }'
}

mkdir -p "$TMP/bin" "$TMP/models" "$TMP/state"
: >"$TMP/models/m.gguf"
write_fake "$TMP/bin/fake-bloomery"
cp "$TMP/bin/fake-bloomery" "$TMP/bin/fake-llama"
printf '#!/bin/sh\nexit 3\n' >"$TMP/bin/exits"
chmod +x "$TMP/bin/exits"

echo "== serve.sh"
expect_rc "serve: no arguments is a usage error" 64 "$TOOLS/serve.sh"
expect_rc "serve: an unknown server is a usage error" 64 "$TOOLS/serve.sh" nope start
LLAMA_BIN='' expect_rc "serve: start without a binary is no-binary" 65 serve llama start
MODEL='' expect_rc "serve: start without a model is no-model" 66 serve llama start
expect_rc "serve: status of a stopped server is not-running" 70 serve bloomery status
expect_rc "serve: wait with nothing started is not-running" 70 serve bloomery wait
expect_rc "serve: stopping a stopped server is fine" 0 serve bloomery stop
LLAMA_BIN=$TMP/bin/exits expect_rc "serve: a binary that exits at once is start-failed" 69 serve llama start
expect "serve: a failed start leaves no pid file" test ! -e "$TMP/state/llama.pid"
expect_rc "serve: start" 0 serve bloomery start
expect_rc "serve: a second start is already-running" 67 serve bloomery start
expect_rc "serve: a second server on the port is port-busy" 68 serve llama start
expect_rc "serve: wait until /health answers 200" 0 serve bloomery wait
expect_rc "serve: status of a running server" 0 serve bloomery status
expect "serve: status names the pid and the /health code" grep -qE 'running pid [0-9]+ .*/health 200' "$TMP/last.out"
expect_rc "serve: stop" 0 serve bloomery stop
expect_rc "serve: status after stop is not-running" 70 serve bloomery status
sh -c 'echo $$' >"$TMP/state/bloomery.pid" # the pid of a process that has exited
expect_rc "serve: a dead pid in the file is stale, not running" 70 serve bloomery status
expect "serve: the stale pid file is removed" test ! -e "$TMP/state/bloomery.pid"
sleep 60 &
BYSTANDER=$!
echo "$BYSTANDER" >"$TMP/state/bloomery.pid"
expect_rc "serve: a live pid that is not the server is refused" 73 serve bloomery stop
expect "serve: and it was not signalled" kill -0 "$BYSTANDER"
BLOOMERY_BIN='' expect_rc "serve: a pid cannot be checked without the binary's path" 65 serve bloomery stop
expect "serve: and that was not signalled either" kill -0 "$BYSTANDER"
kill "$BYSTANDER" 2>/dev/null || true
wait "$BYSTANDER" 2>/dev/null || true
BYSTANDER=''
rm -f "$TMP/state/bloomery.pid"
FAKE_READY_AFTER_S=999 serve bloomery start >/dev/null
WAIT_S=2 expect_rc "serve: a server that never gets ready is wait-timeout" 71 serve bloomery wait
expect "serve: and it is still running" kill -0 "$(cat "$TMP/state/bloomery.pid")"
stop_quietly bloomery

echo "== capture.sh"
OUT_L=$TMP/out-llama OUT_B=$TMP/out-bloomery
expect_rc "capture: no server is server-down" 66 capture llama "$OUT_L"
serve llama start >/dev/null
serve llama wait >/dev/null
expect_rc "capture: a llama set" 0 capture llama "$OUT_L"
expect "capture: sixteen steps" test "$(($(wc -l <"$OUT_L/index.tsv") - 1))" = 16
expect "capture: the bad requests answered 400" awk -F'\t' '$1 ~ /^4[01]-/ && $4 != 400 { exit 1 }' "$OUT_L/index.tsv"
expect "capture: the stream is kept as received" grep -q '^data: \[DONE\]' "$OUT_L/11-chat-stream-extend.body"
P10=$(cell "$OUT_L" 10-chat-cold 2)
P11=$(cell "$OUT_L" 11-chat-stream-extend 2)
C11=$(cell "$OUT_L" 11-chat-stream-extend 3)
expect "capture: a cold request caches nothing" test "$(cell "$OUT_L" 10-chat-cold 3)" = 0
expect "capture: an extending request caches its predecessor and the answer ($C11 > $P10)" test "$C11" -gt "$P10"
expect "capture: and re-reads only its new messages ($C11 < $P11)" test "$C11" -lt "$P11"
expect "capture: an exact repeat re-reads one token" test "$(cell "$OUT_L" 12-chat-stream-repeat 3)" = "$(($(cell "$OUT_L" 12-chat-stream-repeat 2) - 1))"
expect "capture: a different first message caches nothing" test "$(cell "$OUT_L" 14-chat-stream-differs 3)" = 0
expect "capture: the tool result extends the tool call" test "$(cell "$OUT_L" 22-tool-result-stream 3)" -gt "$(cell "$OUT_L" 21-tool-call-stream 3)"
expect "capture: usage and timings agree on the cached count" awk -F'\t' 'NR > 2 && $3 != $5 { exit 1 }' \
  <("$TOOLS/shapes.sh" counts "$OUT_L")
expect "capture: the model path is scrubbed" grep -rqF '<model-path>' "$OUT_L"
expect "capture: no machine text is left" test -z "$(grep -rlF "$TMP" "$OUT_L" || true)"
expect "capture: a body with nothing to scrub is the bytes received" test \
  "$(awk -F'\t' '$1 == "04-slots" { print $7 }' "$OUT_L/index.tsv")" = "$(wc -c <"$OUT_L/04-slots.body" | tr -d ' ')"
expect "capture: a body's Content-Length is the scrubbed body's" test \
  "$(sed -n 's/^Content-Length: \([0-9]*\).*/\1/p' "$OUT_L/02-models.headers")" = "$(wc -c <"$OUT_L/02-models.body" | tr -d ' ')"
stop_quietly llama

FAKE_FLAVOUR=bloomery serve bloomery start >/dev/null
serve bloomery wait >/dev/null
BLOOMERY_DRAFT=off expect_rc "capture: a bloomery set" 0 capture bloomery "$OUT_B"
expect "capture: a lever of the environment is recorded in meta.txt" grep -qx "$(printf 'lever\tBLOOMERY_DRAFT=off')" "$OUT_B/meta.txt"
expect "capture: and a run without levers records none" test "$(grep -c '^lever' "$OUT_L/meta.txt")" = 0
expect "capture: thirty-five steps" test "$(($(wc -l <"$OUT_B/index.tsv") - 1))" = 35
expect "capture: a route the server lacks is kept as it answered" awk -F'\t' '$1 == "51-cache-fork" && $4 == 404 { f = 1 } END { exit !f }' "$OUT_B/index.tsv"
capture bloomery "$TMP/out-again" >/dev/null 2>&1 || true
expect "capture: a second run keeps the same file list" diff <(list_files "$OUT_B") <(list_files "$TMP/out-again")
expect_rc "fields: two servers' shapes differ where they should" 0 "$TOOLS/shapes.sh" fields "$OUT_L" "$OUT_B"
expect "fields: the field only bloomery sends is named" grep -q 'timings.n_past' "$TMP/last.out"
stop_quietly bloomery

echo "== refusals"
FAKE_BREAK_CHAT=1 serve llama start >/dev/null
serve llama wait >/dev/null
expect_rc "capture: a chat step that answers 500 is unexpected-status" 68 capture llama "$TMP/out-broken"
expect "capture: and nothing is kept in the output directory" test ! -e "$TMP/out-broken"
stop_quietly llama
FAKE_LEAK=1 serve llama start >/dev/null
serve llama wait >/dev/null
expect_rc "capture: machine text in a response is machine-text" 69 capture llama "$TMP/out-leak"
expect "capture: and the output directory is not made" test ! -e "$TMP/out-leak"
stop_quietly llama

echo
printf 'tongs-live selftest: %s passed, %s failed\n' "$PASS" "$FAIL"
[[ $FAIL -eq 0 ]]
