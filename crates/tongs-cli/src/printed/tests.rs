use super::*;

#[test]
fn text_with_no_control_character_is_printed_as_it_is() {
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
fn an_argument_that_needs_no_quote_is_left_alone_for_both_shells() {
    for shell in [Shell::Posix, Shell::Windows] {
        assert_eq!(
            argument("/work/proj-1/a.b_c", shell),
            "/work/proj-1/a.b_c",
            "{shell:?}: letters, digits and path punctuation are one word"
        );
    }
    assert_eq!(
        argument("C:\\Users\\me\\proj", Shell::Windows),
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
        "$'/w/\\u0085'",
        "a C1 control is the character, not a byte"
    );
}

#[test]
fn a_windows_argument_with_a_space_is_double_quoted() {
    assert_eq!(
        argument("C:\\My Work\\proj", Shell::Windows),
        "\"C:\\My Work\\proj\"",
        "cmd and PowerShell read a double-quoted word"
    );
    assert_eq!(
        argument("C:\\a\nb", Shell::Windows),
        "\"C:\\a\\nb\"",
        "a control character is written out, never printed raw"
    );
}

/// Whether `shell` hands `word`, typed as printed, to a program as exactly `text`: the proof a printed command works.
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

#[cfg(unix)]
#[test]
fn what_a_posix_shell_reads_from_a_printed_argument_is_the_text() {
    for text in [
        "/work/plain",
        "/work/a b",
        "/work/it's",
        "/work/$HOME and `x` and \"q\"",
        "/work/a;b|c&d",
        "/work/back\\slash",
        "/work/~/x",
        "/work/\u{d55c}\u{ae00} \u{c4}",
    ] {
        for shell in ["sh", "bash"] {
            assert_eq!(
                read_back_by(shell, text),
                text.as_bytes(),
                "{shell}: the printed word for {text:?} is read back as the text"
            );
        }
    }
    for text in [
        "/work/a\nb",
        "/work/\x1b[2J",
        "/work/tab\there",
        "/work/q'\n'q",
        "/work/\u{85}x",
    ] {
        assert_eq!(
            read_back_by("bash", text),
            text.as_bytes(),
            "bash: the dollar-quoted word for {text:?} is read back as the text"
        );
    }
}
