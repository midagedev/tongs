#!/usr/bin/env bash
# The tests of `formula.sh`, which prints the Homebrew formula of a release from the release's SHA256SUMS:
#
#   tools/release/test-formula.sh
#
# What they pin:
#   - a fixture checksum file (four archives of 1.2.3, each with its own sum) gives a formula that `ruby -c` accepts where
#     ruby is installed (a structural check of the blocks stands in where it is not), with the version, the licence, the
#     `bin.install` and a `test do` in it, no placeholder left, and each sum under the url of its own OS and CPU: the
#     macOS ones (the signed archives) under `on_macos`, the Linux ones under `on_linux`, `on_arm` and `on_intel` apart;
#   - what must print nothing: a version with a `v` or two numbers, a file that is not there, a line that is not a sum, an
#     archive of another version or another target, a target with no line, a target listed twice, no arguments.
# Needs only what the script needs, plus `mktemp`, `awk` and `grep`. Runs on Linux and macOS.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
script="$root/tools/release/formula.sh"
[ -f "$script" ] || { echo "test-formula: $script is not there" >&2; exit 66; }

work="$(mktemp -d "${TMPDIR:-/tmp}/tongs-test-formula.XXXXXX")"
trap 'rm -rf "$work"' EXIT

passed=0
failed=0
ok() { passed=$((passed + 1)); }
bad() {
    failed=$((failed + 1))
    echo "FAIL $1" >&2
    if [ -n "${2:-}" ]; then
        printf '%s\n' "$2" | sed 's/^/    /' >&2
    fi
}
expect() {
    if [ "$2" = "$3" ]; then ok; else bad "$1" "wanted: $3
    got:    $2"; fi
}
contains() {
    case "$2" in
        *"$3"*) ok ;;
        *) bad "$1" "wanted to find: $3
    in:             $2" ;;
    esac
}
lacks() {
    case "$2" in
        *"$3"*) bad "$1" "did not want to find: $3
    in:                  $2" ;;
        *) ok ;;
    esac
}

# Four sums that differ from each other and are 64 lowercase hex digits each.
a64="$(printf 'a%.0s' $(seq 1 64))"
b64="$(printf 'b%.0s' $(seq 1 64))"
c64="$(printf 'c%.0s' $(seq 1 64))"
d64="$(printf 'd%.0s' $(seq 1 64))"
good="$work/SHA256SUMS"
printf '%s  tongs-1.2.3-aarch64-apple-darwin.tar.gz\n%s  tongs-1.2.3-x86_64-apple-darwin.tar.gz\n%s  tongs-1.2.3-aarch64-unknown-linux-gnu.tar.gz\n%s  tongs-1.2.3-x86_64-unknown-linux-gnu.tar.gz\n' \
    "$a64" "$b64" "$c64" "$d64" > "$good"

# run <version> <sums file>: sets rc, out, err
run() {
    set +e
    out="$(bash "$script" "$@" 2> "$work/err")"
    rc=$?
    set -e
    err="$(cat "$work/err")"
}

# --- a good run ----------------------------------------------------------------------------------------------------------
run 1.2.3 "$good"
expect "good: exit code" "$rc" "0"
expect "good: nothing on standard error" "$err" ""
lacks "good: no version line, Homebrew reads it from the URL" "$out" 'version "1.2.3"'
contains "good: the version is in the URL" "$out" 'releases/download/v1.2.3/tongs-1.2.3-aarch64-apple-darwin.tar.gz'
contains "good: the licence" "$out" 'license "MIT"'
contains "good: the class" "$out" "class Tongs < Formula"
contains "good: the binary is installed" "$out" 'bin.install "tongs"'
contains "good: the test runs the binary and checks the version" "$out" 'assert_match "tongs #{version}", shell_output("#{bin}/tongs --version")'
lacks "good: no placeholder is left" "$out" "@"
expect "good: four sums" "$(grep -c '^ *sha256 "' <<< "$out")" "4"
expect "good: four urls" "$(grep -c '^ *url "' <<< "$out")" "4"
# (OS, CPU, archive, sum) of every url, from the nesting of the blocks: the blocks are written two spaces a level.
pairs="$(awk '
    /^  on_(macos|linux) do$/ { os = $1; sub(/^on_/, "", os) }
    /^    on_(arm|intel) do$/ { cpu = $1; sub(/^on_/, "", cpu) }
    /^      url "/ { url = $2; gsub(/"/, "", url); n = split(url, parts, "/"); file = parts[n] }
    /^      sha256 "/ { sum = $2; gsub(/"/, "", sum); print os, cpu, file, sum }
' <<< "$out")"
expect "good: each sum is under its own OS, CPU and archive" "$pairs" "macos arm tongs-1.2.3-aarch64-apple-darwin.tar.gz $a64
macos intel tongs-1.2.3-x86_64-apple-darwin.tar.gz $b64
linux arm tongs-1.2.3-aarch64-unknown-linux-gnu.tar.gz $c64
linux intel tongs-1.2.3-x86_64-unknown-linux-gnu.tar.gz $d64"
contains "good: the urls are the release's own" "$out" 'url "https://github.com/midagedev/tongs/releases/download/v1.2.3/tongs-1.2.3-aarch64-apple-darwin.tar.gz"'
printf '%s\n' "$out" > "$work/tongs.rb"
if command -v ruby > /dev/null 2>&1; then
    syntax="$(ruby -c "$work/tongs.rb" 2>&1 || true)"
    expect "good: ruby -c accepts it" "$syntax" "Syntax OK"
else
    # No ruby here: every `class`, `def`, `do` has its `end`, and the lines are the ones the template has.
    opens="$(grep -c -E '^ *(class .*|def .*|.* do)$' "$work/tongs.rb")"
    closes="$(grep -c -E '^ *end$' "$work/tongs.rb")"
    expect "good: every block is closed (no ruby to run -c)" "$opens" "$closes"
fi
# The same input twice gives the same file.
run 1.2.3 "$good"
expect "good: a second run prints the same" "$out" "$(cat "$work/tongs.rb")"
# A pre-release version is a version.
sed 's/1\.2\.3/1.2.3-rc1/' "$good" > "$work/SHA256SUMS.rc"
run 1.2.3-rc1 "$work/SHA256SUMS.rc"
expect "a pre-release: exit code" "$rc" "0"
contains "a pre-release: its version" "$out" 'version "1.2.3-rc1"'

# --- what must print nothing ----------------------------------------------------------------------------------------------
refuse() { # refuse <description> <want exit code> <want text in stderr> <version> <sums file>
    local description="$1" want_rc="$2" want="$3"
    shift 3
    run "$@"
    expect "$description: exit code" "$rc" "$want_rc"
    contains "$description: named" "$err" "$want"
    expect "$description: nothing printed" "$out" ""
}
refuse "a version with a v" 65 "'v1.2.3' is not a version like 0.1.0" v1.2.3 "$good"
refuse "a version with two numbers" 65 "'1.2' is not a version" 1.2 "$good"
refuse "a version that is nothing" 65 "'' is not a version" "" "$good"
refuse "a file that is not there" 66 "$work/none is not a file" 1.2.3 "$work/none"
refuse "the file of another version" 65 "tongs-1.2.3-aarch64-apple-darwin.tar.gz is not an archive of tongs 1.2.4" 1.2.4 "$good"
printf '%s  tongs-1.2.3-aarch64-apple-darwin.tar.gz\n' "$a64" > "$work/one"
refuse "three targets missing" 65 "has no line for tongs-1.2.3-x86_64-apple-darwin.tar.gz" 1.2.3 "$work/one"
grep -v 'x86_64-unknown-linux-gnu' "$good" > "$work/three"
refuse "the last target missing" 65 "has no line for tongs-1.2.3-x86_64-unknown-linux-gnu.tar.gz" 1.2.3 "$work/three"
{ cat "$good"; printf '%s  tongs-1.2.3-aarch64-apple-darwin.tar.gz\n' "$b64"; } > "$work/twice"
refuse "a target listed twice" 65 "tongs-1.2.3-aarch64-apple-darwin.tar.gz is listed twice" 1.2.3 "$work/twice"
{ cat "$good"; printf '%s  tongs-1.2.3-x86_64-pc-windows-msvc.zip\n' "$a64"; } > "$work/windows"
refuse "an archive for a target that has none" 65 "is not an archive of tongs 1.2.3" 1.2.3 "$work/windows"
{ cat "$good"; printf '%s  THIRD-PARTY-LICENSES\n' "$a64"; } > "$work/notices"
refuse "a file of the release that is not an archive" 65 "THIRD-PARTY-LICENSES is not an archive of tongs 1.2.3" 1.2.3 "$work/notices"
sed 's/^a/A/' "$good" > "$work/upper"
refuse "an uppercase sum" 65 "not '<64 lowercase hex digits>  <file name>'" 1.2.3 "$work/upper"
sed 's/^\(.\{60\}\)....  /\1  /' "$good" > "$work/short"
refuse "a short sum" 65 "not '<64 lowercase hex digits>  <file name>'" 1.2.3 "$work/short"
sed 's/  tongs-/ tongs-/' "$good" > "$work/onespace"
refuse "one space between the sum and the name" 65 "not '<64 lowercase hex digits>  <file name>'" 1.2.3 "$work/onespace"
sed 's#  tongs-#  dist/tongs-#' "$good" > "$work/path"
refuse "a path in front of the name" 65 "is not an archive of tongs 1.2.3" 1.2.3 "$work/path"
: > "$work/empty"
refuse "an empty file" 65 "has no line for tongs-1.2.3-aarch64-apple-darwin.tar.gz" 1.2.3 "$work/empty"
# A placeholder the template has and the script does not fill stops it (a copy of the tree's two files, one more in the template).
mkdir -p "$work/copy"
cp "$script" "$root/tools/release/tongs.rb.in" "$work/copy/"
printf '# @SOMETHING_NEW@\n' >> "$work/copy/tongs.rb.in"
set +e
out="$(bash "$work/copy/formula.sh" 1.2.3 "$good" 2> "$work/err")"
rc=$?
set -e
expect "an unfilled placeholder: exit code" "$rc" "70"
contains "an unfilled placeholder: named" "$(cat "$work/err")" "a placeholder this script does not fill: @SOMETHING_NEW@"
expect "an unfilled placeholder: nothing printed" "$out" ""
set +e
bash "$script" > "$work/o" 2> "$work/e"
rc=$?
set -e
expect "no arguments: exit code" "$rc" "64"
contains "no arguments: the usage" "$(cat "$work/e")" "usage: tools/release/formula.sh VERSION SHA256SUMS"
expect "no arguments: nothing printed" "$(cat "$work/o")" ""

echo "test-formula: $passed checks passed, $failed failed"
[ "$failed" -eq 0 ]
