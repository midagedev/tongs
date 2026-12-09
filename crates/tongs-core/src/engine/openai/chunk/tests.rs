//! The typed chunk against what servers send: which strings borrow, which fields are optional, what is skipped.

use std::borrow::Cow;

use super::*;

fn parse(json: &str) -> Chunk<'_> {
    serde_json::from_str(json).expect("a fixture is a chunk")
}

#[test]
fn a_string_with_no_escape_borrows_from_the_event_and_one_with_an_escape_is_copied() {
    let plain = parse(r#"{"choices":[{"delta":{"content":"hello"}}]}"#);
    let delta = plain
        .choice
        .and_then(|choice| choice.delta)
        .expect("a delta");
    assert!(
        matches!(delta.content, Some(Text(Cow::Borrowed("hello")))),
        "a plain piece of text is a slice of the event: {:?}",
        delta.content
    );

    let escaped = parse(r#"{"choices":[{"delta":{"content":"a\nb \"q\" é"}}]}"#);
    let delta = escaped
        .choice
        .and_then(|choice| choice.delta)
        .expect("a delta");
    assert!(
        matches!(&delta.content, Some(Text(Cow::Owned(text))) if text == "a\nb \"q\" \u{e9}"),
        "an escaped piece is unescaped into its own string: {:?}",
        delta.content
    );
}

#[test]
fn a_delta_names_its_text_reasoning_and_calls_and_ignores_the_rest() {
    let chunk = parse(
        r#"{"id":"x","object":"chat.completion.chunk","created":1,"model":"m","system_fingerprint":"f",
            "choices":[{"index":0,"delta":{"role":"assistant","content":"t","reasoning_content":"r","reasoning":"r2",
            "tool_calls":[{"index":1,"id":"call_1","type":"function","function":{"name":"f","arguments":"{\"a\""}}]},
            "finish_reason":null,"logprobs":null}]}"#,
    );
    let choice = chunk.choice.expect("a choice");
    assert!(
        choice.finish_reason.is_none(),
        "a null finish reason is none"
    );
    let delta = choice.delta.expect("a delta");
    assert_eq!(delta.content.expect("text").0, "t", "the text");
    assert_eq!(
        delta.reasoning_content.expect("reasoning").0,
        "r",
        "the reasoning"
    );
    assert_eq!(
        delta.reasoning.expect("the other spelling").0,
        "r2",
        "the other spelling is read too"
    );
    let calls = delta.tool_calls.expect("calls");
    assert_eq!(calls.len(), 1, "one fragment");
    let call = &calls[0];
    assert_eq!(call.index, Some(1), "its index");
    assert_eq!(call.id.as_ref().expect("an id").0, "call_1", "its id");
    let function = call.function.as_ref().expect("a function");
    assert_eq!(function.name.as_ref().expect("a name").0, "f", "its name");
    assert_eq!(
        function.arguments.as_ref().expect("arguments").0,
        "{\"a\"",
        "its arguments piece"
    );
}

#[test]
fn null_fields_are_the_same_as_absent_ones() {
    let chunk = parse(
        r#"{"choices":[{"delta":{"content":null,"tool_calls":null},"finish_reason":null}],"usage":null,"timings":null,"error":null}"#,
    );
    let delta = chunk
        .choice
        .and_then(|choice| choice.delta)
        .expect("a delta");
    assert!(delta.content.is_none(), "null text is none");
    assert!(delta.tool_calls.is_none(), "null calls are none");
    assert!(chunk.usage.is_none(), "null usage is none");
    assert!(chunk.timings.is_none(), "null timings are none");
    assert!(chunk.error.is_none(), "a null error is none");
}

#[test]
fn only_the_first_choice_is_kept_and_no_choices_is_none() {
    let two = parse(r#"{"choices":[{"delta":{"content":"a"}},{"delta":{"content":"b"}}]}"#);
    let delta = two.choice.and_then(|choice| choice.delta).expect("a delta");
    assert_eq!(
        delta.content.expect("text").0,
        "a",
        "choices after the first are skipped"
    );

    for none in [r#"{"choices":[]}"#, r#"{"choices":null}"#, "{}"] {
        assert!(parse(none).choice.is_none(), "{none} has no choice");
    }
}

#[test]
fn the_usage_chunk_has_counts_and_no_choices() {
    let chunk = parse(
        r#"{"choices":[],"usage":{"prompt_tokens":100,"completion_tokens":7,"total_tokens":107,
            "prompt_tokens_details":{"cached_tokens":64}}}"#,
    );
    assert!(chunk.choice.is_none(), "no choices");
    let usage = chunk.usage.expect("usage");
    assert_eq!(usage.prompt_tokens, Some(100), "prompt tokens");
    assert_eq!(usage.completion_tokens, Some(7), "completion tokens");
    assert_eq!(
        usage
            .prompt_tokens_details
            .and_then(|details| details.cached_tokens),
        Some(64),
        "cached tokens"
    );
}

#[test]
fn usage_without_cache_detail_has_none_of_it() {
    let usage = parse(r#"{"usage":{"prompt_tokens":10,"prompt_tokens_details":null}}"#)
        .usage
        .expect("usage");
    assert!(
        usage.prompt_tokens_details.is_none(),
        "a null detail is none"
    );
    assert_eq!(usage.completion_tokens, None, "an absent count is none");
}

#[test]
fn timings_keep_the_server_side_counts_and_the_refusal_as_sent() {
    let timings = parse(
        r#"{"choices":[],"timings":{"prompt_n":3,"cache_n":97,"predicted_n":5,"prompt_ms":1.5,"cache_refused":"slot busy"}}"#,
    )
    .timings
    .expect("timings");
    assert_eq!(
        (timings.prompt_n, timings.cache_n, timings.predicted_n),
        (Some(3), Some(97), Some(5)),
        "the three counts"
    );
    assert_eq!(
        timings.cache_refused,
        Some(Value::from("slot busy")),
        "the refusal, as sent"
    );
}

#[test]
fn an_error_is_kept_as_a_value_whatever_its_shape() {
    for json in [
        r#"{"error":{"message":"m","type":"t","code":503}}"#,
        r#"{"error":"plain text"}"#,
    ] {
        assert!(parse(json).error.is_some(), "{json} has an error");
    }
}

#[test]
fn a_count_that_is_not_a_non_negative_integer_is_refused() {
    for json in [
        r#"{"usage":{"prompt_tokens":-1}}"#,
        r#"{"usage":{"prompt_tokens":1.5}}"#,
        r#"{"usage":{"prompt_tokens":"7"}}"#,
        r#"{"choices":[{"delta":{"tool_calls":[{"index":-1}]}}]}"#,
    ] {
        assert!(
            serde_json::from_str::<Chunk<'_>>(json).is_err(),
            "{json} is not the protocol"
        );
    }
}
