use super::*;

#[test]
fn text_with_no_control_character_and_no_backslash_is_printed_as_it_is() {
    assert!(
        matches!(inert("/work/a b — 한글"), Cow::Borrowed(_)),
        "nothing to escape, nothing copied"
    );
    assert_eq!(
        inert("/work/a b — 한글"),
        "/work/a b — 한글",
        "spaces and non-ASCII are text, not control characters"
    );
}

#[test]
fn a_newline_and_an_escape_are_written_out_so_the_text_is_one_inert_line() {
    let shown = inert("/work/a\nb\x1b[2Jc\u{9b}31m\td\r");
    assert_eq!(
        shown, "/work/a\\nb\\u{1b}[2Jc\\u{9b}31m\\td\\r",
        "the line break, ESC, the C1 control, the tab and the return are escapes"
    );
    assert!(
        !shown.chars().any(char::is_control),
        "no control character survives: {shown:?}"
    );
}

#[test]
fn a_bidirectional_override_is_written_out_as_the_ui_cleans_it() {
    // The same predicate decides here and in the UI's text cleaning, so the two cannot disagree on a character.
    for hazard in ['\u{202a}', '\u{202e}', '\u{2066}', '\u{2069}'] {
        let text = format!("/work/gnp{hazard}fdp.exe");
        let shown = inert(&text);
        assert!(
            !shown.chars().any(is_terminal_hazard),
            "{hazard:?} is written out, not printed raw: {shown:?}"
        );
        assert!(
            shown.contains(&format!("\\u{{{:x}}}", u32::from(hazard))),
            "and it is named, so the text is still legible: {shown:?}"
        );
    }
}

#[test]
fn a_backslash_is_doubled_so_a_line_break_and_the_two_characters_backslash_n_differ() {
    assert_eq!(
        inert("/work/a\nb"),
        "/work/a\\nb",
        "a real line break is the two characters"
    );
    assert_eq!(
        inert("/work/a\\nb"),
        "/work/a\\\\nb",
        "a backslash and an n are a doubled backslash and an n"
    );
    assert_ne!(
        inert("/work/a\nb"),
        inert("/work/a\\nb"),
        "the two texts print differently"
    );
}

#[test]
fn an_argument_that_needs_no_quote_is_left_alone_for_both_shells() {
    for shell in [Shell::Posix, Shell::PowerShell] {
        assert_eq!(
            argument("/work/proj-1/a.b_c", shell),
            "/work/proj-1/a.b_c",
            "{shell:?}: letters, digits and path punctuation are one word"
        );
    }
    assert_eq!(
        argument("C:\\Users\\me\\proj", Shell::PowerShell),
        "C:\\Users\\me\\proj",
        "a Windows path with no space is one word"
    );
}

#[test]
fn a_posix_argument_that_a_shell_would_split_or_expand_is_single_quoted() {
    for (text, want) in [
        ("/work/a b", "'/work/a b'"),
        ("/work/it's", "'/work/it'\\''s'"),
        ("/work/$HOME", "'/work/$HOME'"),
        ("/work/a;b", "'/work/a;b'"),
        ("/work/`x`", "'/work/`x`'"),
        ("/work/a\\b", "'/work/a\\b'"),
        ("/work/~", "'/work/~'"),
        ("", "''"),
    ] {
        assert_eq!(
            argument(text, Shell::Posix),
            want,
            "{text:?} is quoted so the shell reads it back whole"
        );
    }
}

#[test]
fn a_posix_argument_with_a_control_character_is_one_line_in_dollar_quotes() {
    assert_eq!(
        argument("/w/a\nb", Shell::Posix),
        "$'/w/a\\nb'",
        "a newline is written as an escape the shell reads"
    );
    assert_eq!(
        argument("/w/\x1b[2J'x\\", Shell::Posix),
        "$'/w/\\x1b[2J\\'x\\\\'",
        "ESC, a quote and a backslash are escapes inside the dollar quotes"
    );
    assert_eq!(
        argument("/w/\u{85}", Shell::Posix),
        "$'/w/\\xc2\\x85'",
        "a C1 control is its UTF-8 bytes, which every shell that reads dollar quotes reads"
    );
    assert_eq!(
        argument("/w/a\u{202e}x", Shell::Posix),
        "$'/w/a\\xe2\\x80\\xaex'",
        "a bidirectional override is a hazard too, and is not printed raw"
    );
    assert_eq!(
        argument("/w/\x1b1a-z\u{85}F", Shell::Posix),
        "$'/w/\\x1b\\x31\\x61-z\\xc2\\x85\\x46'",
        "a hex digit after an escape is an escape too (ksh reads every hex digit after `\\x`), and a character that is not one ends the run"
    );
    let word = argument("/w/\u{85}\u{202e}\x1b\n", Shell::Posix);
    assert!(
        !word.chars().any(is_terminal_hazard) && !word.contains("\\u"),
        "no raw hazard and no `\\u` escape, which bash 3.2 does not read: {word}"
    );
}

#[test]
fn a_powershell_argument_that_is_not_a_plain_word_is_a_single_quoted_literal() {
    for (text, want) in [
        ("C:\\My Work\\proj", "'C:\\My Work\\proj'"),
        ("C:\\it's", "'C:\\it''s'"),
        ("C:\\$(calc)", "'C:\\$(calc)'"),
        ("C:\\a`b\"c", "'C:\\a`b\"c'"),
        ("C:\\a,b", "'C:\\a,b'"),
        ("@x", "'@x'"),
        ("", "''"),
        (
            "C:\\\u{2019}x\u{2018}",
            "'C:\\\u{2019}\u{2019}x\u{2018}\u{2018}'",
        ),
        ("C:\\a\nb", "'C:\\a\\nb'"),
        ("C:\\a\u{202e}b", "'C:\\a\\u{202e}b'"),
    ] {
        assert_eq!(
            argument(text, Shell::PowerShell),
            want,
            "{text:?}: a single-quoted literal, each single-quote character twice, a backslash as it is"
        );
    }
}

/// The text a `PowerShell` single-quoted string literal `word` reads as, by the language's rule: the characters between
/// the opening quote and the closing one are literal, and two of the same single-quote character in a row are one; a
/// single-quote character that is not doubled closes the literal, and nothing may follow it. `None` when `word` is not
/// one literal.
fn powershell_literal(word: &str) -> Option<String> {
    let mut chars = word.strip_prefix('\'')?.chars().peekable();
    let mut text = String::new();
    while let Some(c) = chars.next() {
        if !POWERSHELL_QUOTES.contains(&c) {
            text.push(c);
        } else if chars.peek() == Some(&c) {
            chars.next();
            text.push(c);
        } else {
            return chars.next().is_none().then_some(text);
        }
    }
    None
}

#[test]
fn a_powershell_literal_reads_back_as_the_text_it_was_printed_from() {
    for text in [
        "C:\\My Work\\proj",
        "C:\\it's",
        "C:\\$(calc) `x` \"q\"",
        "C:\\a,b;c|d&e",
        "C:\\\u{2018}a\u{2019}b\u{201a}c\u{201b}d'e",
        "C:\\\u{d55c}\u{ae00} \u{c4}",
        "@x",
        "",
    ] {
        let word = argument(text, Shell::PowerShell);
        assert_eq!(
            powershell_literal(&word).as_deref(),
            Some(text),
            "{text:?}: the printed word {word} reads back as the text"
        );
    }
    for (text, written) in [
        ("C:\\a\nb", "C:\\a\\nb"),
        ("C:\\a\u{202e}b", "C:\\a\\u{202e}b"),
    ] {
        let word = argument(text, Shell::PowerShell);
        assert_eq!(
            powershell_literal(&word).as_deref(),
            Some(written),
            "{text:?}: a character that must not be printed raw is written out, and read back as what was written"
        );
        assert!(
            !word.chars().any(is_terminal_hazard),
            "{text:?}: the printed word is one line: {word:?}"
        );
    }
}

#[test]
fn a_powershell_literal_that_is_cut_short_or_followed_by_more_is_not_one_literal() {
    for word in ["'a", "'a'b", "'a'' b", "a", "'a\u{2019}b'"] {
        assert_eq!(
            powershell_literal(word),
            None,
            "{word:?} is not one literal: the rule the reading test relies on has teeth"
        );
    }
}

/// The names of the shells a printed POSIX word is typed into, tried where they are present.
#[cfg(unix)]
const SHELLS: [&str; 6] = ["sh", "bash", "zsh", "ksh", "mksh", "dash"];

/// Whether `shell` reads `$'…'` (`Some(true)`), runs but does not (`Some(false)`, as `dash` does), or is not on this
/// machine (`None`).
#[cfg(unix)]
fn reads_dollar_quotes(shell: &str) -> Option<bool> {
    match std::process::Command::new(shell)
        .arg("-c")
        .arg("printf %s $'\\x41'")
        .output()
    {
        Ok(output) => Some(output.status.success() && output.stdout == b"A"),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => panic!("{shell} runs: {error}"),
    }
}

/// What `shell` hands to a program as the word printed for `text`: the proof a printed command works.
#[cfg(unix)]
fn read_back_by(shell: &str, text: &str) -> Vec<u8> {
    let word = argument(text, Shell::Posix);
    let output = std::process::Command::new(shell)
        .arg("-c")
        .arg(format!("printf %s {word}"))
        .output()
        .unwrap_or_else(|error| panic!("{shell} runs: {error}"));
    assert!(
        output.status.success(),
        "{shell} reads `printf %s {word}`: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout
}

/// The texts a quoted word has to read back as, in a shell that has no `$'…'`: nothing in them is a control character.
#[cfg(unix)]
const PLAIN_ROWS: [&str; 8] = [
    "/work/plain",
    "/work/a b",
    "/work/it's",
    "/work/$HOME and `x` and \"q\"",
    "/work/a;b|c&d",
    "/work/back\\slash",
    "/work/~/x",
    "/work/\u{d55c}\u{ae00} \u{c4}",
];

/// The texts that need `$'…'`: a control character or an override in each, some followed by a hex digit and some by a
/// quote, since an escape that took the digit after it for its own would show there.
#[cfg(unix)]
const CONTROL_ROWS: [&str; 10] = [
    "/work/a\nb",
    "/work/\x1b[2J",
    "/work/\x1b1",
    "/work/tab\there",
    "/work/q'\n'q",
    "/work/\u{85}x",
    "/work/\u{85}a",
    "/work/\u{9f}F",
    "/work/\u{202e}e\u{2066}9",
    "/work/back\\\nslash\\n",
];

#[cfg(unix)]
#[test]
fn what_a_posix_shell_reads_from_a_printed_argument_is_the_text() {
    let mut with_dollar_quotes = Vec::new();
    for shell in SHELLS {
        let Some(reads) = reads_dollar_quotes(shell) else {
            eprintln!("skipped {shell}: not on this machine");
            continue;
        };
        for text in PLAIN_ROWS {
            assert_eq!(
                read_back_by(shell, text),
                text.as_bytes(),
                "{shell}: the printed word for {text:?} is read back as the text"
            );
        }
        if !reads {
            eprintln!("{shell}: no $'…' quoting, so only the rows with no control character ran");
            continue;
        }
        for text in CONTROL_ROWS {
            assert_eq!(
                read_back_by(shell, text),
                text.as_bytes(),
                "{shell}: the dollar-quoted word for {text:?} is read back as the text"
            );
        }
        with_dollar_quotes.push(shell);
    }
    assert!(
        !with_dollar_quotes.is_empty(),
        "no shell of {SHELLS:?} reads $'…' here, so no control character was checked"
    );
}

#[test]
fn a_json_line_on_a_terminal_writes_out_what_json_leaves_raw_and_a_parser_reads_back_the_same() {
    let value =
        serde_json::json!({"text": "a\u{9b}31m\u{7f}\u{202e}b\u{1b}[2J\nc\u{2066}", "n": 1});
    let line = value.to_string();
    assert!(
        line.chars().any(|c| c == '\u{9b}' && is_terminal_hazard(c)),
        "the writer leaves a C1 control raw, which is why the line is written out here: {line:?}"
    );
    let shown = Stdout::Terminal.json_line(&line);
    assert!(
        !shown.chars().any(is_terminal_hazard),
        "no character a terminal acts on is left: {shown:?}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&shown).expect("still JSON"),
        value,
        "the same value comes back"
    );
    assert_eq!(
        Stdout::Elsewhere.json_line(&line),
        line,
        "a pipe or a file gets the line as it was"
    );
    assert!(
        matches!(Stdout::Terminal.json_line("{}"), Cow::Borrowed(_)),
        "a line with nothing to write out is not copied"
    );
}

#[test]
fn a_json_line_on_standard_error_is_written_out_on_every_stream_and_reads_back_the_same() {
    let value =
        serde_json::json!({"text": "a\u{9b}31m\u{7f}\u{202e}b\u{1b}[2J\nc\u{2066}", "n": 1});
    let line = value.to_string();
    let written = stderr_json_line(&line);
    assert!(
        !written.chars().any(is_terminal_hazard),
        "no character a terminal acts on is left: {written:?}"
    );
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&written).expect("still JSON"),
        value,
        "the same value comes back"
    );
    assert_eq!(
        written,
        Stdout::Terminal.json_line(&line),
        "what a terminal gets on standard output, a pipe gets on standard error"
    );
    assert!(
        matches!(stderr_json_line("{}"), Cow::Borrowed(_)),
        "a line with nothing to write out is not copied"
    );
}
