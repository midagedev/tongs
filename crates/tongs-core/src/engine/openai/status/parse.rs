use serde::Serialize;
use serde_json::{Map, Value};

use super::Unreadable;
use crate::engine::openai::props::Props;
use crate::units::{Bytes, Millis, Tokens};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Health {
    pub status: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PropsView {
    pub model_alias: Option<String>,
    pub model_path: Option<String>,
    pub build_info: Option<String>,
    pub n_ctx: Option<Tokens>,
    pub total_slots: Option<u64>,
    pub supports_tools: Option<bool>,
    pub supports_parallel_tool_calls: Option<bool>,
    pub vision: Option<bool>,
    pub is_sleeping: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SlotView {
    pub id: u64,
    pub is_processing: Option<bool>,
    pub n_ctx: Option<Tokens>,
    pub n_decoded: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SlotsView {
    pub slots: Vec<SlotView>,
    pub unreadable: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct CacheRam {
    pub limit_bytes: Bytes,
    pub used_bytes: Bytes,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheEntry {
    pub id: String,
    pub kind: Option<String>,
    pub tokens: Option<Tokens>,
    pub state: Option<String>,
    pub name: Option<String>,
    pub pinned: Option<bool>,
    pub age_ms: Option<Millis>,
    pub ttl_left_ms: Option<Millis>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheView {
    pub ram: Option<CacheRam>,
    pub ttl_ms: Option<Millis>,
    pub entries: Vec<CacheEntry>,
    pub unreadable: usize,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheFile {
    pub file: String,
    pub loadable: Option<bool>,
    pub reason: Option<String>,
    pub entries: Option<usize>,
    pub tokens: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CacheFilesView {
    pub files: Vec<CacheFile>,
    pub unreadable: usize,
    pub more: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaVersion {
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaModel {
    pub name: String,
    pub size: Option<Bytes>,
    pub size_vram: Option<Bytes>,
    pub expires_at: Option<String>,
    pub context_length: Option<Tokens>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OllamaModels {
    pub models: Vec<OllamaModel>,
    pub unreadable: usize,
}

fn document(body: &[u8]) -> Result<Value, Unreadable> {
    serde_json::from_slice(body).map_err(Unreadable::NotJson)
}

fn object_of(document: &Value) -> Result<&Map<String, Value>, Unreadable> {
    document.as_object().ok_or(Unreadable::Shape {
        wanted: "a JSON object",
    })
}

fn list_of<'a>(
    top: &'a Map<String, Value>,
    field: &'static str,
) -> Result<&'a [Value], Unreadable> {
    top.get(field)
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .ok_or(Unreadable::Missing { field })
}

fn text_of(object: &Map<String, Value>, field: &str) -> Option<String> {
    object.get(field).and_then(Value::as_str).map(str::to_owned)
}

fn whole_of(object: &Map<String, Value>, field: &str) -> Option<u64> {
    object.get(field).and_then(Value::as_u64)
}

fn tokens_of(object: &Map<String, Value>, field: &str) -> Option<Tokens> {
    whole_of(object, field).map(Tokens::new)
}

fn bytes_of(object: &Map<String, Value>, field: &str) -> Option<Bytes> {
    whole_of(object, field).map(Bytes::new)
}

fn flag_of(object: &Map<String, Value>, field: &str) -> Option<bool> {
    object.get(field).and_then(Value::as_bool)
}

fn millis_of_seconds(object: &Map<String, Value>, field: &str) -> Option<Millis> {
    let seconds = object.get(field).and_then(Value::as_f64)?;
    super::metrics::Sample::Number(seconds)
        .thousandths()
        .map(Millis::new)
}

fn each<T>(list: &[Value], read: impl Fn(&Map<String, Value>) -> Option<T>) -> (Vec<T>, usize) {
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

pub(super) fn health(body: &[u8]) -> Result<Health, Unreadable> {
    let document = document(body)?;
    let top = object_of(&document)?;
    let status = text_of(top, "status").ok_or(Unreadable::Missing { field: "status" })?;
    Ok(Health { status })
}

pub(super) fn props(body: &[u8]) -> Result<PropsView, Unreadable> {
    let props = Props::parse(body).map_err(Unreadable::Props)?;
    let declared = props.declaration();
    Ok(PropsView {
        model_alias: declared.model_alias,
        model_path: props.model_path().map(str::to_owned),
        build_info: declared.build,
        n_ctx: declared.window,
        total_slots: declared.slots,
        supports_tools: declared.tools,
        supports_parallel_tool_calls: declared.parallel_tools,
        vision: declared.vision,
        is_sleeping: props.is_sleeping(),
    })
}

pub(super) fn slots(body: &[u8]) -> Result<SlotsView, Unreadable> {
    let document = document(body)?;
    let list = document.as_array().ok_or(Unreadable::Shape {
        wanted: "a JSON array",
    })?;
    let (slots, unreadable) = each(list, |slot| {
        let next = slot.get("next_token").and_then(Value::as_object);
        Some(SlotView {
            id: whole_of(slot, "id")?,
            is_processing: flag_of(slot, "is_processing"),
            n_ctx: tokens_of(slot, "n_ctx"),
            n_decoded: next.and_then(|next| whole_of(next, "n_decoded")),
        })
    });
    Ok(SlotsView { slots, unreadable })
}

pub(super) fn cache(body: &[u8]) -> Result<CacheView, Unreadable> {
    let document = document(body)?;
    let top = object_of(&document)?;
    let (entries, unreadable) = each(list_of(top, "entries")?, |entry| {
        Some(CacheEntry {
            id: text_of(entry, "id")?,
            kind: text_of(entry, "kind"),
            tokens: tokens_of(entry, "tokens"),
            state: text_of(entry, "state"),
            name: text_of(entry, "name"),
            pinned: flag_of(entry, "pinned"),
            age_ms: millis_of_seconds(entry, "age_s"),
            ttl_left_ms: millis_of_seconds(entry, "ttl_left_s"),
        })
    });
    let ram = top.get("ram").and_then(Value::as_object).and_then(|ram| {
        Some(CacheRam {
            limit_bytes: bytes_of(ram, "limit_bytes")?,
            used_bytes: bytes_of(ram, "used_bytes")?,
        })
    });
    Ok(CacheView {
        ram,
        ttl_ms: millis_of_seconds(top, "ttl_s"),
        entries,
        unreadable,
    })
}

pub(super) fn cache_files(body: &[u8]) -> Result<CacheFilesView, Unreadable> {
    let document = document(body)?;
    let top = object_of(&document)?;
    let (files, unreadable) = each(list_of(top, "files")?, |file| {
        let held = file.get("entries").and_then(Value::as_array);
        let tokens = held.and_then(|list| {
            list.iter().try_fold(Tokens::new(0), |sum, entry| {
                sum.checked_add(tokens_of(entry.as_object()?, "tokens")?)
            })
        });
        Some(CacheFile {
            file: text_of(file, "file")?,
            loadable: flag_of(file, "loadable"),
            reason: text_of(file, "reason"),
            entries: held.map(Vec::len),
            tokens,
        })
    });
    Ok(CacheFilesView {
        files,
        unreadable,
        more: top.get("next").is_some_and(Value::is_string),
    })
}

pub(super) fn ollama_version(body: &[u8]) -> Result<OllamaVersion, Unreadable> {
    let document = document(body)?;
    let top = object_of(&document)?;
    let version = text_of(top, "version").ok_or(Unreadable::Missing { field: "version" })?;
    Ok(OllamaVersion { version })
}

pub(super) fn ollama_models(body: &[u8]) -> Result<OllamaModels, Unreadable> {
    let document = document(body)?;
    let top = object_of(&document)?;
    let (models, unreadable) = each(list_of(top, "models")?, |model| {
        Some(OllamaModel {
            name: text_of(model, "name")?,
            size: bytes_of(model, "size"),
            size_vram: bytes_of(model, "size_vram"),
            expires_at: text_of(model, "expires_at"),
            context_length: tokens_of(model, "context_length"),
        })
    });
    Ok(OllamaModels { models, unreadable })
}
