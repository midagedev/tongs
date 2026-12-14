#!/usr/bin/env bash
# The duplicate budget of the release binary (docs/size.md, "The duplicate budget"): builds the `tongs` binary unstripped
# with v0 symbol names in its own target directory, lists its symbols with `nm -S --radix=d -C`, and holds the summed
# bytes of the tongs functions that exist in more than three copies to the pin of the target
# (`tools/check-size.sh --dups`). Linux only: it needs GNU `nm`, which reads v0 names.
#
#   tools/release/size-dups.sh            build, list and check; exit 0 within the pin, 1 over it (the functions that grew
#                                         are named), 2 for a target with no pin or a listing that is not a v0 one
#   tools/release/size-dups.sh --repin    build, list and write the table of this target, the numbers to put in the pin
#   tools/release/size-dups.sh --listing FILE   check a listing that exists, without a build
#
# The unstripped build is a second build of the release profile (about 80 s on a warm cache of a 20-core machine), so the
# release flow runs this script once, where `check-size.sh` runs on every pull request.

set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
check="$root/tools/check-size.sh"
triple="${TONGS_SIZE_TARGET:-$(rustc -vV | sed -n 's/^host: //p')}"
dir="$root/target/size-dups"

listing=""
repin=0
case "${1:-}" in
"") ;;
--repin) repin=1 ;;
--listing)
    [ "$#" -eq 2 ] || { echo "size-dups: usage: --listing FILE" >&2; exit 2; }
    listing="$2"
    ;;
*)
    echo "size-dups: usage: tools/release/size-dups.sh [--repin | --listing FILE]" >&2
    exit 2
    ;;
esac

if [ -z "$listing" ]; then
    command -v nm > /dev/null || { echo "size-dups: nm is not installed" >&2; exit 66; }
    mkdir -p "$dir"
    started=$(date +%s)
    (
        cd "$root"
        RUSTFLAGS="-C symbol-mangling-version=v0" cargo rustc -q --release --locked --target-dir "$dir" -p tongs-cli --bin tongs -- -C strip=none
    )
    nm -S --radix=d -C "$dir/release/tongs" > "$dir/listing.nm"
    echo "size-dups: built and listed in $(($(date +%s) - started)) s"
    listing="$dir/listing.nm"
fi

if [ "$repin" -eq 1 ]; then
    table="$root/tools/release/size-dups.$triple.tsv"
    "$check" --dups-table "$listing" > "$table"
    awk -F'\t' '{ t += $1 } END { printf "size-dups: %s holds %d functions, %d bytes: put the bytes in the pin of %s\n", FILENAME, NR, t, "tools/check-size.sh" }' "$table"
    exit 0
fi

"$check" --dups "$triple" "$listing"
