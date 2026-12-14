"""R44 (docs/rust-quality.md): comments are minimal. Clippy has no lint for comments, so this is the lint.

    tools/check-comments.sh [ROOT]        check ROOT (default: the repository) against its policy file
    tools/check-comments.sh --record      write tools/comments.policy with the ceilings set to today's counts
    tools/check-comments.sh --lower       lower the ceilings to today's counts; refuses when a count is above its ceiling
    tools/check-comments.sh --self-test   plant each case in a scratch tree and see the check judge it as the rule says

The policy file, `tools/comments.policy`, selects the mode:

  ratchet   Per crate, the comment lines outside tests (`//`, `///`, `//!` and block comments, one count per line) may
            not rise above the crate's `ceiling` and, so that the ceiling is lowered by the same commit that removes
            comments, may not sit below it either. A crate with no ceiling has ceiling 0. `--lower` after a removal.
  strict    In every `.rs` file under `crates/`, tests included, a comment is an error unless its first words are a
            marker: `WHY:` (at most two lines), `PIN(` or `RE-PIN(` (a dated note, any length), `SAFETY:`,
            `check-asserts:` (the marker tools/check-asserts.sh reads), or a licence header at the start of a file.
            A doc comment (`///`, `//!`, `/** */`, `/*! */`) and a `#[doc = ..]` attribute are errors everywhere.

Each error names file and line and says what to do. The scan is a tokenizer (tools/rustscan.py, the one tools/strip-
comments.py reads with): a `//` inside a string, a raw string or a character literal is not a comment, and a lifetime is
not a character literal. Test code is the one tools/strip-comments.py calls test: a file under `tests/`, a file named
`tests.rs` or `test_*.rs`, an inline `#[cfg(test)] mod name { .. }`. Exit 0 clean, 1 on a finding, 2 on misuse.
"""

from __future__ import annotations

import os
import re
import sys
import tempfile
from typing import Dict, List, Optional, Tuple

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True  # a scan leaves nothing in tools/
sys.path.insert(0, HERE)
import rustscan as rs  # noqa: E402

POLICY = os.path.join("tools", "comments.policy")
POLICY_HEAD = (
    "# The comment policy, read by tools/check-comments.sh (R44 in docs/rust-quality.md).\n"
    "# mode ratchet: per crate, the comment lines outside tests may not rise above the ceiling and are lowered with it.\n"
    "#   After removing comments run tools/check-comments.sh --lower and commit this file with the removal.\n"
    "# mode strict: no comment but a marked one (`WHY:`, `PIN(`, `SAFETY:`), no doc comment; the ceilings are not read.\n"
)
WHY_MAX_LINES = 2
DOC_ATTR = re.compile(r"#!?\[\s*doc\s*=")
SAY_IT = "say it in a name, a type or a test's name; or one `WHY:` line for a reason the code cannot state"


class Misuse(Exception):
    """The check was asked something it cannot answer: exit 2."""


# ---------------------------------------------------------------------------------------------------------------------
# Policy file

def read_policy(root: str) -> Tuple[str, Dict[str, int]]:
    path = os.path.join(root, POLICY)
    if not os.path.isfile(path):
        raise Misuse("%s is missing: write it (`mode ratchet`) and run tools/check-comments.sh --record" % POLICY)
    mode: Optional[str] = None
    ceilings: Dict[str, int] = {}
    with open(path, "r", encoding="utf-8") as fh:
        for no, raw in enumerate(fh, 1):
            line = raw.strip()
            if not line or line.startswith("#"):
                continue
            words = line.split()
            if words[0] == "mode" and len(words) == 2 and words[1] in ("ratchet", "strict"):
                if mode is not None:
                    raise Misuse("%s:%d: the mode is set twice" % (POLICY, no))
                mode = words[1]
            elif words[0] == "ceiling" and len(words) == 3 and words[2].isdigit():
                if words[1] in ceilings:
                    raise Misuse("%s:%d: a second ceiling for %s" % (POLICY, no, words[1]))
                ceilings[words[1]] = int(words[2])
            else:
                raise Misuse("%s:%d: `%s` is not `mode ratchet|strict` or `ceiling CRATE LINES`" % (POLICY, no, line))
    if mode is None:
        raise Misuse("%s names no mode: add `mode ratchet` or `mode strict`" % POLICY)
    return mode, ceilings


def write_policy(root: str, mode: str, ceilings: Dict[str, int]) -> None:
    body = POLICY_HEAD + "mode %s\n" % mode + "".join("ceiling %s %d\n" % (k, ceilings[k]) for k in sorted(ceilings))
    with open(os.path.join(root, POLICY), "w", encoding="utf-8") as fh:
        fh.write(body)


# ---------------------------------------------------------------------------------------------------------------------
# Reading files

def rust_files(root: str) -> List[str]:
    """Paths relative to `root`, so a directory above it named `tests` does not make every file a test."""
    base = os.path.join(root, "crates")
    if not os.path.isdir(base):
        raise Misuse("%s has no crates/ directory: pass the repository root" % root)
    return [os.path.relpath(p, root) for p in rs.rust_files([base])]


def read(root: str, rel: str) -> str:
    with open(os.path.join(root, rel), "r", encoding="utf-8", newline="") as fh:
        return fh.read()


def blanked(text: str, comments: List[rs.Comment], code: List[Tuple[int, int]]) -> str:
    """The text with comments and the insides of literals blank, newlines kept: what is left is code."""
    out = list(text)

    def wipe(a: int, b: int) -> None:
        for i in range(a, b):
            if out[i] != "\n":
                out[i] = " "

    for c in comments:
        wipe(c.start, c.end)
    for a, b in code:
        chunk = text[a:b]
        pos = 0
        while True:
            m = rs.SPECIAL.search(chunk, pos)
            if m is None:
                break
            tok = m.group(0)
            if tok == '"':
                e = rs.skip_string(chunk, m.end(), m.start())
            elif tok == "'":
                e = rs.skip_quote(chunk, m.start())
            else:
                close = '"' + "#" * len(m.group(1))
                e = chunk.find(close, m.end()) + len(close)
            wipe(a + m.start(), a + e)
            pos = e
    return "".join(out)


# ---------------------------------------------------------------------------------------------------------------------
# strict

def first_words(text: str, group: rs.Group) -> str:
    """The text of the group's first non-empty line, without the sigil and the leading space."""
    for c in group.comments:
        for part in rs.comment_lines(text, c):
            if part.strip():
                return part.strip()
    return ""


def strict_file(rel: str, text: str) -> List[Tuple[int, str]]:
    comments, code = rs.scan(text)
    found: List[Tuple[int, str]] = []
    for g in rs.groups_of(comments):
        first = g.comments[0]
        lines = sum(c.end_line - c.line + 1 for c in g.comments)
        words = first_words(text, g)
        if any(c.doc for c in g.comments):
            found.append((first.line, "a doc comment — %s (a plain `//` line)" % SAY_IT))
        elif text[: first.start].strip() == "" and words.startswith(rs.LICENCE_STARTS):
            continue
        elif words.startswith("WHY:"):
            if lines > WHY_MAX_LINES:
                found.append((first.line, "a WHY: comment is at most %d lines and this is %d — cut it, or %s" % (WHY_MAX_LINES, lines, SAY_IT)))
        elif words.startswith(rs.MARKERS):
            continue
        else:
            found.append((first.line, "a comment with no marker — %s" % SAY_IT))
    masked = blanked(text, comments, code)
    for m in DOC_ATTR.finditer(masked):
        found.append((masked.count("\n", 0, m.start()) + 1, "a #[doc = ..] attribute is a doc comment — %s" % SAY_IT))
    found.sort()
    return found


def check_strict(root: str) -> Tuple[int, List[str]]:
    out: List[str] = []
    files = rust_files(root)
    for rel in files:
        try:
            for line, msg in strict_file(rel, read(root, rel)):
                out.append("%s:%d: comments: %s" % (rel, line, msg))
        except (rs.ScanError, UnicodeDecodeError) as err:
            out.append("%s:1: comments: the file cannot be read as Rust — %s" % (rel, err))
    if out:
        return 1, out
    return 0, ["check-comments: strict, %d files, no comment but a marked one and no doc comment" % len(files)]


# ---------------------------------------------------------------------------------------------------------------------
# ratchet

def product_lines(rel: str, text: str) -> int:
    """The lines of `rel` that hold a comment and are not test code."""
    if rs.is_test_path(rel):
        return 0
    comments, _ = rs.scan(text)
    if not comments:
        return 0
    inside = rs.test_lines(text.split("\n"))
    seen = set()
    for c in comments:
        for no in range(c.line, c.end_line + 1):
            if no - 1 not in inside:
                seen.add(no)
    return len(seen)


def counts(root: str) -> Tuple[Dict[str, int], List[str]]:
    per: Dict[str, int] = {}
    errors: List[str] = []
    for name in sorted(os.listdir(os.path.join(root, "crates"))):
        if os.path.isdir(os.path.join(root, "crates", name)):
            per[name] = 0
    for rel in rust_files(root):
        try:
            per[rs.crate_of(rel)] = per.get(rs.crate_of(rel), 0) + product_lines(rel, read(root, rel))
        except (rs.ScanError, UnicodeDecodeError) as err:
            errors.append("%s:1: comments: the file cannot be read as Rust — %s" % (rel, err))
    return per, errors


def check_ratchet(root: str, ceilings: Dict[str, int]) -> Tuple[int, List[str]]:
    per, out = counts(root)
    for name, have in sorted(per.items()):
        ceiling = ceilings.get(name, 0)
        if have > ceiling:
            out.append(
                "crates/%s: %d comment lines outside tests, ceiling %d — comments may not rise: remove %d, or %s"
                % (name, have, ceiling, have - ceiling, SAY_IT)
            )
        elif have < ceiling:
            out.append(
                "crates/%s: %d comment lines outside tests, ceiling %d — the ceiling falls with the comments: "
                "run tools/check-comments.sh --lower and commit %s" % (name, have, ceiling, POLICY)
            )
    for name in sorted(set(ceilings) - set(per)):
        out.append("%s: a ceiling for crates/%s, which does not exist — delete the line" % (POLICY, name))
    if out:
        return 1, out
    return 0, ["check-comments: ratchet, %d crates, %d comment lines outside tests, every ceiling holds" % (len(per), sum(per.values()))]


def record(root: str, lower_only: bool) -> Tuple[int, List[str]]:
    try:
        mode, ceilings = read_policy(root)
    except Misuse:
        if lower_only:
            raise
        mode, ceilings = "ratchet", {}
    if mode != "ratchet":
        raise Misuse("%s is in strict mode: it has no ceilings to record" % POLICY)
    per, errors = counts(root)
    if errors:
        return 1, errors
    if lower_only:
        above = ["crates/%s: %d comment lines, ceiling %d" % (n, per.get(n, 0), c) for n, c in sorted(ceilings.items()) if per.get(n, 0) > c]
        above += ["crates/%s: %d comment lines, no ceiling" % (n, h) for n, h in sorted(per.items()) if h > 0 and n not in ceilings]
        if above:
            return 1, ["--lower never raises a ceiling; comments rose:"] + above
    new = {n: h for n, h in per.items() if h > 0}
    write_policy(root, mode, new)
    return 0, ["check-comments: %s written, %d crates with comments, %d comment lines outside tests" % (POLICY, len(new), sum(new.values()))]


def check(root: str) -> Tuple[int, List[str]]:
    mode, ceilings = read_policy(root)
    return check_strict(root) if mode == "strict" else check_ratchet(root, ceilings)


# ---------------------------------------------------------------------------------------------------------------------
# self-test

STRICT_OK = '''// SPDX-License-Identifier: MIT

// WHY: one line, a reason the code cannot state.
fn why_one() {}

// WHY: two lines, the most a reason
// may take.
fn why_two() {}

/* WHY: a block comment of one line. */
fn why_block() {}

// PIN(2026-12-13, issue #1): a dated note may run long,
// over as many lines as its measurement needs,
// and over a fourth and a fifth line too.
const PINNED: u8 = 1;

// RE-PIN(2026-12-14, why): the re-pin form.

// SAFETY: a safety note, whatever its length is.
fn safety() {}

fn literals() {
    let a = "// not a comment";
    let b = "/* nor this */";
    let c = r#"// raw "quoted" // still inside"#;
    let d = r###"a "## b // c "###;
    let e = b"//";
    let f = '/';
    let g = '"';
    let h = '\\'';
    let i = b'/';
    let j = "\\"// the quote above is escaped";
    let k: &'static str = "x";
    'outer: loop { break 'outer; }
    let _ = (a, b, c, d, e, f, g, h, i, j, k);
    let _ = "#[doc = \\"not an attribute\\"]";
}

fn lifetimes<'a, 'b>(x: &'a str, _y: &'b str) -> &'a str { x }

#[expect(clippy::all, reason = "an attribute is not a comment")]
fn attribute() {}

fn trailing() { panic!("x"); } // check-asserts: debug seam — a marked trailing comment
'''

STRICT_PLANTS = [
    ("plain comment", "// narration\nfn a() {}\n", 1, "no marker"),
    ("trailing comment", "fn a() {} // narration\n", 1, "no marker"),
    ("block comment", "/* narration */\nfn a() {}\n", 1, "no marker"),
    ("nested block comment is one", "/* a /* b */ c */\nfn a() {}\n", 1, "no marker"),
    ("doc comment", "/// Does a thing.\nfn a() {}\n", 1, "doc comment"),
    ("inner doc comment", "//! The crate.\nfn a() {}\n", 1, "doc comment"),
    ("block doc comment", "/** Does a thing. */\nfn a() {}\n", 1, "doc comment"),
    ("inner block doc comment", "/*! The crate. */\nfn a() {}\n", 1, "doc comment"),
    ("doc comment that starts with a marker", "/// PIN(2026-12-13, why): a doc form\nconst A: u8 = 1;\n", 1, "doc comment"),
    ("a three-line WHY", "// WHY: one,\n// two,\n// three.\nfn a() {}\n", 1, "at most 2 lines and this is 3"),
    ("a three-line block WHY", "/* WHY: one,\n   two,\n   three. */\nfn a() {}\n", 1, "at most 2 lines and this is 3"),
    ("a licence header past the first lines", "fn a() {}\n// SPDX-License-Identifier: MIT\n", 2, "no marker"),
    ("a doc attribute", 'fn a() {}\n#[doc = "Does a thing."]\nfn b() {}\n', 2, "#[doc"),
    ("a comment after a literal that holds `//`", 'fn a() { let _ = "//"; } // narration\n', 1, "no marker"),
    ("a comment after a raw string", 'fn a() { let _ = r#"// "x" //"#; } // narration\n', 1, "no marker"),
    ("a comment after a char", "fn a() { let _ = '/'; } // narration\n", 1, "no marker"),
    ("a comment after a lifetime", "fn a<'a>(_x: &'a str) {} // narration\n", 1, "no marker"),
    ("a comment on the line after a lone quote char", "fn a() { let _ = '\"'; }\n// narration\n", 2, "no marker"),
    ("an unterminated string", 'fn a() { let _ = "oops; }\n', 1, "cannot be read as Rust"),
]


def scratch_tree(files: Dict[str, str], policy: str) -> str:
    root = tempfile.mkdtemp(prefix="check-comments.")
    for rel, text in files.items():
        path = os.path.join(root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as fh:
            fh.write(text)
    os.makedirs(os.path.join(root, "tools"), exist_ok=True)
    with open(os.path.join(root, POLICY), "w", encoding="utf-8") as fh:
        fh.write(policy)
    return root


def rm(root: str) -> None:
    for base, dirs, names in os.walk(root, topdown=False):
        for n in names:
            os.remove(os.path.join(base, n))
        for d in dirs:
            os.rmdir(os.path.join(base, d))
    os.rmdir(root)


def self_test() -> int:
    planted = 0

    def fail(msg: str) -> int:
        sys.stderr.write("check-comments self-test: FAIL — %s\n" % msg)
        return 1

    # strict: the clean file passes, each plant fails at its line with the named reason.
    root = scratch_tree({"crates/x/src/lib.rs": STRICT_OK}, "mode strict\n")
    try:
        rc, lines = check(root)
        if rc != 0:
            return fail("the clean strict file was refused:\n" + "\n".join(lines))
    finally:
        rm(root)
    for name, text, line, why in STRICT_PLANTS:
        root = scratch_tree({"crates/x/src/lib.rs": text}, "mode strict\n")
        try:
            rc, lines = check(root)
        finally:
            rm(root)
        want = "crates/x/src/lib.rs:%d: comments: " % line
        if rc != 1 or not any(l.startswith(want) and why in l for l in lines) or len(lines) != 1:
            return fail("%s: expected one finding `%s…%s`, got rc=%d:\n%s" % (name, want, why, rc, "\n".join(lines)))
        planted += 1
    # strict reads tests and fixtures the way it reads product; skipped directories are not read.
    root = scratch_tree(
        {"crates/x/src/lib.rs": "fn a() {}\n", "crates/x/tests/it.rs": "// narration\nfn t() {}\n",
         "crates/x/tests/fixtures/data.rs": "// data, never read\n", "crates/x/src/tests.rs": "/// doc\nfn u() {}\n"},
        "mode strict\n")
    try:
        rc, lines = check(root)
    finally:
        rm(root)
    got = sorted(l.split(": comments:")[0] for l in lines)
    if rc != 1 or got != ["crates/x/src/tests.rs:1", "crates/x/tests/it.rs:1"]:
        return fail("strict must read test files and skip fixture directories, got rc=%d: %s" % (rc, lines))
    planted += 1

    # ratchet: counted lines are product comments only; a test module, a tests/ file and tests.rs are not counted.
    product = "// a\n/// b\n/* c\n   d */\nfn a() {} // e\n"
    test_mod = "#[cfg(test)]\nmod tests {\n    // not counted\n    fn t() {}\n}\n"
    files = {"crates/x/src/lib.rs": product + test_mod, "crates/x/tests/it.rs": "// not counted\n",
             "crates/x/src/tests.rs": "// not counted\n", "crates/y/src/lib.rs": "fn y() {}\n"}
    root = scratch_tree(files, "mode ratchet\nceiling x 5\n")
    try:
        rc, lines = check(root)
        if rc != 0:
            return fail("the clean ratchet tree was refused (5 lines: //, ///, a two-line block, a trailing one):\n" + "\n".join(lines))
        planted += 1
        lib = os.path.join(root, "crates/x/src/lib.rs")
        with open(lib, "a") as fh:
            fh.write("// one more\n")
        rc, lines = check(root)
        if rc != 1 or "may not rise" not in "".join(lines) or "6 comment lines outside tests, ceiling 5" not in "".join(lines):
            return fail("a comment above the ceiling was not caught: rc=%d %s" % (rc, lines))
        planted += 1
        rc, lines = record(root, True)
        if rc != 1 or "never raises" not in lines[0] or "ceiling 5" not in "".join(lines) or "ceiling x 5" not in open(os.path.join(root, POLICY)).read():
            return fail("--lower raised or hid a rise: rc=%d %s" % (rc, lines))
        planted += 1
        rc, lines = record(root, False)
        if rc != 0 or "ceiling x 6" not in open(os.path.join(root, POLICY)).read():
            return fail("--record did not take today's count: rc=%d %s" % (rc, lines))
        rc, lines = check(root)
        if rc != 0:
            return fail("the recorded tree was refused: " + "\n".join(lines))
        with open(lib, "w") as fh:
            fh.write(product.replace("// a\n", "") + test_mod)
        rc, lines = check(root)
        if rc != 1 or "the ceiling falls" not in "".join(lines):
            return fail("a ceiling above the count was not caught: rc=%d %s" % (rc, lines))
        planted += 1
        rc, lines = record(root, True)
        if rc != 0 or "ceiling x 4" not in open(os.path.join(root, POLICY)).read():
            return fail("--lower did not lower: rc=%d %s" % (rc, lines))
        rc, lines = check(root)
        if rc != 0:
            return fail("the lowered tree was refused: " + "\n".join(lines))
        with open(os.path.join(root, "crates/y/src/lib.rs"), "w") as fh:
            fh.write("// a new crate may hold none\nfn y() {}\n")
        rc, lines = check(root)
        if rc != 1 or "crates/y: 1 comment lines outside tests, ceiling 0" not in "".join(lines):
            return fail("a crate with no ceiling and a comment was not caught: rc=%d %s" % (rc, lines))
        planted += 1
        with open(os.path.join(root, POLICY), "a") as fh:
            fh.write("ceiling gone 3\n")
        with open(os.path.join(root, "crates/y/src/lib.rs"), "w") as fh:
            fh.write("fn y() {}\n")
        rc, lines = check(root)
        if rc != 1 or "a ceiling for crates/gone, which does not exist" not in "".join(lines):
            return fail("a ceiling for a missing crate was not caught: rc=%d %s" % (rc, lines))
        planted += 1
    finally:
        rm(root)
    # ratchet counts a literal that holds `//` as no comment at all.
    root = scratch_tree({"crates/x/src/lib.rs": 'fn a() { let _ = "// x"; let _ = r#"// y"#; let _ = \'/\'; }\n'}, "mode ratchet\n")
    try:
        rc, lines = check(root)
        if rc != 0:
            return fail("a `//` in a literal was counted as a comment: " + "\n".join(lines))
        planted += 1
    finally:
        rm(root)

    # misuse is exit 2, never a pass.
    for name, policy in (("no policy", None), ("no mode", "ceiling x 1\n"), ("bad line", "mode ratchet\nceiling x many\n"),
                         ("two modes", "mode ratchet\nmode strict\n"), ("unknown mode", "mode lax\n")):
        root = scratch_tree({"crates/x/src/lib.rs": "fn a() {}\n"}, policy or "")
        try:
            if policy is None:
                os.remove(os.path.join(root, POLICY))
            try:
                check(root)
                return fail("%s: not refused" % name)
            except Misuse:
                planted += 1
        finally:
            rm(root)
    sys.stdout.write(
        "check-comments self-test: %d cases judged as the rule says (every plant fails at its line, the clean strict file with "
        "literals, lifetimes and markers passes, the ratchet rises, falls and records, misuse is exit 2)\n" % (planted + 1)
    )
    return 0


# ---------------------------------------------------------------------------------------------------------------------

def main(argv: List[str]) -> int:
    root = os.path.dirname(HERE)
    try:
        if argv == ["--self-test"]:
            return self_test()
        if argv in (["--record"], ["--lower"]):
            rc, lines = record(root, argv == ["--lower"])
        elif len(argv) <= 1 and not (argv and argv[0].startswith("-")):
            rc, lines = check(os.path.abspath(argv[0]) if argv else root)
        else:
            sys.stderr.write("check-comments: usage: tools/check-comments.sh [ROOT] | --record | --lower | --self-test\n")
            return 2
    except Misuse as err:
        sys.stderr.write("check-comments: %s\n" % err)
        return 2
    sys.stdout.write("\n".join(lines) + "\n")
    return rc


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
