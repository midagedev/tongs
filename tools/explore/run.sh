#!/bin/sh
# The explorations every release build passes (docs/explore.md): tools/explore/run.sh BINARY. Linux; exit 1 on a broken rule.
set -eu
[ $# -eq 1 ] || { echo "usage: tools/explore/run.sh BINARY" >&2; exit 2; }
here=$(dirname "$0")
status=0
for what in "--events all" "--events core" "--events window" "--events window --no-cached" \
    "--events window --summary good --window 10000" "--events window --summary good --window 13400" \
    "--events stop" "--events torn" "--events mcp"; do
    echo "== explore $what"
    # shellcheck disable=SC2086 # the words of one line of the list above
    python3 "$here/explore.py" --binary "$1" $what || status=1
done
for what in "--depth 1" "--limit 1000"; do
    echo "== chat $what"
    # shellcheck disable=SC2086 # as above
    python3 "$here/chat.py" --binary "$1" $what || status=1
done
echo "== disk"
python3 "$here/disk.py" --binary "$1" || status=1
exit "$status"
