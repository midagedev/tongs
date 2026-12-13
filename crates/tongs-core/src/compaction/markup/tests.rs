use super::*;

/// Two sentences of prose: 51 characters other than white space, so more than the rule's forty.
const PROSE: &str = "The user asked for a parser. It reads files and the tests pass.";

/// The shape of the first of the two markup answers a record of 36 text answers to summary requests held: one tagged
/// call of a read tool, laid out on lines (the record's path is replaced by a neutral one, so no task is in the tree;
/// the tags and the layout are as they were).
const READ_CALL: &str = "<tool_call>\n<function=read>\n<parameter=path>\n/work/notes.txt\n</parameter>\n</function>\n</tool_call>";

/// The shape of the second: a write call with two parameters (neutral values, the record's layout).
const WRITE_CALL: &str = "<tool_call>\n<function=write>\n<parameter=path>\n/work/notes.txt\n</parameter>\n<parameter=content>\nK7Q2M9\n</parameter>\n</function>\n</tool_call>";

#[test]
fn a_tagged_call_alone_is_a_call_written_as_text() {
    for (name, text) in [("read", READ_CALL), ("write", WRITE_CALL)] {
        assert_eq!(
            not_a_summary(text),
            Some(NotASummary::Marked),
            "{name}: the answer is one block of markup and nothing is left once it is removed"
        );
    }
}

#[test]
fn each_form_alone_is_marked_and_so_is_one_that_is_never_closed() {
    let forms = [
        "<tool_call>{\"name\":\"read\",\"arguments\":{}}</tool_call>",
        "<function=read><parameter=path>a.txt</parameter></function>",
        "<|tool_call|>{\"name\":\"read\"}<|/tool_call|>",
        "[TOOL_CALL]{\"name\":\"read\"}[/TOOL_CALL]",
        // An unclosed block runs to the end of the text.
        "<tool_call>\n<function=read>\n<parameter=path>\nsrc/lib.rs",
        "<function=read>\n<parameter=path>\nsrc/lib.rs",
        "<|tool_call|>{\"name\":\"read\"}",
        "[TOOL_CALL]{\"name\":\"read\"}",
    ];
    for form in forms {
        assert_eq!(
            not_a_summary(form),
            Some(NotASummary::Marked),
            "{form:?}: a block of markup, closed or not, is removed whole"
        );
    }
}

#[test]
fn a_text_that_opens_with_a_block_is_marked_whatever_follows_it() {
    let text = format!("  \n{READ_CALL}\n\n{PROSE} {PROSE}");
    assert_eq!(
        not_a_summary(&text),
        Some(NotASummary::Marked),
        "an answer that starts with a call is not a summary even when prose follows it"
    );
}

#[test]
fn a_summary_that_names_a_tool_is_a_summary() {
    let texts = [
        "The user asked to wire a tool registry; the read tool was used on src/lib.rs and the tests pass.",
        "Tools run: read (src/main.rs), shell (cargo test, 14 passed). Next step: write the changelog.",
        "The tool call to edit failed once with no_match; it was repeated with the exact text and worked.",
    ];
    for text in texts {
        assert_eq!(
            not_a_summary(text),
            None,
            "{text:?}: plain prose that says the word tool is accepted"
        );
    }
}

#[test]
fn prose_that_quotes_a_tag_inside_a_longer_answer_is_a_summary() {
    let closed =
        format!("{PROSE} The model once wrote <tool_call>read</tool_call> as text. {PROSE}");
    assert_eq!(
        not_a_summary(&closed),
        None,
        "a quoted block is removed and the prose around it is what counts"
    );
    // A tag that is never closed takes the rest of the text with it, so what stands before it must be a summary alone.
    let unclosed = format!("{PROSE} The model once wrote a <tool_call> tag as text.");
    assert_eq!(
        not_a_summary(&unclosed),
        None,
        "{} characters stand before the unclosed tag",
        non_space(PROSE)
    );
}

#[test]
fn a_block_with_a_short_remainder_is_marked_and_a_long_one_is_not() {
    let short = format!("Done. {READ_CALL}");
    assert_eq!(
        not_a_summary(&short),
        Some(NotASummary::Marked),
        "five characters and a call: fewer than forty are left once the block is removed"
    );
    let long = format!("{PROSE} {READ_CALL}");
    assert_eq!(
        not_a_summary(&long),
        None,
        "a summary that ends with a stray block keeps its forty characters, and the rule does not read the tail"
    );
}

#[test]
fn the_rule_at_the_boundary_of_forty() {
    let forty = "a".repeat(MIN_SUMMARY_CHARS);
    let thirty_nine = "a".repeat(MIN_SUMMARY_CHARS - 1);
    assert_eq!(
        not_a_summary(&forty),
        None,
        "forty characters other than white space are a summary"
    );
    assert_eq!(
        not_a_summary(&thirty_nine),
        Some(NotASummary::Short {
            chars: MIN_SUMMARY_CHARS - 1
        }),
        "thirty-nine are not, and the refusal says how many"
    );
    // White space is not counted, whatever kind and however much.
    let spaced = format!(" \n\t{} \u{3000}\n{}\n  ", "a".repeat(20), "a".repeat(19));
    assert_eq!(
        not_a_summary(&spaced),
        Some(NotASummary::Short { chars: 39 }),
        "spaces, line breaks, tabs and the ideographic space add nothing"
    );
    let spaced_to_forty = format!("{spaced}a");
    assert_eq!(
        not_a_summary(&spaced_to_forty),
        None,
        "the fortieth is counted"
    );
}

#[test]
fn characters_are_counted_not_bytes() {
    let korean = "가".repeat(MIN_SUMMARY_CHARS);
    assert_eq!(
        not_a_summary(&korean),
        None,
        "forty characters of three bytes each are forty, not a hundred and twenty"
    );
    let short = "가".repeat(MIN_SUMMARY_CHARS - 1);
    assert_eq!(
        not_a_summary(&short),
        Some(NotASummary::Short {
            chars: MIN_SUMMARY_CHARS - 1
        }),
        "and thirty-nine are short however many bytes they take"
    );
}

#[test]
fn an_empty_text_is_short_with_no_characters() {
    assert_eq!(
        not_a_summary(""),
        Some(NotASummary::Short { chars: 0 }),
        "nothing is the shortest text; the run refuses an empty answer by its own name before asking"
    );
    assert_eq!(
        not_a_summary(" \n "),
        Some(NotASummary::Short { chars: 0 }),
        "white space alone is nothing"
    );
}

#[test]
fn an_opening_that_is_no_block_is_text() {
    // `<function=` with no name, or with a name the `>` does not close, is no block; the later real block is found.
    let text = format!("{PROSE} <function=> and <function=read and <function=ok> x </function>");
    assert_eq!(
        not_a_summary(&text),
        None,
        "two openings that are no block stay in the text, and the third is removed: the prose stands"
    );
    let only_openings = "<function=> <function=read <tool_call";
    assert_eq!(
        not_a_summary(only_openings),
        Some(NotASummary::Short {
            chars: non_space(only_openings)
        }),
        "no form is complete, so nothing is removed and the text is short, not marked"
    );
}

#[test]
fn the_first_block_is_the_one_that_starts_earliest() {
    // A function block inside a tagged call is part of the call: the tagged call's closing ends the block.
    let nested = format!("{PROSE}\n{READ_CALL}\n{PROSE}");
    assert_eq!(
        not_a_summary(&nested),
        None,
        "the whole call is removed, and the two paragraphs around it are what is left"
    );
    // The earlier opening wins even when a closing of another form follows, and what follows the block is long enough
    // to be a summary alone: taken from the tagged opening, the bracketed one would stand before the block as text, the
    // text would not open with a block, and more than forty characters would be left.
    let mixed = format!("[TOOL_CALL]x<tool_call>y</tool_call>z[/TOOL_CALL] {PROSE} {PROSE}");
    assert_eq!(
        not_a_summary(&mixed),
        Some(NotASummary::Marked),
        "the block starts at the bracketed opening, so the text opens with it, whatever follows"
    );
}
