use super::*;

#[test]
fn a_language_is_free_text_trimmed() {
    for (written, kept) in [
        ("Korean", "Korean"),
        ("  Korean \t", "Korean"),
        ("한국어", "한국어"),
        ("Brazilian Portuguese", "Brazilian Portuguese"),
        ("Korean\n", "Korean"),
    ] {
        assert_eq!(
            Language::parse(written).unwrap().to_string(),
            kept,
            "{written:?}"
        );
    }
}

#[test]
fn forty_characters_are_the_most_and_they_are_counted_as_characters_not_bytes() {
    let longest = "가".repeat(MAX_CHARS);
    assert_eq!(longest.len(), 120, "40 characters of 3 bytes each");
    assert_eq!(Language::parse(&longest).unwrap().to_string(), longest);
    assert_eq!(
        Language::parse(&"x".repeat(MAX_CHARS + 1)),
        Err(Refusal::TooLong)
    );
    assert_eq!(
        Language::parse(&"가".repeat(MAX_CHARS + 1)),
        Err(Refusal::TooLong)
    );
}

#[test]
fn what_is_empty_after_the_trim_is_refused() {
    for written in ["", "   ", "\n", " \t\r\n "] {
        assert_eq!(Language::parse(written), Err(Refusal::Empty), "{written:?}");
    }
}

#[test]
fn a_line_break_or_another_control_character_inside_is_refused_before_the_length_is() {
    for written in [
        "Korean\nand English",
        "Korean\r\nEnglish",
        "Ko\trean",
        "Korean\u{1b}[31m",
        "Korean\u{0}",
        "Korean\u{7f}",
        "Korean\u{85}English",
        "Korean\u{2028}English",
        "Korean\u{2029}English",
        // Over the length and holding a break: the break is what is named.
        &format!("{}\n{}", "x".repeat(30), "y".repeat(30)),
    ] {
        assert_eq!(
            Language::parse(written),
            Err(Refusal::Control),
            "{written:?}"
        );
    }
}

#[test]
fn each_refusal_says_its_reason_without_quoting_the_value() {
    for refusal in [Refusal::Empty, Refusal::TooLong, Refusal::Control] {
        assert!(!refusal.why().is_empty() && !refusal.expected().is_empty());
    }
    assert_eq!(Refusal::Empty.why(), "is empty");
    assert!(Refusal::TooLong.why().contains(&MAX_CHARS.to_string()));
}

#[test]
fn the_sentence_names_the_language_and_keeps_the_code_as_it_is() {
    assert_eq!(
        Language::parse("Korean").unwrap().sentence(),
        "Answer the user in Korean, whatever language the files, tool results and notes are in. Keep code, commands, file contents, identifiers and quoted output as they are."
    );
}
