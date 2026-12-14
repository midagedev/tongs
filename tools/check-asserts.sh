#!/usr/bin/env bash
# R2 (docs/rust-quality.md): no `assert!` (any form), `panic!`, `todo!`, `unimplemented!`, `unreachable!`, `unwrap()`
# or `expect(` outside tests. Clippy denies all but the assertions already; nothing denies `assert!`, and a lint can be
# silenced by an `#[expect]`, so this grep holds the rule for every form.
#
# The same walk over the same non-test lines holds the rules no clippy lint can see, one finding per line, tagged with
# the rule: R5 (no `.partial_cmp(`: floats use `total_cmp`), R15 (no `#[doc(hidden)]`), R18 (no `static mut`, no static
# holding a lock, an atomic, a cell or a lazy value, no `lazy_static!`), R32 (a declared type name has no run of three
# capitals: `HttpError`, not `HTTPError`; clippy's `upper_case_acronyms` skips a `pub` type), R33 (no crate-wide
# `#![allow]`, `#![expect]` or `#![warn]`) and AGENTS.md's sort rule (tongs-core and tongs-tui sort through `crate::sort`, not `slice::sort*`).
#
# It reads every `.rs` file under `crates/*/src`. Test code is skipped: a file named `tests.rs` or under a `tests/`
# directory, a `#[cfg(test)]` module up to its closing brace (rustfmt puts that brace at the module's own indentation),
# and a `#[cfg(test)]` one-line item (`use …;`, `mod tests;`). A `#[cfg(test)]` on any other item is refused, since
# the grep could not tell where its test code ends. Comment lines (`//`, `///`, `//!`) are skipped: a doc example is a
# test.
#
# One named exemption: a panicking macro may carry the marker `// check-asserts: debug seam — <reason>` at the end of its
# own line, and is then allowed, but only inside an item under `#[cfg(debug_assertions)]` (found the way a test module
# is: the item's closing brace at the item's own indentation), which a release build does not have. The marker is
# refused outside such an item and without a reason, and it exempts nothing but a panicking macro. It exists for the
# debug build's test seams, whose job is to panic when a test asks, so that no seam has to hide its panic from this
# grep by another route (`panic_any`).
#
#   tools/check-asserts.sh [ROOT]      check ROOT (default: the repository); exit 0 clean, 1 on a finding, 2 on misuse
#   tools/check-asserts.sh --self-test plant each kind of finding in a scratch tree and see the check fail on it
#
# POSIX awk and bash 3.2, so it runs on a stock macOS as on Linux CI.

set -euo pipefail

# The marker of the one exemption, as it ends a line of code.
MARK='// check-asserts: debug seam — '

# The scan, one awk program over every file; prints `path:line: R2: …` per finding and exits 1 when there is one.
read -r -d '' SCAN <<'AWK' || true
function report(rule, text) {
    printf "%s:%d: %s: %s\n", FILENAME, FNR, rule, text
    found++
}
function finding(what) {
    report("R2", what " outside a test — move it into a #[cfg(test)] module or return an error variant")
}
function count(text, ch,    copy) {
    copy = text
    return gsub(ch, "", copy)
}
FNR == 1 { state = "code"; pending = 0; dbg = 0; dbg_pending = 0; attr_depth = 0 }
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
    # An item under `#[cfg(debug_assertions)]`: skip its other attributes (a multi-line one too); its first line says
    # whether it has a body (a line ending in `{`, or a function signature that goes on), which is the scope up to the
    # closing brace at its indentation.
    # A scope already open covers an item inside it.
    if (dbg_pending) {
        if (attr_depth > 0) { attr_depth += count(trimmed, "\\[") - count(trimmed, "\\]"); next }
        if (trimmed == "") next
        if (trimmed ~ /^#\[/) { attr_depth = count(trimmed, "\\[") - count(trimmed, "\\]"); next }
        dbg_pending = 0
        if (!dbg && (trimmed ~ /[{]$/ || trimmed ~ /^(pub(\([a-z]+\))? )?((async|const|unsafe) )*fn .*[(]$/)) {
            indent = line
            sub(/[^ \t].*$/, "", indent)
            dbg_close = indent "}"
            dbg = 1
        }
    }
    if (trimmed == "#[cfg(debug_assertions)]") { dbg_pending = 1; next }
    mark = index(line, MARK)
    exempt = 0
    if (mark > 0) {
        if (substr(line, mark + length(MARK)) !~ /[^ \t]/) {
            printf "%s:%d: R2: the debug-seam marker has no reason after it — say what the seam is for\n", FILENAME, FNR
            found++
        } else if (!dbg) {
            printf "%s:%d: R2: the debug-seam marker is outside an item under #[cfg(debug_assertions)] — only a debug build may carry it\n", FILENAME, FNR
            found++
        } else {
            exempt = 1
        }
    }
    if (trimmed ~ /^(pub(\([a-z]+\))? )?(struct|enum|trait|type|union) [A-Za-z0-9_]*[A-Z][A-Z][A-Z]/) report("R32", "an acronym in a type name is one word — `HttpError`, not `HTTPError`")
    if (line ~ /[.]partial_cmp[(]/) report("R5", "`.partial_cmp(` — floats compare and sort with total_cmp")
    if (line ~ /#\[doc\(hidden\)\]/) report("R15", "`#[doc(hidden)]` — test an internal through the public surface or inline, not through a hidden `pub`")
    if (line ~ /^#!\[(allow|expect|warn)[(]/) report("R33", "a crate-wide lint suppression — suppress per item with #[expect(lint, reason = \"...\")]")
    if (trimmed ~ /^(pub(\([a-z]+\))? )?static mut / || trimmed ~ /^(pub(\([a-z]+\))? )?static [A-Z_0-9]+ *:.*(Mutex|RwLock|Atomic|Once|Lazy|Cell)/ || trimmed ~ /lazy_static!/) report("R18", "global state — a static that changes or lazily initialises; pass the value in")
    if (FILENAME ~ /^crates\/tongs-(core|tui)\/src\// && FILENAME !~ /\/sort[.]rs$/ && line ~ /[.]sort(_unstable)?(_by|_by_key|_by_cached_key)?[(]/) report("AGENTS", "`slice::sort*` in tongs-core or tongs-tui — use `crate::sort::{by, ord}`")
    if (line ~ /(^|[^A-Za-z0-9_])(debug_)?assert(_eq|_ne|_matches)?!/) finding("an assertion")
    else if (line ~ /(^|[^A-Za-z0-9_])(panic|todo|unimplemented|unreachable)!/) {
        if (!exempt) finding("a panicking macro")
    }
    else if (line ~ /[.](unwrap|unwrap_err)[(][)]/) finding("unwrap")
    else if (line ~ /[.](expect|expect_err)[(]/) finding("expect")
    if (dbg && line == dbg_close) dbg = 0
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
    (cd "$root" && awk -v MARK="$MARK" "$SCAN" $list) || status=$?
    if [ "$status" -eq 0 ]; then
        local seams
        # shellcheck disable=SC2086 # the list is paths without spaces, split on purpose
        seams=$(cd "$root" && grep -hF -- "$MARK" $list | wc -l | tr -d ' ')
        echo "check-asserts: $(printf '%s\n' "$list" | wc -l | tr -d ' ') files, no assertion, panic, unwrap or expect outside tests, and the line rules (R5 R15 R18 R32 R33, sort) hold (debug-seam exemptions: $seams)"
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
    # The exemption, used as it is meant: a marked panic inside an item under `#[cfg(debug_assertions)]`, in an `impl`
    # and in a function behind a multi-line attribute.
    cat >"$dir/crates/a/src/seam.rs" <<'RS'
#[cfg(debug_assertions)]
struct Seam;

#[cfg(debug_assertions)]
impl Seam {
    fn before(&self, armed: bool) {
        if armed {
            panic!("seam"); // check-asserts: debug seam — a test makes the loop's thread panic
        }
    }
}

#[cfg(debug_assertions)]
#[expect(
    clippy::panic,
    reason = "a seam"
)]
fn lone(armed: bool) {
    if armed {
        panic!("lone"); // check-asserts: debug seam — the same behind a multi-line attribute
    }
}
RS
    # What the line rules let through: a doc block with the section, behind a multi-line attribute and a plain comment;
    # a crate-private async fn without one; an immutable static; a sort outside tongs-core and tongs-tui; the sort
    # module itself; the same words in a comment and in test code.
    cat >"$dir/crates/a/src/rules.rs" <<'RS'
pub async fn waits() {}

pub(crate) async fn crate_private() {}

pub struct OpenAi;
pub enum HttpError {}

static NAMES: [&str; 2] = ["a", "b"];

fn sorted(mut v: Vec<u8>) -> Vec<u8> {
    v.sort_unstable();
    v
}

// `x.partial_cmp(&y)`, `#[doc(hidden)]` and `static mut N: u8` in a comment are not code.
#[cfg(test)]
mod tests {
    static HITS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    pub async fn helper() {}
}
RS
    mkdir -p "$dir/crates/tongs-core/src"
    printf 'pub(crate) fn ord(v: &mut [u8]) {\n    v.sort_unstable();\n}\n' >"$dir/crates/tongs-core/src/sort.rs"
    if ! check "$dir" >"$dir/out" 2>&1; then
        echo "check-asserts self-test: FAIL — the clean tree was refused:" >&2
        cat "$dir/out" >&2
        return 1
    fi

    # Each plant: the line the scan must name (`RULE@LINE` for a rule other than R2), and the file's text.
    local plant line rule head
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
        '2|#[cfg(test)]\nfn helper() {}' \
        '2|fn a() {\n    panic!("no"); // check-asserts: debug seam — a reason\n}' \
        '3|#[cfg(debug_assertions)]\nfn a() {\n    panic!("no");\n}' \
        '3|#[cfg(debug_assertions)]\nfn a() {\n    panic!("no"); // check-asserts: debug seam — \n}' \
        '5|#[cfg(debug_assertions)]\nfn a() {}\n\nfn b() {\n    panic!("no"); // check-asserts: debug seam — late\n}' \
        '3|#[cfg(debug_assertions)]\nfn a(x: Option<u8>) -> u8 {\n    x.unwrap() // check-asserts: debug seam — not for unwrap\n}' \
        '5|#[cfg(debug_assertions)]\nuse std::fmt;\n\nfn a() {\n    panic!("no"); // check-asserts: debug seam — a one-line item has no scope\n}' \
        '4|#[cfg(debug_assertions)]\nfn a() {\n    // check-asserts: debug seam — on its own line it is no marker\n    panic!("no");\n}' \
        'R32@1|pub struct HTTPError;' \
        'R32@1|pub(crate) enum SSEEvent {}' \
        'R32@2|/// An agent.\ntrait ACP {}' \
        'R5@1|fn a(x: f64, y: f64) -> bool { x.partial_cmp(&y).is_some() }' \
        'R15@1|#[doc(hidden)]\npub fn a() {}' \
        'R33@1|#![allow(dead_code)]' \
        'R33@1|#![expect(dead_code, reason = "all")]' \
        'R18@1|static mut N: u8 = 0;' \
        'R18@1|static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);' \
        'R18@2|use std::sync::Mutex;\nstatic M: Mutex<u8> = Mutex::new(0);' \
        'R18@1|static CONFIG: OnceLock<String> = OnceLock::new();'; do
        head=${plant%%|*}
        rule=R2
        line=$head
        case "$head" in *@*) rule=${head%@*} line=${head#*@} ;; esac
        printf '%b\n' "${plant#*|}" >"$dir/crates/a/src/planted.rs"
        if check "$dir" >"$dir/out" 2>&1; then
            echo "check-asserts self-test: FAIL — the plant was not caught:" >&2
            cat "$dir/crates/a/src/planted.rs" >&2
            return 1
        fi
        if ! grep -q "^crates/a/src/planted.rs:$line: $rule: " "$dir/out"; then
            echo "check-asserts self-test: FAIL — expected a $rule finding at planted.rs:$line, got:" >&2
            cat "$dir/out" >&2
            return 1
        fi
        plants=$((plants + 1))
    done
    # The sort rule is scoped to tongs-core and tongs-tui (the same line in crate `a` is clean, above).
    local scoped
    for scoped in tongs-core tongs-tui; do
        mkdir -p "$dir/crates/$scoped/src"
        printf 'fn a(mut v: Vec<u8>) {\n    v.sort_by_key(|x| *x);\n}\n' >"$dir/crates/$scoped/src/planted.rs"
        if check "$dir" >"$dir/out" 2>&1 || ! grep -q "^crates/$scoped/src/planted.rs:2: AGENTS: " "$dir/out"; then
            echo "check-asserts self-test: FAIL — a sort in $scoped was not caught:" >&2
            cat "$dir/out" >&2
            return 1
        fi
        rm "$dir/crates/$scoped/src/planted.rs"
        plants=$((plants + 1))
    done
    echo "check-asserts self-test: $plants plants caught at their lines; the clean tree, with test code, comments and debug-seam exemptions, passes"
}

case "${1:-}" in
--self-test) self_test ;;
-*)
    echo "check-asserts: usage: tools/check-asserts.sh [ROOT] | --self-test" >&2
    exit 2
    ;;
*) check "${1:-$(cd "$(dirname "$0")/.." && pwd)}" ;;
esac
