"""The Rust scanner `tools/check-comments.py` reads with: comments found by tokenizing, not by matching lines.

It reads strings (with escapes), raw strings of any number of `#`, byte and C strings, character literals against
lifetimes and labels, and nested block comments, so a `//` in a literal is never taken for a comment. `scan` gives the
comments of a text and the spans of code between them; `groups_of` joins adjacent own-line comments of one kind; the
marker lists say which comments may stay; `rust_files`, `crate_of`, `is_test_path` and `test_lines` say which files and
lines are test code.

The tokenizer and the file helpers are the ones of `tools/strip-comments.py`, moved here without change of behaviour so
that the check and the strip read a file the same way; `tools/strip-comments.py` should import them from here.
Standard library only, Python 3.8 or newer.
"""

from __future__ import annotations

import dataclasses
import os
import re
from typing import Iterator, List, Optional, Set, Tuple

# The text after a comment's sigil starts with one of these: the comment may stay. `RE-PIN(` is the re-pin form of a
# `PIN(` note; `check-asserts:` is read by tools/check-asserts.sh.
MARKERS = ("PIN(", "RE-PIN(", "SAFETY:", "WHY:", "check-asserts:")
# A group at the start of a file that starts like this is a licence header.
LICENCE_STARTS = ("SPDX-", "Copyright", "Licensed under")
# Directories never entered: build output, and fixture or snapshot data whose comments are data.
SKIP_DIRS = frozenset(
    ["target", ".git", "golden", "fixtures", "fixture", "snapshots", "shapes", "demo", "m0_fixture", "node_modules"]
)
# A dated PIN inside a comment that does not start with one: the group is kept (R21's attribution, after a sentence).
MID_PIN = re.compile(r"(?<![A-Za-z])(?:RE-)?PIN\(\d{4}-\d\d-\d\d")

# What can start something the scanner must step over: a comment, a string, a character literal or a lifetime, a raw
# string (r"", br"", cr"", with any number of `#`, not the tail of a longer identifier).
SPECIAL = re.compile(r"//|/\*|\"|'|(?<![A-Za-z0-9_])(?:br|cr|r)(#*)\"")
BLOCK_EDGE = re.compile(r"/\*|\*/")
STRING_EDGE = re.compile(r"[\\\"]")


class ScanError(Exception):
    """A file the scanner refuses, named: the cause and the line."""


StripError = ScanError  # the name tools/strip-comments.py knows it by


@dataclasses.dataclass
class Comment:
    start: int
    end: int  # exclusive; a line comment ends before its newline (and before a `\r`)
    doc: bool
    inner: bool
    block: bool
    sigil: int  # length of `//`, `///`, `//!`, `/*`, `/**`, `/*!`
    line: int = 0  # 1-based line of its first character
    end_line: int = 0
    own_line: bool = False  # nothing but whitespace shares its first line before it, nor its last line after it


@dataclasses.dataclass
class Group:
    comments: List[Comment]
    keep: bool = False
    why: str = ""  # "marker", "licence" or "mid-pin" when kept


def line_of(text: str, pos: int) -> int:
    return text.count("\n", 0, pos) + 1

def scan(text: str) -> Tuple[List[Comment], List[Tuple[int, int]]]:
    """The comments in order, and the spans of code between them (a literal is inside one span, whole)."""
    comments: List[Comment] = []
    code: List[Tuple[int, int]] = []
    n = len(text)
    pos = 0
    code_from = 0
    while True:
        m = SPECIAL.search(text, pos)
        if m is None:
            break
        s = m.start()
        tok = m.group(0)
        if tok == "//":
            e = text.find("\n", s)
            e = n if e < 0 else e
            if e > s and text[e - 1] == "\r":
                e -= 1
            body = text[s:e]
            if body.startswith("///") and not body.startswith("////"):
                kind = (True, False, 3)
            elif body.startswith("//!"):
                kind = (True, True, 3)
            else:
                kind = (False, False, 2)
            code.append((code_from, s))
            comments.append(Comment(s, e, kind[0], kind[1], False, kind[2]))
            pos = code_from = e
        elif tok == "/*":
            depth = 1
            j = s + 2
            while depth:
                b = BLOCK_EDGE.search(text, j)
                if b is None:
                    raise ScanError("unterminated block comment starting at line %d" % line_of(text, s))
                depth += 1 if b.group(0) == "/*" else -1
                j = b.end()
            body = text[s:j]
            if body.startswith("/*!"):
                kind = (True, True, 3)
            elif body.startswith("/**") and not body.startswith("/***") and not body.startswith("/**/"):
                kind = (True, False, 3)
            else:
                kind = (False, False, 2)
            code.append((code_from, s))
            comments.append(Comment(s, j, kind[0], kind[1], True, kind[2]))
            pos = code_from = j
        elif tok == '"':
            pos = skip_string(text, s + 1, s)
        elif tok == "'":
            pos = skip_quote(text, s)
        else:
            close = '"' + "#" * len(m.group(1))
            e = text.find(close, m.end())
            if e < 0:
                raise ScanError("unterminated raw string starting at line %d" % line_of(text, s))
            pos = e + len(close)
    code.append((code_from, n))
    line, at = 1, 0
    for c in comments:
        line += text.count("\n", at, c.start)
        at = c.start
        c.line = line
        c.end_line = line + text.count("\n", c.start, c.end)
        ls = text.rfind("\n", 0, c.start) + 1
        le = text.find("\n", c.end)
        le = n if le < 0 else le
        c.own_line = text[ls : c.start].strip() == "" and text[c.end : le].strip() == ""
    return comments, code

def skip_string(text: str, i: int, opened: int) -> int:
    """`i` is just past an opening quote; returns the index just past the closing one."""
    while True:
        m = STRING_EDGE.search(text, i)
        if m is None:
            raise ScanError("unterminated string starting at line %d" % line_of(text, opened))
        if m.group(0) == '"':
            return m.end()
        i = m.end() + 1  # a backslash and the character it escapes: a quote, another backslash, a newline


def skip_quote(text: str, i: int) -> int:
    """`text[i]` is a `'`: a character literal ('x', '\\n', '\\u{41}', '\\'') or the start of a lifetime or a label."""
    n = len(text)
    if i + 1 < n and text[i + 1] == "\\":
        e = text.find("'", i + 3)  # past the backslash and the escaped character, which may itself be a quote
        if e < 0:
            raise ScanError("unterminated character literal at line %d" % line_of(text, i))
        return e + 1
    if i + 2 < n and text[i + 2] == "'" and text[i + 1] != "'":
        return i + 3
    j = i + 1
    while j < n and (text[j].isalnum() or text[j] == "_"):
        j += 1
    return j

def groups_of(comments: List[Comment]) -> List[Group]:
    """Own-line line comments of one kind on adjacent lines are one group; every other comment is its own."""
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
        )
        if joins:
            groups[-1].comments.append(c)
        else:
            groups.append(Group([c]))
        previous = c
    return groups

def comment_lines(text: str, c: Comment) -> List[str]:
    """The comment's text per line, without sigils and without a block comment's leading `*` column."""
    body = text[c.start + c.sigil : c.end - (2 if c.block else 0)]
    if not c.block:
        return [body]
    return [re.sub(r"^\s*\*?", "", part) for part in body.split("\n")]

def rust_files(paths: List[str]) -> Iterator[str]:
    for p in paths:
        if os.path.isfile(p):
            if p.endswith(".rs"):
                yield p
            continue
        for root, dirs, files in os.walk(p):
            dirs[:] = sorted(d for d in dirs if d not in SKIP_DIRS)
            for f in sorted(files):
                if f.endswith(".rs"):
                    yield os.path.join(root, f)


def crate_of(path: str) -> str:
    parts = os.path.normpath(path).split(os.sep)
    if "crates" in parts:
        k = parts.index("crates")
        if k + 1 < len(parts):
            return parts[k + 1]
    return "(other)"


def is_test_path(path: str) -> bool:
    parts = os.path.normpath(path).split(os.sep)
    return "tests" in parts[:-1] or parts[-1] == "tests.rs" or parts[-1].startswith("test_")


def test_lines(lines: List[str]) -> Set[int]:
    """Line indices inside an inline `#[cfg(test)] mod name {`, up to its closing brace at the module's indentation."""
    inside: Set[int] = set()
    i = 0
    while i < len(lines):
        if lines[i].strip() == "#[cfg(test)]":
            j = i + 1
            while j < len(lines) and (lines[j].strip().startswith("#[") or lines[j].strip() == ""):
                j += 1
            if j < len(lines) and re.match(r"\s*(pub(\([a-z]+\))? )?mod \w+ \{$", lines[j]):
                indent = lines[j][: len(lines[j]) - len(lines[j].lstrip())]
                k = j + 1
                while k < len(lines) and lines[k] != indent + "}":
                    k += 1
                inside.update(range(i, min(k, len(lines) - 1) + 1))
                i = k
        i += 1
    return inside
