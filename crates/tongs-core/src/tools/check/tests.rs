//! The pieces of the check that are values: how a parser's output is read, how a file's findings move from one check to
//! the next, how the note is put in words, the record and the table.

use super::finding::{Finding, Findings, Problem};
use super::history::{self, Open, Reported, Verdict, advance};
use super::note::{self, BYTES, MARKER, SHOWN};
use super::parse::{Parsed, is_redeclaration, read};
use super::record::{By, CheckRecord, Concluded, ContentDigest, SkipWhy, last_check};
use super::table::{CheckTable, Dialect, TableError};
use crate::tools::support::push_fmt;

// ---- the parsers' words ----

/// Output of `node --check` (Node 24) on `a.js`, whose line 2 is `  if (x > 0 }`.
const NODE_SYNTAX: &str = "/work/a.js:2\n  if (x > 0 }\n            ^\n\nSyntaxError: Unexpected token '}'\n    at wrapSafe (node:internal/modules/cjs/loader:1787:18)\n    at checkSyntax (node:internal/main/check_syntax:76:3)\n\nNode.js v24.16.0\n";

/// Output of a Python 3.14 `compile` of `a.py`, whose line 1 is `x = foo(1,`.
const PYTHON_SYNTAX: &str = "Traceback (most recent call last):\n  File \"<string>\", line 1, in <module>\n    import sys; compile(open(sys.argv[1], 'rb').read(), sys.argv[1], 'exec')\n                ~~~~~~~^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^^\n  File \"a.py\", line 1\n    x = foo(1,\n           ^\nSyntaxError: '(' was never closed\n";

fn found(line: Option<usize>, message: &str) -> Parsed {
    Parsed::Found {
        line,
        message: message.to_owned(),
    }
}

#[test]
fn node_gives_the_line_and_the_message_and_nothing_of_the_path_or_the_stack() {
    assert_eq!(
        read(Dialect::Node, 1, NODE_SYNTAX),
        found(Some(2), "Unexpected token '}'"),
        "the line of the `path:LINE` header and the SyntaxError message"
    );
}

#[test]
fn node_that_names_how_the_file_is_loaded_leaves_the_verdict_to_the_scan() {
    for message in [
        "Cannot use import statement outside a module",
        "Unexpected token 'export'",
        "Cannot use 'import.meta' outside a module",
        "await is only valid in async functions and the top level bodies of modules",
    ] {
        let output =
            format!("/work/a.js:1\nimport x from 'y';\n^^^^^^\n\nSyntaxError: {message}\n");
        assert_eq!(
            read(Dialect::Node, 1, &output),
            Parsed::Depends,
            "{message}: a verdict about the loading, not the code"
        );
    }
}

#[test]
fn a_name_declared_twice_is_a_redeclaration_and_nothing_else_is() {
    assert!(is_redeclaration("Identifier 'a' has already been declared"));
    assert!(
        !is_redeclaration("Unexpected identifier 'a'"),
        "another message"
    );
}

#[test]
fn python_gives_the_files_own_frame_and_the_last_error_line() {
    assert_eq!(
        read(Dialect::Python, 1, PYTHON_SYNTAX),
        found(Some(1), "SyntaxError: '(' was never closed"),
        "the `<string>` frame of the wrapper is not the file's"
    );
    assert_eq!(
        read(
            Dialect::Python,
            1,
            "Traceback (most recent call last):\n  File \"<string>\", line 1, in <module>\n  File \"/w/a.py\", line 9, in <module>\n  File \"/w/b.py\", line 4\n    x = (\n        ^\nSyntaxError: '(' was never closed\n"
        ),
        found(Some(4), "SyntaxError: '(' was never closed"),
        "of two frames that name a file, the last is where the error is"
    );
}

#[test]
fn shell_reads_bash_and_dash() {
    assert_eq!(
        read(
            Dialect::Shell,
            2,
            "a.sh: line 3: syntax error: unexpected end of file\n"
        ),
        found(Some(3), "syntax error: unexpected end of file"),
        "bash"
    );
    assert_eq!(
        read(
            Dialect::Shell,
            2,
            "b.sh: line 1: syntax error near unexpected token `)'\nb.sh: line 1: `echo )'\n"
        ),
        found(Some(1), "syntax error near unexpected token `)'"),
        "the first line, not the source line bash quotes after it"
    );
    assert_eq!(
        read(
            Dialect::Shell,
            2,
            "a.sh: 3: Syntax error: end of file unexpected (expecting \"fi\")\n"
        ),
        found(
            Some(3),
            "Syntax error: end of file unexpected (expecting \"fi\")"
        ),
        "dash"
    );
}

#[test]
fn another_command_is_read_for_its_first_line_with_a_number() {
    assert_eq!(
        read(
            Dialect::Generic,
            1,
            "lua: src/x.lua:3: unexpected symbol near 'end'\n"
        ),
        found(Some(3), "unexpected symbol near 'end'"),
        "path:line: message"
    );
    assert_eq!(
        read(
            Dialect::Generic,
            1,
            "x.rb:7:12: syntax error, unexpected end-of-input\n"
        ),
        found(Some(7), "syntax error, unexpected end-of-input"),
        "path:line:col: message"
    );
    assert_eq!(
        read(Dialect::Generic, 1, "\nparse error\nmore\n"),
        found(None, "parse error"),
        "no line: the first line that says something"
    );
}

#[test]
fn an_exit_of_zero_passes_and_a_failure_in_words_the_dialect_does_not_read_is_not_understood() {
    assert_eq!(read(Dialect::Node, 0, ""), Parsed::Passed, "exit 0");
    assert_eq!(
        read(Dialect::Node, 1, "Error: Cannot find module '/work/a.js'\n"),
        Parsed::NotUnderstood,
        "a missing module is not a syntax error"
    );
    assert_eq!(
        read(Dialect::Python, 1, ""),
        Parsed::NotUnderstood,
        "nothing printed"
    );
    assert_eq!(
        read(Dialect::Generic, 1, ""),
        Parsed::NotUnderstood,
        "nothing printed"
    );
}

// ---- how findings move from one check to the next ----

fn finding_at(opener: char, line: usize, text: &str) -> Finding {
    let lines: Vec<&str> = text.lines().collect();
    Finding::of(Problem::Unclosed { opener, line }, &lines)
}

fn found_in(text: &str, problems: Vec<Problem>) -> Verdict {
    Verdict::Found(Findings::of(problems, text).expect("a finding"))
}

#[test]
fn a_finding_that_moved_with_the_text_above_it_is_still_the_same_finding() {
    let before = "function f() {\n  g(1;\n";
    let after = "// a line the edit added\nfunction f() {\n  g(1;\n";
    let first = found_in(
        before,
        vec![Problem::Unclosed {
            opener: '{',
            line: 1,
        }],
    );
    let (open, said) = advance(None, &first, 1);
    assert!(
        matches!(&said, Reported::Open { new, open: 1, held: 1 } if new.len() == 1),
        "the first sight: one new: {said:?}"
    );
    let second = found_in(
        after,
        vec![Problem::Unclosed {
            opener: '{',
            line: 2,
        }],
    );
    let (_, said) = advance(open.as_ref(), &second, 2);
    assert!(
        matches!(&said, Reported::Open { new, open: 1, held: 2 } if new.is_empty()),
        "the same finding on line 2 is not new, and has stood for two checks: {said:?}"
    );
}

#[test]
fn a_finding_the_edit_did_not_fix_and_one_it_made_are_told_apart() {
    let one = "a(\nb[\n";
    let first = found_in(
        one,
        vec![Problem::Unclosed {
            opener: '(',
            line: 1,
        }],
    );
    let (open, _) = advance(None, &first, 1);
    let two = "a(\nb[\n";
    let both = found_in(
        two,
        vec![
            Problem::Unclosed {
                opener: '(',
                line: 1,
            },
            Problem::Unclosed {
                opener: '[',
                line: 2,
            },
        ],
    );
    let (_, said) = advance(open.as_ref(), &both, 2);
    let Reported::Open { new, open, held } = said else {
        panic!("findings");
    };
    assert_eq!(
        (new.len(), open, held),
        (1, 2, 1),
        "one new, two open, and the set changed so it has stood for one check"
    );
    assert_eq!(new[0], finding_at('[', 2, two), "the new one is the `[`");
}

#[test]
fn the_same_findings_stand_for_as_many_checks_as_they_stay() {
    let text = "f(\n";
    let verdict = found_in(
        text,
        vec![Problem::Unclosed {
            opener: '(',
            line: 1,
        }],
    );
    let mut state: Option<Open> = None;
    let mut held = Vec::new();
    for tick in 1..=4 {
        let (next, said) = advance(state.as_ref(), &verdict, tick);
        state = next;
        if let Reported::Open { held: n, .. } = said {
            held.push(n);
        }
    }
    assert_eq!(held, vec![1, 2, 3, 4], "one more each check");
}

#[test]
fn an_unsure_check_changes_nothing_and_a_clean_one_clears_what_was_open() {
    let text = "f(\n";
    let verdict = found_in(
        text,
        vec![Problem::Unclosed {
            opener: '(',
            line: 1,
        }],
    );
    let (open, _) = advance(None, &verdict, 1);
    let (kept, said) = advance(open.as_ref(), &Verdict::Unsure, 2);
    assert_eq!(
        said,
        Reported::Quiet,
        "the check could not tell: nothing is said"
    );
    assert_eq!(kept, open, "and what the session held is kept");
    let (cleared, said) = advance(kept.as_ref(), &Verdict::Clean, 3);
    assert_eq!(
        said,
        Reported::Clean { was: Some(1) },
        "the finding is gone"
    );
    assert_eq!(cleared, None, "and nothing is held for the file");
    let (_, said) = advance(None, &Verdict::Clean, 4);
    assert_eq!(
        said,
        Reported::Clean { was: None },
        "a clean file that had nothing open"
    );
}

#[test]
fn a_session_holds_the_findings_of_a_bounded_number_of_files_and_forgets_the_oldest() {
    let mut memory = history::History::default();
    let verdict = found_in(
        "f(\n",
        vec![Problem::Unclosed {
            opener: '(',
            line: 1,
        }],
    );
    for file in 0..history::FILES + 10 {
        memory.settle(&format!("f{file}.js"), &verdict);
    }
    assert_eq!(memory.open.len(), history::FILES, "no more than the bound");
    let again = memory.settle("f0.js", &verdict);
    assert!(
        matches!(&again, Reported::Open { new, .. } if new.len() == 1),
        "the first file was the oldest and was forgotten, so its finding is new again: {again:?}"
    );
    let recent = memory.settle(&format!("f{}.js", history::FILES + 9), &verdict);
    assert!(
        matches!(&recent, Reported::Open { new, .. } if new.is_empty()),
        "the newest is remembered: {recent:?}"
    );
}

#[test]
fn a_program_found_missing_is_remembered_and_a_number_is_never_given_twice() {
    let mut memory = history::History::default();
    assert!(
        !memory.is_absent("node"),
        "not known to be missing at first"
    );
    memory.mark_absent("node");
    assert!(
        memory.is_absent("node"),
        "missing once, missing for the session"
    );
    assert!(!memory.is_absent("python3"), "and only that program");
    let (one, two) = (memory.next_extract(), memory.next_extract());
    assert_ne!(one, two, "each script written out has a name of its own");
}

// ---- the note ----

fn open_note(path: &str, by: &By, new: Vec<Finding>, open: usize, held: u32) -> Option<String> {
    note::render(path, by, &Reported::Open { new, open, held })
}

fn node() -> By {
    By::Parser("node --check".to_owned())
}

#[test]
fn the_note_names_the_file_the_judge_the_counts_and_each_new_finding_with_its_line() {
    let text = "function f() {\n  if (x > 0 }\n  g(\n}\n";
    let lines: Vec<&str> = text.lines().collect();
    let one = Finding::of(
        Problem::Parser {
            line: Some(2),
            message: "Unexpected token '}'".to_owned(),
        },
        &lines,
    );
    let two = Finding::of(
        Problem::Parser {
            line: Some(3),
            message: "missing ) after argument list".to_owned(),
        },
        &lines,
    );
    assert_eq!(
        open_note("app.js", &node(), vec![one, two], 3, 1).as_deref(),
        Some(
            "note: check app.js (node --check): 2 new, 1 still open\napp.js:2: Unexpected token '}'\n    if (x > 0 }\napp.js:3: missing ) after argument list\n    g("
        ),
        "the marker line, then each finding and the text of its line"
    );
}

#[test]
fn the_note_says_how_many_are_still_open_when_none_is_new_and_how_long_they_have_stayed() {
    assert_eq!(
        open_note("app.js", &By::Scan, Vec::new(), 2, 3).as_deref(),
        Some(
            "note: check app.js (balance scan): no new, 2 still open\nsame findings remain since 2 edits"
        ),
        "three checks in a row of the same findings is two edits since the first"
    );
    assert_eq!(
        open_note("app.js", &By::Scan, Vec::new(), 2, 2).as_deref(),
        Some("note: check app.js (balance scan): no new, 2 still open"),
        "two is not yet worth saying"
    );
}

#[test]
fn the_note_shows_five_findings_at_most_and_counts_the_rest() {
    let text: String = (1..=8).fold(String::new(), |mut text, n| {
        push_fmt(&mut text, format_args!("call{n}(\n"));
        text
    });
    let lines: Vec<&str> = text.lines().collect();
    let many: Vec<Finding> = (1..=8)
        .map(|line| Finding::of(Problem::Unclosed { opener: '(', line }, &lines))
        .collect();
    let said = open_note("a.js", &By::Scan, many, 8, 1).expect("a note");
    assert_eq!(said.matches("never closed").count(), SHOWN, "five shown");
    assert!(
        said.ends_with("+3 more new"),
        "the rest are counted: {said}"
    );
    assert!(
        said.len() <= BYTES,
        "inside the budget: {} bytes",
        said.len()
    );
}

#[test]
fn the_note_stops_at_the_budget_but_always_shows_the_first_finding() {
    let long = "x".repeat(300);
    let text: String = (1..=5).fold(String::new(), |mut text, n| {
        push_fmt(&mut text, format_args!("{long}{n}(\n"));
        text
    });
    let lines: Vec<&str> = text.lines().collect();
    let some: Vec<Finding> = (1..=5)
        .map(|line| Finding::of(Problem::Unclosed { opener: '(', line }, &lines))
        .collect();
    let path = format!("{}.js", "d/".repeat(30));
    let said = open_note(&path, &By::Scan, some, 5, 1).expect("a note");
    let shown = said.matches("never closed").count();
    assert!(
        (1..SHOWN).contains(&shown),
        "the first is always there and not all five fit: {shown}\n{said}"
    );
    assert!(
        said.len() <= BYTES,
        "inside the budget: {} bytes",
        said.len()
    );
    assert!(
        said.ends_with(&format!("+{} more new", 5 - shown)),
        "the rest are counted: {said}"
    );
}

#[test]
fn a_clean_result_is_said_only_when_a_parser_read_the_file_or_findings_were_cleared() {
    assert_eq!(
        note::render("a.js", &node(), &Reported::Clean { was: None }).as_deref(),
        Some("note: check a.js (node --check): passed"),
        "a parser's pass is a fact the model need not check again"
    );
    assert_eq!(
        note::render("a.json", &By::Json, &Reported::Clean { was: None }).as_deref(),
        Some("note: check a.json (json): passed"),
        "so is the JSON reader's"
    );
    assert_eq!(
        note::render("a.rs", &By::Scan, &Reported::Clean { was: None }),
        None,
        "a clean scan cannot tell a program that works from one it does not read"
    );
    assert_eq!(
        note::render("a.rs", &By::Scan, &Reported::Clean { was: Some(2) }).as_deref(),
        Some("note: check a.rs (balance scan): no findings now; 2 were open"),
        "findings that were open and are gone"
    );
    assert_eq!(
        note::render("a.rs", &By::Scan, &Reported::Quiet),
        None,
        "nothing to say"
    );
}

#[test]
fn every_line_the_program_starts_is_found_by_the_marker() {
    assert_eq!(MARKER, "note: check ", "the words a prompt may match on");
}

// ---- the record ----

fn record(path: &str, bytes: &[u8]) -> CheckRecord {
    CheckRecord {
        path: path.to_owned(),
        by: node(),
        concluded: Concluded::Found,
        open: 2,
        new: 1,
        skipped: None,
        digest: ContentDigest::of(bytes),
    }
}

#[test]
fn the_last_check_of_a_file_is_the_latest_that_names_it_and_is_stale_when_the_content_moved_on() {
    let records = vec![
        record("a.js", b"one"),
        record("b.js", b"x"),
        record("a.js", b"two"),
    ];
    let last = last_check(&records, "a.js", ContentDigest::of(b"two")).expect("a record");
    assert_eq!(
        last.record.digest,
        ContentDigest::of(b"two"),
        "the later record"
    );
    assert!(!last.stale, "the file is still what was checked");
    let last = last_check(&records, "a.js", ContentDigest::of(b"three")).expect("a record");
    assert!(last.stale, "something changed the file after the check");
    assert!(
        last_check(&records, "c.js", ContentDigest::of(b"two")).is_none(),
        "no check of that file"
    );
    assert!(
        last_check(&[], "a.js", ContentDigest::of(b"two")).is_none(),
        "no records at all"
    );
}

#[test]
fn a_record_reads_back_as_it_was_written() {
    let mut one = record("a.js", b"one");
    one.skipped = Some(super::record::Skipped {
        program: "node".to_owned(),
        why: SkipWhy::TimedOut,
    });
    let text = serde_json::to_string(&one).expect("write");
    assert_eq!(
        text,
        format!(
            "{{\"path\":\"a.js\",\"by\":{{\"parser\":\"node --check\"}},\"concluded\":\"found\",\"open\":2,\"new\":1,\"skipped\":{{\"program\":\"node\",\"why\":\"timed_out\"}},\"digest\":\"{}\"}}",
            ContentDigest::of(b"one")
        ),
        "the fields in the order they are declared, the digest as lowercase hex"
    );
    let back: CheckRecord = serde_json::from_str(&text).expect("read");
    assert_eq!(back, one, "the same record");
    assert!(
        serde_json::from_str::<CheckRecord>(&text.replace("\"open\"", "\"opened\"")).is_err(),
        "a field it does not know is refused by name"
    );
}

// ---- the table ----

#[test]
fn the_built_in_rows_only_parse_and_the_default_table_has_none() {
    let table = CheckTable::builtin();
    for extension in ["js", "mjs", "cjs", "html", "htm", "py", "sh", "bash", "JS"] {
        assert!(table.get(extension).is_some(), "{extension} has a parser");
    }
    for extension in ["rs", "json", "css", "go", "c", "java", "ts"] {
        assert!(
            table.get(extension).is_none(),
            "{extension} has none: the scan or tongs's own reader speaks"
        );
    }
    assert!(
        CheckTable::default().get("js").is_none(),
        "the default table starts nothing"
    );
    let python = table.get("py").expect("a row");
    assert_eq!(
        python.command("a.py").last().map(String::as_str),
        Some("a.py"),
        "the file is the last word"
    );
    assert!(
        python
            .command("a.py")
            .join(" ")
            .contains("sys.argv[1], 'exec')"),
        "and `compile` makes no .pyc"
    );
}

#[test]
fn a_row_of_the_persons_replaces_a_built_in_one_or_takes_it_away() {
    let table = CheckTable::builtin()
        .with("lua", &["luac".to_owned(), "-p".to_owned()])
        .and_then(|table| table.with("sh", &[]))
        .expect("good rows");
    let lua = table.get("lua").expect("a new row");
    assert_eq!(
        lua.command("x.lua"),
        ["luac", "-p", "x.lua"],
        "their words, then the path"
    );
    assert_eq!(lua.label(), "luac", "named by its program");
    assert!(
        table.get("sh").is_none(),
        "an empty command takes the built-in row away"
    );
    assert!(table.get("py").is_some(), "and the others stay");
}

#[test]
fn the_rows_of_the_file_lay_over_the_built_in_ones_and_are_listed_by_extension() {
    let theirs = CheckTable::default()
        .with("lua", &["luac".to_owned(), "-p".to_owned()])
        .and_then(|table| table.with("SH", &[]))
        .expect("good rows");
    assert_eq!(
        theirs.rows().collect::<Vec<_>>(),
        [("lua", Some("luac")), ("sh", None)],
        "by extension, lower case; `None` for a row taken away"
    );
    let laid = CheckTable::builtin().overridden_by(&theirs);
    assert!(laid.get("lua").is_some(), "a new row");
    assert!(laid.get("sh").is_none(), "the built-in `sh` row is gone");
    assert!(laid.get("py").is_some(), "the others stay");
    assert_eq!(
        CheckTable::builtin().overridden_by(&CheckTable::default()),
        CheckTable::builtin(),
        "nothing laid over is the built-in table"
    );
}

#[test]
fn a_row_that_is_not_one_is_refused_by_name() {
    for bad in ["", ".js", "j s", "a/b"] {
        assert_eq!(
            CheckTable::default().with(bad, &["x".to_owned()]),
            Err(TableError::Extension {
                extension: bad.to_owned()
            }),
            "`{bad}` is not an extension"
        );
    }
    assert_eq!(
        CheckTable::default().with("js", &[" ".to_owned()]),
        Err(TableError::Program {
            extension: "js".to_owned()
        }),
        "a command whose program is blank"
    );
}
