#!/usr/bin/env python3
"""Removes the comments of Rust source files and keeps the ones that carry a marker.

    tools/strip-comments.py --check [--paths P...]    count what would change (per crate), write nothing;
                                                      exit 1 when a file would change, 0 when none would
    tools/strip-comments.py --write [--paths P...]    rewrite the files; run `cargo fmt --all` after
    tools/strip-comments.py --self-test               plant every hard case and see the tool handle each
    tools/strip-comments.py --promote --check|--write  first step, strips nothing: turns the comments that the rules need
                                                      into `WHY:` ones, so the strip keeps them (see below)

Default paths: `crates/` of the repository this file is in. A path is a `.rs` file or a directory walked for them.

This is a tokenizer, not a pattern over lines: it reads with tools/rustscan.py, the scanner tools/check-comments.py
reads with. It reads strings (with escapes), raw strings of any number of `#`, byte and C strings, character literals
against lifetimes and labels, nested block comments and raw identifiers, so a `//` in a literal is never taken for a
comment. A doc comment in a macro is a comment like any other.

Removed: `///`, `//!`, `/** */`, `/*! */`, `//` and `/* */`, whole lines and trailing ones. A line left blank by a removal
goes when it makes two blank lines, or follows a `{`, or precedes a `}`, or starts or ends the file.

Kept, in the form `tools/check-comments.sh` accepts in its strict mode (R44):
  * a comment that starts with a marker (the text after the comment sigil): `PIN(`, `RE-PIN(`, `SAFETY:`, `WHY:` (the one
    prose a reason the code cannot state is allowed), `check-asserts:` (the marker `tools/check-asserts.sh` reads). A
    comment is a run of adjacent own-line comments of one kind (`//`, `///`, `//!`), or one block comment, or one trailing
    comment; a line that starts with a marker starts a comment of its own, so what was said before it goes, and what
    follows it on the next lines stays with it. A marked doc comment stays as a plain `//` one.
  * a comment that holds a dated pin or re-pin note after other words ("Slot: one sequence. RE-PIN(2026-12-09): ...",
    "Re-pinned 2026-12-11", "2026-12-12: re-pinned."): a re-pin needs its dated attribution, whatever its spelling, so
    the group is rewritten to start with `RE-PIN(YYYY-MM-DD): ` (the words before a standard marker go; a loose spelling is
    cut out and replaced by the marker), wrapped at 120 columns.
  * a licence header: a group at the start of a file whose first line starts `SPDX-`, `Copyright` or `Licensed under`.
  * files outside `.rs`, and anything under a directory named like fixture or snapshot data (`golden`, `fixtures`,
    `snapshots`, `shapes`, `demo`, `m0_fixture`): never read.
`--promote` is the step before the first strip. docs/rust-quality.md R4 asks a reason beside a fallback on a result
(`.ok()`, `unwrap_or_default()`, `unwrap_or(..)`, `unwrap_or_else(..)`, `let _ = ..`), written so far as `R4 reason:` or as
a plain comment above the line. It rewrites `R<n> reason:` at the start of a comment line to `WHY:`, and puts `WHY:` in
front of a plain `//` comment that sits right above such a statement. A `R<n> reason:` in the middle of a comment is
refused by name: split the comment by hand. Run again, it changes nothing.

Attributes (`#[expect(.., reason = "..")]`, `#[doc(hidden)]`, `#[doc = ..]`) are not comments and are never touched. What
strict still rejects and the tool cannot decide is listed after a run (`-v` names each): a `WHY:` of more than two lines
and a `#[doc = ..]` attribute.

Safety nets, per file and always on: the code tokens (strings whole, whitespace dropped) of the output equal the input's
or the file is refused by name and nothing is written; a second pass over the output must change nothing; an
unterminated string or comment is a named error. Standard library only, Python 3.8 or newer.
"""

from __future__ import annotations

import argparse
import dataclasses
import os
import re
import sys
import tempfile
import time
import textwrap
from typing import Dict, List, Optional, Tuple

HERE = os.path.dirname(os.path.abspath(__file__))
sys.dont_write_bytecode = True  # a run leaves nothing in tools/
sys.path.insert(0, HERE)
import rustscan as rs  # noqa: E402
from rustscan import (  # noqa: E402
    LICENCE_STARTS, MARKERS, SPECIAL, Comment, Group, StripError, comment_lines, crate_of, is_test_path, rust_files,
    scan, skip_quote, skip_string, test_lines,
)

# A dated pin or re-pin note in any spelling a comment has used ("RE-PIN 2026-12-13:", "Re-pinned 2026-12-11",
# "2026-12-12: re-pinned."), which the strict check does not know: such a group is rewritten to start with the marker.
LOOSE_PIN = re.compile(
    r"(?i)(?<![a-z])(?:re-?pin(?:ned)?|pin)\W{0,3}\d{4}-\d\d-\d\d|\d{4}-\d\d-\d\d\W{0,3}re-?pinned"
)
DATE = re.compile(r"\d{4}-\d\d-\d\d")
WIDTH = 120  # the column the repository's comments wrap at
WHY_MAX_LINES = 2  # what tools/check-comments.sh allows a `WHY:` comment
DOC_ATTR = re.compile(r"#!?\[\s*doc\s*=")


def starts_marker(text: str, c: Comment) -> bool:
    return text[c.start + c.sigil : c.end].lstrip().startswith(MARKERS)


def marker_groups(text: str, comments: List[Comment]) -> List[Group]:
    """Own-line line comments of one kind on adjacent lines are one group, except that a line that starts with a marker
    starts a group of its own: what is said before it is not the marked comment. Every other comment is its own group."""
    groups: List[Group] = []
    previous: Optional[Comment] = None
    for c in comments:
        joins = (
            previous is not None
            and not c.block
            and not previous.block
            and c.own_line
            and previous.own_line
            and (c.doc, c.inner) == (previous.doc, previous.inner)
            and c.line == previous.end_line + 1
            and not starts_marker(text, c)
        )
        if joins:
            groups[-1].comments.append(c)
        else:
            groups.append(Group([c]))
        previous = c
    return groups


def decide(text: str, groups: List[Group]) -> None:
    for g in groups:
        lines = [part.lstrip() for c in g.comments for part in comment_lines(text, c)]
        at_start = text[: g.comments[0].start].strip() == ""
        if any(part.startswith(MARKERS) for part in lines):
            g.keep, g.why = True, "marker"
        elif at_start and lines and lines[0].startswith(LICENCE_STARTS):
            g.keep, g.why = True, "licence"
        elif LOOSE_PIN.search("\n".join(lines)):
            g.keep, g.why = True, "mid-pin"


def signature(text: str, code: List[Tuple[int, int]]) -> str:
    """The code of `text` as one string, whitespace outside literals gone: what two files share when they differ only in
    comments and layout. A literal is kept whole (cut on its own quotes, as the scan does)."""
    out: List[str] = []
    for a, b in code:
        chunk = text[a:b]
        pos = 0
        while True:
            m = SPECIAL.search(chunk, pos)
            if m is None:
                out.append(re.sub(r"\s+", "", chunk[pos:]))
                break
            out.append(re.sub(r"\s+", "", chunk[pos : m.start()]))
            tok = m.group(0)
            if tok == '"':
                e = skip_string(chunk, m.end(), m.start())
            elif tok == "'":
                e = skip_quote(chunk, m.start())
            elif tok in ("//", "/*"):
                raise StripError("a comment inside a code span: the scan and the signature disagree")
            else:
                close = '"' + "#" * len(m.group(1))
                e = chunk.find(close, m.end()) + len(close)
            out.append("\x00" + chunk[m.start() : e] + "\x00")
            pos = e
    return "".join(out)


R_REASON = re.compile(r"\bR\d+ reason: ")
FALLBACK = re.compile(r"\.ok\(\)|\.unwrap_or_default\(\)|\.unwrap_or\(|\.unwrap_or_else\(|\blet _ = (?!chars\.next)")


def statement_below(lines: List[str], idx: int) -> str:
    """The lines from index `idx` to the end of the statement they start (at most six)."""
    out: List[str] = []
    for ln in lines[idx : idx + 6]:
        out.append(ln)
        if re.search(r"[;{}]\s*$", ln):
            break
    return " ".join(out)


def promote_text(text: str, name: str = "<text>") -> Tuple[str, int, int]:
    """The text with its rule-mandated reasons written as `WHY:` comments, how many came from an `R<n> reason:` and how
    many from a plain comment above a fallback."""
    comments, _ = scan(text)
    if not comments:
        return text, 0, 0
    groups = marker_groups(text, comments)
    decide(text, groups)
    lines = text.split("\n")
    edits: List[Tuple[int, int, str]] = []  # (position, length replaced, replacement)
    named, fallback = 0, 0
    for g in groups:
        for c in g.comments:
            body = text[c.start + c.sigil : c.end]
            found = R_REASON.search(body)
            if found is None or c.block:
                continue
            if body[: found.start()].strip() != "":
                raise StripError("%s:%d: `%s` in the middle of a comment: split the comment by hand" % (
                    name, c.line, found.group(0).strip()))
            edits.append((c.start + c.sigil + found.start(), len(found.group(0)), "WHY: "))
            named += 1
        first = g.comments[0]
        if g.keep or any(c.doc or c.block or not c.own_line for c in g.comments):
            continue
        if any(R_REASON.search(text[c.start + c.sigil : c.end]) for c in g.comments):
            continue
        if lines[g.comments[-1].end_line : g.comments[-1].end_line + 1] == [] or lines[g.comments[-1].end_line].lstrip().startswith("//"):
            continue
        below = re.sub(r'"(?:[^"\\]|\\.)*"', '""', statement_below(lines, g.comments[-1].end_line))
        if not FALLBACK.search(below) or "panic!" in below:
            continue
        at = first.start + first.sigil
        while at < first.end and text[at] == " ":
            at += 1
        word = text[at : first.end].split(" ", 1)[0]
        lower = word[:1].isupper() and (len(word) == 1 or word[1:].islower())
        edits.append((at, 1 if lower else 0, "WHY: " + (text[at].lower() if lower else "")))
        fallback += 1
    for pos, length, new in sorted(edits, reverse=True):
        text = text[:pos] + new + text[pos + length :]
    return text, named, fallback


def rewrite_pin(text: str, g: Group) -> Tuple[int, int, str]:
    """The span of a group that holds a dated pin after other words, and the plain comment that replaces it: it starts
    with the marker, so the strict check reads it."""
    first, last = g.comments[0], g.comments[-1]
    if any(c.block or not c.own_line for c in g.comments):
        raise StripError("line %d: a dated pin note inside a block or a trailing comment: write it by hand" % first.line)
    body = " ".join(part.strip() for c in g.comments for part in comment_lines(text, c))
    standard = rs.MID_PIN.search(body)
    if standard:
        note = body[standard.start():]
    else:
        loose = LOOSE_PIN.search(body)
        assert loose is not None
        before, after = body[: loose.start()].strip(), body[loose.end():].lstrip(" ,;:.-")
        rest = re.sub(r"\s+", " ", (before + " " + after[:1].upper() + after[1:]) if before else after).strip()
        note = "RE-PIN" + "(%s): %s" % (DATE.search(loose.group(0)).group(0), rest)  # type: ignore[union-attr]
    indent = text[text.rfind("\n", 0, first.start) + 1 : first.start]
    wrapped = textwrap.wrap(note, width=max(WIDTH - len(indent) - 3, 40), break_long_words=False, break_on_hyphens=False)
    return first.start, last.end, ("\n" + indent).join("// " + part for part in wrapped)


def normalise_text(text: str, name: str = "<text>") -> Tuple[str, int, int]:
    """The text with what stays in the form strict takes: a kept doc comment as a plain one, a dated pin after other
    words as a comment that starts with its marker. Returns it, and how many groups of each were rewritten."""
    comments, _ = scan(text)
    if not comments:
        return text, 0, 0
    groups = marker_groups(text, comments)
    decide(text, groups)
    edits: List[Tuple[int, int, str]] = []
    docs = pins = 0
    for g in groups:
        if not g.keep:
            continue
        if g.why == "mid-pin":
            try:
                edits.append(rewrite_pin(text, g))
            except StripError as err:
                raise StripError("%s:%s" % (name, err))
            pins += 1
            continue
        flipped = False
        for c in g.comments:
            if c.doc:
                flipped = True
                edits.append((c.start, c.start + c.sigil, "/*" if c.block else "//"))
        docs += 1 if flipped else 0
    for a, b, new in sorted(edits, reverse=True):
        text = text[:a] + new + text[b:]
    return text, docs, pins


def strip_text(text: str) -> str:
    """The text without its unmarked comments, and what stays in the form strict takes."""
    return cut_text(normalise_text(text)[0])


def cut_text(text: str) -> str:
    """The text without its unmarked comments."""
    comments, _ = scan(text)
    if not comments:
        return text
    groups = marker_groups(text, comments)
    decide(text, groups)
    lines = text.split("\n")
    trailing_newline = lines[-1] == ""
    if trailing_newline:
        lines.pop()
    starts = [0]
    for ln in lines:
        starts.append(starts[-1] + len(ln) + 1)
    cuts: Dict[int, List[Tuple[int, int]]] = {}  # per line index: the column spans to cut
    for g in groups:
        if g.keep:
            continue
        for c in g.comments:
            for no in range(c.line, c.end_line + 1):
                idx = no - 1
                lo = max(c.start - starts[idx], 0) if no == c.line else 0
                hi = c.end - starts[idx] if no == c.end_line else len(lines[idx])
                cuts.setdefault(idx, []).append((lo, hi))
    out: List[Tuple[str, bool]] = []  # a kept line, and whether a removed line sat just before it
    gap = False
    for idx, ln in enumerate(lines):
        if idx not in cuts:
            out.append((ln, gap))
            gap = False
            continue
        cr = "\r" if ln.endswith("\r") else ""
        body = ln[: len(ln) - len(cr)]
        new, last = "", 0
        for lo, hi in sorted(cuts[idx]):
            new += body[last:lo]
            if new and hi < len(body):
                if not new[-1].isspace() and not body[hi].isspace():
                    new += " "  # a block comment between two tokens was the whitespace between them
                elif new[-1].isspace() and body[hi].isspace():
                    hi += 1  # whitespace on both sides of the cut is one space
            last = hi
        new += body[last:]
        if new.strip() == "":
            gap = True  # the line was only comment: it goes, and the blank lines around it are judged below
            continue
        out.append((new.rstrip() + cr if cuts[idx][-1][1] >= len(body) else new + cr, gap))
        gap = False
    tail_gap = gap
    final: List[str] = []
    for k, (ln, before) in enumerate(out):
        if ln.strip() == "":
            after = out[k + 1][1] if k + 1 < len(out) else tail_gap
            if before or after:
                nxt = out[k + 1][0].lstrip() if k + 1 < len(out) else None
                prev = final[-1] if final else None
                if prev is None or prev.strip() == "" or prev.rstrip().endswith("{") or nxt is None or nxt.startswith("}"):
                    continue
        final.append(ln)
    return "\n".join(final) + ("\n" if trailing_newline and final else "")


def blanked(text: str, comments: List[Comment], code: List[Tuple[int, int]]) -> str:
    """The text with comments and the insides of literals blank, newlines kept: what is left is code."""
    out = list(text)

    def wipe(a: int, b: int) -> None:
        for i in range(a, b):
            if out[i] != "\n":
                out[i] = " "

    for c in comments:
        wipe(c.start, c.end)
    for a, b in code:
        chunk, pos = text[a:b], 0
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


def leftovers(text: str) -> List[Tuple[int, str]]:
    """What strict rejects in `text` and the strip cannot decide: a `WHY:` of more than two lines, a `#[doc = ..]`."""
    found: List[Tuple[int, str]] = []
    comments, code = scan(text)
    for g in marker_groups(text, comments):
        lines = sum(c.end_line - c.line + 1 for c in g.comments)
        first = next((p.strip() for c in g.comments for p in comment_lines(text, c) if p.strip()), "")
        if first.startswith("WHY:") and lines > WHY_MAX_LINES:
            found.append((g.comments[0].line, "a WHY: of %d lines (two at most)" % lines))
    flat = blanked(text, comments, code)
    for m in DOC_ATTR.finditer(flat):
        found.append((flat.count("\n", 0, m.start()) + 1, "a #[doc = ..] attribute"))
    found.sort()
    return found


def verified_code(name: str, before: str, after: str) -> None:
    """The safety net of a promotion: only comments changed, and a second promotion has nothing left to do."""
    _, code_before = scan(before)
    _, code_after = scan(after)
    if signature(before, code_before) != signature(after, code_after):
        raise StripError("%s: the code changed in a promotion; nothing written" % name)
    if promote_text(after, name)[1:] != (0, 0):
        raise StripError("%s: a second promotion changed it again; nothing written" % name)


def verified(name: str, before: str, after: str) -> None:
    """The two safety nets: the code is the same, and a second pass is a no-op."""
    _, code_before = scan(before)
    _, code_after = scan(after)
    if signature(before, code_before) != signature(after, code_after):
        raise StripError("the code tokens differ after the strip: refused, nothing written")
    if strip_text(after) != after:
        raise StripError("a second pass changes the output: refused, nothing written")


# ---------------------------------------------------------------------------------------------------------------------
# Files, counts, report

@dataclasses.dataclass
class Tally:
    files: int = 0
    changed: int = 0
    lines: int = 0
    code: int = 0  # lines with code (a trailing comment's line is one)
    doc: int = 0  # comment-only lines of doc comments that the strip removes
    plain: int = 0  # comment-only lines of plain comments that the strip removes
    trail: int = 0  # code lines that end in a comment (any)
    kept: int = 0  # comment lines a marker keeps
    mid_pin: int = 0  # of the kept groups, how many are kept only for a dated PIN after their first words
    lines_after: int = 0

    def add(self, other: "Tally") -> None:
        for f in dataclasses.fields(self):
            setattr(self, f.name, getattr(self, f.name) + getattr(other, f.name))


def classify(text: str, path: str) -> Dict[str, Tally]:
    """Per class (product, test): the file's lines as doc, plain, trailing, kept and code."""
    out = {"product": Tally(), "test": Tally()}
    comments, _ = scan(text)
    groups = marker_groups(text, comments)
    decide(text, groups)
    lines = text.split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    in_test = test_lines(lines)
    whole_file = is_test_path(path)
    kind: Dict[int, Tuple[str, bool]] = {}
    mid: Dict[int, int] = {}
    for g in groups:
        for c in g.comments:
            for idx in range(c.line - 1, c.end_line):
                kind[idx] = (("doc" if c.doc else "plain") if c.own_line else "trail", g.keep)
        if g.why == "mid-pin":
            mid[g.comments[0].line - 1] = 1
    for idx, ln in enumerate(lines):
        t = out["test" if whole_file or idx in in_test else "product"]
        t.lines += 1
        t.mid_pin += mid.get(idx, 0)
        k = kind.get(idx)
        if k is None:
            t.code += 1 if ln.strip() else 0
        elif k[0] == "trail":
            t.code += 1
            t.trail += 1
            t.kept += 1 if k[1] else 0
        elif k[1]:
            t.kept += 1
        elif k[0] == "doc":
            t.doc += 1
        else:
            t.plain += 1
    return out


PROMOTED = [0, 0]  # comments turned into `WHY:` by the run: from `R<n> reason:`, from a plain comment above a fallback
NORMALISED = [0, 0]  # groups rewritten to the form strict takes: a marked doc comment as a plain one, a dated pin
LEFT: List[Tuple[str, int, str]] = []  # what strict still rejects after the run, and the strip cannot decide


def process(
    paths: List[str], write: bool, promote: bool = False
) -> Tuple[Dict[str, Dict[str, Tally]], List[str], List[str]]:
    table: Dict[str, Dict[str, Tally]] = {}
    changed: List[str] = []
    errors: List[str] = []
    PROMOTED[0] = PROMOTED[1] = NORMALISED[0] = NORMALISED[1] = 0
    LEFT.clear()
    for path in rust_files(paths):
        try:
            with open(path, "r", encoding="utf-8", newline="") as fh:
                text = fh.read()
            if promote:
                new, named, fallback = promote_text(text, path)
                PROMOTED[0] += named
                PROMOTED[1] += fallback
                if new != text:
                    verified_code(path, text, new)
            else:
                flat, docs, pins = normalise_text(text, path)
                new = cut_text(flat)
                NORMALISED[0] += docs
                NORMALISED[1] += pins
                if new != text:
                    verified(path, text, new)
                LEFT.extend((path, line, msg) for line, msg in leftovers(new))
            before, after = classify(text, path), classify(new, path)
        except (StripError, OSError, UnicodeDecodeError) as err:
            errors.append("%s: %s" % (path, err))
            continue
        crate = table.setdefault(crate_of(path), {"product": Tally(), "test": Tally()})
        for cls in ("product", "test"):
            before[cls].lines_after = after[cls].lines
            crate[cls].add(before[cls])
        home = "test" if is_test_path(path) else "product"
        crate[home].files += 1
        if new != text:
            changed.append(path)
            crate[home].changed += 1
            if write:
                write_atomic(path, new)
    return table, changed, errors


def write_atomic(path: str, text: str) -> None:
    fd, tmp = tempfile.mkstemp(prefix=".strip-", dir=os.path.dirname(os.path.abspath(path)))
    try:
        with os.fdopen(fd, "w", encoding="utf-8", newline="") as fh:
            fh.write(text)
        os.chmod(tmp, os.stat(path).st_mode & 0o7777)
        os.replace(tmp, path)
    except BaseException:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise


def fmt_row(name: str, t: Tally) -> str:
    return "%-20s %5d %5d %8d %8d %7d %7d %6d %6d %6d %9d" % (
        name, t.files, t.changed, t.lines, t.code, t.doc, t.plain, t.trail, t.kept, t.mid_pin, t.lines_after,
    )


def report(table: Dict[str, Dict[str, Tally]], changed: List[str], seconds: float, wrote: bool) -> str:
    rows = ["%-20s %5s %5s %8s %8s %7s %7s %6s %6s %6s %9s" % (
        "crate/class", "files", "chg", "lines", "code", "doc", "plain", "trail", "kept", "midpin", "after")]
    total = {"product": Tally(), "test": Tally()}
    for crate in sorted(table):
        for cls in ("product", "test"):
            t = table[crate][cls]
            if t.lines:
                total[cls].add(t)
                rows.append(fmt_row("%s/%s" % (crate, cls), t))
    grand = Tally()
    for cls in ("product", "test"):
        rows.append(fmt_row("ALL/%s" % cls, total[cls]))
        grand.add(total[cls])
    rows.append(fmt_row("ALL", grand))
    if grand.lines:
        p = total["product"]
        rows.append(
            "doc lines: %.1f %% of all lines, %.1f %% of product lines; plain: %.1f %% / %.1f %%"
            % (100.0 * grand.doc / grand.lines, 100.0 * p.doc / max(p.lines, 1),
               100.0 * grand.plain / grand.lines, 100.0 * p.plain / max(p.lines, 1))
        )
    rows.append("%s %d files in %.1f s" % ("rewrote" if wrote else "would change", len(changed), seconds))
    return "\n".join(rows)


# ---------------------------------------------------------------------------------------------------------------------
# Self-test: every plant is (name, input, expected output); a miss prints both and the exit code is 1.

PLANTS: List[Tuple[str, str, str]] = [
    (
        "slashes inside a string, then a trailing comment",
        'let u = "http://x.y/a"; // gone\n',
        'let u = "http://x.y/a";\n',
    ),
    (
        "a raw string with quotes, slashes and a `#` inside",
        'let r = r#"say "hi" // not a comment /* nor this */"#; // gone\nlet q = r##"a "# b // c"##;\n',
        'let r = r#"say "hi" // not a comment /* nor this */"#;\nlet q = r##"a "# b // c"##;\n',
    ),
    (
        "byte string, raw byte string and C strings",
        'let b = b"//"; let rb = br#"/* x */"#; let c = c"//"; let rc = cr"//"; // gone\n',
        'let b = b"//"; let rb = br#"/* x */"#; let c = c"//"; let rc = cr"//";\n',
    ),
    (
        "characters: slash, quote, escaped quote, backslash, unicode escape, byte",
        "let a = '/'; let b = '\"'; let c = '\\''; let d = '\\\\'; let e = '\\u{2f}'; let f = b'/'; // gone\n",
        "let a = '/'; let b = '\"'; let c = '\\''; let d = '\\\\'; let e = '\\u{2f}'; let f = b'/';\n",
    ),
    (
        "a lifetime and a label are not character literals",
        "fn f<'a>(x: &'a str) -> &'a str { 'outer: loop { break 'outer; } /* gone */ x } // gone\n",
        "fn f<'a>(x: &'a str) -> &'a str { 'outer: loop { break 'outer; } x }\n",
    ),
    (
        "the underscore lifetime and the underscore character",
        "fn g(x: &'_ str) -> char { '_' } // gone\n",
        "fn g(x: &'_ str) -> char { '_' }\n",
    ),
    (
        "a nested block comment",
        "fn a() {}\n/* one /* two /* three */ */ still one */\nfn b() {}\n",
        "fn a() {}\nfn b() {}\n",
    ),
    (
        "a `//` inside a block comment and a `/*` inside a line comment",
        "/* a // b */\nfn a() {} // c /* d\nfn b() {}\n",
        "fn a() {}\nfn b() {}\n",
    ),
    (
        "an inline block comment between two tokens stays a space",
        "let x = a/* gone */b;\nlet y = f(/* gone */ 1);\n",
        "let x = a b;\nlet y = f( 1);\n",
    ),
    (
        "two inline comments on one line, and a line of nothing else",
        "/* gone */ /* gone */\nfn a() {} /* gone */ // gone\n",
        "fn a() {}\n",
    ),
    (
        "a doc comment on a macro arm and inside its body",
        "macro_rules! m {\n    /// gone\n    ($x:expr) => {\n        /// gone\n        $x\n    };\n}\n",
        "macro_rules! m {\n    ($x:expr) => {\n        $x\n    };\n}\n",
    ),
    (
        "doc comments of every form: inner and outer, line and block",
        "//! crate\n/// item\n/** block */\n/*! inner block */\nfn a() {}\n",
        "fn a() {}\n",
    ),
    (
        "four slashes and `/***/` are plain comments, and both go",
        "//// plain\n/*** plain ***/\nfn a() {}\n",
        "fn a() {}\n",
    ),
    (
        "WHY: stays with its continuation line, the comment before it goes",
        "// gone\n\n// WHY: a reason the code cannot say,\n// which goes on here.\nfn a() {}\n",
        "// WHY: a reason the code cannot say,\n// which goes on here.\nfn a() {}\n",
    ),
    (
        "the pin and safety markers stay; a marked doc comment stays as a plain one",
        "// PIN(2026-12-13): measured,\n// on one run.\nconst A: u8 = 1;\n"
        "/// RE-PIN(2026-12-13): was 1.\nconst B: u8 = 2;\n"
        "// SAFETY: held.\nfn c() {}\n"
        "const D: u8 = 4; // PIN(2026-12-13): one line\n",
        "// PIN(2026-12-13): measured,\n// on one run.\nconst A: u8 = 1;\n"
        "// RE-PIN(2026-12-13): was 1.\nconst B: u8 = 2;\n"
        "// SAFETY: held.\nfn c() {}\n"
        "const D: u8 = 4; // PIN(2026-12-13): one line\n",
    ),
    (
        "a re-pin note that follows a sentence is rewritten to start with its marker, in any of its spellings",
        "// Slot: one sequence. RE-PIN(2026-12-09): both read 1.\nfn a() {}\n"
        "// Re-pinned 2026-12-11 (the review): was 3.\nfn b() {}\n"
        "// 2026-12-12: re-pinned. The row starts with the eyes.\nfn c() {}\n"
        "// RE-PIN 2026-12-13: the menus.\nfn d() {}\n",
        "// RE-PIN(2026-12-09): both read 1.\nfn a() {}\n"
        "// RE-PIN(2026-12-11): (the review): was 3.\nfn b() {}\n"
        "// RE-PIN(2026-12-12): The row starts with the eyes.\nfn c() {}\n"
        "// RE-PIN(2026-12-13): the menus.\nfn d() {}\n",
    ),
    (
        "a long re-pin note is wrapped at 120 columns, a continuation line is part of it",
        "    // Slot is one sequence, read as the first of two. Re-pinned 2026-12-11: the old value was three because the review\n"
        "    // counted the header, and the header is the second sequence, so the first read is one and never two or three.\n"
        "    const A: u8 = 1;\n",
        "    // RE-PIN(2026-12-11): Slot is one sequence, read as the first of two. The old value was three because the review\n"
        "    // counted the header, and the header is the second sequence, so the first read is one and never two or three.\n"
        "    const A: u8 = 1;\n",
    ),
    (
        "a marked doc comment, block and line, stays as a plain comment; the doc lines before the marker go",
        "/// gone\n/// WHY: kept,\n/// as a plain comment.\nfn a() {}\n//! SAFETY: inner\nfn b() {}\n/** WHY: block */\nfn c() {}\n",
        "// WHY: kept,\n// as a plain comment.\nfn a() {}\n// SAFETY: inner\nfn b() {}\n/* WHY: block */\nfn c() {}\n",
    ),
    (
        "a marker line splits its comment: the lines before it go, the lines after it stay",
        "    // Periodically inject an index so spans never repeat.\n    // WHY: a `String` write cannot fail,\n    // so the result is not read.\n    let a = 1;\n",
        "    // WHY: a `String` write cannot fail,\n    // so the result is not read.\n    let a = 1;\n",
    ),
    (
        "a dated sentence that is no pin note goes",
        "// 2026-12-12: the README moved the table.\nfn a() {}\n",
        "fn a() {}\n",
    ),
    (
        "the check-asserts marker stays on its line; a plain comment above it goes",
        "#[cfg(debug_assertions)]\nfn a() {\n    // gone\n    panic!(\"x\"); // check-asserts: debug seam — a test\n}\n",
        "#[cfg(debug_assertions)]\nfn a() {\n    panic!(\"x\"); // check-asserts: debug seam — a test\n}\n",
    ),
    (
        "a licence header at the start of a file stays",
        "// SPDX-License-Identifier: MIT\n// Copyright the authors\n\n// gone\nfn a() {}\n",
        "// SPDX-License-Identifier: MIT\n// Copyright the authors\n\nfn a() {}\n",
    ),
    (
        "attributes with a reason are not comments",
        "#[expect(clippy::too_many_lines, reason = \"a table\")]\n#[doc(hidden)]\n/// gone\nfn a() {}\n",
        "#[expect(clippy::too_many_lines, reason = \"a table\")]\n#[doc(hidden)]\nfn a() {}\n",
    ),
    (
        "a multi-line string that holds comment-like lines is untouched",
        'let s = "line one\n// not a comment\n/// nor this\n";\n',
        'let s = "line one\n// not a comment\n/// nor this\n";\n',
    ),
    (
        "an escaped quote and an escaped backslash end a string where they must",
        'let a = "x\\"// y"; let b = "z\\\\"; // gone\n',
        'let a = "x\\"// y"; let b = "z\\\\";\n',
    ),
    (
        "a raw identifier is not a raw string",
        "let r#type = 1; // gone\nlet r#match = r#type;\n",
        "let r#type = 1;\nlet r#match = r#type;\n",
    ),
    (
        "two blank lines left by a removal become one",
        "fn a() {}\n\n// gone\n\nfn b() {}\n",
        "fn a() {}\n\nfn b() {}\n",
    ),
    (
        "a blank line after `{` and one before `}` left by a removal go",
        "fn a() {\n    // gone\n\n    let x = 1;\n\n    // gone\n}\n",
        "fn a() {\n    let x = 1;\n}\n",
    ),
    (
        "a blank line that no removal touches stays",
        "fn a() {\n\n    let x = 1;\n}\n",
        "fn a() {\n\n    let x = 1;\n}\n",
    ),
    (
        "a file that opens with a doc block and a blank line starts at its first item",
        "//! docs\n\nuse std::fmt;\n",
        "use std::fmt;\n",
    ),
    (
        "a file without a final newline stays without one",
        "fn a() {} // gone",
        "fn a() {}",
    ),
    (
        "CRLF line endings stay",
        "// gone\r\nfn a() {} // gone\r\n",
        "fn a() {}\r\n",
    ),
]

PROMOTE_PLANTS: List[Tuple[str, str, str, Tuple[int, int]]] = [
    (
        "an R4 reason at the start of a comment line becomes WHY",
        "// R4 reason: a leftover is harmless.\nfs::remove_file(p).ok();\n",
        "// WHY: a leftover is harmless.\nfs::remove_file(p).ok();\n",
        (1, 0),
    ),
    (
        "a plain comment above an `.ok()` gets WHY and a lower-case start",
        "// A leftover folder is harmless.\nfs::remove_dir_all(&p).ok();\n",
        "// WHY: a leftover folder is harmless.\nfs::remove_dir_all(&p).ok();\n",
        (0, 1),
    ),
    (
        "a comment above `let _ =` and one above `unwrap_or_default()` get WHY, an acronym keeps its case",
        "// SIGKILL is enough.\nlet _ = send(x);\n// Never fails.\nlet v = parse(x).unwrap_or_default();\n",
        "// WHY: SIGKILL is enough.\nlet _ = send(x);\n// WHY: never fails.\nlet v = parse(x).unwrap_or_default();\n",
        (0, 2),
    ),
    (
        "a fallback that spans lines is found, and a `drop(`, a `panic!` and a doc comment are not touched",
        "// A cut.\nlet x = read(p)\n    .unwrap_or(0);\n// Gone.\ndrop(guard);\n"
        "// Expected.\nlet y = f().unwrap_or_else(|e| panic!(\"{e}\"));\n/// Docs.\nfn f() { g().ok(); }\n",
        "// WHY: a cut.\nlet x = read(p)\n    .unwrap_or(0);\n// Gone.\ndrop(guard);\n"
        "// Expected.\nlet y = f().unwrap_or_else(|e| panic!(\"{e}\"));\n/// Docs.\nfn f() { g().ok(); }\n",
        (0, 1),
    ),
    (
        "a comment already marked, and one above a string that only says `.ok()`, stay as they are",
        "// WHY: said.\nx.ok();\n// Not a call.\nlet s = \".ok()\";\n",
        "// WHY: said.\nx.ok();\n// Not a call.\nlet s = \".ok()\";\n",
        (0, 0),
    ),
]

BAD_PROMOTE: List[Tuple[str, str]] = [
    ("an R4 reason in the middle of a comment", "// Some words, then R4 reason: because.\nx.ok();\n"),
]

BAD_INPUTS: List[Tuple[str, str]] = [
    ("an unterminated string", 'let s = "abc;\n'),
    ("an unterminated block comment", "/* never closed\nfn a() {}\n"),
    ("an unterminated raw string", 'let s = r#"abc"; // x\n'),
]


def self_test() -> int:
    failed = 0
    for name, source, expected in PLANTS:
        try:
            got = strip_text(source)
            verified(name, source, got)
        except StripError as err:
            got = "ERROR: %s" % err
        ok = got == expected
        failed += 0 if ok else 1
        print("%s  %s" % ("PASS" if ok else "FAIL", name))
        if not ok:
            print("      want: %r\n      got:  %r" % (expected, got))
    for name, source in BAD_INPUTS:
        try:
            strip_text(source)
            ok = False
        except StripError:
            ok = True
        failed += 0 if ok else 1
        print("%s  refuses %s" % ("PASS" if ok else "FAIL", name))
    for name, source, expected, counts in PROMOTE_PLANTS:
        try:
            got, named, fallback = promote_text(source)
            verified_code(name, source, got)
            ok = got == expected and (named, fallback) == counts
        except StripError as err:
            got, ok = "ERROR: %s" % err, False
        failed += 0 if ok else 1
        print("%s  promote: %s" % ("PASS" if ok else "FAIL", name))
        if not ok:
            print("      want: %r %r\n      got:  %r" % (expected, counts, got))
    for name, source in BAD_PROMOTE:
        try:
            promote_text(source)
            ok = False
        except StripError:
            ok = True
        failed += 0 if ok else 1
        print("%s  promote refuses %s" % ("PASS" if ok else "FAIL", name))
    files_failed, files_total = files_self_test()
    failed += files_failed
    total = len(PLANTS) + len(BAD_INPUTS) + len(PROMOTE_PLANTS) + len(BAD_PROMOTE) + files_total
    print("strip-comments self-test: %d of %d passed" % (total - failed, total))
    return 1 if failed else 0


def files_self_test() -> Tuple[int, int]:
    """The file layer: data directories are never read, a refused file stops that file only, `--check` writes nothing
    and `--write` is idempotent."""
    results: List[Tuple[bool, str]] = []
    with tempfile.TemporaryDirectory() as tmp:
        src = os.path.join(tmp, "crates", "sample", "src")
        gold = os.path.join(tmp, "crates", "sample", "tests", "golden")
        os.makedirs(src)
        os.makedirs(gold)
        good, bad, data = (os.path.join(src, "lib.rs"), os.path.join(src, "bad.rs"), os.path.join(gold, "case.rs"))
        for path, text in ((good, "/// gone\nfn a() {} // gone\n"), (bad, 'let s = "open; // x\n'),
                           (data, "// golden data stays\nfn a() {}\n")):
            with open(path, "w", encoding="utf-8") as fh:
                fh.write(text)
        root = os.path.join(tmp, "crates")

        def read(path: str) -> str:
            with open(path, encoding="utf-8") as fh:
                return fh.read()

        _, changed, errors = process([root], False)
        results.append((changed == [good] and len(errors) == 1 and "bad.rs" in errors[0]
                        and read(good) == "/// gone\nfn a() {} // gone\n",
                        "--check lists the changed file, names the refused one, and writes nothing"))
        process([root], True)
        results.append((read(good) == "fn a() {}\n" and read(data) == "// golden data stays\nfn a() {}\n"
                        and read(bad) == 'let s = "open; // x\n',
                        "--write rewrites the file and leaves the golden directory and the refused file alone"))
        _, changed, _ = process([root], True)
        results.append((changed == [], "a second --write changes nothing"))
    for ok, name in results:
        print("%s  %s" % ("PASS" if ok else "FAIL", name))
    return sum(0 if ok else 1 for ok, _ in results), len(results)


def main(argv: List[str]) -> int:
    root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
    ap = argparse.ArgumentParser(prog="strip-comments.py", description=__doc__.split("\n")[0])
    mode = ap.add_mutually_exclusive_group(required=True)
    mode.add_argument("--check", action="store_true", help="count what would change per crate; exit 1 when a file would")
    mode.add_argument("--write", action="store_true", help="rewrite the files (run `cargo fmt --all` after)")
    mode.add_argument("--self-test", action="store_true", help="run the planted cases and exit")
    ap.add_argument("--paths", nargs="+", metavar="P", help="files or directories (default: crates/)")
    ap.add_argument("--promote", action="store_true", help="with --check or --write: only write the rule-mandated reasons as `WHY:`, strip nothing")
    ap.add_argument("-v", "--verbose", action="store_true", help="list every file that changes")
    args = ap.parse_args(argv)
    if args.self_test:
        return self_test()
    paths = args.paths or [os.path.join(root, "crates")]
    for p in paths:
        if not os.path.exists(p):
            print("strip-comments: %s does not exist" % p, file=sys.stderr)
            return 2
    started = time.time()
    table, changed, errors = process(paths, args.write, args.promote)
    seconds = time.time() - started
    if args.verbose:
        for p in changed:
            print(p)
    print(report(table, changed, seconds, args.write))
    if args.promote:
        print("promoted to WHY: %d `R<n> reason:` comments and %d plain comments above a fallback" % tuple(PROMOTED))
    else:
        print("rewritten for strict: %d marked doc comments as plain ones, %d dated pins as `RE-PIN(YYYY-MM-DD):` notes" % tuple(NORMALISED))
        print("left for hand (strict rejects, the strip cannot decide): %d%s" % (len(LEFT), "" if args.verbose or not LEFT else " (-v lists them)"))
        if args.verbose:
            for path, line, msg in LEFT:
                print("  %s:%d: %s" % (path, line, msg))
    for e in errors:
        print("strip-comments: refused " + e, file=sys.stderr)
    if errors:
        return 2
    return 1 if (args.check and changed) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
