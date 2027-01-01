#!/bin/sh
# The explorations every release build passes (docs/explore.md): tools/explore/run.sh BINARY. Linux; exit 1 on a broken rule.
# With --whole nothing is sampled and the longest sets are played too: for a release candidate, by hand.
set -eu
[ $# -eq 1 ] || [ "$*" = "${1-} --whole" ] || { echo "usage: tools/explore/run.sh BINARY [--whole]" >&2; exit 2; }
here=$(dirname "$0")
status=0
if [ $# -eq 2 ]; then whole=1; else whole=; fi
# The words that take a sample of N, or none for the whole set.
some() { [ -n "$whole" ] || echo "--limit $1"; }
for what in "--events all" "--events core" "--events window" "--events window --no-cached" \
    "--events window --summary good --window 10000" "--events window --summary good --window 13400" \
    "--events stop" "--events torn" "--events mcp"; do
    echo "== explore $what"
    # shellcheck disable=SC2086 # the words of one line of the list above
    python3 "$here/explore.py" --binary "$1" $what || status=1
done
for what in "--depth 1" "$(some 1000)" "--places hooks --depth 1" "--places mcp --depth 1"; do
    echo "== chat $what"
    # shellcheck disable=SC2086 # as above
    python3 "$here/chat.py" --binary "$1" $what || status=1
done
if [ -n "$whole" ]; then
    for what in "--places hooks --depth 2" "--places mcp --depth 2" "--steps 2" "--places mcp --steps 2"; do
        echo "== chat $what"
        # shellcheck disable=SC2086 # as above
        python3 "$here/chat.py" --binary "$1" $what || status=1
    done
fi
echo "== chat always"
python3 "$here/chat.py" --binary "$1" --order "asked: always > served-echo: say" || status=1
for what in "--events one $(some 600)" "--events two $(some 300)" "--events stop"; do
    echo "== hooks $what"
    # shellcheck disable=SC2086 # as above
    python3 "$here/hooks.py" --binary "$1" $what || status=1
done
echo "== trust"
# shellcheck disable=SC2046 # as above
python3 "$here/trust.py" --binary "$1" $(some 1000) || status=1
echo "== checks"
# shellcheck disable=SC2046 # as above
python3 "$here/checks.py" --binary "$1" $(some 500) || status=1
echo "== images"
# shellcheck disable=SC2046 # as above
python3 "$here/images.py" --binary "$1" $(some 400) || status=1
echo "== pair"
python3 "$here/pair.py" --binary "$1" || status=1
echo "== disk"
python3 "$here/disk.py" --binary "$1" || status=1
exit "$status"
