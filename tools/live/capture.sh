#!/usr/bin/env bash
# Capture one live server's real HTTP shapes as fixtures (design §15.4): every step's request body, response headers and
# raw response bytes (a server-sent stream exactly as it arrived), then one index of statuses and wall times. The server
# is started by tools/live/serve.sh and must be fresh (just started) for step 10 to be a cold request: bloomery is reset
# here, llama-server is not. Usage, steps and exit codes: tools/live/README.md. Needs curl and jq; bash 3.2 is enough
# (macOS's own).
set -euo pipefail
umask 077
export LC_ALL=C

readonly PROG=tongs-live-capture
# Exit codes (README). Each failure prints one line `PROG: NAME: message` on stderr.
readonly EX_USAGE=64 EX_NOTOOL=65 EX_DOWN=66 EX_REQUEST=67 EX_STATUS=68 EX_RESIDUE=69

readonly HOST=${TONGS_LIVE_HOST:-127.0.0.1}
readonly BLOOMERY_PORT=${TONGS_LIVE_BLOOMERY_PORT:-18431} LLAMA_PORT=${TONGS_LIVE_LLAMA_PORT:-18432}
readonly MODEL=${TONGS_LIVE_MODEL:-} STATE=${TONGS_LIVE_HOME:-} SCRUB=${TONGS_LIVE_SCRUB:-}
readonly REQUEST_TIMEOUT_S=${TONGS_LIVE_REQUEST_TIMEOUT_S:-300}
# Synthetic prompts: short, neutral, English. The first message of PROMPT_SYSTEM_B differs from PROMPT_SYSTEM's.
readonly PROMPT_SYSTEM='You are a concise assistant. Answer in one short sentence.'
readonly PROMPT_SYSTEM_B='You are a verbose pirate. Answer in one short sentence.'
readonly PROMPT_1='Name three primary colors.' PROMPT_2='Now name two secondary colors.' PROMPT_3='Which of those five is darkest?'
readonly PROMPT_TOOL='What is the weather in Paris? Use the tool.' PROMPT_THINK='What is 17 plus 25? Answer with the number only.'
readonly TOOL_RESULT='{"temperature_c":18,"conditions":"cloudy"}'
readonly TOOLS='[{"type":"function","function":{"name":"get_weather","description":"Get the current weather for a city.","parameters":{"type":"object","properties":{"city":{"type":"string"}},"required":["city"]}}}]'
readonly PLAIN='{"max_tokens":48,"temperature":0,"chat_template_kwargs":{"enable_thinking":false}}'
readonly STREAM='{"stream":true,"stream_options":{"include_usage":true}}'
readonly CACHE_FILE=tongs-live CACHE_SLOT_NAME=tongs-slot CACHE_FORK_NAME=tongs-fork

die() { # die CODE NAME MESSAGE
  printf '%s: %s: %s\n' "$PROG" "$2" "$3" >&2
  exit "$1"
}

usage() {
  cat <<'EOF'
usage: capture.sh bloomery|llama [OUT-DIR]
  OUT-DIR defaults to tests/shapes/SERVER under the repository. It is replaced as a whole, and only when every step
  answered as expected and the files hold no machine-specific text.
environment: TONGS_LIVE_MODEL (the model file; its name goes in meta.txt and its path is scrubbed), TONGS_LIVE_HOME
  (the serve.sh state dir), TONGS_LIVE_BLOOMERY_BIN and TONGS_LIVE_LLAMA_BIN (both scrubbed too), TONGS_LIVE_SCRUB (more
  literal strings to scrub, separated by commas),
  TONGS_LIVE_HOST, TONGS_LIVE_BLOOMERY_PORT, TONGS_LIVE_LLAMA_PORT, TONGS_LIVE_REQUEST_TIMEOUT_S
EOF
}

usage_die() {
  usage >&2
  die "$EX_USAGE" usage "$1"
}

[[ $# -ge 1 && $# -le 2 ]] || usage_die "a server and at most one output directory"
readonly SERVER=$1
case $SERVER in
  bloomery) PORT=$BLOOMERY_PORT ;;
  llama) PORT=$LLAMA_PORT ;;
  *) usage_die "unknown server '$SERVER'" ;;
esac
readonly PORT BASE_URL=http://$HOST:$PORT
ROOT=$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd -P)
readonly ROOT
OUT=${2:-$ROOT/tests/shapes/$SERVER}
readonly OUT=${OUT%/}
readonly STAGE=$OUT.partial
readonly INDEX=$STAGE/index.tsv
SKIPPED=()

for tool in curl jq; do
  command -v "$tool" >/dev/null || die "$EX_NOTOOL" "no-$tool" "$tool is not on PATH"
done

# call STEP METHOD PATH BODY EXPECT: one request. BODY is a JSON text, or - for none. EXPECT is the status the step must
# answer, or - for whichever the server gives (a route an older server lacks is a shape worth keeping).
call() {
  local step=$1 method=$2 path=$3 body=$4 expect=$5 out http wall ttfb size
  local -a data=()
  if [[ $body != - ]]; then
    printf '%s\n' "$body" >"$STAGE/$step.request.json"
    data=(-H 'Content-Type: application/json' --data-binary "@$STAGE/$step.request.json")
  fi
  out=$(curl -sS --connect-timeout 5 --max-time "$REQUEST_TIMEOUT_S" -X "$method" ${data[@]+"${data[@]}"} \
    -D "$STAGE/$step.headers" -o "$STAGE/$step.body" \
    -w '%{http_code}\t%{time_total}\t%{time_starttransfer}\t%{size_download}' "$BASE_URL$path") ||
    die "$EX_REQUEST" request-failed "step $step: $method $path did not complete"
  IFS=$'\t' read -r http wall ttfb size <<<"$out"
  if [[ $expect != - && $http != "$expect" ]]; then
    die "$EX_STATUS" unexpected-status "step $step: $method $path answered $http, expected $expect (partial files kept in $STAGE)"
  fi
  printf '%s\t%s\t%s\t%s\t%.0f\t%.0f\t%s\n' "$step" "$method" "$path" "$http" \
    "$(awk -v s="$wall" 'BEGIN { print s * 1000 }')" "$(awk -v s="$ttfb" 'BEGIN { print s * 1000 }')" "$size" >>"$INDEX"
}

# The JSON events of a server-sent stream, one object per line (the [DONE] line is not one).
sse_events() { tr -d '\r' <"$1" | sed -n 's/^data: //p' | grep -v '^\[DONE\]$'; }

# The assistant message a non-streaming answer holds, as the next request sends it back.
message_of_body() {
  jq -c '.choices[0].message | {role, content} + (if .tool_calls then {tool_calls} else {} end)' "$STAGE/$1.body"
}

# The assistant message a stream's deltas add up to: the content, and the calls with their argument pieces joined.
message_of_stream() {
  sse_events "$STAGE/$1.body" | jq -cs '
    [.[].choices[0]?.delta?] as $d
    | {role: "assistant", content: ([$d[].content? // empty] | join(""))}
      + (([$d[].tool_calls[]?] | group_by(.index)) as $calls
         | if ($calls | length) == 0 then {} else {tool_calls: ($calls | map({
             id: (map(.id // empty) | first), type: "function",
             function: {name: (map(.function.name // empty) | first),
                        arguments: (map(.function.arguments // "") | join(""))}}))} end)'
}

messages() { # messages ITEM...: a JSON array of the JSON items
  printf '%s\n' "$@" | jq -cs .
}

chat() { # chat MESSAGES EXTRA...: a chat request body from messages and objects merged over it
  local m=$1 extra
  shift
  extra=$(printf '%s\n' '{}' "$@" | jq -cs 'add')
  jq -nc --arg model "$MODEL_ID" --argjson m "$m" --argjson extra "$extra" '{model: $model, messages: $m} + $extra'
}

msg() { jq -nc --arg role "$1" --arg content "$2" '{role: $role, content: $content}'; }

# A request the run needs no record of: it only puts the server in a known state.
quiet_post() {
  curl -s -o /dev/null --max-time 60 -X POST -H 'Content-Type: application/json' -d "$2" "$BASE_URL$1" || true
}

check_up() {
  local code
  code=$(curl -s -o /dev/null -m 10 -w '%{http_code}' "$BASE_URL/health" 2>/dev/null || true)
  [[ $code == 200 ]] || die "$EX_DOWN" server-down "$SERVER does not answer 200 on $BASE_URL/health (status $code): start it with serve.sh and wait"
}

capture_common() {
  local sys m1 m2 m3 a1 a2 a3 call_msg with_tools
  sys=$(msg system "$PROMPT_SYSTEM")
  with_tools=$(jq -nc --argjson tools "$TOOLS" '{tools: $tools, max_tokens: 96}')
  call 01-health GET /health - 200
  call 02-models GET /v1/models - 200
  MODEL_ID=$(jq -r '.data[0].id' "$STAGE/02-models.body")
  call 03-props GET /props - 200
  call 04-slots GET /slots - -

  # The series: each request's messages extend the previous request's messages and the answer as it was sent.
  m1=$(messages "$sys" "$(msg user "$PROMPT_1")")
  call 10-chat-cold POST /v1/chat/completions "$(chat "$m1" "$PLAIN")" 200
  a1=$(message_of_body 10-chat-cold)
  m2=$(jq -c --argjson a "$a1" --argjson u "$(msg user "$PROMPT_2")" '. + [$a, $u]' <<<"$m1")
  call 11-chat-stream-extend POST /v1/chat/completions "$(chat "$m2" "$PLAIN" "$STREAM")" 200
  call 12-chat-stream-repeat POST /v1/chat/completions "$(chat "$m2" "$PLAIN" "$STREAM")" 200
  a2=$(message_of_stream 11-chat-stream-extend)
  m3=$(jq -c --argjson a "$a2" --argjson u "$(msg user "$PROMPT_3")" '. + [$a, $u]' <<<"$m2")
  call 13-chat-extend POST /v1/chat/completions "$(chat "$m3" "$PLAIN")" 200
  call 14-chat-stream-differs POST /v1/chat/completions \
    "$(chat "$(messages "$(msg system "$PROMPT_SYSTEM_B")" "$(msg user "$PROMPT_1")")" "$PLAIN" "$STREAM")" 200

  # A tool call, as one answer and as a stream, then the turn that returns the tool's result.
  m1=$(messages "$sys" "$(msg user "$PROMPT_TOOL")")
  call 20-tool-call POST /v1/chat/completions "$(chat "$m1" "$PLAIN" "$with_tools")" 200
  call 21-tool-call-stream POST /v1/chat/completions "$(chat "$m1" "$PLAIN" "$STREAM" "$with_tools")" 200
  call_msg=$(message_of_stream 21-tool-call-stream)
  if jq -e '.tool_calls | length > 0' <<<"$call_msg" >/dev/null; then
    a3=$(jq -nc --argjson a "$call_msg" --arg r "$TOOL_RESULT" \
      '[$a, {role: "tool", tool_call_id: $a.tool_calls[0].id, content: $r}]')
    m2=$(jq -c --argjson more "$a3" '. + $more' <<<"$m1")
    call 22-tool-result-stream POST /v1/chat/completions "$(chat "$m2" "$PLAIN" "$STREAM" "$with_tools")" 200
  else
    # No call to answer: say so in meta.txt and on stderr rather than invent an id.
    SKIPPED+=("22-tool-result-stream"$'\t'"the model made no tool call in 21-tool-call-stream")
    printf '%s: skipped: 22-tool-result-stream: the model made no tool call in 21-tool-call-stream\n' "$PROG" >&2
  fi

  # A thinking turn: the reasoning arrives as its own field.
  m1=$(messages "$(msg user "$PROMPT_THINK")")
  call 30-thinking-stream POST /v1/chat/completions \
    "$(chat "$m1" '{"max_tokens":512,"temperature":0,"chat_template_kwargs":{"enable_thinking":true}}' "$STREAM")" 200
  call 31-thinking POST /v1/chat/completions \
    "$(chat "$m1" '{"max_tokens":512,"temperature":0,"chat_template_kwargs":{"enable_thinking":true}}')" 200

  # Two deliberately bad requests.
  call 40-bad-messages POST /v1/chat/completions '{"messages":"not a list"}' 400
  call 41-bad-json POST /v1/chat/completions '{"messages":' 400
}

# bloomery's cache routes. The slot's sequence is saved under a name, the cache is emptied, then the file is loaded and a
# request that extends the saved sequence is served from it. A route or field a given binary lacks (an older one, or a
# seat that runs no prompt cache) is recorded as it answers, so these steps take any status; the index says which.
capture_bloomery_cache() {
  local sys m1 a1 m2 fork_body item named unknown turn unstable_body
  sys=$(msg system "$PROMPT_SYSTEM")
  m1=$(messages "$sys" "$(msg user "$PROMPT_1")")
  item=$(messages "$(msg user "$PROMPT_2")")
  named=$(jq -nc --arg name "$CACHE_FORK_NAME" '{cache: $name}')
  unknown='{"cache":"no-such-cache"}'
  call 50-cache GET /cache - -

  # Fork: a named cache made from messages, then a request that names it (the `cache` field), a refused second fork of
  # the name, and a request that names a cache that is not there.
  fork_body=$(jq -nc --arg name "$CACHE_FORK_NAME" --argjson m "$m1" \
    '{name: $name, overwrite: true, label: "synthetic", append: {messages: $m}, chat_template_kwargs: {enable_thinking: false}}')
  call 51-cache-fork POST /cache/fork "$fork_body" -
  call 52-chat-cache-name POST /v1/chat/completions "$(chat "$item" "$PLAIN" "$named")" -
  call 53-cache-fork-refused POST /cache/fork "$(jq -c 'del(.overwrite)' <<<"$fork_body")" -
  call 54-chat-cache-unknown POST /v1/chat/completions "$(chat "$item" "$PLAIN" "$unknown")" -
  call 55-cache-after-fork GET /cache - -
  # Forks that end on an assistant turn with reasoning, once in the `reasoning_content` field and once as a think block in
  # the content. The engine refuses (409 cache_prefix_unstable) a fork whose last turn the template writes differently
  # once a message follows it; what a given template does with each is what these two record.
  turn=$(jq -nc '{role: "assistant", content: "42", reasoning_content: "Adding the two numbers."}')
  unstable_body=$(jq -nc --arg name "$CACHE_FORK_NAME-reasoning" --argjson m "$(messages "$(msg user "$PROMPT_1")" "$turn")" \
    '{name: $name, append: {messages: $m}}')
  call 56-cache-fork-reasoning-field POST /cache/fork "$unstable_body" -
  turn=$(msg assistant "<think>Adding the two numbers.</think>42")
  unstable_body=$(jq -nc --arg name "$CACHE_FORK_NAME-think" --argjson m "$(messages "$(msg user "$PROMPT_1")" "$turn")" \
    '{name: $name, append: {messages: $m}}')
  call 57-cache-fork-think-in-content POST /cache/fork "$unstable_body" -

  # Save the slot's sequence, list the file, refuse a second save of it, empty the cache, load the file, and extend it.
  call 60-chat-for-save POST /v1/chat/completions "$(chat "$m1" "$PLAIN")" 200
  a1=$(message_of_body 60-chat-for-save)
  call 61-cache-save POST /cache/save "{\"file\":\"$CACHE_FILE\",\"slot\":0,\"name\":\"$CACHE_SLOT_NAME\"}" -
  call 62-cache-save-refused POST /cache/save "{\"file\":\"$CACHE_FILE\",\"slot\":0,\"name\":\"$CACHE_SLOT_NAME\"}" -
  call 63-cache-files GET /cache/files - -
  call 64-cache-clear POST /cache/clear '{"all":true,"pinned":true}' -
  call 65-cache-load POST /cache/load "{\"file\":\"$CACHE_FILE\"}" -
  call 66-cache-after-load GET /cache - -
  m2=$(jq -c --argjson a "$a1" --argjson u "$(msg user "$PROMPT_2")" '. + [$a, $u]' <<<"$m1")
  call 67-chat-after-load POST /v1/chat/completions "$(chat "$m2" "$PLAIN" "$STREAM")" 200
  call 68-cache-load-missing POST /cache/load '{"file":"no-such-file"}' -
  call 69-cache-files-delete POST /cache/files/delete "{\"file\":\"$CACHE_FILE\"}" -
  call 70-cache-clear-named POST /cache/clear "{\"names\":[\"$CACHE_SLOT_NAME\"]}" -
}

# A BRE pattern for a literal, and a sed replacement for a literal.
sed_pattern() { printf '%s' "$1" | sed 's/[][\.*^$/]/\\&/g'; }
sed_replacement() { printf '%s' "$1" | sed 's/[\/&]/\\&/g'; }

# Machine-specific text goes before the files are kept: the model's path and folder, the state dir, the binaries, the home
# directory, the machine's names and anything in TONGS_LIVE_SCRUB, each as a literal, the longest first (a path before its
# folder).
scrub() {
  local -a pairs=()
  local item from to host
  local -a extra=()
  [[ -z $MODEL ]] || pairs+=("$MODEL"$'\t<model-path>' "$(dirname -- "$MODEL")"$'\t<model-dir>')
  [[ -z $STATE ]] || pairs+=("$STATE"$'\t<state-dir>')
  [[ -z ${TONGS_LIVE_BLOOMERY_BIN:-} ]] || pairs+=("$TONGS_LIVE_BLOOMERY_BIN"$'\t<bloomery-bin>')
  [[ -z ${TONGS_LIVE_LLAMA_BIN:-} ]] || pairs+=("$TONGS_LIVE_LLAMA_BIN"$'\t<llama-bin>')
  [[ -z ${HOME:-} || $HOME == / ]] || pairs+=("$HOME"$'\t<home>')
  for host in "$(hostname -s 2>/dev/null || true)" "$(hostname 2>/dev/null || true)"; do
    [[ -z $host ]] || pairs+=("$host"$'\t<host>')
  done
  IFS=, read -r -a extra <<<"$SCRUB"
  for item in ${extra[@]+"${extra[@]}"}; do
    [[ -z $item ]] || pairs+=("$item"$'\t<scrubbed>')
  done
  # Only a file that holds the text is rewritten, so every other file stays the bytes the server sent (BSD sed adds a
  # final newline to a file that lacks one).
  local changed file
  changed=$(mktemp)
  while IFS=$'\t' read -r from to; do
    [[ -n $from ]] || continue
    while IFS= read -r file; do
      sed -i.bak "s/$(sed_pattern "$from")/$(sed_replacement "$to")/g" "$file"
      rm -f "$file.bak"
      printf '%s\n' "$file" >>"$changed"
    done < <(grep -rlF -- "$from" "$STAGE" || true)
  done < <(printf '%s\n' ${pairs[@]+"${pairs[@]}"} | awk -F'\t' '{ print length($1) "\t" $0 }' | sort -rn | cut -f2-)
  # A rewritten body no longer has the length the server sent.
  local headers body n
  for headers in "$STAGE"/*.headers; do
    body=${headers%.headers}.body
    [[ -f $body ]] || continue
    grep -qxF -- "$body" "$changed" || continue
    n=$(wc -c <"$body" | tr -d ' ')
    sed -i.bak -E "s/^([Cc]ontent-[Ll]ength: )[0-9]+/\\1$n/" "$headers"
    rm -f "$headers.bak"
  done
  rm -f "$changed"
}

# What must not be in a kept file: an absolute path outside the protocol, or an address other than loopback. It runs on the
# scrubbed files, so a hit is text scrub did not know.
residue() {
  local file hits=''
  local pattern='(^|[^A-Za-z0-9_.])(/root|/home/|/Users/|/models|/srv|/tmp/)|<home>|([0-9]{1,3}\.){3}[0-9]{1,3}'
  for file in "$STAGE"/*; do
    hits+=$(sed 's/127\.0\.0\.1//g' "$file" | grep -nE "$pattern" | sed "s|^|${file##*/}:|" | cut -c1-200 || true)$'\n'
  done
  [[ -z ${hits//$'\n'/} ]] || die "$EX_RESIDUE" machine-text "machine-specific text in the captured files (kept in $STAGE):
$(printf '%s' "$hits" | grep . | head -n 8)"
}

write_meta() {
  local item
  {
    printf 'server\t%s\n' "$(jq -r '.build_info // "unknown"' "$STAGE/03-props.body")"
    printf 'model_file\t%s\n' "${MODEL:+$(basename -- "$MODEL")}"
    printf 'n_ctx\t%s\n' "$(jq -r '.n_ctx // .default_generation_settings.n_ctx // "unknown"' "$STAGE/03-props.body")"
    printf 'steps\t%s\n' "$(($(wc -l <"$INDEX") - 1))"
    # The levers this shell holds: when serve.sh started the server from the same shell, they are the server's.
    env | awk '/^(BLOOMERY|LLAMA)_[A-Z0-9_]*=/ { print "lever\t" $0 }' | LC_ALL=C sort
    for item in ${SKIPPED[@]+"${SKIPPED[@]}"}; do printf 'skipped\t%s\n' "$item"; done
  } >"$STAGE/meta.txt"
}

main() {
  check_up
  rm -rf "$STAGE"
  mkdir -p "$STAGE"
  printf 'step\tmethod\tpath\thttp\twall_ms\tttfb_ms\tbytes\n' >"$INDEX"
  if [[ $SERVER == bloomery ]]; then
    # bloomery keeps state: begin from an empty cache and no file of ours.
    quiet_post /cache/clear '{"all":true,"pinned":true}'
    quiet_post /cache/files/delete "{\"file\":\"$CACHE_FILE\"}"
  fi
  capture_common
  [[ $SERVER != bloomery ]] || capture_bloomery_cache
  write_meta
  scrub
  residue
  rm -rf "$OUT"
  mv "$STAGE" "$OUT"
  printf '%s: %s steps kept in %s (statuses: %s)\n' "$PROG" "$(($(wc -l <"$OUT/index.tsv") - 1))" "$OUT" \
    "$(tail -n +2 "$OUT/index.tsv" | cut -f4 | sort | uniq -c | awk '{ printf "%s%s x%s", (NR > 1 ? ", " : ""), $2, $1 }')"
}

main
