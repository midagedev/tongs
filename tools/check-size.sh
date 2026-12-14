#!/usr/bin/env bash
# R43 (docs/rust-quality.md): the `tongs` binary of every released target stays under 10 MB. The limit is 10,000,000
# bytes of the unpacked file (the owner's rule, 2026-12-13): a file of exactly that size is over it. This script is the
# gate: it prints each file's size and what is left under the limit, and fails when one is not under it.
#
#   tools/check-size.sh FILE...        check each FILE; exit 0 when all are under the limit, 1 when one is not, 2 on misuse
#   tools/check-size.sh --dups TRIPLE LISTING   check the duplicate budget of TRIPLE against LISTING, the
#                                      `nm -S --radix=d -C` of an unstripped build with v0 symbol names (tools/release/size-dups.sh
#                                      makes it); exit 0 within the pin, 1 over it, 2 on misuse or a TRIPLE with no pin
#   tools/check-size.sh --dups-table LISTING    print the table `bytes, copies, function` the pinned file holds
#   tools/check-size.sh --self-test    plant files at, around and over the limit and see the check fail where it must
#
# It runs in `.github/workflows/release.yml` on the unpacked binary of every target's archive right after the build and on
# the signed macOS binaries (a signature adds bytes), and in `ci.yml` on the release build of every pull request. Why the
# rule and how a change is judged against it: docs/size.md, "The gate".
#
# POSIX tools and bash 3.2, so it runs on a stock macOS as on Linux CI.

set -euo pipefail

# The limit, in bytes. One place: the workflows and the docs name the rule, not the number.
# PIN(2026-12-13): 10,000,000 bytes (the owner's rule, R43, docs/size.md "The gate"): restored from 0.1.1's provisional
# 10,250,000 after 0.1.2 brought the x86_64 Linux release binary down to 6,772,384 bytes.
LIMIT=10000000

# The duplicate budget: the summed bytes of the tongs functions (and the standard-library or serde generics built for a
# tongs type) that exist in more than DUPS_COPIES copies, drop glue left out, read from an unstripped build with v0 symbol
# names; a function counts once for all its instances, its name with the generic arguments cut. One pin per target: the
# sizes are a target's, and a target with no pin is refused by name. The functions behind the number are the rows of
# tools/release/size-dups.<TRIPLE>.tsv.
DUPS_COPIES=3
# PIN(2026-12-14): aarch64-unknown-linux-gnu, rustc 1.93.1: 647,608 bytes in 85 functions, measured twice from two unstripped
# v0 builds of the tree that makes this pin (tools/release/size-dups.sh --repin; docs/size.md, "The duplicate budget"). It
# holds the copies that are one body per type (derived readers, vtable shims) and counts a new type's copy as it counts an
# old one: add a type and the sum moves, and the new pin comes with a PIN line that says why.
DUPS_PIN_AARCH64_LINUX=647608

# Prints the size of the file at $1 in bytes.
size_of() {
    wc -c <"$1" | tr -d ' '
}

# Checks the files given; prints one line each and returns 0 or 1 (2 for a path that is not a file).
check() {
    local file size status=0
    if [ "$#" -eq 0 ]; then
        echo "check-size: usage: tools/check-size.sh FILE... | --dups TRIPLE LISTING | --dups-table LISTING | --self-test" >&2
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

# Prints the duplicate table of the listing $2: "bytes<TAB>copies<TAB>function" for each function in more than $1 copies,
# the biggest first. A symbol is a tongs one when its name, generic arguments included, has a path in tongs, tongs_core or
# tongs_tui; drop glue is left out (a type's drop glue is one copy, however many types there are); two symbols are copies
# of one function when their names are the same with every generic argument cut.
dups_table() {
    awk -v MIN="$1" '
    function strip(text,    i, c, depth, out) {
        out = ""
        depth = 0
        for (i = 1; i <= length(text); i++) {
            c = substr(text, i, 1)
            if (c == "<") depth++
            else if (c == ">") depth--
            else if (depth == 0) out = out c
        }
        return out
    }
    function identity(name,    i, c, depth, shut, inner, rest, cut, head, trait) {
        if (substr(name, 1, 1) != "<") return strip(name)
        depth = 0
        shut = 0
        for (i = 1; i <= length(name); i++) {
            c = substr(name, i, 1)
            if (c == "<") depth++
            else if (c == ">") {
                depth--
                if (depth == 0) { shut = i; break }
            }
        }
        if (shut == 0) return strip(name)
        inner = substr(name, 2, shut - 2)
        rest = substr(name, shut + 1)
        depth = 0
        cut = 0
        for (i = 1; i <= length(inner) - 3; i++) {
            c = substr(inner, i, 1)
            if (c == "<") depth++
            else if (c == ">") depth--
            else if (depth == 0 && substr(inner, i, 4) == " as ") { cut = i; break }
        }
        if (cut == 0) { head = inner; trait = "" }
        else { head = substr(inner, 1, cut - 1); trait = substr(inner, cut + 4) }
        return "<" strip(head) " as " strip(trait) ">" strip(rest)
    }
    $3 ~ /^[tTwW]$/ {
        name = $4
        for (i = 5; i <= NF; i++) name = name " " $i
        if (name !~ /(^|[^A-Za-z0-9_])tongs(_core|_tui)?::/) next
        if (name ~ /^core::ptr::drop_in_place::/) next
        id = identity(name)
        copies[id]++
        bytes[id] += $2
    }
    END {
        for (id in copies) if (copies[id] > MIN) printf "%d\t%d\t%s\n", bytes[id], copies[id], id
    }' "$2" | LC_ALL=C sort -t "$(printf '\t')" -k1,1nr -k3,3
}

# Judges the listing $2 of target $1 against the pinned table $3 and the pin $4 (bytes); returns 0 within the pin, 1 over
# it with the functions that grew named, 2 for input that is not a v0 listing, or a table and a pin that disagree.
dups_check() {
    local triple=$1 listing=$2 table=$3 pin=$4 now total pinned
    if [ ! -f "$listing" ]; then
        echo "check-size: $listing is not a file — pass the listing of tools/release/size-dups.sh" >&2
        return 2
    fi
    if [ ! -f "$table" ]; then
        echo "check-size: $table is not a file — the pinned table of $triple is missing" >&2
        return 2
    fi
    if ! grep -q '::<tongs' "$listing"; then
        echo "check-size: $listing has no tongs instance with its arguments — it is not the \`nm -S --radix=d -C\` of an unstripped build with v0 symbol names (tools/release/size-dups.sh)" >&2
        return 2
    fi
    pinned=$(awk -F'\t' '{ t += $1 } END { print t + 0 }' "$table")
    if [ "$pinned" -ne "$pin" ]; then
        echo "check-size: the table $table sums to $pinned bytes and the pin of $triple says $pin — move them together" >&2
        return 2
    fi
    now=$(mktemp "${TMPDIR:-/tmp}/check-size-dups.XXXXXX")
    dups_table "$DUPS_COPIES" "$listing" >"$now"
    total=$(awk -F'\t' '{ t += $1 } END { print t + 0 }' "$now")
    if [ "$total" -le "$pin" ]; then
        echo "check-size: dups: $triple has $total bytes in tongs functions of more than $DUPS_COPIES copies, $((pin - total)) under the pin of $pin"
        rm -f "$now"
        return 0
    fi
    echo "check-size: FAIL — dups: $triple has $total bytes in tongs functions of more than $DUPS_COPIES copies, $((total - pin)) over the pin of $pin (docs/size.md, \"The duplicate budget\"); these grew:" >&2
    awk -F'\t' 'NR == FNR { was[$3] = $1; copies[$3] = $2; next }
        !($3 in was) { printf "%d\t  %s: new, %d bytes in %d copies\n", $1, $3, $1, $2; next }
        $1 > was[$3] { printf "%d\t  %s: %d bytes in %d copies, was %d in %d (+%d)\n", $1 - was[$3], $3, $1, $2, was[$3], copies[$3], $1 - was[$3] }' "$table" "$now" |
        LC_ALL=C sort -t "$(printf '\t')" -k1,1nr | cut -f2- >&2
    rm -f "$now"
    return 1
}

# Pin and table of the target $1, or exit 2 by name: the pins are a target's own sizes.
dups_for() {
    local triple=$1 listing=$2 pin
    case "$triple" in
    aarch64-unknown-linux-gnu) pin=$DUPS_PIN_AARCH64_LINUX ;;
    *)
        echo "check-size: no duplicate pin for $triple — only aarch64-unknown-linux-gnu has one; measure the target with tools/release/size-dups.sh --repin and pin it" >&2
        return 2
        ;;
    esac
    dups_check "$triple" "$listing" "$(dirname "$0")/release/size-dups.$triple.tsv" "$pin"
}

# Makes a file of exactly $2 bytes at $1 (sparse: nothing is written but its end).
make_file() {
    dd if=/dev/null of="$1" bs=1 seek="$2" 2>/dev/null
}

DUPS_PLANTS=0

# Writes a planted listing at $1: four copies of one tongs function (100 bytes each), five of a serde generic built for a
# tongs type (40 each), three of a function that is under the line, and the lines the budget must not count.
plant_listing() {
    local file=$1 a=${2:-100} copy
    : >"$file"
    for copy in A B C D; do
        printf '0000000000401000 %d t <tongs_core::entry::line::TopFields>::read_as::<tongs_core::entry::%sEntry>\n' "$a" "$copy" >>"$file"
    done
    for copy in A B C D E; do
        printf '0000000000402000 40 t <core::marker::PhantomData<tongs_core::wire::%s> as serde_core::de::DeserializeSeed>::deserialize::<&mut serde_json::de::Deserializer<serde_json::read::StrRead>>\n' "$copy" >>"$file"
    done
    for copy in A B C; do
        printf '0000000000403000 70 t tongs_core::tools::support::parse_args::<tongs_core::tools::%sArgs>\n' "$copy" >>"$file"
    done
    for copy in A B C D E F G H; do
        printf '0000000000404000 90 t core::ptr::drop_in_place::<tongs_core::entry::%sEntry>\n' "$copy" >>"$file"
        printf '0000000000405000 90 t <alloc::vec::Vec<u8>>::push_within::<serde_json::value::Value%s>\n' "$copy" >>"$file"
    done
    printf '                 U memcpy\n0000000000406000 50 d tongs_core::entry::line::STATE::<tongs_core::entry::AEntry>\n' >>"$file"
}

# Judges $1 (a listing) against the table $2 and the pin $3: it must give exit $4 and say $5 in what it prints.
expect_dups() {
    local listing=$1 table=$2 pin=$3 want=$4 pattern=$5 out status=0
    out=$(dups_check planted "$listing" "$table" "$pin" 2>&1) || status=$?
    if [ "$status" -ne "$want" ]; then
        echo "check-size self-test: FAIL — the duplicate budget gave exit $status, wanted $want, for \"$pattern\":" >&2
        echo "$out" >&2
        return 1
    fi
    case "$out" in
    *"$pattern"*) ;;
    *)
        echo "check-size self-test: FAIL — the duplicate budget: wanted \"$pattern\" in:" >&2
        echo "$out" >&2
        return 1
        ;;
    esac
    DUPS_PLANTS=$((DUPS_PLANTS + 1))
}

dups_self_test() {
    local dir=$1
    plant_listing "$dir/dups.nm"
    dups_table "$DUPS_COPIES" "$dir/dups.nm" >"$dir/dups.tsv"
    if [ "$(wc -l <"$dir/dups.tsv" | tr -d ' ')" -ne 2 ]; then
        echo "check-size self-test: FAIL — the planted listing should hold two functions in more than $DUPS_COPIES copies:" >&2
        cat "$dir/dups.tsv" >&2
        return 1
    fi
    expect_dups "$dir/dups.nm" "$dir/dups.tsv" 600 0 "has 600 bytes in tongs functions of more than $DUPS_COPIES copies, 0 under the pin of 600" || return 1

    # One copy grows by 10 bytes: over the pin, and the function is named with its new and old figures.
    plant_listing "$dir/grown.nm" 110
    expect_dups "$dir/grown.nm" "$dir/dups.tsv" 600 1 "TopFields as >::read_as::: 440 bytes in 4 copies, was 400 in 4 (+40)" || return 1
    expect_dups "$dir/grown.nm" "$dir/dups.tsv" 600 1 "over the pin of 600" || return 1

    # A fifth copy, a fourth copy of a function that had three, a function the table does not know: each is named.
    cp "$dir/dups.nm" "$dir/more.nm"
    printf '0000000000407000 100 t <tongs_core::entry::line::TopFields>::read_as::<tongs_core::entry::EEntry>\n' >>"$dir/more.nm"
    expect_dups "$dir/more.nm" "$dir/dups.tsv" 600 1 "TopFields as >::read_as::: 500 bytes in 5 copies, was 400 in 4 (+100)" || return 1
    cp "$dir/dups.nm" "$dir/fourth.nm"
    printf '0000000000407000 70 t tongs_core::tools::support::parse_args::<tongs_core::tools::DArgs>\n' >>"$dir/fourth.nm"
    expect_dups "$dir/fourth.nm" "$dir/dups.tsv" 600 1 "tongs_core::tools::support::parse_args::: new, 280 bytes in 4 copies" || return 1

    # A function that falls to three copies leaves the sum, so a lower figure passes with room to spare.
    grep -v 'DEntry>$' "$dir/dups.nm" >"$dir/fewer.nm"
    expect_dups "$dir/fewer.nm" "$dir/dups.tsv" 600 0 "has 200 bytes in tongs functions of more than $DUPS_COPIES copies, 400 under the pin of 600" || return 1

    # Misuse: a listing that is not v0, a table that disagrees with its pin, a missing table, a missing listing.
    grep -v '::<tongs' "$dir/dups.nm" >"$dir/legacy.nm"
    expect_dups "$dir/legacy.nm" "$dir/dups.tsv" 600 2 "not the \`nm -S --radix=d -C\` of an unstripped build with v0 symbol names" || return 1
    expect_dups "$dir/dups.nm" "$dir/dups.tsv" 599 2 "sums to 600 bytes and the pin of planted says 599" || return 1
    expect_dups "$dir/dups.nm" "$dir/missing.tsv" 600 2 "is not a file" || return 1
    expect_dups "$dir/missing.nm" "$dir/dups.tsv" 600 2 "is not a file" || return 1
    local out status=0
    out=$(dups_for x86_64-unknown-linux-gnu "$dir/dups.nm" 2>&1) || status=$?
    case "$status:$out" in
    2:*"no duplicate pin for x86_64-unknown-linux-gnu"*) DUPS_PLANTS=$((DUPS_PLANTS + 1)) ;;
    *)
        echo "check-size self-test: FAIL — a target with no pin gave exit $status: $out" >&2
        return 1
        ;;
    esac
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

    # The duplicate budget, from planted listings (nm -S --radix=d -C lines: address, size, type, name).
    dups_self_test "$dir" || return 1
    plants=$((plants + DUPS_PLANTS))
    echo "check-size self-test: $plants plants judged as the rule says (the limit is $LIMIT bytes: under passes, the limit itself and over fail, misuse is exit 2; the duplicate budget passes within its pin and names what grew over it)"
}

case "${1:-}" in
--self-test) self_test ;;
--dups)
    if [ "$#" -ne 3 ]; then
        echo "check-size: usage: tools/check-size.sh --dups TRIPLE LISTING" >&2
        exit 2
    fi
    dups_for "$2" "$3"
    ;;
--dups-table)
    if [ "$#" -ne 2 ] || [ ! -f "$2" ]; then
        echo "check-size: usage: tools/check-size.sh --dups-table LISTING (a file)" >&2
        exit 2
    fi
    dups_table "$DUPS_COPIES" "$2"
    ;;
-*)
    echo "check-size: usage: tools/check-size.sh FILE... | --dups TRIPLE LISTING | --dups-table LISTING | --self-test" >&2
    exit 2
    ;;
*) check "$@" ;;
esac
