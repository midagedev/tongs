#!/usr/bin/env bash
# Prints the Homebrew formula of one release, for the tap `midagedev/homebrew-tap`, from the release's own checksum file:
#
#   tools/release/formula.sh VERSION SHA256SUMS > Formula/tongs.rb
#
# VERSION is the version without a `v` (0.1.0). SHA256SUMS is the file of the release (`gh release download vVERSION
# --pattern SHA256SUMS`): the sums of the archives as released, which for macOS are the signed ones. The template is
# `tongs.rb.in` next to this script; its four archives and their sums are filled from the file, and the script stops with
# a named line, printing nothing, when the file is not exactly the four archives of that version:
#   a version that is not X.Y.Z (a `v` in front, two numbers); a line that is not `<64 lowercase hex>  <file name>`; an
#   archive name that is not one of the four targets of that version; a target with no line, or with two.
# Nothing is written but standard output, and nothing is fetched: what the formula says is what the file says.
set -euo pipefail

usage="usage: tools/release/formula.sh VERSION SHA256SUMS"
fail() { echo "formula: $*" >&2; exit "${2:-65}"; }
[ "$#" -eq 2 ] || fail "$usage" 64
version="$1"
sums="$2"
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
template="$here/tongs.rb.in"

[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-+][0-9A-Za-z.-]+)?$ ]] \
    || fail "'$version' is not a version like 0.1.0 (no leading v)"
[ -f "$sums" ] || fail "$sums is not a file" 66
[ -f "$template" ] || fail "$template is not there" 66

targets=(aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-gnu x86_64-unknown-linux-gnu)
# One variable per target, in the order of `targets`.
sum_aarch64_apple_darwin=""
sum_x86_64_apple_darwin=""
sum_aarch64_unknown_linux_gnu=""
sum_x86_64_unknown_linux_gnu=""

lineno=0
while IFS= read -r line || [ -n "$line" ]; do
    lineno=$((lineno + 1))
    [[ "$line" =~ ^([0-9a-f]{64})\ \ ([^[:space:]]+)$ ]] \
        || fail "$sums:$lineno: not '<64 lowercase hex digits>  <file name>': $line"
    sum="${BASH_REMATCH[1]}"
    file="${BASH_REMATCH[2]}"
    found=""
    for target in "${targets[@]}"; do
        if [ "$file" = "tongs-$version-$target.tar.gz" ]; then found="$target"; fi
    done
    [ -n "$found" ] || fail "$sums:$lineno: $file is not an archive of tongs $version for one of: ${targets[*]}"
    var="sum_${found//-/_}"
    [ -z "${!var}" ] || fail "$sums:$lineno: $file is listed twice"
    printf -v "$var" '%s' "$sum"
done < "$sums"

for target in "${targets[@]}"; do
    var="sum_${target//-/_}"
    [ -n "${!var}" ] || fail "$sums has no line for tongs-$version-$target.tar.gz"
done

text="$(cat "$template")"
# Homebrew reads a plain X.Y.Z from the archive URL, and `brew audit --strict` calls an explicit `version` that repeats
# it redundant; a pre-release suffix is not read that way, so only then is the line written.
if [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    text="${text//@VERSION_LINE@/}"
else
    text="${text//@VERSION_LINE@/  version \"$version\"
}"
fi
text="${text//@VERSION@/$version}"
text="${text//@SHA256_AARCH64_APPLE_DARWIN@/$sum_aarch64_apple_darwin}"
text="${text//@SHA256_X86_64_APPLE_DARWIN@/$sum_x86_64_apple_darwin}"
text="${text//@SHA256_AARCH64_UNKNOWN_LINUX_GNU@/$sum_aarch64_unknown_linux_gnu}"
text="${text//@SHA256_X86_64_UNKNOWN_LINUX_GNU@/$sum_x86_64_unknown_linux_gnu}"
# A placeholder the template has and this script does not fill must stop it, not reach the tap.
[[ "$text" != *@[A-Z0-9_]*@* ]] || fail "the template has a placeholder this script does not fill: $(grep -o '@[A-Z0-9_]*@' <<< "$text" | head -n 1)" 70
printf '%s\n' "$text"
