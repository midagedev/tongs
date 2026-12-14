#!/usr/bin/env bash
# The text rules of AGENTS.md that a scan of the files can hold:
#   private details  no local path with a person's name, no tailnet or private-network address, no credential, and no
#                    word from the maintainer's own list (`TONGS_PRIVATE_WORDS`, below) in any file of the repository;
#   TODO             no `TODO` or `FIXME` that does not name a tracker item, `TODO(#123)`;
#   PIN              a `PIN(` or `RE-PIN(` note opens with its date, `PIN(2026-12-13, why)` (R21); which constant needs
#                    one is a review item. The marker named in code font or quotes, as here, is the word, not a note.
# A placeholder a test or a document needs (a person called `ada`, `10.0.0.1`, `machine.ts.net`) is in the lists below;
# a new one is added there, in the change that needs it, which is the visible decision. A real conversation in a fixture
# cannot be scanned for and stays a review item, and so does "English in code, docs and commit text": Korean is test data
# in fifty-odd files (width, input method, the language setting), so a scan for Hangul cannot tell data from prose.
#
#   tools/check-text.sh [ROOT]      scan the files of ROOT (default: the repository): the tracked ones and the new ones
#                                   git does not ignore, or every file when ROOT is not a git tree; exit 0 clean, 1 on a
#                                   finding, 2 on misuse
#   tools/check-text.sh --self-test plant each kind of finding in a scratch tree and see the scan fail on it
#
# `TONGS_PRIVATE_WORDS=FILE` names a file of words, one a line (a machine's name, a host, a person), that no file of the
# repository may hold, case aside. The list is the maintainer's own and is never committed: a repository file that named
# those words would be the leak. Unset, that rule does nothing.
#
# Skipped: the generated THIRD-PARTY-LICENSES (other people's text), Cargo.lock, binary files and this script, which
# names the patterns. POSIX tools, perl and bash 3.2, so it runs on a stock macOS as on Linux CI.

set -euo pipefail

# Names a person, a folder or a machine may have in a test or a document: placeholders, not people.
NAMES='a ada alice bob example link mac-user me name p peter runner test tongs u user x you'
# Tailnet names that are placeholders.
HOSTS='machine.ts.net'
# Private-network addresses that are test inputs, range ends or the VM lane's gateway: the ones the tree holds.
ADDRS='10.0.0.0 10.0.0.1 10.0.0.5 10.0.2.2 10.0.3.7 10.255.255.255 100.64.0.0 100.64.0.1 100.100.1.2 100.127.255.255 172.16.0.0 172.16.0.1 172.16.4.4 172.31.255.255 192.168.0.0 192.168.0.1 192.168.1.5 192.168.255.255'

# The files of the absolute path $1, NUL-separated and relative to it, minus the skipped ones.
files() {
    local root=$1
    if [ "$(git -C "$root" rev-parse --show-toplevel 2>/dev/null)" = "$root" ]; then
        git -C "$root" ls-files -z --cached --others --exclude-standard
    else
        (cd "$root" && find . \( -name .git -o -name target \) -prune -o -type f -print0)
    fi | perl -0ne 'chomp; s|^\./||; print "$_\0" unless m{^(THIRD-PARTY-LICENSES|Cargo\.lock|tools/check-text\.sh)$}'
}

# `path:line:match` for each match of the extended regex $2 in the files of $1; nothing when there is none.
matches() {
    local root=$1
    (cd "$root" && files "$root" | xargs -0 grep -HInoE -e "$2" -- 2>/dev/null) || true
}

# Prints the matches whose last `/`-, `\`- or `:`-free word is not in the space-separated list $2; the match is the
# third `:`-field on.
not_listed() {
    awk -F: -v ok=" $1 " '{ m = $0; sub(/^[^:]*:[^:]*:/, "", m); w = m; sub(/^.*[\/\\]/, "", w); if (index(ok, " " w " ") == 0) print }'
}

# Scans $1; prints `path:line: rule: what` per finding and returns 1 when there is one.
scan() {
    local root=$1 out
    if [ -n "${TONGS_PRIVATE_WORDS:-}" ] && [ ! -f "$TONGS_PRIVATE_WORDS" ]; then
        echo "check-text: TONGS_PRIVATE_WORDS names $TONGS_PRIVATE_WORDS, which is not a file" >&2
        return 2
    fi
    out=$(
        matches "$root" '(/Users|/home)/[A-Za-z0-9][A-Za-z0-9_.-]*|[A-Za-z]:\\Users\\[A-Za-z0-9][A-Za-z0-9_.-]*' | not_listed "$NAMES" |
            sed -E 's|^([^:]*:[0-9]+):(.*)$|\1: private: a local path with a name in it, `\2` — use a placeholder from tools/check-text.sh|'
        matches "$root" '[A-Za-z0-9.-]+\.ts\.net' | not_listed "$HOSTS" |
            sed -E 's|^([^:]*:[0-9]+):(.*)$|\1: private: a tailnet host, `\2` — use machine.ts.net|'
        matches "$root" '(10\.[0-9]{1,3}|192\.168|172\.(1[6-9]|2[0-9]|3[01])|100\.(6[4-9]|[7-9][0-9]|1[01][0-9]|12[0-7]))\.[0-9]{1,3}\.[0-9]{1,3}' | not_listed "$ADDRS" |
            sed -E 's|^([^:]*:[0-9]+):(.*)$|\1: private: a private-network address, `\2` — use one of the placeholders in tools/check-text.sh|'
        matches "$root" 'sk-[A-Za-z0-9_-]{20,}|gh[pousr]_[A-Za-z0-9]{30,}|github_pat_[A-Za-z0-9_]{20,}|AKIA[0-9A-Z]{16}|xox[abprs]-[A-Za-z0-9-]{10,}|-----BEGIN [A-Z ]*PRIVATE KEY-----|Bearer [A-Za-z0-9._~+/-]{24,}' |
            sed -E 's|^([^:]*:[0-9]+):.*$|\1: private: a credential-shaped string — a fixture holds none|'
        if [ -n "${TONGS_PRIVATE_WORDS:-}" ]; then
            (cd "$root" && files "$root" | xargs -0 grep -HInowiF -f "$TONGS_PRIVATE_WORDS" -- 2>/dev/null) |
                sed -E 's|^([^:]*:[0-9]+):.*$|\1: private: a word from TONGS_PRIVATE_WORDS|' || true
        fi
        (cd "$root" && files "$root" | xargs -0 grep -HInw -e TODO -e FIXME -- 2>/dev/null |
            awk '{ rest = $0; sub(/^[^:]*:[^:]*:/, "", rest); gsub(/(TODO|FIXME)\(#[0-9]+\)/, "", rest); gsub(/`(TODO|FIXME)`/, "", rest);
                   if (rest ~ /(^|[^A-Za-z0-9_])(TODO|FIXME)([^A-Za-z0-9_]|$)/) { split($0, p, ":"); printf "%s:%s: todo: a TODO or FIXME with no tracker item — write TODO(#123) or do it\n", p[1], p[2] } }') || true
        (cd "$root" && files "$root" | xargs -0 grep -HInE -e '(^|[^A-Za-z0-9_])PIN\(' -- 2>/dev/null |
            awk '{ rest = $0; sub(/^[^:]*:[^:]*:/, "", rest); gsub(/PIN\((YYYY-MM-DD|[0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9])[,)]/, "", rest); gsub(/PIN\(["`]/, "", rest);
                   if (rest ~ /(^|[^A-Za-z0-9_])PIN\(/) { split($0, p, ":"); printf "%s:%s: pin: a PIN( note with no date — write PIN(YYYY-MM-DD, why)\n", p[1], p[2] } }') || true
    )
    if [ -n "$out" ]; then
        printf '%s\n' "$out" | LC_ALL=C sort -u
        return 1
    fi
    echo "check-text: $(files "$root" | tr -cd '\0' | wc -c | tr -d ' ') files, no private detail, no TODO without a tracker item, every PIN dated"
}

# Plants each kind of finding in a scratch tree and checks the scan fails on it and names the file and the rule; checks
# that placeholders and the allowed forms pass.
self_test() {
    local dir plants=0 words key
    dir=$(mktemp -d "${TMPDIR:-/tmp}/check-text.XXXXXX")
    # shellcheck disable=SC2064 # expanded now: the local is gone when the trap runs
    trap "rm -rf '$dir'" EXIT
    mkdir -p "$dir/src"
    # What passes: placeholder names and addresses, a described word, a TODO with its tracker item, words in a skipped file.
    {
        echo 'let home = "/home/u/.config"; let mac = "/Users/ada"; let win = "C:\Users\bob";'
        echo 'let host = "machine.ts.net"; let gateway = "10.0.2.2"; let edge = "192.168.255.255";'
        echo '// TODO(#12): the tracker item names it. A `TODO` in code font is the word, not a note. FLAG_TODO_RELEVANT.'
        echo '// A public address, 8.8.8.8, a short token sk-short and a word ending in sk-: none is a finding.'
        echo '// PIN(2026-12-13, issue #1): dated. RE-PIN(2026-12-13, why): dated. The form is PIN(YYYY-MM-DD). The marker `PIN(` in code font, and "PIN(" in quotes, name it.'
    } >"$dir/src/ok.rs"
    printf '/home/someone/x TODO\n' >"$dir/THIRD-PARTY-LICENSES"
    if ! scan "$dir" >"$dir/out" 2>&1; then
        echo "check-text self-test: FAIL — the clean tree was refused:" >&2
        cat "$dir/out" >&2
        return 1
    fi
    plants=$((plants + 1))

    # Each plant: the text of one line, the rule the scan must name for it.
    key=$(printf 'a%.0s' $(seq 1 24))
    local plant text rule
    for plant in \
        'private|let p = "/home/jsmith/work";' \
        'private|let p = "/Users/jsmith/work";' \
        'private|let p = "C:\Users\jsmith\work";' \
        'private|let h = "devbox.tail1234.ts.net";' \
        'private|let a = "192.168.1.37";' \
        'private|let a = "100.101.102.103";' \
        "private|let k = \"sk-$key\";" \
        "private|let k = \"ghp_$key$(printf 'b%.0s' $(seq 1 12))\";" \
        'private|-----BEGIN OPENSSH PRIVATE KEY-----' \
        'private|let k = "AKIA0123456789ABCDEF";' \
        'todo|// TODO: handle this later' \
        'todo|// FIXME something is off here' \
        'todo|// TODO(someone): no tracker number' \
        'pin|// PIN(12-13): a short date' \
        'pin|// RE-PIN(soon, why): no date'; do
        rule=${plant%%|*}
        text=${plant#*|}
        printf '%s\n' "$text" >"$dir/src/planted.rs"
        if scan "$dir" >"$dir/out" 2>&1; then
            echo "check-text self-test: FAIL — the plant was not caught: $text" >&2
            return 1
        fi
        if ! grep -q "^src/planted.rs:1: $rule: " "$dir/out"; then
            echo "check-text self-test: FAIL — expected a $rule finding at src/planted.rs:1 for \`$text\`, got:" >&2
            cat "$dir/out" >&2
            return 1
        fi
        plants=$((plants + 1))
    done
    rm "$dir/src/planted.rs"

    # The maintainer's word list: a word in the list fails, the same file passes without the variable, a missing list is misuse.
    words="$dir/words.txt"
    printf 'quokka\n' >"$words"
    printf 'the Quokka box\n' >"$dir/src/planted.rs"
    if TONGS_PRIVATE_WORDS="$words" scan "$dir" >"$dir/out" 2>&1 || ! grep -q '^src/planted.rs:1: private: a word from TONGS_PRIVATE_WORDS' "$dir/out"; then
        echo "check-text self-test: FAIL — a word from the private list was not caught:" >&2
        cat "$dir/out" >&2
        return 1
    fi
    scan "$dir" >/dev/null 2>&1 || {
        echo "check-text self-test: FAIL — the private list's word failed without the list" >&2
        return 1
    }
    local status=0
    TONGS_PRIVATE_WORDS="$dir/missing" scan "$dir" >/dev/null 2>&1 || status=$?
    if [ "$status" -ne 2 ]; then
        echo "check-text self-test: FAIL — a missing word list gave exit $status, wanted 2" >&2
        return 1
    fi
    plants=$((plants + 2))
    echo "check-text self-test: $plants plants judged as the rule says (each kind of finding fails, placeholders and the tracker form pass, a missing list is exit 2)"
}

case "${1:-}" in
--self-test) self_test ;;
-*)
    echo "check-text: usage: tools/check-text.sh [ROOT] | --self-test" >&2
    exit 2
    ;;
*)
    root=${1:-$(dirname "$0")/..}
    if [ ! -d "$root" ]; then
        echo "check-text: $root is not a directory" >&2
        exit 2
    fi
    scan "$(cd "$root" && pwd -P)"
    ;;
esac
