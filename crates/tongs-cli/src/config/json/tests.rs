//! The reader takes what `serde_json` takes, and refuses a key given twice.

use serde_json::json;

use super::parse;

#[test]
fn it_reads_every_kind_of_value_as_serde_json_does() {
    let text = r#"{"a": [1, -2, 3.5, true, null, "s"], "b": {"c": {}}, "d": []}"#;
    let ours = parse(text).unwrap_or_else(|error| panic!("{error}"));
    let theirs: serde_json::Value =
        serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(ours, theirs, "the same value");
    assert_eq!(
        ours,
        json!({"a": [1, -2, 3.5, true, null, "s"], "b": {"c": {}}, "d": []})
    );
}

#[test]
fn a_key_given_twice_is_refused_with_its_name_and_its_place() {
    let error = parse("{\n  \"files\": {},\n  \"files\": {}\n}").unwrap_err();
    let text = error.to_string();
    assert!(text.contains("duplicate key `files`"), "{text}");
    assert_eq!(error.line(), 3, "the second one: {text}");
}

#[test]
fn a_key_given_twice_deep_inside_is_refused_too() {
    let error = parse(r#"{"engines": {"a": {"model": "x", "model": "y"}}}"#).unwrap_err();
    assert!(
        error.to_string().contains("duplicate key `model`"),
        "{error}"
    );
}

#[test]
fn the_same_key_in_two_objects_is_not_a_repeat() {
    assert!(parse(r#"{"a": {"k": 1}, "b": {"k": 2}, "c": [{"k": 1}, {"k": 2}]}"#).is_ok());
}

#[test]
fn text_that_is_not_one_json_value_says_its_line_and_column() {
    for (text, why) in [
        ("", "empty"),
        ("{", "unclosed"),
        ("{\"a\": 1,}", "a trailing comma"),
        ("{\"a\": 1} {}", "two values"),
        ("// note\n{}", "a comment"),
    ] {
        let error = parse(text).unwrap_err();
        // An empty text ends at column 0 of line 1.
        assert!(error.line() >= 1, "{why}: {error}");
    }
}

#[test]
fn nesting_deeper_than_the_reader_allows_is_an_error_and_not_a_crash() {
    let deep = format!("{}{}", "[".repeat(300), "]".repeat(300));
    let error = parse(&deep).unwrap_err();
    assert!(error.to_string().contains("recursion limit"), "{error}");
}
