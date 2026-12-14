use serde_json::{Map, Value};

use super::Unreadable;
use crate::units::{Bytes, Millis, Tokens};

// PIN(2026-12-14): 2^53, the largest span in which every whole number is an exact f64.
const EXACT_SPAN: f64 = 9_007_199_254_740_992.0;

pub(super) type Object = Map<String, Value>;

pub(super) fn document(body: &[u8]) -> Result<Value, Unreadable> {
    serde_json::from_slice(body).map_err(Unreadable::NotJson)
}

pub(super) fn props_document(body: &[u8]) -> Result<Value, Unreadable> {
    serde_json::from_slice(body).map_err(|source| Unreadable::NotProps(source.to_string()))
}

pub(super) fn object(document: &Value) -> Result<&Object, Unreadable> {
    document.as_object().ok_or(Unreadable::Shape {
        wanted: "a JSON object",
    })
}

pub(super) fn array(document: &Value) -> Result<&[Value], Unreadable> {
    document
        .as_array()
        .map(Vec::as_slice)
        .ok_or(Unreadable::Shape {
            wanted: "a JSON array",
        })
}

pub(super) fn list<'a>(top: &'a Object, field: &'static str) -> Result<&'a [Value], Unreadable> {
    items(top, field).ok_or(Unreadable::Missing { field })
}

pub(super) fn items<'a>(top: &'a Object, field: &str) -> Option<&'a [Value]> {
    top.get(field).and_then(Value::as_array).map(Vec::as_slice)
}

pub(super) fn within<'a>(top: &'a Object, field: &str) -> Option<&'a Object> {
    top.get(field).and_then(Value::as_object)
}

pub(super) fn text(object: &Object, field: &str) -> Option<String> {
    object.get(field).and_then(Value::as_str).map(str::to_owned)
}

pub(super) fn texts(object: &Object, field: &str) -> Option<Vec<String>> {
    items(object, field)?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

pub(super) fn whole(object: &Object, field: &str) -> Option<u64> {
    object.get(field).and_then(Value::as_u64)
}

pub(super) fn tokens(object: &Object, field: &str) -> Option<Tokens> {
    whole(object, field).map(Tokens::new)
}

pub(super) fn bytes(object: &Object, field: &str) -> Option<Bytes> {
    whole(object, field).map(Bytes::new)
}

pub(super) fn flag(object: &Object, field: &str) -> Option<bool> {
    object.get(field).and_then(Value::as_bool)
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the range check keeps the rounded value finite, not negative and below 2^53, where the conversion is exact"
)]
pub(super) fn seconds(object: &Object, field: &str) -> Option<Millis> {
    let millis = (object.get(field).and_then(Value::as_f64)? * 1_000.0).round();
    (0.0..EXACT_SPAN)
        .contains(&millis)
        .then_some(Millis::new(millis.trunc() as u64))
}

pub(super) fn each<T>(list: &[Value], read: impl Fn(&Object) -> Option<T>) -> (Vec<T>, usize) {
    let mut kept = Vec::new();
    let mut unreadable = 0;
    for entry in list {
        match entry.as_object().and_then(&read) {
            Some(item) => kept.push(item),
            None => unreadable += 1,
        }
    }
    (kept, unreadable)
}
