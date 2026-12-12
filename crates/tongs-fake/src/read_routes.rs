//! The read routes: `GET /health` and `GET /v1/models`, in the shape of each dialect (`tests/shapes/*/01-health` and
//! `02-models`).

use bytes::Bytes;
use serde_json::{Value, json};

use crate::config::{Declares, ModelsRoute, PropsRoute};
use crate::dialect::{Dialect, Health, N_CTX};
use crate::wire::CREATED;

/// The `owned_by` of a model on OpenAI's wire.
// PIN(2026-12-09): the fake's own name; a hosted endpoint names its provider [u].
const OWNER: &str = "tongs-fake";

/// The body of `GET /health`, or `None` where the dialect has no such route.
pub(crate) fn health_json(dialect: Dialect) -> Option<Bytes> {
    match dialect.health() {
        Health::Absent => None,
        Health::Status => Some(Bytes::from_static(br#"{"status":"ok"}"#)),
        // One slot, and the fake answers one request at a time: it is idle whenever it can be asked.
        Health::StatusAndSlots => Some(Bytes::from_static(
            br#"{"status":"ok","slots_idle":1,"slots_processing":0}"#,
        )),
    }
}

/// The body of `GET /props`, or `None` where the route is absent (the default) or the dialect has no captured document.
///
/// It holds what a client reads to identify the server and to know whether it takes images (`model_alias`, the model's
/// path or facts, `modalities`, and the window when a test gives one), in the keys of the captured documents (`tests/shapes/*/03-props.body`) [m]; every other
/// key of a captured document is left out, and the fake has no template to send, so no `chat_template`. The numbers that
/// describe a real model are 0 and the strings empty, as in [`models_json`].
pub(crate) fn props_json(
    dialect: Dialect,
    route: PropsRoute,
    declares: &Declares,
    model: &str,
    window: Option<u64>,
) -> Option<Bytes> {
    let vision = match route {
        PropsRoute::Absent => return None,
        PropsRoute::Sees => Some(true),
        PropsRoute::NoImages => Some(false),
        PropsRoute::Silent => None,
    };
    let modalities = vision.map(|vision| json!({"vision": vision, "video": false, "audio": false}));
    let mut body = match dialect {
        Dialect::OpenAi => return None,
        Dialect::Llama => json!({
            "total_slots": 1,
            "model_alias": model,
            "model_path": model,
        }),
        Dialect::Bloomery => json!({
            "model_alias": model,
            "model_path": model,
            "model_name": model,
            "total_slots": 1,
            "engine": {
                "name": "bloomery",
                "version": "fake",
                "model": {"format": "gguf", "arch": "", "quant": "", "bytes": 0, "files": 0},
            },
        }),
    };
    if let Some(document) = body.as_object_mut() {
        if let Some(modalities) = modalities {
            document.insert("modalities".to_owned(), modalities);
        }
        if let Some(window) = window {
            document.insert(
                "default_generation_settings".to_owned(),
                json!({"n_ctx": window}),
            );
        }
    }
    if let Some(document) = body.as_object_mut() {
        declare(document, declares);
    }
    Some(Bytes::from(body.to_string()))
}

/// The body `GET /v1/models` answers with 200 as `route` says, or `None` where the route is absent: the 404 of a server
/// that has no list. [`ModelsRoute::Unreadable`] answers an array, which no dialect's list is.
pub(crate) fn models_body(
    dialect: Dialect,
    route: ModelsRoute,
    models: &[String],
) -> Option<Bytes> {
    match route {
        ModelsRoute::Listed => Some(models_json(dialect, models)),
        ModelsRoute::Absent => None,
        ModelsRoute::Unreadable => Some(Bytes::from_static(b"[]")),
    }
}

/// Adds the keys a test declared, each where the captured documents hold it.
fn declare(document: &mut serde_json::Map<String, Value>, declares: &Declares) {
    if let Some(window) = declares.window {
        document.insert(
            "default_generation_settings".to_owned(),
            json!({"n_ctx": window}),
        );
    }
    if let Some(build) = &declares.build {
        document.insert("build_info".to_owned(), json!(build));
    }
    if let Some(slots) = declares.slots {
        document.insert("total_slots".to_owned(), json!(slots));
    }
    if let Some(caps) = declares.caps {
        document.insert(
            "chat_template_caps".to_owned(),
            json!({
                "supports_tools": caps.tools,
                "supports_tool_calls": caps.tools,
                "supports_parallel_tool_calls": caps.parallel,
            }),
        );
    }
    if let Some(thinking_off) = &declares.thinking_off {
        document.insert("thinking_off".to_owned(), json!(thinking_off));
    }
    if let Some(budget) = &declares.reasoning_budget {
        document.insert("reasoning_budget".to_owned(), json!(budget));
    }
}

/// The body of `GET /v1/models`: the models the server lists. The numbers that describe a real model (its vocabulary,
/// its parameters, its size) are 0 and the strings empty: the fake has no weights. The window is [`N_CTX`].
pub(crate) fn models_json(dialect: Dialect, models: &[String]) -> Bytes {
    let body = match dialect {
        Dialect::OpenAi => json!({"data": openai_data(models), "object": "list"}),
        Dialect::Bloomery => json!({
            "models": models.iter().map(|id| json!({"name": id, "model": id})).collect::<Vec<_>>(),
            "object": "list",
            "data": models.iter().map(|id| bloomery_model(id)).collect::<Vec<_>>(),
        }),
        Dialect::Llama => json!({
            "models": models.iter().map(|id| llama_entry(id)).collect::<Vec<_>>(),
            "object": "list",
            "data": models.iter().map(|id| llama_model(id)).collect::<Vec<_>>(),
        }),
    };
    Bytes::from(body.to_string())
}

fn openai_data(models: &[String]) -> Vec<Value> {
    models
        .iter()
        .map(|id| json!({"created": CREATED, "id": id, "object": "model", "owned_by": OWNER}))
        .collect()
}

fn bloomery_model(id: &str) -> Value {
    json!({
        "id": id,
        "object": "model",
        "created": CREATED,
        "owned_by": "bloomery",
        "meta": {"n_vocab": 0, "n_ctx_train": N_CTX},
        "max_model_len": N_CTX,
    })
}

/// An entry of `llama-server`'s Ollama-style `models` list.
fn llama_entry(id: &str) -> Value {
    json!({
        "name": id,
        "model": id,
        "modified_at": "",
        "size": "",
        "digest": "",
        "type": "model",
        "description": "",
        "tags": [""],
        "capabilities": ["completion"],
        "parameters": "",
        "details": {
            "parent_model": "",
            "format": "gguf",
            "family": "",
            "families": [""],
            "parameter_size": "",
            "quantization_level": "",
        },
    })
}

fn llama_model(id: &str) -> Value {
    json!({
        "id": id,
        "aliases": [id],
        "tags": [],
        "object": "model",
        "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]},
        "created": CREATED,
        "owned_by": "llamacpp",
        "meta": {
            "vocab_type": 0,
            "n_vocab": 0,
            "n_ctx": N_CTX,
            "n_ctx_train": N_CTX,
            "n_embd": 0,
            "n_params": 0,
            "size": 0,
            "ftype": "",
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_captured_servers_have_a_health_route() {
        assert_eq!(
            health_json(Dialect::OpenAi),
            None,
            "OpenAI's wire has no /health"
        );
        assert_eq!(
            health_json(Dialect::Llama),
            Some(Bytes::from_static(br#"{"status":"ok"}"#)),
            "llama-server answers a status"
        );
        assert_eq!(
            health_json(Dialect::Bloomery),
            Some(Bytes::from_static(
                br#"{"status":"ok","slots_idle":1,"slots_processing":0}"#
            )),
            "bloomery adds its slots"
        );
    }

    #[test]
    fn every_dialect_lists_each_model_by_id_in_order() {
        let ids = vec!["alpha".to_owned(), "beta".to_owned()];
        for dialect in [Dialect::OpenAi, Dialect::Llama, Dialect::Bloomery] {
            let body: Value =
                serde_json::from_slice(&models_json(dialect, &ids)).unwrap_or(Value::Null);
            let listed: Vec<&str> = body
                .get("data")
                .and_then(Value::as_array)
                .map(|data| {
                    data.iter()
                        .filter_map(|model| model.get("id").and_then(Value::as_str))
                        .collect()
                })
                .unwrap_or_default();
            assert_eq!(listed, ["alpha", "beta"], "{dialect:?}: data[].id in order");
        }
    }
}
