//! A tool's JSON schema: checked when the tool is registered, classified against an engine's subset, and used to
//! check a call's arguments before the tool sees them (design §7.2).
//!
//! The schema is kept as the text its author wrote, so the bytes the header carries never depend on how a JSON value
//! prints (R23, R24); the parsed form exists to check and to classify.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

use super::error::ToolError;

/// The keywords an engine's constrained decoding reads. A schema that stays inside them can be forced with
/// `tool_choice`; one that does not is kept out of the forced retry and out of nothing else (design §7.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SchemaSubset {
    keywords: &'static [&'static str],
}

impl SchemaSubset {
    /// bloomery's subset: the keywords its schema compiler reads, `$ref` into the schema and the keywords that only
    /// describe a schema [u: bloomery v0.4.6 `crates/serve/src/constrain/schema.rs:42-68`; `docs/serving.md` "Refused
    /// by name" names `oneOf`, `allOf`, `pattern`, `minLength`, `minItems`, `minimum` and `minProperties`].
    pub const BLOOMERY: Self = Self {
        keywords: &[
            "type",
            "enum",
            "const",
            "properties",
            "required",
            "additionalProperties",
            "maxLength",
            "items",
            "anyOf",
            "$ref",
            "$defs",
            "definitions",
            "title",
            "description",
            "$schema",
            "$id",
            "$comment",
            "default",
            "examples",
            "deprecated",
            "readOnly",
            "writeOnly",
        ],
    };

    /// Whether `keyword` is inside the subset.
    #[must_use]
    pub fn allows(&self, keyword: &str) -> bool {
        self.keywords.contains(&keyword)
    }
}

/// The type names a schema's `type` may hold.
const TYPE_NAMES: [&str; 7] = [
    "object", "array", "string", "integer", "number", "boolean", "null",
];

/// A tool's parameter schema.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Schema {
    text: String,
    root: Value,
    keywords: BTreeSet<String>,
}

impl Schema {
    /// Reads `text` as the parameter schema of `tool`: a JSON object schema of `type` `object` whose parts are
    /// well formed (`properties` an object of schemas, `required` naming declared properties, `type` one of JSON's
    /// seven names, `enum` non-empty).
    ///
    /// # Errors
    ///
    /// [`ToolError::BadSchema`] naming the place in the schema, as a JSON pointer.
    pub fn parse(tool: &str, text: &str) -> Result<Self, ToolError> {
        let bad = |at: &str, detail: &str| ToolError::BadSchema {
            tool: tool.to_owned(),
            at: at.to_owned(),
            detail: detail.to_owned(),
        };
        let root: Value =
            serde_json::from_str(text).map_err(|error| bad("", &error.to_string()))?;
        if root.get("type").and_then(Value::as_str) != Some("object") {
            return Err(bad(
                "/type",
                "the root of a tool's parameters must have type \"object\"",
            ));
        }
        let mut keywords = BTreeSet::new();
        visit(&root, "", &mut keywords).map_err(|(at, detail)| bad(&at, &detail))?;
        Ok(Self {
            text: text.to_owned(),
            root,
            keywords,
        })
    }

    /// The schema exactly as its author wrote it.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether every keyword the schema uses, at any depth, is inside `subset`, and every `type` names one type.
    #[must_use]
    pub fn fits(&self, subset: &SchemaSubset) -> bool {
        self.keywords.iter().all(|keyword| subset.allows(keyword))
    }

    /// The keywords outside `subset`, in order: what makes the schema unconstrainable, for a message.
    #[must_use]
    pub fn outside(&self, subset: &SchemaSubset) -> Vec<&str> {
        self.keywords
            .iter()
            .map(String::as_str)
            .filter(|keyword| !subset.allows(keyword))
            .collect()
    }

    /// Reads a call's `arguments` (a string, as the server sent it) and checks them against the schema's `type`,
    /// `properties`, `required`, `additionalProperties: false`, `items`, `enum`, `const`, `maxLength` and `anyOf`.
    /// Other keywords are the tool's own business; `$ref` is not followed.
    ///
    /// # Errors
    ///
    /// [`ToolError::BadArguments`] with the first problem found, in a fixed order, as a JSON pointer and a sentence.
    pub fn check(&self, tool: &str, arguments: &str) -> Result<Value, ToolError> {
        let bad = |detail: String| ToolError::BadArguments {
            tool: tool.to_owned(),
            detail,
        };
        let value: Value = serde_json::from_str(arguments).map_err(|error| {
            bad(format!(
                "the arguments are not valid JSON ({error}); send one JSON object"
            ))
        })?;
        if !value.is_object() {
            return Err(bad("the arguments must be one JSON object".to_owned()));
        }
        validate(&self.root, &value, "").map_err(bad)?;
        Ok(value)
    }
}

/// Walks one schema node, collecting the keywords used and refusing a malformed part. The error is (pointer, detail).
fn visit(node: &Value, at: &str, keywords: &mut BTreeSet<String>) -> Result<(), (String, String)> {
    let Value::Object(object) = node else {
        return if node.is_boolean() {
            Ok(())
        } else {
            Err((at.to_owned(), "a schema must be an object".to_owned()))
        };
    };
    for key in sorted_keys(object) {
        keywords.insert(key.clone());
        let Some(value) = object.get(&key) else {
            continue;
        };
        let here = format!("{at}/{key}");
        match key.as_str() {
            "type" => match value.as_str() {
                Some(name) if TYPE_NAMES.contains(&name) => {}
                _ => {
                    return Err((
                        here,
                        format!("type must be one of {}", TYPE_NAMES.join(", ")),
                    ));
                }
            },
            "properties" | "$defs" | "definitions" => {
                let Value::Object(members) = value else {
                    return Err((here, format!("{key} must be an object of schemas")));
                };
                for name in sorted_keys(members) {
                    if let Some(member) = members.get(&name) {
                        visit(member, &format!("{here}/{name}"), keywords)?;
                    }
                }
            }
            "required" => check_required(object, value, &here)?,
            "items" | "additionalProperties" => visit(value, &here, keywords)?,
            "anyOf" => {
                let Value::Array(options) = value else {
                    return Err((here, "anyOf must be an array of schemas".to_owned()));
                };
                for (index, option) in options.iter().enumerate() {
                    visit(option, &format!("{here}/{index}"), keywords)?;
                }
            }
            "enum" if value.as_array().is_none_or(Vec::is_empty) => {
                return Err((here, "enum must be a non-empty array".to_owned()));
            }
            "maxLength" if value.as_u64().is_none() => {
                return Err((here, "maxLength must be a non-negative integer".to_owned()));
            }
            _ => {}
        }
    }
    Ok(())
}

/// `required` is an array of strings, each a declared property.
fn check_required(
    node: &Map<String, Value>,
    value: &Value,
    at: &str,
) -> Result<(), (String, String)> {
    let names = value
        .as_array()
        .and_then(|items| items.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .ok_or_else(|| {
            (
                at.to_owned(),
                "required must be an array of names".to_owned(),
            )
        })?;
    let declared = node.get("properties").and_then(Value::as_object);
    for name in names {
        if !declared.is_some_and(|properties| properties.contains_key(name)) {
            return Err((
                at.to_owned(),
                format!("required names {name:?}, which is not a declared property"),
            ));
        }
    }
    Ok(())
}

/// The keys of `object` in byte order, so the first problem reported does not depend on the map's own order.
fn sorted_keys(object: &Map<String, Value>) -> Vec<String> {
    let mut keys: Vec<String> = object.keys().cloned().collect();
    crate::sort::ord(&mut keys);
    keys
}

/// Checks `value` against `schema`; the error is one sentence led by the pointer to the value.
fn validate(schema: &Value, value: &Value, at: &str) -> Result<(), String> {
    let Value::Object(rules) = schema else {
        return Ok(());
    };
    let place = if at.is_empty() { "the arguments" } else { at };
    if let Some(name) = rules.get("type").and_then(Value::as_str)
        && !has_type(value, name)
    {
        return Err(format!("{place}: expected {name}, got {}", type_of(value)));
    }
    if let Some(options) = rules.get("enum").and_then(Value::as_array)
        && !options.contains(value)
    {
        return Err(format!("{place}: must be one of {}", render_all(options)));
    }
    if let Some(wanted) = rules.get("const")
        && wanted != value
    {
        return Err(format!("{place}: must be {wanted}"));
    }
    if let (Some(limit), Some(text)) = (
        rules.get("maxLength").and_then(Value::as_u64),
        value.as_str(),
    ) && u64::try_from(text.chars().count()).is_ok_and(|count| count > limit)
    {
        return Err(format!("{place}: longer than {limit} characters"));
    }
    if let Some(options) = rules.get("anyOf").and_then(Value::as_array)
        && !options
            .iter()
            .any(|option| validate(option, value, at).is_ok())
    {
        return Err(format!("{place}: matches none of the allowed shapes"));
    }
    match value {
        Value::Object(members) => validate_object(rules, members, at),
        Value::Array(items) => match rules.get("items") {
            Some(item_schema) => items.iter().enumerate().try_for_each(|(index, item)| {
                validate(item_schema, item, &format!("{at}/{index}"))
            }),
            None => Ok(()),
        },
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => Ok(()),
    }
}

fn validate_object(
    rules: &Map<String, Value>,
    members: &Map<String, Value>,
    at: &str,
) -> Result<(), String> {
    let place = if at.is_empty() { "the arguments" } else { at };
    if let Some(required) = rules.get("required").and_then(Value::as_array) {
        for name in required.iter().filter_map(Value::as_str) {
            if !members.contains_key(name) {
                return Err(format!("{place}: missing required property {name:?}"));
            }
        }
    }
    let declared = rules.get("properties").and_then(Value::as_object);
    for name in sorted_keys(members) {
        let Some(member) = members.get(&name) else {
            continue;
        };
        match declared.and_then(|properties| properties.get(&name)) {
            Some(member_schema) => validate(member_schema, member, &format!("{at}/{name}"))?,
            None if rules.get("additionalProperties") == Some(&Value::Bool(false)) => {
                let known = declared
                    .map_or_else(String::new, |properties| sorted_keys(properties).join(", "));
                return Err(format!(
                    "{place}: unknown property {name:?}; the properties are {known}"
                ));
            }
            None => {}
        }
    }
    Ok(())
}

fn has_type(value: &Value, name: &str) -> bool {
    match name {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "integer" => value.is_i64() || value.is_u64(),
        "number" => value.is_number(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => true,
    }
}

fn type_of(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(number) if number.is_f64() => "a non-integer number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn render_all(options: &[Value]) -> String {
    options
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const READ: &str = r#"{"type":"object","properties":{"path":{"type":"string"},"start_line":{"type":"integer"},"mode":{"type":"string","enum":["a","b"]}},"required":["path"],"additionalProperties":false}"#;

    fn schema(text: &str) -> Schema {
        Schema::parse("t", text).expect("a well-formed schema")
    }

    #[test]
    fn malformed_schemas_are_named_with_a_pointer() {
        for (text, at) in [
            ("not json", ""),
            (r#"{"type":"string"}"#, "/type"),
            (
                r#"{"type":"object","properties":{"a":{"type":"strng"}}}"#,
                "/properties/a/type",
            ),
            (r#"{"type":"object","required":["a"]}"#, "/required"),
            (r#"{"type":"object","properties":3}"#, "/properties"),
            (
                r#"{"type":"object","properties":{"a":{"enum":[]}}}"#,
                "/properties/a/enum",
            ),
            (
                r#"{"type":"object","properties":{"a":{"type":"string","maxLength":-1}}}"#,
                "/properties/a/maxLength",
            ),
        ] {
            match Schema::parse("t", text) {
                Err(ToolError::BadSchema { at: found, .. }) => {
                    assert_eq!(found, at, "{text} is refused at {at}");
                }
                other => panic!("{text} should be a bad schema, got {other:?}"),
            }
        }
    }

    #[test]
    fn the_subset_decides_constrainable_and_names_what_is_outside() {
        let inside = schema(
            r#"{"type":"object","properties":{"a":{"type":"string","maxLength":9,"description":"x"}},"required":["a"]}"#,
        );
        assert!(
            inside.fits(&SchemaSubset::BLOOMERY),
            "type, properties, required, maxLength, description are inside"
        );
        let outside = schema(
            r#"{"type":"object","properties":{"n":{"type":"integer","minimum":1},"s":{"type":"string","pattern":"^a"}}}"#,
        );
        assert!(
            !outside.fits(&SchemaSubset::BLOOMERY),
            "minimum and pattern are refused by name"
        );
        assert_eq!(
            outside.outside(&SchemaSubset::BLOOMERY),
            ["minimum", "pattern"],
            "the keywords outside, sorted"
        );
        assert_eq!(
            schema(READ).outside(&SchemaSubset::BLOOMERY),
            Vec::<&str>::new(),
            "additionalProperties is read by the compiler"
        );
    }

    #[test]
    fn arguments_are_checked_in_a_fixed_order_with_one_sentence() {
        let schema = schema(READ);
        let cases = [
            ("", "the arguments are not valid JSON"),
            ("[1]", "the arguments must be one JSON object"),
            ("{}", "missing required property \"path\""),
            (r#"{"path":3}"#, "/path: expected string, got integer"),
            (
                r#"{"path":"a","start_line":1.5}"#,
                "/start_line: expected integer, got a non-integer number",
            ),
            (
                r#"{"path":"a","mode":"c"}"#,
                "/mode: must be one of \"a\", \"b\"",
            ),
            (
                r#"{"path":"a","pth":"b"}"#,
                "unknown property \"pth\"; the properties are mode, path, start_line",
            ),
        ];
        for (arguments, want) in cases {
            match schema.check("read", arguments) {
                Err(ToolError::BadArguments { detail, .. }) => {
                    assert!(
                        detail.contains(want),
                        "{arguments:?}: {detail:?} should hold {want:?}"
                    );
                }
                other => panic!("{arguments:?} should be bad arguments, got {other:?}"),
            }
        }
        assert!(
            schema
                .check("read", r#"{"path":"a","start_line":3}"#)
                .is_ok(),
            "a call that fits passes"
        );
    }
}
