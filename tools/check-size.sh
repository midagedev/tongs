#!/usr/bin/env bash
# R43 (docs/rust-quality.md): the `tongs` binary of every released target stays under 10 MB. The limit is 10,000,000
# bytes of the unpacked file (the owner's rule, 2026-12-13): a file of exactly that size is over it. This script is the
# gate: it prints each file's size and what is left under the limit, and fails when one is not under it.
#
#   tools/check-size.sh FILE...        check each FILE; exit 0 when all are under the limit, 1 when one is not, 2 on misuse
#   tools/check-size.sh --self-test    plant files at, around and over the limit and see the check fail where it must
#
# It runs in `.github/workflows/release.yml` on the unpacked binary of every target's archive right after the build and on
# the signed macOS binaries (a signature adds bytes), and in `ci.yml` on the release build of every pull request. Why the
# rule and how a change is judged against it: docs/size.md, "The gate".
#
# POSIX tools and bash 3.2, so it runs on a stock macOS as on Linux CI.

set -euo pipefail

# The limit, in bytes. One place: the workflows and the docs name the rule, not the number.
# PIN(2026-12-13): 10,250,000 for 0.1.1 only, the owner's call ("size is optimized in the next version"): the x86_64 Linux
# release build of 0.1.1 is 10,107,688 bytes on a 64-core x86_64 host, 107,688 over the rule's 10,000,000, and tongs-tui
# at opt-level "s" measured +10 % on the TUI's apply+render time, over docs/size.md's +3 % bound, so no override closes it
# today. [provisional — backlog]: back to 10,000,000 in 0.1.2 (docs/roadmap.md, "Size back under 10 MB").
LIMIT=10250000

# Prints the size of the file at $1 in bytes.
size_of() {
    wc -c <"$1" | tr -d ' '
}

# Checks the files given; prints one line each and returns 0 or 1 (2 for a path that is not a file).
check() {
    local file size status=0
    if [ "$#" -eq 0 ]; then
        echo "check-size: usage: tools/check-size.sh FILE... | --self-test" >&2
        return 2
    fi
    for file in "$@"; do
        if [ ! -f "$file" ]; then
            echo "check-size: $file is not a file — pass the built binary, not a directory or a missing path" >&2
            return 2
        fi
        size=$(size_of "$file")
        if [ "$size" -ge "$LIMIT" ]; then
            echo "check-size: FAIL — $file is $size bytes; under the limit of $LIMIT it must lose at least $((size - LIMIT + 1)) (R43, docs/size.md \"The gate\")" >&2
            status=1
        else
            echo "check-size: $file is $size bytes, $((LIMIT - size)) under the limit of $LIMIT"
        fi
    done
    return "$status"
}

# Makes a file of exactly $2 bytes at $1 (sparse: nothing is written but its end).
make_file() {
    dd if=/dev/null of="$1" bs=1 seek="$2" 2>/dev/null
}

# Plants a file under, at and over the limit and checks the verdict and the words of each; checks the misuse exits.
self_test() {
    local dir plants=0 out status
    dir=$(mktemp -d "${TMPDIR:-/tmp}/check-size.XXXXXX")
    # shellcheck disable=SC2064 # expanded now: the local is gone when the trap runs
    trap "rm -rf '$dir'" EXIT

    # Each plant: its size, the exit the check must give, and what its output must hold.
    local plant bytes want pattern
    for plant in \
        "0|0|is 0 bytes, $LIMIT under" \
        "7000000|0|is 7000000 bytes, $((LIMIT - 7000000)) under" \
        "$((LIMIT - 1))|0|is $((LIMIT - 1)) bytes, 1 under" \
        "$LIMIT|1|FAIL — $dir/planted is $LIMIT bytes; under the limit of $LIMIT it must lose at least 1 " \
        "$((LIMIT + 1))|1|FAIL — $dir/planted is $((LIMIT + 1)) bytes; under the limit of $LIMIT it must lose at least 2 " \
        "12000000|1|FAIL — $dir/planted is 12000000 bytes; under the limit of $LIMIT it must lose at least $((12000000 - LIMIT + 1)) "; do
        bytes=${plant%%|*}
        plant=${plant#*|}
        want=${plant%%|*}
        pattern=${plant#*|}
        make_file "$dir/planted" "$bytes"
        status=0
        out=$(check "$dir/planted" 2>&1) || status=$?
        if [ "$status" -ne "$want" ]; then
            echo "check-size self-test: FAIL — a file of $bytes bytes gave exit $status, wanted $want:" >&2
            echo "$out" >&2
            return 1
        fi
        case "$out" in
        *"$pattern"*) ;;
        *)
            echo "check-size self-test: FAIL — a file of $bytes bytes: wanted \"$pattern\" in:" >&2
            echo "$out" >&2
            return 1
            ;;
        esac
        plants=$((plants + 1))
    done

    # Several files: one over fails the run, and the files after it are still reported.
    make_file "$dir/small" 100
    make_file "$dir/over" "$LIMIT"
    make_file "$dir/after" 200
    status=0
    out=$(check "$dir/small" "$dir/over" "$dir/after" 2>&1) || status=$?
    if [ "$status" -ne 1 ] || ! printf '%s\n' "$out" | grep -q "$dir/after is 200 bytes"; then
        echo "check-size self-test: FAIL — a run of three files with the middle one over gave exit $status:" >&2
        echo "$out" >&2
        return 1
    fi
    plants=$((plants + 1))

    # Misuse: a missing path, a directory and no argument are exit 2, never a pass.
    for plant in "$dir/missing" "$dir" ""; do
        status=0
        if [ -z "$plant" ]; then check >/dev/null 2>&1 || status=$?; else check "$plant" >/dev/null 2>&1 || status=$?; fi
        if [ "$status" -ne 2 ]; then
            echo "check-size self-test: FAIL — misuse \"$plant\" gave exit $status, wanted 2" >&2
            return 1
        fi
        plants=$((plants + 1))
    done
    echo "check-size self-test: $plants plants judged as the rule says (the limit is $LIMIT bytes: under passes, the limit itself and over fail, misuse is exit 2)"
}

case "${1:-}" in
--self-test) self_test ;;
-*)
    echo "check-size: usage: tools/check-size.sh FILE... | --self-test" >&2
    exit 2
    ;;
*) check "$@" ;;
esac
