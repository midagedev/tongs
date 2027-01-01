#!/usr/bin/env bash
# The structure rules of AGENTS.md and docs/rust-quality.md that the manifests and the CI wiring can hold:
#   R1   every crate root has `#![forbid(unsafe_code)]`, and the workspace lints forbid `unsafe_code`;
#   R33  every crate takes the workspace lints (`[lints] workspace = true`), so no crate sets its own levels;
#   R34  no rustfmt.toml, no `#![feature]`, no RUSTC_BOOTSTRAP, and one pinned stable release in rust-toolchain.toml that
#        `rust-version` follows;
#   R35  every dependency declared with its own version has a comment above it that starts with its name and names a
#        licence (the one-line reason follows it), in the workspace table and in a crate's own tables alike;
#   AGENTS.md  `[profile.release]` keeps `panic = "unwind"`, and every tools/check-*.sh runs with `--self-test` in the
#        justfile and in CI (tools/strip-comments.py, tools/bench/harbor/report.py and tongs_command.py, tools/explore/*.py too), so a check that exists is a
#        check that runs.
#
#   tools/check-shape.sh [ROOT]      check ROOT (default: the repository); exit 0 clean, 1 on a finding, 2 on misuse
#   tools/check-shape.sh --self-test plant each kind of finding in a scratch tree and see the check fail on it
#
# POSIX awk, perl and bash 3.2, so it runs on a stock macOS as on Linux CI.

set -euo pipefail

# Every dependency with its own version needs the comment block above it to start `# NAME:` (or `# NAME,`) and to name a
# licence. A dependency that is `workspace = true` or a `path` one needs none of its own: the workspace table holds it.
read -r -d '' DEPS <<'AWK' || true
FNR == 1 { sect = ""; block = ""; first = "" }
/^\[/ { sect = $0; block = ""; first = ""; next }
/^#/ { if (block == "") first = $0; block = block $0 "\n"; next }
/^[ \t]*$/ { block = ""; first = ""; next }
sect ~ /dependencies\]$/ && /^[A-Za-z0-9_-]+([.][a-z]+)?[ \t]*=/ {
    name = $0; sub(/[.= \t].*/, "", name)
    own = ($0 ~ /version[ \t]*=/ || $0 ~ /=[ \t]*"/) && $0 !~ /workspace[ \t]*=[ \t]*true/ && $0 !~ /[.]workspace/ && $0 !~ /path[ \t]*=/
    if (own) {
        if (first !~ "^# " name "[:,]") printf "%s:%d: R35: %s has no comment starting \"# %s:\" with its licence and its reason\n", FILENAME, FNR, name, name
        else if (block !~ /(MIT|Apache-2[.]0|BSD|ISC|Zlib|Unicode|Unlicense)/) printf "%s:%d: R35: the comment of %s names no licence (MIT, Apache-2.0, BSD, ISC, Zlib or Unicode)\n", FILENAME, FNR, name
    }
    block = ""; first = ""
}
AWK

# Prints `path:line: rule: what` per finding of the tree at the absolute path $1.
scan() {
    cd "$1"
    local f w channel rv
    for f in crates/*/Cargo.toml; do
        awk '/^\[/ { s = $0 } s == "[lints]" && /^workspace[ \t]*=[ \t]*true/ { ok = 1 } END { exit !ok }' "$f" ||
            echo "$f:1: R33: no [lints] workspace = true — every crate takes the workspace lints"
    done
    awk '/^\[workspace[.]lints[.]rust\]/ { s = 1; next } /^\[/ { s = 0 } s && /^unsafe_code[ \t]*=[ \t]*"forbid"/ { ok = 1 } END { exit !ok }' Cargo.toml ||
        echo 'Cargo.toml:1: R1: [workspace.lints.rust] does not set unsafe_code = "forbid"'
    for f in $(find crates -maxdepth 3 \( -name lib.rs -o -name main.rs -o -name build.rs \) | LC_ALL=C sort); do
        grep -q '^#!\[forbid(unsafe_code)\]' "$f" || echo "$f:1: R1: the crate root has no #![forbid(unsafe_code)]"
    done
    for f in rustfmt.toml .rustfmt.toml; do
        [ ! -e "$f" ] || echo "$f:1: R34: rustfmt runs with its defaults — no rustfmt.toml"
    done
    { grep -rnE '#!\[feature|RUSTC_BOOTSTRAP' Cargo.toml rust-toolchain.toml justfile crates .github .cargo tools 2>/dev/null || true; } |
        { grep -v '^tools/check-shape\.sh:' || true; } |
        sed -E 's|^([^:]*:[0-9]+):.*$|\1: R34: no #![feature] and no RUSTC_BOOTSTRAP — the toolchain is a stable channel|'
    channel=$(sed -n 's/^channel[ \t]*=[ \t]*"\(.*\)"/\1/p' rust-toolchain.toml)
    case "$channel" in
    [0-9]*.[0-9]*.[0-9]*) ;;
    *) echo "rust-toolchain.toml:1: R34: the channel \"$channel\" is not one pinned stable release (N.N.N)" ;;
    esac
    rv=$(sed -n '/^\[workspace\.package\]/,/^\[[a-z]/s/^rust-version[ \t]*=[ \t]*"\(.*\)"/\1/p' Cargo.toml)
    [ "${channel%.*}" = "$rv" ] || echo "Cargo.toml:1: R34: rust-version \"$rv\" is not the major.minor of rust-toolchain.toml's \"$channel\""
    awk '/^\[profile[.]release\]/ { s = 1; next } /^\[/ { s = 0 } s && /^panic[ \t]*=[ \t]*"unwind"/ { ok = 1 } END { exit !ok }' Cargo.toml ||
        echo 'Cargo.toml:1: AGENTS: [profile.release] is not panic = "unwind" — dropped guards end child process groups and remove temporary files'
    awk "$DEPS" Cargo.toml crates/*/Cargo.toml
    for f in tools/check-*.sh tools/strip-comments.py tools/bench/harbor/report.py tools/bench/harbor/tongs_command.py tools/explore/explore.py tools/explore/chat.py tools/explore/disk.py tools/explore/hooks.py tools/explore/images.py tools/explore/pair.py tools/explore/trust.py; do
        [ -e "$f" ] || continue
        for w in justfile .github/workflows/ci.yml; do
            grep -qF -- "$f --self-test" "$w" || echo "$w:1: AGENTS: $f --self-test does not run here — every check script runs in just check and in CI"
        done
    done
}

# A tree that passes, in $1.
clean_tree() {
    local d=$1
    mkdir -p "$d/crates/a/src" "$d/tools" "$d/.github/workflows"
    cat >"$d/Cargo.toml" <<'TOML'
[workspace]
members = ["crates/a"]

[workspace.package]
version = "0.1.0"
rust-version = "1.93"

[workspace.dependencies]
# serde: MIT OR Apache-2.0. The typed request.
serde = { version = "1", default-features = false }

[profile.release]
panic = "unwind"

[workspace.lints.rust]
unsafe_code = "forbid"
TOML
    printf '[toolchain]\nchannel = "1.93.1"\n' >"$d/rust-toolchain.toml"
    cat >"$d/crates/a/Cargo.toml" <<'TOML'
[package]
name = "a"

[dependencies]
serde.workspace = true
# unicode-width, with its `cjk` feature: MIT OR Apache-2.0, already a dependency.
unicode-width = { version = "0.2", default-features = false }
a-sibling = { path = "../b" }

[lints]
workspace = true
TOML
    printf '#![forbid(unsafe_code)]\n' >"$d/crates/a/src/lib.rs"
    printf '#!/bin/sh\n' >"$d/tools/check-x.sh"
    printf '#!/usr/bin/env python3\n' >"$d/tools/strip-comments.py"
    mkdir -p "$d/tools/bench/harbor"
    printf '#!/usr/bin/env python3\n' >"$d/tools/bench/harbor/report.py"
    printf 'check:\n    tools/check-x.sh --self-test\n    tools/strip-comments.py --self-test\n    python3 tools/bench/harbor/report.py --self-test\n' >"$d/justfile"
    printf 'jobs:\n  x:\n    steps:\n      - run: tools/check-x.sh --self-test\n      - run: tools/strip-comments.py --self-test\n      - run: python3 tools/bench/harbor/report.py --self-test\n' >"$d/.github/workflows/ci.yml"
}

# Plants each kind of finding in a copy of a clean tree and checks the scan names the file and the rule.
self_test() {
    local dir plants=0 status plant spec file rule mutation
    dir=$(mktemp -d "${TMPDIR:-/tmp}/check-shape.XXXXXX")
    # shellcheck disable=SC2064 # expanded now: the local is gone when the trap runs
    trap "rm -rf '$dir'" EXIT
    clean_tree "$dir/clean"
    if ! (scan "$dir/clean") >"$dir/out" 2>&1 || [ -s "$dir/out" ]; then
        echo "check-shape self-test: FAIL — the clean tree was refused:" >&2
        cat "$dir/out" >&2
        return 1
    fi
    # Each plant: the file and rule the scan must name, and a perl edit (in place, in the copy) that breaks the tree.
    for plant in \
        "crates/a/Cargo.toml|R33|s/^workspace = true\$//" \
        "Cargo.toml|R1|s/^unsafe_code.*\$//" \
        "crates/a/src/lib.rs|R1|s/forbid/warn/" \
        "rustfmt.toml|R34|BEGIN { open F, '>', 'rustfmt.toml' }" \
        "crates/a/src/lib.rs|R34|\$_ .= \"#![feature(x)]\\n\" if eof" \
        "justfile|R34|\$_ .= \"RUSTC_BOOTSTRAP=1\\n\" if eof" \
        "rust-toolchain.toml|R34|s/1\\.93\\.1/stable/" \
        "Cargo.toml|R34|s/\"1\\.93\"/\"1.92\"/" \
        "Cargo.toml|AGENTS|s/\"unwind\"/\"abort\"/" \
        "Cargo.toml|R35|s/^# serde:.*\$//" \
        "Cargo.toml|R35|s/MIT OR Apache-2\\.0/a licence/" \
        "crates/a/Cargo.toml|R35|s/^# unicode-width,.*\$/# a width table./" \
        "crates/a/Cargo.toml|R35|s/^serde.workspace = true\$/serde = { version = \"1\" }/" \
        ".github/workflows/ci.yml|AGENTS|s/--self-test//" \
        ".github/workflows/ci.yml|AGENTS|s/strip-comments\\.py --self-test/strip-comments.py/" \
        "justfile|AGENTS|s/strip-comments\\.py --self-test/strip-comments.py/" \
        ".github/workflows/ci.yml|AGENTS|s/report\\.py --self-test/report.py/" \
        "justfile|AGENTS|s/report\\.py --self-test/report.py/" \
        "justfile|AGENTS|s/--self-test//"; do
        file=${plant%%|*}
        spec=${plant#*|}
        rule=${spec%%|*}
        mutation=${spec#*|}
        rm -rf "$dir/w"
        cp -R "$dir/clean" "$dir/w"
        (cd "$dir/w" && case "$file" in rustfmt.toml) : >rustfmt.toml ;; *) perl -pi -e "$mutation" "$file" ;; esac)
        status=0
        (scan "$dir/w") >"$dir/out" 2>&1 || status=$?
        if ! grep -q "^$file:[0-9]*: $rule: " "$dir/out"; then
            echo "check-shape self-test: FAIL — the plant in $file ($mutation) gave no $rule finding:" >&2
            cat "$dir/out" >&2
            return 1
        fi
        plants=$((plants + 1))
    done
    echo "check-shape self-test: $plants plants caught at their files and rules; the clean tree passes"
}

case "${1:-}" in
--self-test) self_test ;;
-*)
    echo "check-shape: usage: tools/check-shape.sh [ROOT] | --self-test" >&2
    exit 2
    ;;
*)
    root=${1:-$(dirname "$0")/..}
    if [ ! -f "$root/Cargo.toml" ] || [ ! -d "$root/crates" ]; then
        echo "check-shape: $root has no Cargo.toml and crates/ — pass the repository root" >&2
        exit 2
    fi
    out=$(scan "$(cd "$root" && pwd -P)")
    if [ -n "$out" ]; then
        printf '%s\n' "$out"
        exit 1
    fi
    echo "check-shape: manifests, lints, toolchain, dependency comments and check wiring hold (R1 R33 R34 R35, release panic, check scripts)"
    ;;
esac
