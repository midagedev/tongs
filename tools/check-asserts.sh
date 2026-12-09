#!/usr/bin/env bash
# R2 (docs/rust-quality.md): no `assert!` (any form), `panic!`, `todo!`, `unimplemented!`, `unreachable!`, `unwrap()`
# or `expect(` outside tests. Clippy denies all but the assertions already; nothing denies `assert!`, and a lint can be
# silenced by an `#[expect]`, so this grep holds the rule for every form.
#
# It reads every `.rs` file under `crates/*/src`. Test code is skipped: a file named `tests.rs` or under a `tests/`
# directory, a `#[cfg(test)]` module up to its closing brace (rustfmt puts that brace at the module's own indentation),
# and a `#[cfg(test)]` one-line item (`use …;`, `mod tests;`). A `#[cfg(test)]` on any other item is refused, since
# the grep could not tell where its test code ends. Comment lines (`//`, `///`, `//!`) are skipped: a doc example is a
# test.
#
#   tools/check-asserts.sh [ROOT]      check ROOT (default: the repository); exit 0 clean, 1 on a finding, 2 on misuse
#   tools/check-asserts.sh --self-test plant each kind of finding in a scratch tree and see the check fail on it
#
# POSIX awk and bash 3.2, so it runs on a stock macOS as on Linux CI.

set -euo pipefail

# The scan, one awk program over every file; prints `path:line: R2: …` per finding and exits 1 when there is one.
read -r -d '' SCAN <<'AWK' || true
function finding(what) {
    printf "%s:%d: R2: %s outside a test — move it into a #[cfg(test)] module or return an error variant\n", FILENAME, FNR, what
    found++
}
FNR == 1 { state = "code"; pending = 0 }
{
    line = $0
    trimmed = line
    sub(/^[ \t]+/, "", trimmed)
    if (state == "test") {
        if (line == close_at) state = "code"
        next
    }
    if (pending) {
        if (trimmed == "" || trimmed ~ /^#\[/) next
        pending = 0
        if (trimmed ~ /^(pub(\([a-z]+\))? )?mod [A-Za-z_][A-Za-z0-9_]* *[{]$/) {
            indent = line
            sub(/[^ \t].*$/, "", indent)
            close_at = indent "}"
            state = "test"
            next
        }
        if (trimmed ~ /;$/) next
        printf "%s:%d: R2: #[cfg(test)] on an item that is not a module — put test code in a #[cfg(test)] mod\n", FILENAME, FNR
        found++
        next
    }
    if (trimmed == "#[cfg(test)]") { pending = 1; next }
    if (trimmed ~ /^\/\//) next
    if (line ~ /(^|[^A-Za-z0-9_])(debug_)?assert(_eq|_ne|_matches)?!/) finding("an assertion")
    else if (line ~ /(^|[^A-Za-z0-9_])(panic|todo|unimplemented|unreachable)!/) finding("a panicking macro")
    else if (line ~ /[.](unwrap|unwrap_err)[(][)]/) finding("unwrap")
    else if (line ~ /[.](expect|expect_err)[(]/) finding("expect")
}
END { exit (found > 0) }
AWK

# Checks the tree at $1; prints findings and a summary line, returns 0 or 1.
check() {
    local root=$1 list status=0
    if [ ! -d "$root/crates" ]; then
        echo "check-asserts: usage: $root has no crates/ directory — pass the repository root" >&2
        return 2
    fi
    list=$(cd "$root" && find crates -path '*/src/*' -name '*.rs' ! -name tests.rs ! -path '*/src/*tests/*' | LC_ALL=C sort)
    if [ -z "$list" ]; then
        echo "check-asserts: no .rs files under $root/crates/*/src — nothing to check is a misuse" >&2
        return 2
    fi
    # shellcheck disable=SC2086 # the list is paths without spaces, split on purpose
    (cd "$root" && awk "$SCAN" $list) || status=$?
    if [ "$status" -eq 0 ]; then
        echo "check-asserts: $(printf '%s\n' "$list" | wc -l | tr -d ' ') files, no assertion, panic, unwrap or expect outside tests"
    fi
    return "$status"
}

# Plants each kind of finding in a scratch tree and checks that the scan fails on it and names its line; checks that
# the clean tree, with test code and comments that hold every pattern, passes.
self_test() {
    local dir plants=0
    dir=$(mktemp -d "${TMPDIR:-/tmp}/check-asserts.XXXXXX")
    # shellcheck disable=SC2064 # expanded now: the local is gone when the trap runs
    trap "rm -rf '$dir'" EXIT
    mkdir -p "$dir/crates/a/src/inner"
    cat >"$dir/crates/a/src/lib.rs" <<'RS'
//! A doc example is a test: `x.unwrap()`, `assert!(ok)`, `panic!()`.
#[cfg(test)]
use std::fmt;

/// Never `expect(` here.
pub fn f(x: Option<u8>) -> u8 {
    x.unwrap_or_default().max(x.unwrap_or(0)) // unwrap_or is not unwrap()
}

#[cfg(test)]
#[expect(clippy::needless_pass_by_value, reason = "a test")]
mod tests {
    #[test]
    fn t() {
        assert_eq!(Some(1).unwrap(), 1);
        panic!("inside the test module");
    }
}
RS
    cat >"$dir/crates/a/src/inner/mod.rs" <<'RS'
pub(crate) mod nested {
    pub(crate) fn g() -> u8 {
        0
    }

    #[cfg(test)]
    mod tests {
        fn h() {
            Some(1).expect("inside a nested test module");
        }
    }
}
RS
    printf 'fn t() { Some(1).unwrap(); }\n' >"$dir/crates/a/src/inner/tests.rs"
    if ! check "$dir" >"$dir/out" 2>&1; then
        echo "check-asserts self-test: FAIL — the clean tree was refused:" >&2
        cat "$dir/out" >&2
        return 1
    fi

    # Each plant: the file's text, and the line the scan must name.
    local plant line
    for plant in \
        '2|fn a(ok: bool) {\n    assert!(ok);\n}' \
        '2|fn a(x: u8, y: u8) {\n    debug_assert_eq!(x, y);\n}' \
        '1|fn a() { panic!("no") }' \
        '1|fn a() -> u8 { todo!() }' \
        '1|fn a() -> u8 { unreachable!() }' \
        '1|fn a(x: Option<u8>) -> u8 { x.unwrap() }' \
        '1|fn a(x: Result<u8, u8>) -> u8 { x.unwrap_err() }' \
        '1|fn a(x: Option<u8>) -> u8 { x.expect("why") }' \
        '6|#[cfg(test)]\nmod tests {\n    fn t() {}\n}\n\nfn after(x: Option<u8>) -> u8 { x.unwrap() }' \
        '2|#[cfg(test)]\nfn helper() {}'; do
        line=${plant%%|*}
        printf '%b\n' "${plant#*|}" >"$dir/crates/a/src/planted.rs"
        if check "$dir" >"$dir/out" 2>&1; then
            echo "check-asserts self-test: FAIL — the plant was not caught:" >&2
            cat "$dir/crates/a/src/planted.rs" >&2
            return 1
        fi
        if ! grep -q "^crates/a/src/planted.rs:$line: R2: " "$dir/out"; then
            echo "check-asserts self-test: FAIL — expected a finding at planted.rs:$line, got:" >&2
            cat "$dir/out" >&2
            return 1
        fi
        plants=$((plants + 1))
    done
    echo "check-asserts self-test: $plants plants caught at their lines; the clean tree, with test code and comments, passes"
}

case "${1:-}" in
--self-test) self_test ;;
-*)
    echo "check-asserts: usage: tools/check-asserts.sh [ROOT] | --self-test" >&2
    exit 2
    ;;
*) check "${1:-$(cd "$(dirname "$0")/.." && pwd)}" ;;
esac
