use std::collections::BTreeSet;
use std::fmt;

use serde_json::{Map, Value};

use crate::sort;
use crate::tools::push_fmt;
use crate::units::Bytes;

// PIN(2026-12-14): design bound; 256 KiB is orders of magnitude larger than any output schema while preventing
// pathological inputs from bloating prompt repair turns or memory. [d]
pub const MAX_SCHEMA_BYTES: Bytes = Bytes::new(256 * 1024);

// PIN(2026-12-14): design bound; prevents stack overflow on deeply nested schemas. [d]
const MAX_SCHEMA_DEPTH: usize = 32;

// PIN(2026-12-14): design bound; prevents infinite loops on recursive `$ref` chains. [d]
const MAX_EVAL_DEPTH: usize = 64;

// PIN(2026-12-14): design bound; bounds worst-case output on large invalid arrays/objects. [d]
const MAX_VIOLATIONS: usize = 32;

// PIN(2026-12-14): design bound; 16 concrete diagnostics are actionable without flooding the model's context. [d]
const MAX_REPAIR_VIOLATIONS: usize = 16;

const TYPE_NAMES: [&str; 7] = [
    "object", "array", "string", "integer", "number", "boolean", "null",
];

const METADATA_KEYWORDS: [&str; 10] = [
    "$schema",
    "$id",
    "title",
    "description",
    "default",
    "examples",
    "$comment",
    "readOnly",
    "writeOnly",
    "deprecated",
];

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SchemaError {
    #[error(
        "schema_too_large: output schema is {bytes}, past the {limit} limit — simplify or shorten the schema file"
    )]
    TooLarge { bytes: Bytes, limit: Bytes },

    #[error(
        "bad_output_schema: not valid JSON ({detail}) — fix the JSON syntax in the schema file"
    )]
    InvalidJson { detail: String },

    #[error("bad_output_schema: at `{pointer}`: {detail} — fix the JSON Schema document")]
    InvalidSchema { pointer: String, detail: String },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaViolation {
    pub pointer: String,
    pub detail: String,
}

impl fmt::Display for SchemaViolation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.pointer.is_empty() {
            write!(f, "<root>: {}", self.detail)
        } else {
            write!(f, "{}: {}", self.pointer, self.detail)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ExtractError {
    #[error("empty_output: final answer was empty — emit a JSON value matching the schema")]
    Empty,

    #[error(
        "invalid_json_output: final answer is not valid JSON ({detail}) — emit a single valid JSON value"
    )]
    InvalidJson { detail: String },

    #[error(
        "ambiguous_json_output: final answer contained {count} fenced JSON blocks — emit a single JSON value"
    )]
    MultipleJsonBlocks { count: usize },
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum OutputValidationError {
    #[error(transparent)]
    Extract(#[from] ExtractError),

    #[error(
        "schema_mismatch: {} — return valid JSON matching every constraint in the schema",
        format_violations(.0)
    )]
    Violations(Vec<SchemaViolation>),
}

impl OutputValidationError {
    #[must_use]
    pub fn summary(&self) -> String {
        match self {
            Self::Extract(ExtractError::Empty) => "final answer was empty".to_owned(),
            Self::Extract(ExtractError::InvalidJson { detail }) => {
                format!("final answer is not valid JSON ({detail})")
            }
            Self::Extract(ExtractError::MultipleJsonBlocks { count }) => {
                format!("final answer contained {count} fenced JSON blocks")
            }
            Self::Violations(list) => format_violations(list),
        }
    }
}

fn format_violations(violations: &[SchemaViolation]) -> String {
    match violations {
        [] => "output did not match the schema".to_owned(),
        [only] => only.to_string(),
        [first, rest @ ..] => format!("{first} (+{} more)", rest.len()),
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonSchema {
    text: String,
    root: Value,
}

impl JsonSchema {
    pub fn parse(text: &str) -> Result<Self, SchemaError> {
        let len = Bytes::of_len(text.len());
        if len > MAX_SCHEMA_BYTES {
            return Err(SchemaError::TooLarge {
                bytes: len,
                limit: MAX_SCHEMA_BYTES,
            });
        }
        let root: Value = serde_json::from_str(text).map_err(|error| SchemaError::InvalidJson {
            detail: error.to_string(),
        })?;
        check_schema(&root, &root, "", 0)?;
        Ok(Self {
            text: text.to_owned(),
            root,
        })
    }

    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn validate(&self, value: &Value) -> Result<(), Vec<SchemaViolation>> {
        let mut violations = Vec::new();
        let mut ref_stack = Vec::new();
        validate_node(
            &self.root,
            &self.root,
            value,
            "",
            0,
            &mut ref_stack,
            &mut violations,
        );
        if violations.is_empty() {
            Ok(())
        } else {
            Err(violations)
        }
    }

    pub fn validate_text(&self, text: &str) -> Result<Value, OutputValidationError> {
        let value = extract_json_value(text)?;
        self.validate(&value)
            .map_err(OutputValidationError::Violations)?;
        Ok(value)
    }

    #[must_use]
    pub fn repair_prompt(&self, error: &OutputValidationError) -> String {
        let mut out = String::from(
            "Your final answer did not match the required JSON Schema.\n\
             Reply with ONLY valid JSON matching the schema below (no prose or markdown fences).\n\n\
             Problems found:\n",
        );
        match error {
            OutputValidationError::Extract(extract) => {
                out.push_str("- ");
                out.push_str(&extract.to_string());
                out.push('\n');
            }
            OutputValidationError::Violations(violations) => {
                for violation in violations.iter().take(MAX_REPAIR_VIOLATIONS) {
                    out.push_str("- ");
                    out.push_str(&violation.to_string());
                    out.push('\n');
                }
                if violations.len() > MAX_REPAIR_VIOLATIONS {
                    let extra = violations.len().saturating_sub(MAX_REPAIR_VIOLATIONS);
                    push_fmt(
                        &mut out,
                        format_args!("- ... and {extra} more violation(s)\n"),
                    );
                }
            }
        }
        out.push_str("\nRequired JSON Schema:\n");
        out.push_str(self.text.trim());
        out.push('\n');
        out
    }
}

pub fn extract_json_value(text: &str) -> Result<Value, ExtractError> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err(ExtractError::Empty);
    }
    let direct_err = match serde_json::from_str::<Value>(trimmed) {
        Ok(value) => return Ok(value),
        Err(error) => error.to_string(),
    };

    let blocks = fenced_blocks(trimmed);
    let mut json_tagged: Vec<Result<Value, String>> = Vec::new();
    let mut any_valid: Vec<Value> = Vec::new();

    for block in blocks {
        let is_json_lang = block.lang.eq_ignore_ascii_case("json");
        let parsed = serde_json::from_str::<Value>(block.body.trim()).map_err(|e| e.to_string());
        if is_json_lang {
            json_tagged.push(parsed);
        } else if block.lang.is_empty()
            && let Ok(val) = parsed
        {
            any_valid.push(val);
        }
    }

    if json_tagged.len() > 1 {
        return Err(ExtractError::MultipleJsonBlocks {
            count: json_tagged.len(),
        });
    }
    if let Some(only) = json_tagged.into_iter().next() {
        return only.map_err(|detail| ExtractError::InvalidJson { detail });
    }
    if any_valid.len() > 1 {
        return Err(ExtractError::MultipleJsonBlocks {
            count: any_valid.len(),
        });
    }
    if let Some(only) = any_valid.into_iter().next() {
        return Ok(only);
    }

    Err(ExtractError::InvalidJson { detail: direct_err })
}

struct FencedBlock<'a> {
    lang: &'a str,
    body: String,
}

fn fenced_blocks(text: &str) -> Vec<FencedBlock<'_>> {
    let mut blocks = Vec::new();
    let mut active: Option<(&str, usize)> = None;
    let mut active_body = String::new();

    for line in text.lines() {
        let trimmed = line.trim();
        let ticks = trimmed.bytes().take_while(|&b| b == b'`').count();
        if let Some((lang, fence_len)) = active {
            if ticks >= fence_len && ticks == trimmed.len() {
                blocks.push(FencedBlock {
                    lang,
                    body: std::mem::take(&mut active_body),
                });
                active = None;
            } else {
                if !active_body.is_empty() {
                    active_body.push('\n');
                }
                active_body.push_str(line);
            }
        } else if ticks >= 3
            && let Some(rest) = trimmed.get(ticks..)
            && !rest.contains('`')
        {
            let lang = rest.split_whitespace().next().unwrap_or("");
            active = Some((lang, ticks));
            active_body.clear();
        }
    }
    blocks
}

fn check_schema(root: &Value, node: &Value, at: &str, depth: usize) -> Result<(), SchemaError> {
    if depth > MAX_SCHEMA_DEPTH {
        return Err(SchemaError::InvalidSchema {
            pointer: at.to_owned(),
            detail: format!("schema nesting exceeds {MAX_SCHEMA_DEPTH} levels"),
        });
    }
    if node.is_boolean() {
        return Ok(());
    }
    let Value::Object(object) = node else {
        return Err(SchemaError::InvalidSchema {
            pointer: at.to_owned(),
            detail: "a schema must be a JSON object or boolean".to_owned(),
        });
    };

    for key in sorted_keys(object) {
        let Some(value) = object.get(&key) else {
            continue;
        };
        let here = child_pointer(at, &key);
        match key.as_str() {
            "type" => check_type_keyword(value, &here)?,
            "enum" => {
                if value.as_array().is_none_or(Vec::is_empty) {
                    return Err(bad_schema(&here, "enum must be a non-empty array"));
                }
            }
            "properties" | "$defs" | "definitions" => {
                let Value::Object(members) = value else {
                    return Err(bad_schema(
                        &here,
                        &format!("{key} must be an object of schemas"),
                    ));
                };
                for name in sorted_keys(members) {
                    if let Some(member) = members.get(&name) {
                        check_schema(root, member, &child_pointer(&here, &name), depth + 1)?;
                    }
                }
            }
            "required" => {
                let ok = value
                    .as_array()
                    .is_some_and(|items| items.iter().all(Value::is_string));
                if !ok {
                    return Err(bad_schema(&here, "required must be an array of strings"));
                }
            }
            "items" | "additionalProperties" | "not" => {
                check_schema(root, value, &here, depth + 1)?;
            }
            "allOf" | "anyOf" | "oneOf" => {
                let Some(options) = value.as_array() else {
                    return Err(bad_schema(
                        &here,
                        &format!("{key} must be a non-empty array of schemas"),
                    ));
                };
                if options.is_empty() {
                    return Err(bad_schema(
                        &here,
                        &format!("{key} must be a non-empty array of schemas"),
                    ));
                }
                for (index, option) in options.iter().enumerate() {
                    check_schema(root, option, &format!("{here}/{index}"), depth + 1)?;
                }
            }
            "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties"
            | "maxProperties" => {
                if value.as_u64().is_none() {
                    return Err(bad_schema(
                        &here,
                        &format!("{key} must be a non-negative integer"),
                    ));
                }
            }
            "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                if value.as_f64().is_none() {
                    return Err(bad_schema(&here, &format!("{key} must be a number")));
                }
            }
            "uniqueItems" => {
                if !value.is_boolean() {
                    return Err(bad_schema(&here, "uniqueItems must be a boolean"));
                }
            }
            "$ref" => {
                let Some(reference) = value.as_str() else {
                    return Err(bad_schema(&here, "$ref must be a string"));
                };
                if resolve_local_ref(root, reference).is_none() {
                    return Err(bad_schema(
                        &here,
                        &format!("local $ref `{reference}` does not resolve inside this schema"),
                    ));
                }
            }
            "const" => {}
            other if METADATA_KEYWORDS.contains(&other) => {}
            other => {
                return Err(bad_schema(
                    &here,
                    &format!("unsupported schema keyword `{other}`"),
                ));
            }
        }
    }
    Ok(())
}

fn check_type_keyword(value: &Value, at: &str) -> Result<(), SchemaError> {
    match value {
        Value::String(name) if TYPE_NAMES.contains(&name.as_str()) => Ok(()),
        Value::Array(names) if !names.is_empty() => {
            let mut seen = BTreeSet::new();
            for item in names {
                let Some(name) = item.as_str() else {
                    return Err(bad_schema(at, "type array entries must be strings"));
                };
                if !TYPE_NAMES.contains(&name) {
                    return Err(bad_schema(
                        at,
                        &format!("type must be one of {}", TYPE_NAMES.join(", ")),
                    ));
                }
                if !seen.insert(name) {
                    return Err(bad_schema(
                        at,
                        &format!("type array lists `{name}` more than once"),
                    ));
                }
            }
            Ok(())
        }
        Value::Null
        | Value::Bool(_)
        | Value::Number(_)
        | Value::String(_)
        | Value::Array(_)
        | Value::Object(_) => Err(bad_schema(
            at,
            &format!(
                "type must be one of {} or an array of them",
                TYPE_NAMES.join(", ")
            ),
        )),
    }
}

fn bad_schema(pointer: &str, detail: &str) -> SchemaError {
    SchemaError::InvalidSchema {
        pointer: pointer.to_owned(),
        detail: detail.to_owned(),
    }
}

fn resolve_local_ref<'a>(root: &'a Value, reference: &str) -> Option<&'a Value> {
    if reference == "#" {
        return Some(root);
    }
    let pointer = reference.strip_prefix("#/")?;
    let mut current = root;
    for raw_part in pointer.split('/') {
        let part = unescape_pointer(raw_part);
        current = match current {
            Value::Object(map) => map.get(&part)?,
            Value::Array(items) => {
                let index: usize = part.parse().ok()?;
                items.get(index)?
            }
            Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => return None,
        };
    }
    Some(current)
}

fn validate_node(
    root: &Value,
    schema: &Value,
    value: &Value,
    at: &str,
    depth: usize,
    ref_stack: &mut Vec<(String, String)>,
    violations: &mut Vec<SchemaViolation>,
) {
    if violations.len() >= MAX_VIOLATIONS {
        return;
    }
    if depth > MAX_EVAL_DEPTH {
        push_violation(
            violations,
            at,
            "validation exceeded maximum recursion depth".to_owned(),
        );
        return;
    }
    match schema {
        Value::Bool(false) => {
            push_violation(
                violations,
                at,
                "value is disallowed by false schema".to_owned(),
            );
        }
        Value::Object(rules) => {
            validate_rules(root, rules, value, at, depth, ref_stack, violations);
        }
        Value::Null | Value::Bool(true) | Value::Number(_) | Value::String(_) | Value::Array(_) => {
        }
    }
}

fn validate_rules(
    root: &Value,
    rules: &Map<String, Value>,
    value: &Value,
    at: &str,
    depth: usize,
    ref_stack: &mut Vec<(String, String)>,
    violations: &mut Vec<SchemaViolation>,
) {
    if let Some(reference) = rules.get("$ref").and_then(Value::as_str) {
        if ref_stack
            .iter()
            .any(|(seen_at, seen_ref)| seen_at == at && seen_ref == reference)
        {
            push_violation(
                violations,
                at,
                format!("cyclic $ref `{reference}` cannot be evaluated at this value"),
            );
            return;
        }
        if let Some(target) = resolve_local_ref(root, reference) {
            ref_stack.push((at.to_owned(), reference.to_owned()));
            validate_node(root, target, value, at, depth + 1, ref_stack, violations);
            ref_stack.pop();
        }
    }

    if let Some(type_val) = rules.get("type") {
        validate_type(type_val, value, at, violations);
    }
    if let Some(options) = rules.get("enum").and_then(Value::as_array)
        && !options.contains(value)
    {
        push_violation(
            violations,
            at,
            format!("must be one of {}", render_values(options)),
        );
    }
    if let Some(wanted) = rules.get("const")
        && wanted != value
    {
        push_violation(violations, at, format!("must equal {wanted}"));
    }

    validate_scalar_bounds(rules, value, at, violations);

    match value {
        Value::Object(members) => {
            validate_object(root, rules, members, at, depth, ref_stack, violations);
        }
        Value::Array(items) => {
            validate_array(root, rules, items, at, depth, ref_stack, violations);
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {}
    }

    validate_combinators(root, rules, value, at, depth, ref_stack, violations);
}

fn validate_scalar_bounds(
    rules: &Map<String, Value>,
    value: &Value,
    at: &str,
    violations: &mut Vec<SchemaViolation>,
) {
    if let Some(text) = value.as_str() {
        let chars = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
        if let Some(min) = rules.get("minLength").and_then(Value::as_u64)
            && chars < min
        {
            push_violation(
                violations,
                at,
                format!("string length {chars} is shorter than minLength {min}"),
            );
        }
        if let Some(max) = rules.get("maxLength").and_then(Value::as_u64)
            && chars > max
        {
            push_violation(
                violations,
                at,
                format!("string length {chars} exceeds maxLength {max}"),
            );
        }
    }

    if let Some(number) = value.as_f64() {
        if let Some(min) = rules.get("minimum").and_then(Value::as_f64)
            && number < min
        {
            push_violation(
                violations,
                at,
                format!("number {number} is less than minimum {min}"),
            );
        }
        if let Some(max) = rules.get("maximum").and_then(Value::as_f64)
            && number > max
        {
            push_violation(
                violations,
                at,
                format!("number {number} exceeds maximum {max}"),
            );
        }
        if let Some(min) = rules.get("exclusiveMinimum").and_then(Value::as_f64)
            && number <= min
        {
            push_violation(
                violations,
                at,
                format!("number {number} must be strictly greater than {min}"),
            );
        }
        if let Some(max) = rules.get("exclusiveMaximum").and_then(Value::as_f64)
            && number >= max
        {
            push_violation(
                violations,
                at,
                format!("number {number} must be strictly less than {max}"),
            );
        }
    }
}

fn validate_combinators(
    root: &Value,
    rules: &Map<String, Value>,
    value: &Value,
    at: &str,
    depth: usize,
    ref_stack: &mut Vec<(String, String)>,
    violations: &mut Vec<SchemaViolation>,
) {
    if let Some(all_of) = rules.get("allOf").and_then(Value::as_array) {
        for sub in all_of {
            validate_node(root, sub, value, at, depth + 1, ref_stack, violations);
        }
    }
    if let Some(any_of) = rules.get("anyOf").and_then(Value::as_array) {
        let matched = any_of
            .iter()
            .any(|sub| matches_subschema(root, sub, value, at, depth + 1, ref_stack));
        if !matched {
            push_violation(
                violations,
                at,
                "matches none of the allowed `anyOf` schemas".to_owned(),
            );
        }
    }
    if let Some(one_of) = rules.get("oneOf").and_then(Value::as_array) {
        let count = one_of
            .iter()
            .filter(|sub| matches_subschema(root, sub, value, at, depth + 1, ref_stack))
            .count();
        if count != 1 {
            push_violation(
                violations,
                at,
                format!("must match exactly one `oneOf` schema (matched {count})"),
            );
        }
    }
    if let Some(not_schema) = rules.get("not")
        && matches_subschema(root, not_schema, value, at, depth + 1, ref_stack)
    {
        push_violation(violations, at, "must not match the `not` schema".to_owned());
    }
}

fn matches_subschema(
    root: &Value,
    sub: &Value,
    value: &Value,
    at: &str,
    depth: usize,
    ref_stack: &mut Vec<(String, String)>,
) -> bool {
    let mut probe = Vec::new();
    validate_node(root, sub, value, at, depth, ref_stack, &mut probe);
    probe.is_empty()
}

fn validate_type(type_val: &Value, value: &Value, at: &str, violations: &mut Vec<SchemaViolation>) {
    match type_val {
        Value::String(name) => {
            if !has_type(value, name) {
                push_violation(
                    violations,
                    at,
                    format!("expected {name}, got {}", type_of(value)),
                );
            }
        }
        Value::Array(names) => {
            let ok = names
                .iter()
                .filter_map(Value::as_str)
                .any(|name| has_type(value, name));
            if !ok {
                let allowed: Vec<&str> = names.iter().filter_map(Value::as_str).collect();
                push_violation(
                    violations,
                    at,
                    format!(
                        "expected one of [{}], got {}",
                        allowed.join(", "),
                        type_of(value)
                    ),
                );
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::Object(_) => {}
    }
}

fn validate_object(
    root: &Value,
    rules: &Map<String, Value>,
    members: &Map<String, Value>,
    at: &str,
    depth: usize,
    ref_stack: &mut Vec<(String, String)>,
    violations: &mut Vec<SchemaViolation>,
) {
    let count = u64::try_from(members.len()).unwrap_or(u64::MAX);
    if let Some(min) = rules.get("minProperties").and_then(Value::as_u64)
        && count < min
    {
        push_violation(
            violations,
            at,
            format!("object has {count} properties, fewer than minProperties {min}"),
        );
    }
    if let Some(max) = rules.get("maxProperties").and_then(Value::as_u64)
        && count > max
    {
        push_violation(
            violations,
            at,
            format!("object has {count} properties, more than maxProperties {max}"),
        );
    }

    if let Some(required) = rules.get("required").and_then(Value::as_array) {
        let mut req_names: Vec<&str> = required.iter().filter_map(Value::as_str).collect();
        sort::ord(&mut req_names);
        for name in req_names {
            if !members.contains_key(name) {
                push_violation(
                    violations,
                    at,
                    format!("missing required property {name:?}"),
                );
            }
        }
    }

    let declared = rules.get("properties").and_then(Value::as_object);
    let additional = rules.get("additionalProperties");

    for name in sorted_keys(members) {
        let Some(member) = members.get(&name) else {
            continue;
        };
        let member_at = child_pointer(at, &name);
        if let Some(prop_schema) = declared.and_then(|props| props.get(&name)) {
            validate_node(
                root,
                prop_schema,
                member,
                &member_at,
                depth + 1,
                ref_stack,
                violations,
            );
        } else if let Some(extra_schema) = additional {
            if extra_schema == &Value::Bool(false) {
                push_violation(
                    violations,
                    at,
                    format!("unexpected property {name:?} (additionalProperties is false)"),
                );
            } else {
                validate_node(
                    root,
                    extra_schema,
                    member,
                    &member_at,
                    depth + 1,
                    ref_stack,
                    violations,
                );
            }
        }
    }
}

fn validate_array(
    root: &Value,
    rules: &Map<String, Value>,
    items: &[Value],
    at: &str,
    depth: usize,
    ref_stack: &mut Vec<(String, String)>,
    violations: &mut Vec<SchemaViolation>,
) {
    let count = u64::try_from(items.len()).unwrap_or(u64::MAX);
    if let Some(min) = rules.get("minItems").and_then(Value::as_u64)
        && count < min
    {
        push_violation(
            violations,
            at,
            format!("array has {count} items, fewer than minItems {min}"),
        );
    }
    if let Some(max) = rules.get("maxItems").and_then(Value::as_u64)
        && count > max
    {
        push_violation(
            violations,
            at,
            format!("array has {count} items, more than maxItems {max}"),
        );
    }
    if rules.get("uniqueItems") == Some(&Value::Bool(true)) {
        for i in 0..items.len() {
            if let Some(a) = items.get(i)
                && items.get(i + 1..).is_some_and(|rest| rest.contains(a))
            {
                push_violation(
                    violations,
                    at,
                    format!("array contains duplicate item at index {i} (uniqueItems is true)"),
                );
                break;
            }
        }
    }
    if let Some(item_schema) = rules.get("items") {
        for (index, item) in items.iter().enumerate() {
            if violations.len() >= MAX_VIOLATIONS {
                break;
            }
            validate_node(
                root,
                item_schema,
                item,
                &format!("{at}/{index}"),
                depth + 1,
                ref_stack,
                violations,
            );
        }
    }
}

fn push_violation(violations: &mut Vec<SchemaViolation>, at: &str, detail: String) {
    if violations.len() < MAX_VIOLATIONS {
        violations.push(SchemaViolation {
            pointer: at.to_owned(),
            detail,
        });
    }
}

fn sorted_keys(object: &Map<String, Value>) -> Vec<String> {
    let mut keys: Vec<String> = object.keys().cloned().collect();
    sort::ord(&mut keys);
    keys
}

fn child_pointer(parent: &str, key: &str) -> String {
    let escaped = key.replace('~', "~0").replace('/', "~1");
    format!("{parent}/{escaped}")
}

fn unescape_pointer(part: &str) -> String {
    part.replace("~1", "/").replace("~0", "~")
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
        Value::Number(number) if number.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

fn render_values(values: &[Value]) -> String {
    values
        .iter()
        .map(Value::to_string)
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests;
