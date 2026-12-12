//! The truncation property: a write that was cut off by a limit leaves a prefix of a program that worked. The sources
//! below are written here, in chunks whose structure is known: a wrapped chunk is an opener, a body and a closer, so
//! every cut that falls in the body leaves something open and the scan must not call it clean; a cut after a whole
//! chunk leaves a program that works and the scan must not report it.

use super::*;
use crate::tools::support::push_fmt;

/// One top-level piece of a test source.
enum Chunk {
    /// A construct with nothing open at its end, taken whole.
    Plain(&'static str),
    /// An opener, a body and a closer. A cut at the opener's end or in the body leaves the opener unclosed.
    Wrapped(&'static str, &'static str, &'static str),
}

use Chunk::{Plain, Wrapped};

fn javascript() -> Vec<Chunk> {
    vec![
        Plain("'use strict';\nconst n = 1;\n"),
        Wrapped(
            "function add(a, b) {",
            "\n  const s = `sum ${a + `x${b}`}`; // it's fine {\n  if (a > b) { return [a, b]; }\n  return a + b; /* ) */\n",
            "}\n",
        ),
        Wrapped(
            "const o = {",
            "\n  name: 'x\\'y',\n  re: /[(]/g,\n  list: [1, 2, (3)],\n",
            "};\n",
        ),
        Wrapped(
            "class A {",
            "\n  m(x) { return x / 2; }\n  get y() { return \"q\"; }\n",
            "}\n",
        ),
        Wrapped("const t = `", "line one ${1 + 2}\nline 'two'\n", "`;\n"),
        Wrapped("/*", " a comment with ( { ' \" ", "*/\n"),
    ]
}

fn python() -> Vec<Chunk> {
    vec![
        Plain("import os\n\nVALUE = 1\n"),
        Wrapped(
            "x = foo(",
            "\n    a,\n    [1, 2, {'k': \"v\"}],\n    # it's a comment\n    b=f'{z!r:>{w}}',\n",
            ")\n",
        ),
        Wrapped("s = \"\"\"", "doc 'a' (b\nmore \\\" text\n", "\"\"\"\n"),
        Wrapped(
            "d = {",
            "\n    'a': 1,\n    \"b\": [r'\\d(', b'x'],\n",
            "}\n",
        ),
    ]
}

fn rust() -> Vec<Chunk> {
    vec![
        Plain("use std::fmt;\n\n"),
        Wrapped(
            "fn f<'a>(x: &'a str) -> usize {",
            "\n    let c = '{';\n    let s = r#\"a \"q\" (\"#;\n    /* nested /* ( */ */\n    x.len()\n",
            "}\n",
        ),
        Wrapped(
            "struct S {",
            "\n    a: Vec<(u8, [u8; 4])>,\n    b: &'static str,\n",
            "}\n",
        ),
        Wrapped("const T: &str = \"", "text ( { with\nnewline", "\";\n"),
    ]
}

fn c() -> Vec<Chunk> {
    vec![
        Plain("#include <stdio.h>\n#define BEGIN {\n"),
        Wrapped(
            "int main(void) {",
            "\n  char c = '{'; /* ( */\n  puts(\"a(b\");\n  if (x) { y(); }\n  return 0;\n",
            "}\n",
        ),
        Wrapped("/*", " a { comment ' ", "*/\n"),
    ]
}

fn java() -> Vec<Chunk> {
    vec![
        Plain("package a.b;\n"),
        Wrapped(
            "class A {",
            "\n  String s = \"\"\"\n    text ( \"q\"\n    \"\"\";\n  void m() { }\n",
            "}\n",
        ),
    ]
}

fn go() -> Vec<Chunk> {
    vec![
        Plain("package main\n"),
        Wrapped(
            "func f() {",
            "\n  s := `raw ( \"q\"`\n  r := '\\''\n  _ = []int{1, 2}\n",
            "}\n",
        ),
    ]
}

fn css() -> Vec<Chunk> {
    vec![
        Wrapped(
            "a > b {",
            " color: red; content: '}'; background: url(x.png);\n",
            "}\n",
        ),
        Wrapped("@media (min-width: 1px) {", "\n a { color: red }\n", "}\n"),
        Wrapped("/*", " x { ", "*/\n"),
    ]
}

fn shell() -> Vec<Chunk> {
    vec![
        Plain("#!/bin/sh\nset -eu\nf() {\n  echo hi\n}\n"),
        Wrapped("x=$(", " echo 'a' \"b\" ", ")\n"),
        Wrapped("echo '", "a b\nc", "'\n"),
        Wrapped("echo \"", "a $(date +%F) ${x:-y} `echo z` it's\n", "\"\n"),
    ]
}

fn json() -> Vec<Chunk> {
    vec![Wrapped(
        "{",
        "\"a\": [1, 2, {\"b\": null}], \"c\": \"x y\"",
        "}\n",
    )]
}

fn html() -> Vec<Chunk> {
    vec![
        Plain("<!doctype html>\n<p>text</p>\n"),
        Wrapped(
            "<script>",
            "\nfunction f(a) { return [a, `x${a}`]; }\nconst s = 'it\\'s';\n",
            "</script>\n",
        ),
        Wrapped(
            "<style>",
            "\na { color: red; content: '}'; }\n",
            "</style>\n",
        ),
        Wrapped("<!--", " a ' < b ", "-->\n"),
        Wrapped("<div class=\"", "a b", "\">\n"),
    ]
}

/// What the cuts of one source came to.
#[derive(Default, Debug)]
struct Tally {
    /// Cuts that leave something open.
    inside: usize,
    /// Of those, the ones reported.
    found: usize,
    /// Of those, the ones the scan declined to judge.
    unsure: usize,
}

/// Cuts the source `chunks` at every character boundary and checks the property; returns what the cuts came to.
fn cut_everywhere(lang: Lang, chunks: &[Chunk]) -> Tally {
    let mut tally = Tally::default();
    let mut text = String::new();
    for chunk in chunks {
        match chunk {
            Plain(whole) => text.push_str(whole),
            Wrapped(open, body, close) => {
                text.push_str(open);
                let from = text.len();
                text.push_str(body);
                for at in from..=text.len() {
                    if !text.is_char_boundary(at) {
                        continue;
                    }
                    let prefix = text.get(..at).unwrap_or("");
                    match scan(lang, prefix) {
                        Scanned::Clean => panic!(
                            "{lang:?}: a cut that leaves {open:?} open was called clean: {prefix:?}"
                        ),
                        Scanned::Found(_) => tally.found += 1,
                        Scanned::Unsure => tally.unsure += 1,
                    }
                    tally.inside += 1;
                }
                text.push_str(close);
            }
        }
        if let Scanned::Found(problems) = scan(lang, &text) {
            panic!(
                "{lang:?}: a program that works was reported after a whole chunk: {problems:?}\n{text}"
            );
        }
    }
    tally
}

#[test]
fn a_cut_that_leaves_something_open_is_never_clean_and_a_whole_chunk_is_never_reported() {
    let sources = [
        (Lang::Js, javascript()),
        (Lang::Python, python()),
        (Lang::Rust, rust()),
        (Lang::C, c()),
        (Lang::Java, java()),
        (Lang::Go, go()),
        (Lang::Css, css()),
        (Lang::Shell, shell()),
        (Lang::Json, json()),
        (Lang::Html, html()),
    ];
    let mut report = String::new();
    let (mut inside, mut found) = (0, 0);
    for (lang, chunks) in &sources {
        let tally = cut_everywhere(*lang, chunks);
        push_fmt(&mut report, format_args!("{lang:?}: {tally:?}\n"));
        inside += tally.inside;
        found += tally.found;
    }
    // The cuts the scan declines are the ones inside a regular expression or a character literal, where the scan
    // does not guess. Measured 2026-12-12: 1023 of 1038 cuts reported.
    assert!(
        found * 100 >= inside * 95,
        "{found} of {inside} cuts reported\n{report}"
    );
}
