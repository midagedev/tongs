#!/usr/bin/env bash
# Read captured shape directories (tools/live/capture.sh) and print what the adapter's verdict rules need: the token counts
# of each chat step from `usage` and from `timings`, and the JSON field names two servers do not share. Needs jq; bash 3.2
# is enough (macOS's own). Usage: tools/live/README.md.
set -euo pipefail
export LC_ALL=C

readonly PROG=tongs-live-shapes
# Exit codes (README). Each failure prints one line `PROG: NAME: message` on stderr.
readonly EX_USAGE=64 EX_NOTOOL=65 EX_NODIR=66

die() { # die CODE NAME MESSAGE
  printf '%s: %s: %s\n' "$PROG" "$2" "$3" >&2
  exit "$1"
}

usage() {
  cat <<'EOF'
usage: shapes.sh counts DIR...      one table a directory: step, prompt tokens, cached tokens (usage), prompt_n and
                                    cache_n (timings), their sum and the wall milliseconds, for each chat step that answered 200
       shapes.sh fields DIR-A DIR-B   per step both directories hold: each JSON field path only one of them has
EOF
}

usage_die() {
  usage >&2
  die "$EX_USAGE" usage "$1"
}

command -v jq >/dev/null || die "$EX_NOTOOL" no-jq "jq is not on PATH"
[[ $# -ge 1 ]] || usage_die "a command is required"
readonly COMMAND=$1
shift

# The JSON values of a response body: the events of a server-sent stream, else the body itself.
values() {
  if grep -q '^data: ' "$1"; then
    tr -d '\r' <"$1" | sed -n 's/^data: //p' | grep -v '^\[DONE\]$'
  else
    cat "$1"
  fi
}

# A step's counts, tab-separated; - for a field the answer does not carry. The last value wins in a stream.
counts_of() {
  values "$1" | jq -rs '
    def last_of(f): [.[] | f // empty] | last // "-";
    [last_of(.usage.prompt_tokens), last_of(.usage.prompt_tokens_details.cached_tokens),
     last_of(.timings.prompt_n), last_of(.timings.cache_n)]
    | . + [if (.[2] | type) == "number" and (.[3] | type) == "number" then .[2] + .[3] else "-" end]
    | map(tostring) | @tsv'
}

cmd_counts() {
  local dir step method path http wall rest
  [[ $# -ge 1 ]] || usage_die "counts takes one or more directories"
  for dir in "$@"; do
    [[ -f $dir/index.tsv ]] || die "$EX_NODIR" no-index "$dir holds no index.tsv"
    printf '# %s: %s\n' "${dir##*/}" "$(tr '\t' ' ' <"$dir/meta.txt" | head -n 2 | paste -sd';' - | sed 's/;/; /g')"
    printf 'step\tprompt_tokens\tusage_cached\ttimings_prompt_n\ttimings_cache_n\ttimings_sum\twall_ms\n'
    while IFS=$'\t' read -r step method path http wall rest; do
      [[ $method == POST && $path == /v1/chat/completions && $http == 200 ]] || continue
      printf '%s\t%s\t%s\n' "$step" "$(counts_of "$dir/$step.body")" "$wall"
    done < <(tail -n +2 "$dir/index.tsv")
    printf '\n'
  done
}

# Every field path in a response: array positions are written [], an empty container counts as a leaf.
paths_of() {
  values "$1" | jq -rs '
    [.[] | paths(if type == "object" or type == "array" then length == 0 else true end)
     | map(if type == "number" then "[]" else . end) | join(".")] | unique | .[]'
}

cmd_fields() {
  local a=${1:-} b=${2:-} body step
  [[ $# -eq 2 ]] || usage_die "fields takes two directories"
  for dir in "$a" "$b"; do
    [[ -f $dir/index.tsv ]] || die "$EX_NODIR" no-index "$dir holds no index.tsv"
  done
  for body in "$a"/*.body; do
    step=$(basename -- "$body" .body)
    [[ -f $b/$step.body ]] || continue
    # A body that is no JSON (an empty one) has no fields to compare.
    jq -e . "$body" >/dev/null 2>&1 || grep -q '^data: ' "$body" || continue
    # diff exits 1 when the sets differ, which is the answer here, not a failure.
    { diff <(paths_of "$body") <(paths_of "$b/$step.body") || [[ $? -eq 1 ]]; } |
      sed -n -e "s|^< |$step\tonly in ${a##*/}\t|p" -e "s|^> |$step\tonly in ${b##*/}\t|p"
  done
}

case $COMMAND in
  counts) cmd_counts "$@" ;;
  fields) cmd_fields "$@" ;;
  *) usage_die "unknown command '$COMMAND'" ;;
esac
