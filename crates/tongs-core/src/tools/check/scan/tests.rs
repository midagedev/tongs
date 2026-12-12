//! The scanner per language: what it reports, what it leaves alone, and what it will not say.

use super::*;
use crate::tools::check::finding::{Region, Until};

mod corpus;
mod truncation;

/// The problems of a scan that found some.
fn found(lang: Lang, text: &str) -> Vec<Problem> {
    match scan(lang, text) {
        Scanned::Found(problems) => problems,
        other @ (Scanned::Clean | Scanned::Unsure) => {
            panic!("{lang:?}: expected problems in {text:?}, got {other:?}")
        }
    }
}

fn clean(lang: Lang, text: &str, why: &str) {
    assert_eq!(scan(lang, text), Scanned::Clean, "{lang:?} {text:?}: {why}");
}

fn unsure(lang: Lang, text: &str, why: &str) {
    assert_eq!(
        scan(lang, text),
        Scanned::Unsure,
        "{lang:?} {text:?}: {why}"
    );
}

fn open(region: Region, line: usize, until: Until) -> Problem {
    Problem::Open {
        region,
        line,
        until,
    }
}

fn unclosed(opener: char, line: usize) -> Problem {
    Problem::Unclosed { opener, line }
}

// ---- JavaScript and TypeScript ----

#[test]
fn js_balanced_code_is_clean() {
    clean(
        Lang::Js,
        "function f(a, b) {\n  if (a) { return [b, {c: 1}]; }\n  return (a + b) / 2;\n}\n",
        "every opener has its closer",
    );
}

#[test]
fn js_a_file_cut_inside_nested_blocks_names_each_opener_outermost_first() {
    assert_eq!(
        found(Lang::Js, "function f() {\n  if (x) {\n    y();\n"),
        vec![unclosed('{', 1), unclosed('{', 2)],
        "the two blocks that were never closed, with their lines"
    );
}

#[test]
fn js_a_closer_with_nothing_open_and_a_closer_of_another_kind_are_each_one_problem() {
    assert_eq!(
        found(Lang::Js, "f();\n}\n"),
        vec![Problem::Stray {
            closer: '}',
            line: 2
        }],
        "a stray closer"
    );
    assert_eq!(
        found(Lang::Js, "if (a) {\n  foo(1];\n}\n"),
        vec![Problem::Mismatch {
            closer: ']',
            line: 2,
            opener: '(',
            opened: 2
        }],
        "a `]` where a `(` is open"
    );
}

#[test]
fn js_a_string_that_ends_at_its_line_break_and_one_that_runs_to_the_end_are_told_apart() {
    assert_eq!(
        found(Lang::Js, "const a = \"abc\nnext();\n"),
        vec![open(Region::String, 1, Until::EndOfLine)],
        "a double-quoted string cannot span lines"
    );
    assert_eq!(
        found(Lang::Js, "const a = 'abc"),
        vec![open(Region::String, 1, Until::EndOfFile)],
        "a string cut by the end of the file"
    );
    clean(
        Lang::Js,
        "const a = \"abc\\\ndef\";\n",
        "a backslash carries a string over the line break",
    );
}

#[test]
fn js_a_quote_or_bracket_in_a_comment_is_not_code() {
    clean(
        Lang::Js,
        "// it's { not code\n/* don't ( either */\nconst a = 1; // and ' here\n",
        "comments are skipped whole",
    );
    assert_eq!(
        found(Lang::Js, "const a = 1;\n/* never closed { \n"),
        vec![open(Region::BlockComment, 2, Until::EndOfFile)],
        "a block comment that runs to the end of the file"
    );
}

#[test]
fn js_template_literals_nest_and_their_expressions_are_code() {
    clean(
        Lang::Js,
        "const s = `a ${b + `c ${d}`} e ${f(`g`)} 'x\"`;\n",
        "a template inside an expression inside a template, with quotes in its text",
    );
    assert_eq!(
        found(Lang::Js, "const s = `abc ${x}\nmore\n"),
        vec![open(Region::Template, 1, Until::EndOfFile)],
        "a template that is never closed"
    );
    assert_eq!(
        found(Lang::Js, "const s = `x ${ f( }`;\n"),
        vec![Problem::Mismatch {
            closer: '}',
            line: 1,
            opener: '(',
            opened: 1
        }],
        "a `}}` where a `(` inside `${{` is open"
    );
    assert_eq!(
        found(Lang::Js, "const s = `x ${ a;\n"),
        vec![open(Region::Template, 1, Until::EndOfFile)],
        "a `${{` that is never closed leaves its template open at the end"
    );
}

#[test]
fn js_a_regular_expression_hides_its_brackets_and_quotes() {
    clean(
        Lang::Js,
        "const r = /[(]/;\nx = s.replace(/\\(/g, '');\ny = /\"/.test(s) || /[/]'/.test(s);\n",
        "a bracket, a quote and a slash in a character class are text inside a regular expression",
    );
    clean(
        Lang::Js,
        "function f(s) { return /[(]/.test(s); }\nif (a) /[(]/.test(s);\nz = s.replace(/>/g, '&gt;');\n",
        "after return, after the head of an if, and for `/>/`, a slash starts a regular expression",
    );
}

#[test]
fn js_a_slash_that_divides_is_not_a_regular_expression() {
    clean(
        Lang::Js,
        "a = b / c / d;\ne = (a + b) / 2 + (c) / 3;\nf = i++ / foo(a / 2, '(');\ng = x.return / 2 + y[0] / 4;\n",
        "after an operand, a `)` or `]`, after a postfix `++` and after a property named like a keyword",
    );
}

#[test]
fn js_a_slash_that_cannot_be_told_makes_the_scan_unsure() {
    unsure(
        Lang::Js,
        "function f() {}\n/foo(/.test(x);\n",
        "a slash after the `}` of a block: a regular expression or a division",
    );
    unsure(
        Lang::Js,
        "x = /abc\ny = 1;\n",
        "a regular expression that does not close on its line",
    );
}

#[test]
fn js_jsx_makes_the_scan_unsure_and_its_text_never_reports() {
    unsure(
        Lang::Js,
        "const a = <p>Don't do it</p>;\n",
        "a closing tag outside any string",
    );
    unsure(
        Lang::Js,
        "const a = <Foo bar=\"x\" />;\nconst b = 'don't';\n",
        "a self-closing element",
    );
    clean(
        Lang::Js,
        "const s = '</div>' + \"<br/>\";\n",
        "tags inside strings are strings",
    );
}

#[test]
fn js_a_shebang_line_is_skipped() {
    clean(
        Lang::Js,
        "#!/usr/bin/env node # (\nconsole.log(1);\n",
        "the first line is not code: its bracket is not counted",
    );
}

#[test]
fn ts_generics_arrows_and_types_are_clean() {
    clean(
        Lang::Ts,
        "type A = Array<Array<number>>;\nconst f = <T,>(x: T): T => x;\nconst g = (a: number) => a < 2 && a / 3 > 1;\nlet s: `${string}-x` = `a`;\n",
        "angle brackets are not counted and a template type is a template",
    );
}

// ---- Python ----

#[test]
fn python_balanced_code_with_every_kind_of_string_is_clean() {
    clean(
        Lang::Python,
        "def f(a, b):\n    '''doc ( \" '''\n    x = r\"\\d(\" + b'(\\'' + \"\"\"a\nb {\"\"\"\n    # it's a comment (\n    return [a, {b: (1, 2)}]\n",
        "triple quotes, raw and byte strings and a comment hide their brackets",
    );
}

#[test]
fn python_a_triple_quote_cut_by_the_end_of_the_file_is_one_problem() {
    assert_eq!(
        found(Lang::Python, "def f():\n    \"\"\"doc\n    more\n"),
        vec![open(Region::TripleQuote, 2, Until::EndOfFile)],
        "the docstring that never ends"
    );
    assert_eq!(
        found(Lang::Python, "x = 'abc\ny = 1\n"),
        vec![open(Region::String, 1, Until::EndOfLine)],
        "a single-quoted string ends at its line"
    );
    clean(
        Lang::Python,
        "x = 'abc\\\ndef'\n",
        "a backslash carries a string over the line break",
    );
}

#[test]
fn python_open_brackets_at_the_end_are_named() {
    assert_eq!(
        found(Lang::Python, "x = foo(1,\n  [2,\n"),
        vec![unclosed('(', 1), unclosed('[', 2)],
        "both are still open"
    );
}

#[test]
fn python_f_strings_count_their_fields_and_give_up_on_a_quote_inside_one() {
    clean(
        Lang::Python,
        "a = f\"{x!r:>{w}} {{literal}} {d['k']}\"\nb = rf'{x}\\d'\n",
        "format specs, doubled braces and another quote inside a field",
    );
    unsure(
        Lang::Python,
        "a = f\"{d[\"k\"]}\"\n",
        "Python 3.12 allows the same quote inside a field; an older reading would end the string there",
    );
    unsure(
        Lang::Python,
        "a = f\"{x\ny}\"\n",
        "Python 3.12 allows a line break inside a field",
    );
}

// ---- Rust ----

#[test]
fn rust_lifetimes_and_character_literals_are_told_apart() {
    clean(
        Lang::Rust,
        "fn f<'a>(x: &'a str) -> &'a str { let c = '{'; let d = '\\''; let e = '\"'; let g = '\\u{1F600}'; 'outer: loop { break 'outer; } x }\n",
        "a `'` is a lifetime, a label or a character literal by what follows",
    );
}

#[test]
fn rust_raw_strings_byte_strings_and_raw_identifiers_are_read() {
    clean(
        Lang::Rust,
        "let a = r#\"a \"quoted\" { \"#; let b = r\"((\"; let c = br#\"x\"#; let d = b\"(\"; let e = b'\\\\'; let r#type = 1;\n",
        "none of their contents is code",
    );
    assert_eq!(
        found(Lang::Rust, "let s = r##\"abc \"# still\n"),
        vec![open(Region::RawString, 1, Until::EndOfFile)],
        "a raw string needs as many hashes to end as to begin"
    );
}

#[test]
fn rust_block_comments_nest_and_strings_span_lines() {
    clean(
        Lang::Rust,
        "/* a /* b */ { c */\nlet s = \"two\nlines {\";\n/// doc ( with a ' quote\nfn f() {}\n",
        "an inner `*/` does not end the outer comment",
    );
    assert_eq!(
        found(Lang::Rust, "fn f() {\n    let s = \"abc;\n"),
        vec![open(Region::String, 2, Until::EndOfFile)],
        "a string cut by the end of the file wins over the open block"
    );
    assert_eq!(
        found(Lang::Rust, "fn f() {\n    g();\n"),
        vec![unclosed('{', 1)],
        "an open block"
    );
}

#[test]
fn rust_a_quote_that_is_none_of_those_makes_the_scan_unsure() {
    unsure(
        Lang::Rust,
        "let x = '1 ';\n",
        "a character literal that holds two characters",
    );
}

// ---- C, C++, Java, Go ----

#[test]
fn c_preprocessor_lines_are_not_counted_and_error_lines_are_skipped() {
    clean(
        Lang::C,
        "#define BEGIN {\n#define END }\n#define LONG(x) \\\n  { x \\\n  }\n#error don't build this\nint main(void) { BEGIN END return 0; }\n",
        "a directive's own brackets, a continued define and an #error line",
    );
}

#[test]
fn c_character_literals_digit_separators_and_raw_strings_are_read() {
    clean(
        Lang::C,
        "char a = '{'; char b = '\\''; char c = '\"'; int n = 1'000'000; auto s = R\"x(a\"b ( )x\"; wchar_t w = L'(';\n",
        "none of their contents is code",
    );
}

#[test]
fn c_a_bracket_that_a_conditional_may_split_is_not_sure() {
    unsure(
        Lang::C,
        "#ifdef A\nint f(int x) {\n#else\nint f(void) {\n#endif\n  return 0;\n}\n",
        "two openers and one closer, each branch of the conditional having its own",
    );
    unsure(
        Lang::C,
        "#if 0\nint x = ;\n#endif\n",
        "the text of an #if 0 is not code",
    );
}

#[test]
fn c_strings_end_at_their_line_and_comments_at_the_end_of_the_file() {
    assert_eq!(
        found(Lang::C, "int main(void) {\n  puts(\"abc);\n}\n"),
        vec![open(Region::String, 2, Until::EndOfLine)],
        "a string cannot span lines"
    );
    assert_eq!(
        found(Lang::C, "int a;\n/* never ends\n"),
        vec![open(Region::BlockComment, 2, Until::EndOfFile)],
        "a block comment cut by the end of the file"
    );
    assert_eq!(
        found(Lang::C, "int f() { return 0; }\n}\n"),
        vec![Problem::Stray {
            closer: '}',
            line: 2
        }],
        "a stray closer"
    );
}

#[test]
fn java_text_blocks_and_unicode_character_literals_are_read() {
    clean(
        Lang::Java,
        "class A { String s = \"\"\"\n  a \"quoted\" { \\\"\"\"\n  \"\"\"; char c = '\\u0041'; String e = \"\"; }\n",
        "a text block holds quotes and brackets, and an empty string is a string",
    );
    assert_eq!(
        found(Lang::Java, "class A { String s = \"\"\"\n  abc\n"),
        vec![open(Region::TextBlock, 1, Until::EndOfFile)],
        "a text block that never ends"
    );
}

#[test]
fn go_raw_strings_hold_everything_and_runes_are_read() {
    clean(
        Lang::Go,
        "type T struct { A int `json:\"a\" {`\n}\nvar r = '\\''\nvar s = `multi\nline ( \"`\nfunc f() {}\n",
        "a raw string spans lines and holds quotes and brackets",
    );
    assert_eq!(
        found(Lang::Go, "var s = `abc\nfunc f() {}\n"),
        vec![open(Region::RawString, 1, Until::EndOfFile)],
        "a raw string that never ends"
    );
}

// ---- CSS ----

#[test]
fn css_rules_comments_strings_and_urls_are_read() {
    clean(
        Lang::Css,
        "/* a { */\na > b[x=\"}\"] { content: '}'; background: url(data:image/png;base64,AA==) url( 'x(' ); }\n@media (min-width: 1px) { a { color: red } }\n",
        "a brace in a string, a comment or an unquoted url is not a brace",
    );
    assert_eq!(
        found(Lang::Css, "a { color: red;\n"),
        vec![unclosed('{', 1)],
        "a rule that is never closed"
    );
    assert_eq!(
        found(Lang::Css, "a { content: 'abc;\n}\n"),
        vec![open(Region::String, 1, Until::EndOfLine)],
        "a string ends at its line"
    );
    assert_eq!(
        found(Lang::Css, "a { color: red; }\n/* never ends\n"),
        vec![open(Region::BlockComment, 2, Until::EndOfFile)],
        "a comment cut by the end of the file"
    );
}

// ---- Shell ----

#[test]
fn shell_quotes_and_the_expansions_inside_them_nest() {
    clean(
        Lang::Shell,
        "echo \"$(date +\"%F\") it's ${x:-\"a b\"} `echo \"y\"`\"\necho 'don'\"'\"'t' $'a\\'b'\n# it's a comment\necho $# ${#a[@]} $((1+2))\nx=a#b\ncase $x in a) echo ok ;; esac\n",
        "quotes inside expansions inside quotes, `$#`, `a#b`, and a case outside `$(`",
    );
}

#[test]
fn shell_a_quote_that_never_ends_is_one_problem_at_its_outermost_opener() {
    assert_eq!(
        found(Lang::Shell, "echo 'abc\necho done\n"),
        vec![open(Region::String, 1, Until::EndOfFile)],
        "a single quote that never closes"
    );
    assert_eq!(
        found(Lang::Shell, "echo \"$(cat \"x\"\n"),
        vec![open(Region::String, 1, Until::EndOfFile)],
        "the outer string is the first opener"
    );
}

#[test]
fn shell_a_heredoc_or_a_case_in_a_command_substitution_makes_the_scan_unsure() {
    unsure(
        Lang::Shell,
        "cat <<EOF\nit's {\nEOF\n",
        "a heredoc's body is any text",
    );
    unsure(
        Lang::Shell,
        "x=$(case $y in a) echo 1 ;; esac)\n",
        "the `)` of a case pattern is not the end of the substitution",
    );
    clean(
        Lang::Shell,
        "cat <<<'a b'\n",
        "a here-string is a plain word",
    );
}

// ---- HTML ----

#[test]
fn html_script_and_style_bodies_are_scanned_in_the_files_own_lines() {
    let page = "<!doctype html>\n<html>\n<style>\na { color: red;\n</style>\n<script>\nfunction f() {\n  g(\n</script>\n</html>\n";
    assert_eq!(
        found(Lang::Html, page),
        vec![unclosed('{', 4), unclosed('{', 7), unclosed('(', 8)],
        "the style body's and the script body's open brackets, each on its line of the page"
    );
}

#[test]
fn html_a_page_whose_script_is_never_closed_says_so_after_what_the_script_holds() {
    let page = "<html>\n<script>\nconst a = `abc\n";
    assert_eq!(
        found(Lang::Html, page),
        vec![
            open(Region::Template, 3, Until::EndOfFile),
            open(Region::ScriptElement, 2, Until::EndOfFile)
        ],
        "the template inside the script, then the script element"
    );
}

#[test]
fn html_clean_pages_with_odd_markup_stay_clean() {
    clean(
        Lang::Html,
        "<!-- a ' < b -->\n<p title=\"a > b\">a < b, don't</p>\n<script type=\"importmap\">{ \"imports\": { \"a\": \"b\" } </script>\n<script src=\"x.js\"></script>\n<script type=\"module\">import a from 'a'; export const b = `x`;</script>\n<textarea><script>{</textarea>\n<title>it's { </title>\n<!-->\n<script type=\"text/babel\">const a = <p>don't</p>;</script>\n",
        "comments, a `>` in an attribute, other script types, raw-text elements and an empty comment",
    );
    unsure(
        Lang::Html,
        "<script>\nconst a = <p>x</p>;\n</script>\n",
        "JSX in a plain script: nothing is reported and the page is not called clean",
    );
}

#[test]
fn html_a_comment_or_a_tag_cut_by_the_end_of_the_file_is_one_problem() {
    assert_eq!(
        found(Lang::Html, "<p>a</p>\n<!-- never ends\n"),
        vec![open(Region::HtmlComment, 2, Until::EndOfFile)],
        "an open comment"
    );
    assert_eq!(
        found(Lang::Html, "<div class=\"a\">\n<img src=\"x.png\" alt=\"b"),
        vec![open(Region::Tag, 2, Until::EndOfFile)],
        "a tag cut in the middle of an attribute"
    );
}

#[test]
fn html_attributes_are_read_by_name() {
    use super::html::attribute;
    assert_eq!(
        attribute(" TYPE = 'Module' defer src=x.js", "type"),
        Some("module".to_owned()),
        "the name matches in any case and the value is lowercased"
    );
    assert_eq!(
        attribute(" defer src=x.js", "src"),
        Some("x.js".to_owned()),
        "an unquoted value"
    );
    assert_eq!(
        attribute(" defer", "type"),
        None,
        "an attribute that is not there"
    );
}

// ---- JSON ----

#[test]
fn json_valid_and_broken_documents() {
    clean(
        Lang::Json,
        "{\"a\": [1, 2, {\"b\": null}], \"c\": \"x\"}\n",
        "valid",
    );
    let problems = found(Lang::Json, "{\"a\": [1, 2,\n \"b\": 3}\n");
    assert!(
        matches!(&problems[..], [Problem::Parser { line: Some(2), message }] if message.contains("expected")),
        "the parser's own words and its line: {problems:?}"
    );
    let problems = found(Lang::Json, "{\"a\": 1,\n\"b\": [1, 2\n");
    assert!(
        matches!(&problems[..], [Problem::Parser { line: Some(_), message }] if message.starts_with("EOF while parsing")),
        "a document cut off: {problems:?}"
    );
}

#[test]
fn json_with_comments_or_trailing_commas_is_not_reported_unless_it_is_broken_anyway() {
    unsure(
        Lang::Json,
        "{\n  // a comment\n  \"a\": 1, /* more */\n  \"b\": [1, 2,],\n}\n",
        "JSON with comments is read by editors and compilers; the strict parser's verdict is not the file's",
    );
    let problems = found(
        Lang::Json,
        "{\n  // a comment\n  \"a\": 1,\n  \"b\": [1, 2\n}\n",
    );
    assert!(
        matches!(&problems[..], [Problem::Parser { line: Some(5), .. }]),
        "a real error is still one, on the line it is on: {problems:?}"
    );
    unsure(Lang::Json, "  \n", "an empty file says nothing");
}
