//! The captured responses of two real servers (`tests/shapes`, README there), read from disk: what the wire client must
//! make of bytes a server really sent. Nothing here reaches a server.
//!
//! The expected counts are the output of `tools/live/shapes.sh counts tests/shapes/bloomery tests/shapes/llama
//! tests/shapes/bloomery-inkling2` (a jq program over the same files, not this crate's reader), copied into [`COUNTS`].
//! The 35 rows are every chat step the three sets hold that answered 200.

use std::path::PathBuf;

use serde_json::{Value, json};

use super::super::stream::{Input, Machine};
use super::super::{Completion, Reused, ServerError, Tokens};
use super::support::{Recorder, Res};

/// The sets, by directory name under `tests/shapes`.
pub(in crate::engine::openai) const SETS: [&str; 3] = ["bloomery", "llama", "bloomery-inkling2"];

/// A captured file, by set and name.
///
/// # Errors
///
/// The path and the cause, when the file cannot be read.
pub(in crate::engine::openai) fn read(set: &str, file: &str) -> Res<Vec<u8>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/shapes")
        .join(set)
        .join(file);
    std::fs::read(&path).map_err(|cause| format!("{}: {cause}", path.display()).into())
}

/// One row of `shapes.sh counts`: the set, the step, `usage.prompt_tokens`, `usage.prompt_tokens_details.cached_tokens`,
/// `timings.prompt_n`, `timings.cache_n`.
type Row = (&'static str, &'static str, u64, u64, u64, u64);

#[rustfmt::skip]
const COUNTS: [Row; 35] = [
    ("bloomery", "10-chat-cold", 45, 0, 45, 0),
    ("bloomery", "11-chat-stream-extend", 70, 53, 17, 53),
    ("bloomery", "12-chat-stream-repeat", 70, 69, 1, 69),
    ("bloomery", "13-chat-extend", 93, 75, 18, 75),
    ("bloomery", "14-chat-stream-differs", 45, 13, 32, 13),
    ("bloomery", "20-tool-call", 196, 0, 196, 0),
    ("bloomery", "21-tool-call-stream", 196, 158, 38, 158),
    ("bloomery", "22-tool-result-stream", 246, 221, 25, 221),
    ("bloomery", "30-thinking-stream", 38, 0, 38, 0),
    ("bloomery", "31-thinking", 38, 37, 1, 37),
    ("bloomery", "52-chat-cache-name", 56, 40, 16, 40),
    ("bloomery", "60-chat-for-save", 45, 44, 1, 44),
    ("bloomery", "67-chat-after-load", 70, 53, 17, 53),
    ("llama", "10-chat-cold", 45, 0, 45, 0),
    ("llama", "11-chat-stream-extend", 70, 52, 18, 52),
    ("llama", "12-chat-stream-repeat", 70, 66, 4, 66),
    ("llama", "13-chat-extend", 93, 74, 19, 74),
    ("llama", "14-chat-stream-differs", 45, 0, 45, 0),
    ("llama", "20-tool-call", 196, 0, 196, 0),
    ("llama", "21-tool-call-stream", 196, 192, 4, 192),
    ("llama", "22-tool-result-stream", 246, 221, 25, 221),
    ("llama", "30-thinking-stream", 38, 0, 38, 0),
    ("llama", "31-thinking", 38, 34, 4, 34),
    ("bloomery-inkling2", "10-chat-cold", 36, 0, 36, 0),
    ("bloomery-inkling2", "11-chat-stream-extend", 56, 44, 12, 44),
    ("bloomery-inkling2", "12-chat-stream-repeat", 56, 55, 1, 55),
    ("bloomery-inkling2", "13-chat-extend", 75, 61, 14, 61),
    ("bloomery-inkling2", "14-chat-stream-differs", 36, 0, 36, 0),
    ("bloomery-inkling2", "20-tool-call", 126, 0, 126, 0),
    ("bloomery-inkling2", "21-tool-call-stream", 126, 112, 14, 112),
    ("bloomery-inkling2", "22-tool-result-stream", 183, 126, 57, 126),
    ("bloomery-inkling2", "30-thinking-stream", 29, 0, 29, 0),
    ("bloomery-inkling2", "31-thinking", 29, 12, 17, 12),
    ("bloomery-inkling2", "60-chat-for-save", 36, 0, 36, 0),
    ("bloomery-inkling2", "67-chat-after-load", 56, 0, 56, 0),
];

/// The events of a captured body as JSON values: a stream's `data:` lines, or the one document a non-streamed answer is.
fn values(body: &[u8]) -> Res<Vec<Value>> {
    let text = std::str::from_utf8(body)?;
    if !text.starts_with("data: ") {
        return Ok(vec![serde_json::from_str(text)?]);
    }
    text.lines()
        .filter_map(|line| line.strip_prefix("data: "))
        .filter(|data| *data != "[DONE]")
        .map(|data| serde_json::from_str(data).map_err(Into::into))
        .collect()
}

/// A captured answer as the bytes of a stream: its events, then `[DONE]`. A non-streamed answer is one event; its
/// `usage`, `timings` and `finish_reason` are where a stream's last event holds them.
fn as_stream(values: &[Value]) -> Vec<u8> {
    let mut stream = Vec::new();
    for value in values {
        stream.extend_from_slice(b"data: ");
        stream.extend_from_slice(value.to_string().as_bytes());
        stream.extend_from_slice(b"\n\n");
    }
    stream.extend_from_slice(b"data: [DONE]\n\n");
    stream
}

/// Runs the wire client's stream reader over `bytes` and returns the completion it ends with.
fn decode(bytes: &[u8]) -> Res<(Completion, Recorder)> {
    let mut machine = Machine::default();
    let mut recorder = Recorder::default();
    let done = machine
        .step(Input::Chunk(bytes), &mut recorder)
        .map_err(|fault| format!("{fault:?}"))?
        .ok_or("the stream did not end")?;
    Ok((done, recorder))
}

/// What the stream reader must report for a row, from the table's `usage` columns.
fn reported(prompt: u64, cached: u64) -> Reused {
    Reused::Reported {
        prompt: Tokens::new(prompt),
        cached: Tokens::new(cached),
    }
}

/// `values` with `key` removed from every event that has it.
fn without(values: &[Value], key: &str) -> Vec<Value> {
    values
        .iter()
        .cloned()
        .map(|mut value| {
            if let Some(object) = value.as_object_mut() {
                object.remove(key);
            }
            value
        })
        .collect()
}

/// The last `path` an event holds, as a count: what an oracle that does not go through the stream reader says.
fn last_count(values: &[Value], pointer: &str) -> Option<u64> {
    values
        .iter()
        .filter_map(|value| value.pointer(pointer).and_then(Value::as_u64))
        .next_back()
}

#[test]
fn the_table_lists_every_chat_capture_that_answered_200() -> Res<()> {
    let mut found = 0;
    for set in SETS {
        let index = String::from_utf8(read(set, "index.tsv")?)?;
        for line in index.lines().skip(1) {
            let fields: Vec<&str> = line.split('\t').collect();
            let chat =
                fields.get(2) == Some(&"/v1/chat/completions") && fields.get(3) == Some(&"200");
            if chat {
                found += 1;
                let step = fields.first().ok_or("a row with no step")?;
                assert!(
                    COUNTS.iter().any(|row| row.0 == set && row.1 == *step),
                    "{set}/{step} answered 200 and has no row in COUNTS"
                );
            }
        }
    }
    assert_eq!(found, COUNTS.len(), "the rows of the three index files");
    Ok(())
}

#[test]
fn every_chat_capture_decodes_to_the_counts_the_table_states() -> Res<()> {
    for (set, step, prompt, cached, _, _) in COUNTS {
        let values = values(&read(set, &format!("{step}.body"))?)?;
        let (done, _) = decode(&as_stream(&values))?;
        assert_eq!(
            done.reused,
            reported(prompt, cached),
            "{set}/{step}: the counts from usage"
        );
        assert!(
            done.answer.finish.is_some(),
            "{set}/{step}: a finish reason"
        );
        let said = last_count(&values, "/usage/completion_tokens")
            .or_else(|| last_count(&values, "/timings/predicted_n"));
        assert_eq!(
            done.completion.map(Tokens::get),
            said,
            "{set}/{step}: the completion tokens, against a read of the JSON that does not use the reader"
        );
    }
    Ok(())
}

#[test]
fn without_usage_the_counts_come_from_timings_as_prompt_n_plus_cache_n() -> Res<()> {
    for (set, step, prompt, cached, prompt_n, cache_n) in COUNTS {
        let values = without(&values(&read(set, &format!("{step}.body"))?)?, "usage");
        let (done, _) = decode(&as_stream(&values))?;
        assert_eq!(
            done.reused,
            reported(prompt_n + cache_n, cache_n),
            "{set}/{step}: prompt_n + cache_n, cache_n"
        );
        assert_eq!(
            prompt_n + cache_n,
            prompt,
            "{set}/{step}: the table agrees with itself"
        );
        assert_eq!(
            cache_n, cached,
            "{set}/{step}: nor does the cache count move"
        );
        assert_eq!(
            done.completion.map(Tokens::get),
            last_count(&values, "/timings/predicted_n"),
            "{set}/{step}: the completion tokens from timings"
        );
    }
    Ok(())
}

#[test]
fn without_usage_or_timings_the_counts_are_none() -> Res<()> {
    for (set, step, ..) in COUNTS {
        let values = values(&read(set, &format!("{step}.body"))?)?;
        let bare = without(&without(&values, "usage"), "timings");
        let (done, _) = decode(&as_stream(&bare))?;
        assert_eq!(done.reused, Reused::NotReported, "{set}/{step}: no counts");
        assert_eq!(done.completion, None, "{set}/{step}: no completion tokens");
    }
    Ok(())
}

/// The captured stream of `step` in `set`, decoded.
fn streamed(set: &str, step: &str) -> Res<(Completion, Recorder)> {
    let body = read(set, &format!("{step}.body"))?;
    assert!(
        body.starts_with(b"data: "),
        "{set}/{step} is a stream, not a document"
    );
    decode(&body)
}

#[test]
fn a_streamed_tool_call_is_assembled_with_its_name_and_json_arguments() -> Res<()> {
    for set in SETS {
        let (done, deltas) = streamed(set, "21-tool-call-stream")?;
        let call = done.answer.calls.first().ok_or("no call in the answer")?;
        assert!(!call.name.is_empty(), "{set}: the call's name");
        let arguments: Value = serde_json::from_str(&call.arguments)?;
        assert!(
            arguments.is_object(),
            "{set}: the arguments are an object: {}",
            call.arguments
        );
        assert_eq!(
            done.answer.finish.as_deref(),
            Some("tool_calls"),
            "{set}: the finish reason"
        );
        assert!(
            deltas.0.iter().any(|line| line.starts_with("call 0 ")),
            "{set}: the sink saw the call open"
        );
        let joined: String = deltas
            .0
            .iter()
            .filter_map(|line| line.strip_prefix("args 0 "))
            .collect();
        assert_eq!(
            joined, call.arguments,
            "{set}: the argument deltas add up to the call's arguments"
        );
    }
    Ok(())
}

#[test]
fn a_streamed_thinking_turn_keeps_reasoning_and_text_apart() -> Res<()> {
    for set in SETS {
        let (done, deltas) = streamed(set, "30-thinking-stream")?;
        assert!(!done.answer.reasoning.is_empty(), "{set}: the reasoning");
        assert!(!done.answer.text.is_empty(), "{set}: the text");
        let last_reasoning = deltas
            .0
            .iter()
            .rposition(|line| line.starts_with("reasoning "));
        let first_text = deltas.0.iter().position(|line| line.starts_with("text "));
        assert!(
            matches!((last_reasoning, first_text), (Some(r), Some(t)) if r < t),
            "{set}: reasoning comes before the text"
        );
    }
    Ok(())
}

#[test]
fn the_non_streamed_tool_call_and_thinking_captures_hold_what_their_names_say() -> Res<()> {
    for set in SETS {
        let call = values(&read(set, "20-tool-call.body")?)?;
        assert!(
            call.iter().any(|v| v
                .pointer("/choices/0/message/tool_calls/0/function/name")
                .is_some()),
            "{set}/20-tool-call: a call in the message"
        );
        let thinking = values(&read(set, "31-thinking.body")?)?;
        assert!(
            thinking.iter().any(|v| {
                v.pointer("/choices/0/message/reasoning_content")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty())
            }),
            "{set}/31-thinking: reasoning in the message"
        );
    }
    Ok(())
}

/// The status a `.headers` file's first line names.
fn status_of(set: &str, step: &str) -> Res<u16> {
    let headers = String::from_utf8(read(set, &format!("{step}.headers"))?)?;
    let line = headers.lines().next().ok_or("an empty headers file")?;
    Ok(line
        .split(' ')
        .nth(1)
        .ok_or("no status in the first line")?
        .parse()?)
}

#[test]
fn every_chat_error_capture_is_read_as_the_servers_error() -> Res<()> {
    // (set, step, status, type, code, a word the message holds)
    let rows: [(&str, &str, u16, &str, &str, &str); 9] = [
        (
            "bloomery",
            "40-bad-messages",
            400,
            "invalid_request_error",
            "400",
            "messages",
        ),
        (
            "bloomery",
            "41-bad-json",
            400,
            "invalid_request_error",
            "400",
            "invalid JSON",
        ),
        (
            "bloomery",
            "54-chat-cache-unknown",
            404,
            "cache_not_found",
            "404",
            "no-such-cache",
        ),
        (
            "llama",
            "40-bad-messages",
            400,
            "invalid_request_error",
            "400",
            "messages",
        ),
        (
            "llama",
            "41-bad-json",
            400,
            "invalid_request_error",
            "400",
            "parse error",
        ),
        (
            "bloomery-inkling2",
            "40-bad-messages",
            400,
            "invalid_request_error",
            "400",
            "messages",
        ),
        (
            "bloomery-inkling2",
            "41-bad-json",
            400,
            "invalid_request_error",
            "400",
            "invalid JSON",
        ),
        (
            "bloomery-inkling2",
            "52-chat-cache-name",
            501,
            "cache_unsupported",
            "501",
            "prompt cache",
        ),
        (
            "bloomery-inkling2",
            "54-chat-cache-unknown",
            501,
            "cache_unsupported",
            "501",
            "prompt cache",
        ),
    ];
    for (set, step, status, kind, code, word) in rows {
        assert_eq!(status_of(set, step)?, status, "{set}/{step}: the status");
        let error = ServerError::of_body(&read(set, &format!("{step}.body"))?);
        assert_eq!(error.kind.as_deref(), Some(kind), "{set}/{step}: type");
        assert_eq!(error.code.as_deref(), Some(code), "{set}/{step}: code");
        assert!(
            error.message.contains(word),
            "{set}/{step}: message {:?}",
            error.message
        );
    }
    Ok(())
}

#[test]
fn the_helpers_read_what_they_claim() {
    let stream = as_stream(&[json!({"a": 1})]);
    assert_eq!(stream, b"data: {\"a\":1}\n\ndata: [DONE]\n\n");
    assert_eq!(
        without(&[json!({"usage": 1, "b": 2})], "usage"),
        vec![json!({"b": 2})]
    );
}
