use super::*;

#[test]
fn parses_and_validates_object_with_refs_and_constraints() {
    let schema = JsonSchema::parse(
        r##"{
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "title": "Review Verdict",
            "description": "Structured verdict payload",
            "type": "object",
            "additionalProperties": false,
            "required": ["verdict", "score", "tags"],
            "properties": {
                "verdict": { "enum": ["pass", "fail"] },
                "score": { "type": "integer", "minimum": 0, "maximum": 100 },
                "note": { "type": ["string", "null"], "minLength": 1, "maxLength": 20 },
                "tags": {
                    "type": "array",
                    "minItems": 1,
                    "uniqueItems": true,
                    "items": { "$ref": "#/$defs/tag" }
                }
            },
            "$defs": {
                "tag": { "type": "string", "minLength": 2 }
            }
        }"##,
    )
    .expect("valid schema with standard metadata keywords");

    let good = schema
        .validate_text(r#"{"verdict":"pass","score":95,"note":null,"tags":["ok","fast"]}"#)
        .expect("good json");
    assert_eq!(
        good["verdict"], "pass",
        "validated JSON preserves the parsed field values"
    );

    let fenced = schema
        .validate_text("Here is the result:\n```json\n{\"verdict\":\"fail\",\"score\":10,\"tags\":[\"bug\"]}\n```\n")
        .expect("fenced json");
    assert_eq!(
        fenced["score"], 10,
        "triple-backtick json block is extracted and validated"
    );

    let err = schema
        .validate_text(r#"{"verdict":"maybe","score":150,"tags":["a","a"],"extra":true}"#)
        .expect_err("must reject invalid output");
    let rendered = err.to_string();
    assert!(
        rendered.starts_with("schema_mismatch: ") && rendered.contains(" — "),
        "R3 error carries name, what, and next step: {rendered}"
    );
    let OutputValidationError::Violations(list) = &err else {
        panic!("expected Violations, got {err:?}");
    };
    assert!(
        list.iter().any(|v| v.pointer == "/verdict"),
        "enum violation reports /verdict: {list:?}"
    );
    assert!(
        list.iter().any(|v| v.pointer == "/score"),
        "maximum violation reports /score: {list:?}"
    );
    assert!(
        list.iter().any(|v| v.pointer == "/tags"),
        "uniqueItems violation reports /tags: {list:?}"
    );
    assert!(
        list.iter().any(|v| v.pointer == "/tags/0"),
        "ref item minLength violation reports /tags/0: {list:?}"
    );
    assert!(
        list.iter().any(|v| v.detail.contains("extra")),
        "additionalProperties false reports unexpected extra property: {list:?}"
    );

    let repair = schema.repair_prompt(&err);
    assert!(
        repair.contains("Problems found:"),
        "repair prompt includes diagnostics header: {repair}"
    );
    assert!(
        repair.contains("Required JSON Schema:"),
        "repair prompt includes the required schema: {repair}"
    );
    assert!(
        repair.contains("/verdict"),
        "repair prompt names the failing JSON pointer: {repair}"
    );
}

#[test]
fn combinators_all_of_any_of_one_of_and_not() {
    let schema = JsonSchema::parse(
        r#"{
            "oneOf": [
                { "type": "object", "required": ["ok"], "properties": { "ok": { "type": "string" } }, "additionalProperties": false },
                { "type": "object", "required": ["error"], "properties": { "error": { "type": "string" } }, "additionalProperties": false }
            ],
            "not": { "properties": { "error": { "const": "forbidden" } }, "required": ["error"] }
        }"#,
    )
    .expect("valid combinator schema");

    assert!(
        schema.validate_text(r#"{"ok":"done"}"#).is_ok(),
        "first oneOf branch passes"
    );
    assert!(
        schema.validate_text(r#"{"error":"timeout"}"#).is_ok(),
        "second oneOf branch passes when not matching `not`"
    );
    assert!(
        schema.validate_text(r#"{"error":"forbidden"}"#).is_err(),
        "`not` branch rejects forbidden error value"
    );
    assert!(
        schema.validate_text(r#"{"ok":"a","error":"b"}"#).is_err(),
        "value matching neither oneOf branch fails"
    );
}

#[test]
fn rejects_malformed_schema_unresolved_ref_and_unsupported_keywords() {
    let bad_json = JsonSchema::parse("not json").expect_err("malformed JSON must fail");
    assert!(
        matches!(bad_json, SchemaError::InvalidJson { .. }) && bad_json.to_string().contains(" — "),
        "invalid JSON returns R3 InvalidJson: {bad_json}"
    );
    let bad_type =
        JsonSchema::parse(r#"{"type":"bogus"}"#).expect_err("unknown type name must fail");
    assert!(
        matches!(bad_type, SchemaError::InvalidSchema { .. })
            && bad_type.to_string().contains(" — "),
        "unknown type returns R3 InvalidSchema: {bad_type}"
    );
    let missing_ref = JsonSchema::parse(r##"{"$ref":"#/$defs/missing"}"##)
        .expect_err("unresolved $ref must fail");
    assert!(
        matches!(missing_ref, SchemaError::InvalidSchema { .. }),
        "unresolved $ref returns InvalidSchema: {missing_ref:?}"
    );
    let empty_enum = JsonSchema::parse(r#"{"enum":[]}"#).expect_err("empty enum must fail");
    assert!(
        matches!(empty_enum, SchemaError::InvalidSchema { .. }),
        "empty enum returns InvalidSchema: {empty_enum:?}"
    );
    // R4: unsupported validation keywords must be refused up front, never silently ignored.
    for (kw, doc) in [
        ("pattern", r#"{"type":"string","pattern":"^[a-z]+$"}"#),
        ("multipleOf", r#"{"type":"integer","multipleOf":5}"#),
        ("format", r#"{"type":"string","format":"email"}"#),
    ] {
        let err = JsonSchema::parse(doc)
            .expect_err("unsupported validation keyword must not pass silently");
        assert!(
            matches!(&err, SchemaError::InvalidSchema { detail, .. } if detail.contains(kw)),
            "unsupported keyword `{kw}` must be named in SchemaError::InvalidSchema: {err:?}"
        );
    }
}

#[test]
fn recursive_tree_ref_validates_finite_data_while_same_node_cycle_is_rejected() {
    let tree_schema = JsonSchema::parse(
        r##"{
            "$defs": {
                "node": {
                    "type": "object",
                    "required": ["name", "children"],
                    "additionalProperties": false,
                    "properties": {
                        "name": { "type": "string" },
                        "children": {
                            "type": "array",
                            "items": { "$ref": "#/$defs/node" }
                        }
                    }
                }
            },
            "$ref": "#/$defs/node"
        }"##,
    )
    .expect("recursive tree schema is valid");

    let valid_tree = serde_json::json!({
        "name": "root",
        "children": [
            { "name": "a", "children": [] },
            { "name": "b", "children": [{ "name": "c", "children": [] }] }
        ]
    });
    assert_eq!(
        tree_schema.validate(&valid_tree),
        Ok(()),
        "valid finite tree must pass recursive $ref validation at deeper data pointers"
    );

    let bad_tree = serde_json::json!({
        "name": "root",
        "children": [{ "name": 42, "children": [] }]
    });
    let tree_err = tree_schema
        .validate(&bad_tree)
        .expect_err("invalid nested node must fail");
    assert!(
        tree_err.iter().any(|v| v.pointer == "/children/0/name"),
        "nested recursive violation points to /children/0/name: {tree_err:?}"
    );

    let cycle_schema = JsonSchema::parse(
        r##"{
            "$defs": {
                "self": { "$ref": "#/$defs/self" }
            },
            "$ref": "#/$defs/self"
        }"##,
    )
    .expect("syntactically valid cyclic ref");
    let err = cycle_schema
        .validate(&serde_json::json!({}))
        .expect_err("direct cycle at same data pointer must be rejected");
    assert!(
        err.iter().any(|v| v.detail.contains("cyclic $ref")),
        "same-node cycle reports cyclic $ref without overflowing the stack: {err:?}"
    );
}

#[test]
fn extraction_handles_empty_invalid_ambiguous_and_four_backtick_fences() {
    let empty = extract_json_value("   \n\t ").expect_err("blank text is empty");
    assert!(
        matches!(empty, ExtractError::Empty) && empty.to_string().contains(" — "),
        "empty output returns R3 ExtractError::Empty: {empty}"
    );
    let plain = extract_json_value("plain text only").expect_err("prose is not json");
    assert!(
        matches!(plain, ExtractError::InvalidJson { .. }) && plain.to_string().contains(" — "),
        "plain prose returns R3 ExtractError::InvalidJson: {plain}"
    );
    let multi = extract_json_value("```json\n{\"a\":1}\n```\n```json\n{\"b\":2}\n```")
        .expect_err("multiple blocks are ambiguous");
    assert!(
        matches!(multi, ExtractError::MultipleJsonBlocks { count: 2 })
            && multi.to_string().contains(" — "),
        "multiple json blocks return R3 MultipleJsonBlocks: {multi}"
    );
    assert_eq!(
        extract_json_value("Result:\n```\n[1, 2, 3]\n```").expect("untagged json block"),
        serde_json::json!([1, 2, 3]),
        "untagged triple-backtick JSON block is extracted"
    );
    assert_eq!(
        extract_json_value("Result:\n````json\n{\"nested\":\"```\"}\n````\n")
            .expect("four-backtick fenced json block"),
        serde_json::json!({"nested": "```"}),
        "four-backtick fence extracts JSON containing inner triple backticks"
    );
}
