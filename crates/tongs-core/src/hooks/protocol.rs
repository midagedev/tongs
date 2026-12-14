//! JSON wire protocol between `tongs` and command hooks: stdin payload encoding and strict exit-code / stdout / stderr
//! decoding.

use serde_json::{Map, Value, json};

use super::types::{
    CONTEXT_MAX_BYTES, HookContext, HookEvent, HookFailure, HookFailureKind, NotifyInput,
    PostToolInput, PreCompactInput, PreToolInput, SessionEndInput, SessionStartInput, StopInput,
    UserPromptInput, clean_instruction_line, head_line, truncate_utf8,
};
use crate::tools::Effect;

/// Outcome of a single executed hook process before protocol interpretation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct RawOutput {
    /// Exit status code (`None` if terminated by signal; handled before reaching here).
    pub(super) code: i32,
    /// Captured stdout bytes (up to `stdout_limit`).
    pub(super) stdout: Vec<u8>,
    /// Whether stdout exceeded `stdout_limit`.
    pub(super) stdout_truncated: bool,
    /// Byte limit applied to stdout capture (`OUTPUT_MAX_BYTES` or `FILTER_OUTPUT_MAX_BYTES`).
    pub(super) stdout_limit: usize,
    /// Captured stderr bytes (up to `OUTPUT_MAX_BYTES`).
    pub(super) stderr: Vec<u8>,
}

/// Decoded single-hook outcome for `session_start`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SingleSessionStart {
    Pass,
    Add(String),
}

/// Decoded single-hook outcome for `user_prompt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SingleUserPrompt {
    Pass,
    Add(String),
    Block(String),
}

/// Decoded single-hook outcome for `pre_tool`.
///
/// Has no `Allow` variant: any `"allow"` string in JSON maps directly to [`Self::Pass`] so a hook can never widen
/// admission past the approval gate.
/// Whether a `pre_tool` rewrite also forced an interactive approval ask.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum RewriteAsk {
    No,
    Ask(Option<String>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SinglePreTool {
    Pass,
    Ask(Option<String>),
    Deny(String),
    Rewrite { arguments: String, ask: RewriteAsk },
}

/// Decoded single-hook outcome for `post_tool`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct SinglePostTool {
    /// Optional shorter-or-equal replacement for the tool result text the model reads.
    pub(super) replace: Option<String>,
    /// Optional bounded feedback text added after the turn's tool results.
    pub(super) feedback: Option<String>,
}

/// Decoded single-hook outcome for `stop`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SingleStop {
    Pass,
    Continue(String),
}

/// Decoded single-hook outcome for `pre_compact`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum SinglePreCompact {
    Pass,
    Instruction(String),
}

/// Common base JSON map for every hook's stdin payload.
fn base_object(event: HookEvent, ctx: &HookContext) -> Map<String, Value> {
    let folder = ctx.work_folder.to_string_lossy().into_owned();
    let mut map = Map::new();
    map.insert("event".to_owned(), json!(event.name()));
    map.insert("hook_event_name".to_owned(), json!(event.compat_name()));
    map.insert("session_id".to_owned(), json!(ctx.session_id.to_string()));
    map.insert("work_folder".to_owned(), json!(folder));
    map.insert("cwd".to_owned(), json!(folder));
    map
}

/// Encodes `session_start` stdin JSON bytes.
pub(super) fn encode_session_start(input: &SessionStartInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::SessionStart, &input.ctx);
    map.insert("source".to_owned(), json!(input.source.name()));
    Value::Object(map).to_string().into_bytes()
}

/// Encodes `user_prompt` stdin JSON bytes.
pub(super) fn encode_user_prompt(input: &UserPromptInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::UserPrompt, &input.ctx);
    map.insert("prompt".to_owned(), json!(input.prompt));
    Value::Object(map).to_string().into_bytes()
}

/// Encodes `pre_tool` stdin JSON bytes.
pub(super) fn encode_pre_tool(input: &PreToolInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::PreTool, &input.ctx);
    let effects: Vec<String> = input.plan.effects().iter().map(Effect::describe).collect();
    map.insert("tool_use_id".to_owned(), json!(input.call_id.as_str()));
    map.insert("tool_name".to_owned(), json!(input.tool_name.as_str()));
    map.insert("tool_input".to_owned(), input.tool_input.clone());
    map.insert("tool_arguments".to_owned(), input.tool_input.clone());
    map.insert("effects".to_owned(), json!(effects));
    Value::Object(map).to_string().into_bytes()
}

/// Encodes `post_tool` stdin JSON bytes.
pub(super) fn encode_post_tool(input: &PostToolInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::PostTool, &input.ctx);
    let effects: Vec<String> = input.plan.effects().iter().map(Effect::describe).collect();
    map.insert("tool_use_id".to_owned(), json!(input.call_id.as_str()));
    map.insert("tool_name".to_owned(), json!(input.tool_name.as_str()));
    map.insert("tool_input".to_owned(), input.tool_input.clone());
    map.insert("tool_arguments".to_owned(), input.tool_input.clone());
    map.insert("effects".to_owned(), json!(effects));
    map.insert("result_head".to_owned(), json!(input.result_head));
    map.insert("result_text".to_owned(), json!(input.result_text));
    map.insert("result_bytes".to_owned(), json!(input.result_bytes));
    map.insert("result_truncated".to_owned(), json!(input.result_truncated));
    map.insert("exit".to_owned(), json!(input.exit));
    map.insert("is_error".to_owned(), json!(input.is_error));
    map.insert("error_name".to_owned(), json!(input.error_name));
    map.insert(
        "tool_response".to_owned(),
        json!({
            "text": input.result_text,
            "text_head": input.result_head,
            "bytes": input.result_bytes,
            "truncated": input.result_truncated,
            "exit": input.exit,
            "is_error": input.is_error,
            "error_name": input.error_name,
        }),
    );
    Value::Object(map).to_string().into_bytes()
}

/// Encodes `stop` stdin JSON bytes.
pub(super) fn encode_stop(input: &StopInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::Stop, &input.ctx);
    map.insert("stop_reason".to_owned(), json!(input.stop_reason));
    map.insert("stop_hook_active".to_owned(), json!(input.stop_returns > 0));
    map.insert("stop_returns".to_owned(), json!(input.stop_returns));
    map.insert("stop_returns_max".to_owned(), json!(input.stop_returns_max));
    map.insert(
        "last_assistant_message".to_owned(),
        json!(input.last_assistant_message),
    );
    Value::Object(map).to_string().into_bytes()
}

/// Encodes `pre_compact` stdin JSON bytes.
pub(super) fn encode_pre_compact(input: &PreCompactInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::PreCompact, &input.ctx);
    map.insert("trigger".to_owned(), json!(input.trigger.name()));
    map.insert("summarized_turns".to_owned(), json!(input.summarized_turns));
    Value::Object(map).to_string().into_bytes()
}

/// Encodes `session_end` stdin JSON bytes.
pub(super) fn encode_session_end(input: &SessionEndInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::SessionEnd, &input.ctx);
    map.insert("reason".to_owned(), json!(input.reason.name()));
    Value::Object(map).to_string().into_bytes()
}

/// Encodes `notify` stdin JSON bytes (`kind`, `session_name`, one-line `reason`, plus compat aliases).
pub(super) fn encode_notify(input: &NotifyInput) -> Vec<u8> {
    let mut map = base_object(HookEvent::Notify, &input.ctx);
    let reason = head_line(&input.reason);
    map.insert("kind".to_owned(), json!(input.kind.name()));
    map.insert("notification_type".to_owned(), json!(input.kind.name()));
    map.insert("session_name".to_owned(), json!(input.session_name));
    map.insert("reason".to_owned(), json!(reason));
    map.insert("message".to_owned(), json!(reason));
    Value::Object(map).to_string().into_bytes()
}

/// Exit-0 stdout decoded for events that accept plain-text context (`session_start`, `user_prompt`).
enum ContextStdout {
    Empty,
    Json(Map<String, Value>),
    PlainText(String),
}

/// Parses stdout on exit 0 for `session_start` and `user_prompt`:
/// - Empty or whitespace-only stdout is [`ContextStdout::Empty`] (`pass`).
/// - Trimmed text starting with `{` is parsed strictly as a JSON object (broken JSON or truncated JSON fails loudly as
///   [`HookFailureKind::BadOutput`], never falling back to plain text — R4).
/// - Any other valid UTF-8 text is treated as plain-text context bounded by the [`CONTEXT_MAX_BYTES`] (4 KiB) head,
///   matching other harnesses' `SessionStart` / `UserPromptSubmit` hook conventions.
fn parse_context_stdout(raw: &RawOutput) -> Result<ContextStdout, HookFailure> {
    let text = match std::str::from_utf8(&raw.stdout) {
        Ok(text) => text,
        // When pipe capture cut a multi-byte UTF-8 character at `stdout_limit`, keep the valid prefix so plain-text
        // hooks that emit > 64 KiB still yield their 4 KiB head (JSON objects still fail the truncation check below).
        Err(error) if raw.stdout_truncated && error.error_len().is_none() => {
            let prefix = raw.stdout.get(..error.valid_up_to()).unwrap_or_default();
            std::str::from_utf8(prefix).map_err(|_| {
                HookFailure::new(HookFailureKind::BadOutput, "stdout is not valid UTF-8")
            })?
        }
        Err(_) => {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                "stdout is not valid UTF-8",
            ));
        }
    };
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(ContextStdout::Empty);
    }
    if trimmed.starts_with('{') {
        if raw.stdout_truncated {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                format!("stdout exceeded {} bytes", raw.stdout_limit),
            ));
        }
        return match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Object(map)) => Ok(ContextStdout::Json(map)),
            Ok(_) => Err(HookFailure::new(
                HookFailureKind::BadOutput,
                "stdout must be empty or a JSON object",
            )),
            Err(error) => Err(HookFailure::new(
                HookFailureKind::BadOutput,
                format!("stdout is not valid JSON: {error}"),
            )),
        };
    }
    Ok(ContextStdout::PlainText(
        truncate_utf8(trimmed, CONTEXT_MAX_BYTES).0,
    ))
}

/// Parses stdout on exit 0 into an optional JSON object (returning `Ok(None)` for empty/whitespace stdout).
fn parse_stdout_object(raw: &RawOutput) -> Result<Option<Map<String, Value>>, HookFailure> {
    if raw.stdout_truncated {
        return Err(HookFailure::new(
            HookFailureKind::BadOutput,
            format!("stdout exceeded {} bytes", raw.stdout_limit),
        ));
    }
    let text = std::str::from_utf8(&raw.stdout)
        .map_err(|_| HookFailure::new(HookFailureKind::BadOutput, "stdout is not valid UTF-8"))?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    match serde_json::from_str::<Value>(trimmed) {
        Ok(Value::Object(map)) => Ok(Some(map)),
        Ok(_) => Err(HookFailure::new(
            HookFailureKind::BadOutput,
            "stdout must be empty or a JSON object",
        )),
        Err(error) => Err(HookFailure::new(
            HookFailureKind::BadOutput,
            format!("stdout is not valid JSON: {error}"),
        )),
    }
}

/// Extracts bounded trimmed UTF-8 text from stderr.
fn stderr_text(raw: &RawOutput) -> String {
    let lossy = String::from_utf8_lossy(&raw.stderr);
    truncate_utf8(lossy.trim(), CONTEXT_MAX_BYTES).0
}

/// Formats a non-zero exit failure with optional stderr snippet.
fn exit_failure(raw: &RawOutput) -> HookFailure {
    let err = stderr_text(raw);
    let detail = if err.is_empty() {
        format!("exited with status {}", raw.code)
    } else {
        format!("exited with status {}: {err}", raw.code)
    };
    HookFailure::new(HookFailureKind::Exit, detail)
}

/// Validates that `map` contains only keys in `allowed`, rejecting any unknown key with a clear error.
fn check_keys(map: &Map<String, Value>, allowed: &[&str], place: &str) -> Result<(), HookFailure> {
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                format!("unknown key `{key}` in {place}"),
            ));
        }
    }
    if let Some(suppress) = map.get("suppressOutput")
        && !suppress.is_boolean()
    {
        return Err(HookFailure::new(
            HookFailureKind::BadOutput,
            "`suppressOutput` must be a boolean",
        ));
    }
    Ok(())
}

/// Reads an optional string field from `map`, rejecting non-string values.
fn opt_string(map: &Map<String, Value>, key: &str) -> Result<Option<String>, HookFailure> {
    match map.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(HookFailure::new(
            HookFailureKind::BadOutput,
            format!("`{key}` must be a string"),
        )),
    }
}

/// Reads and validates optional `hookSpecificOutput` object, checking `hookEventName` against `event`.
fn specific_object<'a>(
    map: &'a Map<String, Value>,
    event: HookEvent,
    allowed: &[&str],
) -> Result<Option<&'a Map<String, Value>>, HookFailure> {
    let Some(value) = map.get("hookSpecificOutput") else {
        return Ok(None);
    };
    let Some(sub) = value.as_object() else {
        return Err(HookFailure::new(
            HookFailureKind::BadOutput,
            "`hookSpecificOutput` must be a JSON object",
        ));
    };
    check_keys(sub, allowed, "`hookSpecificOutput`")?;
    if let Some(name) = opt_string(sub, "hookEventName")?
        && name != event.name()
        && name != event.compat_name()
    {
        return Err(HookFailure::new(
            HookFailureKind::BadOutput,
            format!("`hookSpecificOutput.hookEventName` `{name}` does not match this event"),
        ));
    }
    Ok(Some(sub))
}

/// Joins non-empty bounded context strings from primary + compat fields (rejecting duplicate conflicting values).
fn one_text(
    first: Option<String>,
    second: Option<String>,
    third: Option<String>,
    max_bytes: usize,
) -> Result<Option<String>, HookFailure> {
    let mut found: Option<String> = None;
    for candidate in [first, second, third].into_iter().flatten() {
        let trimmed = candidate.trim();
        if trimmed.is_empty() {
            continue;
        }
        if found.is_some() {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                "multiple context/feedback keys supplied in one response",
            ));
        }
        found = Some(truncate_utf8(trimmed, max_bytes).0);
    }
    Ok(found)
}

/// Decodes a `session_start` hook's raw process output.
pub(super) fn decode_session_start(raw: &RawOutput) -> Result<SingleSessionStart, HookFailure> {
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    let map = match parse_context_stdout(raw)? {
        ContextStdout::Empty => return Ok(SingleSessionStart::Pass),
        ContextStdout::PlainText(text) => return Ok(SingleSessionStart::Add(text)),
        ContextStdout::Json(map) => map,
    };
    check_keys(
        &map,
        &[
            "context",
            "additionalContext",
            "suppressOutput",
            "hookSpecificOutput",
        ],
        "hook output",
    )?;
    let sub = specific_object(
        &map,
        HookEvent::SessionStart,
        &["hookEventName", "additionalContext"],
    )?;
    let text = one_text(
        opt_string(&map, "context")?,
        opt_string(&map, "additionalContext")?,
        sub.map(|s| opt_string(s, "additionalContext"))
            .transpose()?
            .flatten(),
        CONTEXT_MAX_BYTES,
    )?;
    Ok(match text {
        Some(text) => SingleSessionStart::Add(text),
        None => SingleSessionStart::Pass,
    })
}

/// Decodes a `user_prompt` hook's raw process output.
pub(super) fn decode_user_prompt(
    hook: &str,
    raw: &RawOutput,
) -> Result<SingleUserPrompt, HookFailure> {
    if raw.code == 2 {
        let err = stderr_text(raw);
        let reason = if err.is_empty() {
            format!("blocked by hook `{hook}`")
        } else {
            err
        };
        return Ok(SingleUserPrompt::Block(reason));
    }
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    let map = match parse_context_stdout(raw)? {
        ContextStdout::Empty => return Ok(SingleUserPrompt::Pass),
        ContextStdout::PlainText(text) => return Ok(SingleUserPrompt::Add(text)),
        ContextStdout::Json(map) => map,
    };
    check_keys(
        &map,
        &[
            "decision",
            "reason",
            "context",
            "additionalContext",
            "suppressOutput",
            "hookSpecificOutput",
        ],
        "hook output",
    )?;
    let sub = specific_object(
        &map,
        HookEvent::UserPrompt,
        &["hookEventName", "additionalContext"],
    )?;
    let decision = opt_string(&map, "decision")?;
    let reason = opt_string(&map, "reason")?;
    match decision.as_deref() {
        Some("block") => {
            let text = reason
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map_or_else(
                    || format!("blocked by hook `{hook}`"),
                    |s| truncate_utf8(s, CONTEXT_MAX_BYTES).0,
                );
            return Ok(SingleUserPrompt::Block(text));
        }
        None | Some("pass" | "allow") => {
            if decision.is_none() && reason.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                return Err(HookFailure::new(
                    HookFailureKind::BadOutput,
                    "`reason` requires `decision`",
                ));
            }
        }
        Some(other) => {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                format!("unknown decision `{other}` (use `pass` or `block`)"),
            ));
        }
    }
    let text = one_text(
        opt_string(&map, "context")?,
        opt_string(&map, "additionalContext")?,
        sub.map(|s| opt_string(s, "additionalContext"))
            .transpose()?
            .flatten(),
        CONTEXT_MAX_BYTES,
    )?;
    Ok(match text {
        Some(text) => SingleUserPrompt::Add(text),
        None => SingleUserPrompt::Pass,
    })
}

/// Decodes a `pre_tool` hook's raw process output.
pub(super) fn decode_pre_tool(hook: &str, raw: &RawOutput) -> Result<SinglePreTool, HookFailure> {
    if raw.code == 2 {
        let err = stderr_text(raw);
        let reason = if err.is_empty() {
            format!("denied by hook `{hook}`")
        } else {
            err
        };
        return Ok(SinglePreTool::Deny(reason));
    }
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    let Some(map) = parse_stdout_object(raw)? else {
        return Ok(SinglePreTool::Pass);
    };
    check_keys(
        &map,
        &[
            "decision",
            "reason",
            "arguments",
            "updatedInput",
            "suppressOutput",
            "hookSpecificOutput",
        ],
        "hook output",
    )?;
    let sub = specific_object(
        &map,
        HookEvent::PreTool,
        &[
            "hookEventName",
            "permissionDecision",
            "permissionDecisionReason",
            "updatedInput",
        ],
    )?;
    let top_decision = opt_string(&map, "decision")?;
    let sub_decision = sub
        .map(|s| opt_string(s, "permissionDecision"))
        .transpose()?
        .flatten();
    if top_decision.is_some() && sub_decision.is_some() {
        return Err(HookFailure::new(
            HookFailureKind::BadOutput,
            "supply either `decision` or `hookSpecificOutput.permissionDecision`, not both",
        ));
    }
    let rewrite = extract_rewrite_arguments(&map, sub)?;
    let top_reason = opt_string(&map, "reason")?;
    let sub_reason = sub
        .map(|s| opt_string(s, "permissionDecisionReason"))
        .transpose()?
        .flatten();
    let decision = top_decision.or(sub_decision);
    let reason = top_reason.or(sub_reason).and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| truncate_utf8(trimmed, CONTEXT_MAX_BYTES).0)
    });
    match decision.as_deref() {
        None => {
            if reason.is_some() {
                return Err(HookFailure::new(
                    HookFailureKind::BadOutput,
                    "`reason` requires `decision`",
                ));
            }
            Ok(match rewrite {
                Some(arguments) => SinglePreTool::Rewrite {
                    arguments,
                    ask: RewriteAsk::No,
                },
                None => SinglePreTool::Pass,
            })
        }
        // Explicitly mapped to Pass (or Rewrite with no forced ask): a hook can NEVER widen admission past the gate.
        Some("pass" | "allow") => Ok(match rewrite {
            Some(arguments) => SinglePreTool::Rewrite {
                arguments,
                ask: RewriteAsk::No,
            },
            None => SinglePreTool::Pass,
        }),
        Some("ask") => Ok(match rewrite {
            Some(arguments) => SinglePreTool::Rewrite {
                arguments,
                ask: RewriteAsk::Ask(reason),
            },
            None => SinglePreTool::Ask(reason),
        }),
        Some("deny" | "block") => Ok(SinglePreTool::Deny(
            reason.unwrap_or_else(|| format!("denied by hook `{hook}`")),
        )),
        Some(other) => Err(HookFailure::new(
            HookFailureKind::BadOutput,
            format!("unknown decision `{other}` (use `pass`, `ask`, or `deny`)"),
        )),
    }
}

/// Extracts replacement JSON arguments from top-level `arguments`, top-level `updatedInput`, or
/// `hookSpecificOutput.updatedInput` (at most one per response).
fn extract_rewrite_arguments(
    map: &Map<String, Value>,
    sub: Option<&Map<String, Value>>,
) -> Result<Option<String>, HookFailure> {
    let mut found: Option<&Value> = None;
    for candidate in [
        map.get("arguments"),
        map.get("updatedInput"),
        sub.and_then(|s| s.get("updatedInput")),
    ]
    .into_iter()
    .flatten()
    {
        if candidate.is_null() {
            continue;
        }
        if found.is_some() {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                "supply only one of `arguments`, `updatedInput`, or `hookSpecificOutput.updatedInput`",
            ));
        }
        found = Some(candidate);
    }
    let Some(value) = found else {
        return Ok(None);
    };
    serde_json::to_string(value)
        .map(Some)
        .map_err(|err| HookFailure::new(HookFailureKind::BadRewrite, err.to_string()))
}

/// Decodes a `post_tool` hook's raw process output.
pub(super) fn decode_post_tool(raw: &RawOutput) -> Result<SinglePostTool, HookFailure> {
    if raw.code == 2 {
        let err = stderr_text(raw);
        if err.is_empty() {
            return Err(HookFailure::new(
                HookFailureKind::Exit,
                "exited with status 2 and empty stderr",
            ));
        }
        return Ok(SinglePostTool {
            replace: None,
            feedback: Some(err),
        });
    }
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    let Some(map) = parse_stdout_object(raw)? else {
        return Ok(SinglePostTool::default());
    };
    check_keys(
        &map,
        &[
            "replace",
            "feedback",
            "additionalContext",
            "decision",
            "reason",
            "suppressOutput",
            "hookSpecificOutput",
        ],
        "hook output",
    )?;
    let sub = specific_object(
        &map,
        HookEvent::PostTool,
        &[
            "hookEventName",
            "additionalContext",
            "replace",
            "updatedMCPToolOutput",
        ],
    )?;
    let decision = opt_string(&map, "decision")?;
    let reason = opt_string(&map, "reason")?;
    let block_reason = match decision.as_deref() {
        Some("block") => reason,
        None | Some("pass" | "allow") => {
            if decision.is_none() && reason.as_deref().is_some_and(|s| !s.trim().is_empty()) {
                return Err(HookFailure::new(
                    HookFailureKind::BadOutput,
                    "`reason` requires `decision: \"block\"`",
                ));
            }
            None
        }
        Some(other) => {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                format!("unknown decision `{other}` (use `pass` or `block`)"),
            ));
        }
    };
    let sub_ctx = sub
        .map(|s| opt_string(s, "additionalContext"))
        .transpose()?
        .flatten();
    let feedback = one_text(
        opt_string(&map, "feedback")?,
        opt_string(&map, "additionalContext")?,
        sub_ctx.or(block_reason),
        CONTEXT_MAX_BYTES,
    )?;
    let top_replace = opt_string(&map, "replace")?;
    let sub_replace = sub.map(|s| opt_string(s, "replace")).transpose()?.flatten();
    let sub_compat_replace = sub
        .map(|s| opt_string(s, "updatedMCPToolOutput"))
        .transpose()?
        .flatten();
    let mut replace: Option<String> = None;
    for candidate in [top_replace, sub_replace, sub_compat_replace]
        .into_iter()
        .flatten()
    {
        if replace.is_some() {
            return Err(HookFailure::new(
                HookFailureKind::BadOutput,
                "multiple result replacement keys supplied in one response",
            ));
        }
        replace = Some(candidate);
    }
    Ok(SinglePostTool { replace, feedback })
}

/// Decodes a `stop` hook's raw process output.
pub(super) fn decode_stop(hook: &str, raw: &RawOutput) -> Result<SingleStop, HookFailure> {
    if raw.code == 2 {
        let err = stderr_text(raw);
        let reason = if err.is_empty() {
            format!("hook `{hook}` requested another turn")
        } else {
            err
        };
        return Ok(SingleStop::Continue(reason));
    }
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    let Some(map) = parse_stdout_object(raw)? else {
        return Ok(SingleStop::Pass);
    };
    check_keys(
        &map,
        &["decision", "reason", "suppressOutput"],
        "hook output",
    )?;
    let decision = opt_string(&map, "decision")?;
    let reason = opt_string(&map, "reason")?.and_then(|s| {
        let trimmed = s.trim();
        (!trimmed.is_empty()).then(|| truncate_utf8(trimmed, CONTEXT_MAX_BYTES).0)
    });
    match decision.as_deref() {
        None => {
            if reason.is_some() {
                return Err(HookFailure::new(
                    HookFailureKind::BadOutput,
                    "`reason` requires `decision`",
                ));
            }
            Ok(SingleStop::Pass)
        }
        Some("pass" | "allow") => Ok(SingleStop::Pass),
        Some("continue" | "block") => {
            Ok(SingleStop::Continue(reason.unwrap_or_else(|| {
                format!("hook `{hook}` requested another turn")
            })))
        }
        Some(other) => Err(HookFailure::new(
            HookFailureKind::BadOutput,
            format!("unknown decision `{other}` (use `pass`, `continue`, or `block`)"),
        )),
    }
}

/// Decodes a `pre_compact` hook's raw process output.
pub(super) fn decode_pre_compact(raw: &RawOutput) -> Result<SinglePreCompact, HookFailure> {
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    let Some(map) = parse_stdout_object(raw)? else {
        return Ok(SinglePreCompact::Pass);
    };
    check_keys(
        &map,
        &[
            "instruction",
            "additionalContext",
            "suppressOutput",
            "hookSpecificOutput",
        ],
        "hook output",
    )?;
    let sub = specific_object(
        &map,
        HookEvent::PreCompact,
        &["hookEventName", "instruction", "additionalContext"],
    )?;
    let sub_text = match sub {
        Some(sub) => opt_string(sub, "instruction")?.or(opt_string(sub, "additionalContext")?),
        None => None,
    };
    let text = one_text(
        opt_string(&map, "instruction")?,
        opt_string(&map, "additionalContext")?,
        sub_text,
        CONTEXT_MAX_BYTES,
    )?;
    Ok(match text {
        Some(text) => {
            let line = clean_instruction_line(&text);
            if line.is_empty() {
                SinglePreCompact::Pass
            } else {
                SinglePreCompact::Instruction(line)
            }
        }
        None => SinglePreCompact::Pass,
    })
}

/// Decodes a `session_end` hook's raw process output (observe only).
pub(super) fn decode_session_end(raw: &RawOutput) -> Result<(), HookFailure> {
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    let Some(map) = parse_stdout_object(raw)? else {
        return Ok(());
    };
    check_keys(&map, &["suppressOutput"], "hook output")?;
    Ok(())
}

/// Decodes a `notify` hook's raw process output (observation only: stdout is ignored on exit 0; non-zero exit fails).
pub(super) fn decode_notify(raw: &RawOutput) -> Result<(), HookFailure> {
    if raw.code != 0 {
        return Err(exit_failure(raw));
    }
    Ok(())
}
