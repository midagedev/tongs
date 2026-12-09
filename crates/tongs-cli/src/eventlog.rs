//! The `--events` log: one JSON object a line on standard error, one line an [`Event`] of the core, in the order the
//! session sent them. Keys are sorted, so a line is the same bytes each time; a line is never longer than the event.
//!
//! Every line has `event`, the kind. [`EVENTS`] is the schema, one row a kind: the same table `tongs run --help`
//! prints, so the documentation and the code that names the kinds cannot part.

use serde_json::{Value, json};
use tongs_core::events::{Event, RunStart, Wait};
use tongs_core::ids::SessionId;
use tongs_core::tools::Millis;
use tongs_core::units::Tokens;

use crate::lines;

/// Every `event` value a line can have, with the fields it carries: the schema `--help` prints.
pub(crate) const EVENTS: [(&str, &str); 15] = [
    (
        "session",
        "session (the id), journal (the directory its journal is in); the command's own first line",
    ),
    (
        "run_started",
        "how (prompt, resume), engine (backend, served_model, fingerprint)",
    ),
    ("turn_started", "turn (counted from 1 in the run)"),
    (
        "waiting",
        "since (ms since the epoch), wait: {kind: request_sent, reread_estimate, first_token_limit_ms} or {kind: retry, attempt, after_ms, why}",
    ),
    ("first_token", "waited_ms"),
    ("text_delta", "text"),
    ("thought_delta", "text"),
    ("call_start", "index, id, name"),
    ("call_args", "index, piece"),
    (
        "turn_ended",
        "turn, entry, end (the outcome line's last field), usage (prompt, cached, completion: each only when reported), reread, verdict (as the journal writes it)",
    ),
    ("slip", "call, tool, error"),
    ("run_ended", "stop, turns"),
    ("run_failed", "refusal (the text after `tongs: `), name"),
    ("journal_repaired", "cut_bytes, calls: [{call, result}]"),
    ("lagged", "dropped (events this reader missed)"),
];

/// The kind of an event. A new variant of [`Event`] stops the build here until it has a name.
pub(crate) const fn kind(event: &Event) -> &'static str {
    match event {
        Event::RunStarted { .. } => "run_started",
        Event::TurnStarted { .. } => "turn_started",
        Event::Waiting { .. } => "waiting",
        Event::FirstToken { .. } => "first_token",
        Event::TextDelta { .. } => "text_delta",
        Event::ThoughtDelta { .. } => "thought_delta",
        Event::CallStart { .. } => "call_start",
        Event::CallArgs { .. } => "call_args",
        Event::TurnEnded { .. } => "turn_ended",
        Event::Slip { .. } => "slip",
        Event::RunEnded { .. } => "run_ended",
        Event::RunFailed { .. } => "run_failed",
        Event::JournalRepaired { .. } => "journal_repaired",
        Event::Lagged { .. } => "lagged",
    }
}

/// A value that serialises, or `null` where it cannot: these are the core's own plain types, which always can.
fn value_of<T: serde::Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

fn wait_json(wait: &Wait) -> Value {
    match wait {
        Wait::RequestSent {
            reread_estimate,
            first_token_limit,
        } => json!({
            "kind": "request_sent",
            "reread_estimate": reread_estimate.map(Tokens::get),
            "first_token_limit_ms": first_token_limit.map(Millis::get),
        }),
        Wait::Retry {
            attempt,
            after,
            why,
        } => json!({
            "kind": "retry",
            "attempt": attempt,
            "after_ms": after.get(),
            "why": why.text(),
        }),
    }
}

/// The JSON of an event.
pub(crate) fn json(event: &Event) -> Value {
    let name = kind(event);
    match event {
        Event::RunStarted { how, engine } => json!({
            "event": name,
            "how": match how { RunStart::Prompt => "prompt", RunStart::Resume => "resume" },
            "engine": value_of(engine),
        }),
        Event::TurnStarted { turn } => json!({"event": name, "turn": turn}),
        Event::Waiting { wait, since } => {
            json!({"event": name, "since": since.get(), "wait": wait_json(wait)})
        }
        Event::FirstToken { waited } => json!({"event": name, "waited_ms": waited.get()}),
        Event::TextDelta { text } | Event::ThoughtDelta { text } => {
            json!({"event": name, "text": &**text})
        }
        Event::CallStart {
            index,
            id,
            name: tool,
        } => {
            json!({"event": name, "index": index, "id": id.as_str(), "name": tool.as_str()})
        }
        Event::CallArgs { index, piece } => {
            json!({"event": name, "index": index, "piece": &**piece})
        }
        Event::TurnEnded {
            turn,
            entry,
            end,
            usage,
            reread,
            verdict,
        } => json!({
            "event": name,
            "turn": turn,
            "entry": entry.to_string(),
            "end": lines::end(end),
            "usage": value_of(usage),
            "reread": reread.map(Tokens::get),
            "verdict": value_of(verdict),
        }),
        Event::Slip { call, tool, error } => json!({
            "event": name,
            "call": call.as_str(),
            "tool": tool.as_str(),
            "error": error.as_str(),
        }),
        Event::RunEnded { stop, turns } => {
            json!({"event": name, "stop": stop.name(), "turns": turns})
        }
        Event::RunFailed { refusal } => {
            json!({"event": name, "refusal": refusal.text(), "name": refusal.name()})
        }
        Event::JournalRepaired { cut, calls } => json!({
            "event": name,
            "cut_bytes": cut.get(),
            "calls": calls
                .iter()
                .map(|repaired| json!({"call": repaired.call.as_str(), "result": value_of(&repaired.result)}))
                .collect::<Vec<_>>(),
        }),
        Event::Lagged { dropped } => json!({"event": name, "dropped": dropped}),
    }
}

/// The line of an event, without its line end.
pub(crate) fn line(event: &Event) -> String {
    json(event).to_string()
}

/// The command's own first line: which session the events are of, and where its journal is.
pub(crate) fn session_line(session: &SessionId, journal: &std::path::Path) -> String {
    json!({
        "event": "session",
        "session": session.to_string(),
        "journal": journal.display().to_string(),
    })
    .to_string()
}

#[cfg(test)]
mod tests;
