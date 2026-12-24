use std::fmt;
use std::time::Duration;

use serde::Deserialize;
use serde_json::Value;
use tongs_fake::{Answer, ErrorObject, Reply, StatusCode, ToolCallReply};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    replies: Vec<Entry>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    #[serde(default)]
    text: String,
    #[serde(default)]
    reasoning: String,
    #[serde(default)]
    tool_calls: Vec<Call>,
    error: Option<Refusal>,
    #[serde(default)]
    end: End,
    #[serde(default)]
    after_ms: u64,
    #[serde(default)]
    chunk_ms: u64,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    id: Option<String>,
    name: String,
    #[serde(default)]
    arguments: Value,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Refusal {
    status: u16,
    message: String,
    retry_after_s: Option<u64>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum End {
    #[default]
    Finish,
    Cut,
    Stall,
}

#[derive(Debug)]
pub(crate) enum FileError {
    NotTheFormat(serde_json::Error),
    ErrorWithAnAnswer { reply: usize },
    BadStatus { reply: usize, status: u16 },
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotTheFormat(source) => write!(
                f,
                "it is not a script file: {source} — the format is {{\"replies\": [...]}}, in docs/design.md, section 15.1"
            ),
            Self::ErrorWithAnAnswer { reply } => write!(
                f,
                "reply {reply} has an `error` and also `text`, `reasoning`, `tool_calls`, `end` or `chunk_ms` — an error is the whole reply: keep `error` and `after_ms` only, or take `error` out"
            ),
            Self::BadStatus { reply, status } => write!(
                f,
                "reply {reply} has the error status {status}, which is not an HTTP error — give one from 400 to 599, such as 429 or 503"
            ),
        }
    }
}

impl std::error::Error for FileError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::NotTheFormat(source) => Some(source),
            Self::ErrorWithAnAnswer { .. } | Self::BadStatus { .. } => None,
        }
    }
}

fn arguments_of(arguments: Value) -> String {
    match arguments {
        Value::String(verbatim) => verbatim,
        Value::Null => "{}".to_owned(),
        json @ (Value::Bool(_) | Value::Number(_) | Value::Array(_) | Value::Object(_)) => {
            json.to_string()
        }
    }
}

fn refusal(entry: &Entry, refusal: Refusal, reply: usize) -> Result<Reply, FileError> {
    let says_more = !entry.text.is_empty()
        || !entry.reasoning.is_empty()
        || !entry.tool_calls.is_empty()
        || entry.end != End::Finish
        || entry.chunk_ms != 0;
    if says_more {
        return Err(FileError::ErrorWithAnAnswer { reply });
    }
    let status = StatusCode::from_u16(refusal.status)
        .ok()
        .filter(|status| status.is_client_error() || status.is_server_error())
        .ok_or(FileError::BadStatus {
            reply,
            status: refusal.status,
        })?;
    Ok(Reply::Error {
        status,
        error: ErrorObject::new("scripted_error", refusal.message),
        retry_after: refusal
            .retry_after_s
            .map(|seconds| Duration::from_secs(seconds).into()),
    })
}

fn answer(entry: Entry, reply: usize) -> Reply {
    let mut answer = Answer::text(entry.text).with_reasoning(entry.reasoning);
    for (index, call) in entry.tool_calls.into_iter().enumerate() {
        let id = call
            .id
            .unwrap_or_else(|| format!("call_{reply}_{}", index + 1));
        answer = answer.with_call(ToolCallReply::new(
            id,
            call.name,
            arguments_of(call.arguments),
        ));
    }
    match entry.end {
        End::Finish => Reply::Answer(answer),
        End::Cut => Reply::cut(answer),
        End::Stall => Reply::stall(answer),
    }
}

pub(crate) fn replies(text: &str) -> Result<Vec<Reply>, FileError> {
    let file: File = serde_json::from_str(text).map_err(FileError::NotTheFormat)?;
    file.replies
        .into_iter()
        .enumerate()
        .map(|(index, mut entry)| {
            let reply = index + 1;
            let (after, gap) = (entry.after_ms, entry.chunk_ms);
            let unpaced = match entry.error.take() {
                Some(error) => refusal(&entry, error, reply)?,
                None => answer(entry, reply),
            };
            Ok(match (after, gap) {
                (0, 0) => unpaced,
                _ => unpaced
                    .after(Duration::from_millis(after))
                    .paced(Duration::from_millis(gap)),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESIGN: &str = include_str!("../../../../../docs/design.md");

    fn documented_example() -> &'static str {
        let section = DESIGN
            .split_once("### 15.1 ")
            .and_then(|(_, rest)| rest.split_once("### 15.2 "))
            .map(|(section, _)| section)
            .expect("docs/design.md has a section 15.1 before its section 15.2");
        section
            .split_once("```json\n")
            .and_then(|(_, rest)| rest.split_once("```"))
            .map(|(example, _)| example)
            .expect("section 15.1 has one fenced json example")
    }

    #[test]
    fn the_example_in_the_design_is_a_script_file_and_means_what_the_text_beside_it_says() {
        let call = ToolCallReply::new("call_2_1", "shell", r#"{"command":"ls"}"#);
        let expected = vec![
            Reply::Answer(Answer::text("The sea is wide.").with_reasoning("A short answer."))
                .after(Duration::from_millis(400))
                .paced(Duration::from_millis(30)),
            Reply::Answer(Answer::text("").with_call(call)),
            Reply::Error {
                status: StatusCode::TOO_MANY_REQUESTS,
                error: ErrorObject::new("scripted_error", "slow down"),
                retry_after: Some(Duration::from_secs(1).into()),
            }
            .after(Duration::from_millis(100)),
            Reply::stall("It stops he"),
            Reply::cut("The line dro"),
        ];
        assert_eq!(
            replies(documented_example()).expect("the documented example parses"),
            expected,
            "a paced text, a tool call, an HTTP error, a stall and a cut, as docs/design.md section 15.1 lists them"
        );
    }

    #[test]
    fn a_reply_with_no_pacing_is_the_reply_a_test_would_write_by_hand() {
        let parsed = replies(r#"{"replies": [{"text": "hi"}, {}]}"#).expect("two plain replies");
        assert_eq!(
            parsed,
            vec![Reply::text("hi"), Reply::text("")],
            "no pacing wraps a reply whose delays are absent, and an empty object is an empty answer"
        );
    }

    #[test]
    fn arguments_are_sent_compact_when_json_and_as_written_when_a_string() {
        let text = r#"{"replies": [{"tool_calls": [
            {"id": "a", "name": "read", "arguments": {"path": "x", "limit": 2}},
            {"name": "read", "arguments": "{\"path\": "},
            {"name": "now"}
        ]}]}"#;
        let expected = Answer::default()
            .with_call(ToolCallReply::new("a", "read", r#"{"limit":2,"path":"x"}"#))
            .with_call(ToolCallReply::new("call_1_2", "read", "{\"path\": "))
            .with_call(ToolCallReply::new("call_1_3", "now", "{}"));
        assert_eq!(
            replies(text).expect("three calls in one reply"),
            vec![Reply::Answer(expected)],
            "an object is compact JSON with sorted keys, a string is the malformed arguments it spells, none is {{}}; \
             a call with no id is numbered by its reply and its place"
        );
    }

    #[test]
    fn a_file_that_is_not_the_format_is_refused_by_name_with_the_reply_at_fault() {
        let cases = [
            ("[]", "it is not a script file"),
            (r#"{"replies": [{"txt": "typo"}]}"#, "unknown field `txt`"),
            (
                r#"{"replies": [{"end": "hang"}]}"#,
                "unknown variant `hang`",
            ),
            (
                r#"{"replies": [{"text": "a"}, {"text": "b", "error": {"status": 500, "message": "m"}}]}"#,
                "reply 2 has an `error` and also",
            ),
            (
                r#"{"replies": [{"chunk_ms": 5, "error": {"status": 500, "message": "m"}}]}"#,
                "reply 1 has an `error` and also",
            ),
            (
                r#"{"replies": [{"error": {"status": 99, "message": "m"}}]}"#,
                "reply 1 has the error status 99",
            ),
            (
                r#"{"replies": [{"error": {"status": 100, "message": "m"}}]}"#,
                "reply 1 has the error status 100",
            ),
            (
                r#"{"replies": [{"error": {"status": 204, "message": "m"}}]}"#,
                "reply 1 has the error status 204",
            ),
            (
                r#"{"replies": [{"error": {"status": 600, "message": "m"}}]}"#,
                "reply 1 has the error status 600",
            ),
        ];
        for (text, said) in cases {
            let shown = replies(text).expect_err("the file is refused").to_string();
            assert!(
                shown.contains(said) && shown.contains(" — "),
                "{text} is refused with `{said}` and a next step, got: {shown}"
            );
        }
    }
}
