use serde_json::{Value, json};

pub const LLAMA_SLOTS_IDLE: &str =
    r#"[{"id":0,"n_ctx":16384,"speculative":false,"is_processing":false}]"#;

pub const LLAMA_SLOTS_BUSY: &str = r#"[{"id":0,"n_ctx":16384,"speculative":false,"is_processing":true,"next_token":{"has_next_token":true,"has_new_line":false,"n_remain":-1,"n_decoded":57}},{"id":1,"n_ctx":16384,"speculative":false,"is_processing":false}]"#;

pub const LLAMA_PROPS: &str = r#"{"default_generation_settings":{"n_ctx":16384},"total_slots":2,"model_alias":"qwen3-8b","model_path":"/models/qwen3-8b-q4_k_m.gguf","modalities":{"vision":false,"video":false,"audio":false},"chat_template_caps":{"supports_tools":true,"supports_parallel_tool_calls":true},"build_info":"b13129-79fb30779","is_sleeping":false}"#;

pub const LLAMA_HEALTH: &str = r#"{"status":"ok"}"#;

pub const LLAMA_METRICS: &str = "\
# HELP llamacpp:prompt_tokens_total Number of prompt tokens processed.
# TYPE llamacpp:prompt_tokens_total counter
llamacpp:prompt_tokens_total 1536
# HELP llamacpp:prompt_seconds_total Prompt process time
# TYPE llamacpp:prompt_seconds_total counter
llamacpp:prompt_seconds_total 3.2
# HELP llamacpp:tokens_predicted_total Number of generation tokens processed.
# TYPE llamacpp:tokens_predicted_total counter
llamacpp:tokens_predicted_total 412
# HELP llamacpp:prompt_tokens_seconds Average prompt throughput in tokens/s.
# TYPE llamacpp:prompt_tokens_seconds gauge
llamacpp:prompt_tokens_seconds 480
# HELP llamacpp:predicted_tokens_seconds Average generation throughput in tokens/s.
# TYPE llamacpp:predicted_tokens_seconds gauge
llamacpp:predicted_tokens_seconds 61.5
# HELP llamacpp:requests_processing Number of requests processing.
# TYPE llamacpp:requests_processing gauge
llamacpp:requests_processing 1
# HELP llamacpp:requests_deferred Number of requests deferred.
# TYPE llamacpp:requests_deferred gauge
llamacpp:requests_deferred 0
# HELP llamacpp:n_tokens_max High watermark of the context size observed.
# TYPE llamacpp:n_tokens_max counter
llamacpp:n_tokens_max 2048
# HELP llamacpp:kv_cache_usage_ratio KV-cache usage.
# TYPE llamacpp:kv_cache_usage_ratio gauge
llamacpp:kv_cache_usage_ratio 0.13
";

pub const BLOOMERY_CACHE: &str = r#"{"object":"cache","ram":{"limit_bytes":1048576,"used_bytes":56,"pinned_bytes":0},"ttl_s":600.0,"gave_back":null,"entries":[{"id":"s0","kind":"slot","slot":0,"tokens":10,"bytes":null,"state":"idle","age_s":0.002,"ttl_left_s":599.998},{"id":"p0","kind":"prompt","tokens":10,"bytes":56,"name":null,"parent":null,"parent_alive":null,"pinned":false,"shared_bytes":null,"own_bytes":null,"age_s":0.003,"ttl_left_s":599.997}]}"#;

pub const BLOOMERY_CACHE_FILES: &str = r#"{"object":"cache_files","files":[{"file":"warm.bcache","file_name":"warm.bcache","modified_unix":1765700000,"bytes":4096,"checksummed":true,"entries":[{"name":"system","tokens":812,"bytes":2048,"kind":"prompt","pinned":true,"draft_side":false},{"name":"repo","tokens":3100,"bytes":2048,"kind":"prompt","pinned":false,"draft_side":false}],"loadable":true},{"file":"old.bcache","file_name":"old.bcache","modified_unix":1765600000,"bytes":1024,"checksummed":true,"entries":[{"name":"scratch","tokens":50,"bytes":1024,"kind":"prompt","pinned":false,"draft_side":false}],"loadable":false,"reason":"mismatch","mismatch":["model"]}],"next":null}"#;

pub const OLLAMA_VERSION: &str = r#"{"version":"0.12.6"}"#;

pub const OLLAMA_PS: &str = r#"{"models":[{"name":"gemma4","model":"gemma4","size":6591830464,"digest":"c6eb396dbd5992bbe3f5cdb947e8bbc0ee413d7c17e2beaae69f5d569cf982eb","details":{"parent_model":"","format":"gguf","family":"gemma4","families":["gemma4"],"parameter_size":"8.0B","quantization_level":"Q4_K_M"},"expires_at":"2025-10-17T16:47:07.93355-07:00","size_vram":5333539264,"context_length":4096}]}"#;

#[must_use]
pub fn ollama_ps(name: &str, context_length: Option<usize>) -> String {
    let mut document: Value = serde_json::from_str(OLLAMA_PS).unwrap_or(Value::Null);
    if let Some(entry) = document
        .pointer_mut("/models/0")
        .and_then(Value::as_object_mut)
    {
        entry.insert("name".to_owned(), json!(name));
        entry.insert("model".to_owned(), json!(name));
        match context_length {
            Some(tokens) => entry.insert("context_length".to_owned(), json!(tokens)),
            None => entry.remove("context_length"),
        };
    }
    document.to_string()
}

pub const LOADING_MODEL: &str =
    r#"{"error":{"code":503,"message":"Loading model","type":"unavailable_error"}}"#;

pub const NOT_SUPPORTED: &str = r#"{"error":{"code":501,"message":"This server does not support metrics endpoint.","type":"not_supported_error"}}"#;
