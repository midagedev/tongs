//! The `--events` log: one JSON object a line on standard error, one line an [`Event`] of the core, in the order the
//! session sent them. `tongs run PROMPT --json` writes the same lines on standard output, then a `result` object (its keys
//! are `headless::RESULT`). Keys are sorted, so a line is the same bytes each time; a line is never longer than the event.
//!
//! JSON escapes the C0 controls and no more, so a character that must not reach a terminal raw and that a line may hold
//! raw (DEL, the C1 controls and the bidirectional overrides) is written on standard error as its `\uXXXX` escape, on every
//! stream ([`crate::printed::stderr_json_line`]): the line still reads back as the event.
//!
//! Every line has `event`, the kind. [`EVENTS`] is the schema, one row a kind: the same table `tongs run --help`
//! prints, so the documentation and the code that names the kinds cannot part.

use serde_json::{Value, json};
use tongs_core::compaction::{Again, Kept};
use tongs_core::engine::{CallId, ToolName};
use tongs_core::entry::{HeadName, NoteKind};
use tongs_core::events::{
    ApprovalAnswer, CallOutcome, Event, HookOutcome, Refusal, RunStart, TurnEnd, Wait,
};
use tongs_core::hooks::{HookEvent, HookOrigin};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::inbox::{Offset, Sender};
use tongs_core::journal::RepairedCall;
use tongs_core::outcome::{Usage, Verdict};
use tongs_core::run::{NotChecked, Price, StopCheck};
use tongs_core::speed::Speed;
use tongs_core::tools::{Allowance, ApprovalRequest, Effect, Guard, MemoryAct, Millis};
use tongs_core::units::{Bytes, Tokens};

use crate::lines;
use crate::speed;

/// Every `event` value a line can have, with the fields it carries: the schema `--help` prints.
pub(crate) const EVENTS: [(&str, &str); 32] = [
    (
        "session",
        "session (the id), journal (the directory its journal is in); the command's own first line",
    ),
    (
        "run_started",
        "how (prompt, resume, compaction), engine (backend, served_model, fingerprint)",
    ),
    (
        "noted",
        "entry (the note entry), note (place, memory, unattended, attended, limit, empty, length or deadline; a check note comes as checked), text (the note, as stored and sent)",
    ),
    (
        "checked",
        "entry (the check note, null when none was written), check: {kind: clean, lines} or {kind: returned, nth, lines} or {kind: failing, lines} or {kind: not_checked, pages, why: {kind: off} or {kind: no_browser, detail} or {kind: not_permitted, detail} or {kind: failed, detail}} or {kind: not_checked, checks, why} (commands the config's stop_checks names that were not run); the stop check of a turn that ended by itself, one event a kind: the pages the session changed, opened in a headless browser before the turn was accepted (`lines`: one a page), then the commands of `stop_checks` (`lines`: one a command, its exit and its time)",
    ),
    (
        "hooked",
        "hook_event (session_start, user_prompt, pre_tool, post_tool, stop, pre_compact, session_end or notify), hook (the hook name), origin (user or project), tool (tool name or null), entry (journal entry id or null), outcome: {kind: added|blocked|asked|denied, head} or {kind: rewritten, call, rewritten_arguments} or {kind: filtered, call, original_bytes, filtered_bytes} or {kind: continued, nth, of, head} or {kind: stop_bound_reached, max, head} or {kind: failed, error, detail}; emitted only when a lifecycle hook acts or fails",
    ),
    (
        "received",
        "entry (the message's note entry), from (the sender), offset (where its line ends in the inbox), text (what the sender wrote); a message from the run's inbox, delivered at a turn boundary",
    ),
    (
        "inbox_refused",
        "offset (where the refused line ends in the inbox), bytes (its size), refusal (the text after `tongs: `), name; a line of the inbox that was skipped",
    ),
    ("turn_started", "turn (counted from 1 in the run)"),
    (
        "waiting",
        "since (ms since the epoch), wait: {kind: request_sent, reread_estimate, first_token_limit_ms} or {kind: summary} or {kind: retry, attempt, of, after_ms, status (the HTTP status, null for no response), why} or {kind: approval, call} or {kind: tool, call}",
    ),
    ("first_token", "waited_ms"),
    ("text_delta", "text"),
    ("thought_delta", "text"),
    ("call_start", "index, id, name"),
    ("call_args", "index, piece"),
    (
        "turn_ended",
        "turn, entry, end (the outcome line's last field: the finish reason, `refused:<type>` for an answer the engine could not read, `empty:asked`, `empty:twice` or `empty:barred` for an answer with no text and no call), usage (prompt, cached, completion: each only when reported), reread, verdict (as the journal writes it), speed ({decode_tps, decode_source, decode_sample, prompt_tps, prompt_source, prompt_sample, first_token_ms}: this request's own figures, each null when it was not measured; the sources are `server` or `clock`; a `_sample` is true when the rate is over too few tokens to be one (under 32 completion or 100 computed prompt tokens); null as a whole for a request that was cut or refused), model (the `model` the response's chunks named, as sent, only when it named one: what the server says answered, which a router or a swap can make another than the one asked for)",
    ),
    ("slip", "call, tool, error"),
    (
        "posted",
        "call (the `tell` call), turn, text; one line written to the run's outbox, before the call's call_finished",
    ),
    (
        "call_planned",
        "call, tool, effects: [{kind: read, path} or {kind: write, path} or {kind: move, from, to} or {kind: network, host} or {kind: process, command, cwd} or {kind: browser, page} or {kind: host, class}]",
    ),
    (
        "approval_requested",
        "call, tool, arguments (as sent), effects (as in call_planned), always (what an \"always\" answer would cover)",
    ),
    (
        "approval_decided",
        "call, answer: {kind: allowed, allowance} or {kind: rejected, why} or {kind: withdrawn} or {kind: failed, refusal, name}",
    ),
    (
        "call_started",
        "call, tool, allowance: {kind: by_policy} or {kind: once} or {kind: granted} or {kind: always, key}",
    ),
    (
        "call_finished",
        "call, tool, entry, outcome: {kind: output, exit, bytes, preview, took_ms, images: [{media, width, height, bytes}]} or {kind: failed, error, refusal, name, took_ms} or {kind: rejected, why, remembered} or {kind: cancelled, took_ms} or {kind: not_run}",
    ),
    ("repeat_blocked", "call, tool"),
    (
        "summary_again",
        "why (called: the first answer to the summary request was a tool call with no text, never run; marked: a tool call written as text, never kept; short: a text too short to be a summary, never kept; cut: it stopped at the length limit and its text was dropped), usage (the first request's counts, as in turn_ended); the same request goes once more with one line after the instruction and, but after a cut, `tool_choice` none where the request lists tools",
    ),
    (
        "compacted",
        "entry (the compaction header), summarized (the turns the summary covers), kept (answered or unfinished: whether the turn kept after the summary had its answer; round: a run compacted its own tool loop and kept the turn's opening and its open round), usage (as in turn_ended); the chat's /compact, a run's own compaction between two rounds, and `tongs run PROMPT`'s after its answer",
    ),
    (
        "compaction_stopped",
        "refusal (the text after `tongs: `), name; a run stopped compacting its own tool loop (its summary could not be had, the window left it no room, or the next request was still at the line) and goes on",
    ),
    ("run_ended", "stop, turns"),
    ("run_failed", "refusal (the text after `tongs: `), name"),
    (
        "journal_repaired",
        "cut_bytes, calls: [{call, result}], blobs_removed (image files no entry names)",
    ),
    (
        "branched",
        "head, at (the entry it names), entry (the head entry that made it), price: {kind: floor, prompt, floor, reread, time_ms} or {kind: no_floor, prompt, time_ms} or {kind: not_reported} or {kind: unknown, missing} or {kind: image_unavailable, entry, why} (a picture on the path is not held, so the figure cannot be had: `missing`, `damaged`, `over_bound` or `not_loaded`)",
    ),
    (
        "head_switched",
        "from (the head that was active), head, to (the entry it names), entry (the head entry that moved it), price (as in branched)",
    ),
    ("lagged", "dropped (events this reader missed)"),
];

/// The kind of an event. A new variant of [`Event`] stops the build here until it has a name.
pub(crate) const fn kind(event: &Event) -> &'static str {
    match event {
        Event::RunStarted { .. } => "run_started",
        Event::Noted { .. } => "noted",
        Event::Checked { .. } => "checked",
        Event::Hooked { .. } => "hooked",
        Event::Received { .. } => "received",
        Event::InboxRefused { .. } => "inbox_refused",
        Event::TurnStarted { .. } => "turn_started",
        Event::Waiting { .. } => "waiting",
        Event::FirstToken { .. } => "first_token",
        Event::TextDelta { .. } => "text_delta",
        Event::ThoughtDelta { .. } => "thought_delta",
        Event::CallStart { .. } => "call_start",
        Event::CallArgs { .. } => "call_args",
        Event::TurnEnded { .. } => "turn_ended",
        Event::Slip { .. } => "slip",
        Event::Posted { .. } => "posted",
        Event::CallPlanned { .. } => "call_planned",
        Event::ApprovalRequested { .. } => "approval_requested",
        Event::ApprovalDecided { .. } => "approval_decided",
        Event::CallStarted { .. } => "call_started",
        Event::CallFinished { .. } => "call_finished",
        Event::RepeatBlocked { .. } => "repeat_blocked",
        Event::SummaryAgain { .. } => "summary_again",
        Event::Compacted { .. } => "compacted",
        Event::RunEnded { .. } => "run_ended",
        Event::RunFailed { .. } => "run_failed",
        Event::CompactionStopped { .. } => "compaction_stopped",
        Event::JournalRepaired { .. } => "journal_repaired",
        Event::Branched { .. } => "branched",
        Event::HeadSwitched { .. } => "head_switched",
        Event::Lagged { .. } => "lagged",
    }
}

/// A `hooked` line: which lifecycle hook fired, on which tool (if any), its journal entry (if any), and outcome.
fn hooked_json(
    name: &'static str,
    hook_event: HookEvent,
    (hook, origin): (&str, HookOrigin),
    tool: Option<&ToolName>,
    entry: Option<&EntryId>,
    outcome: &HookOutcome,
) -> Value {
    let outcome_json = match outcome {
        HookOutcome::Added { head } => json!({"kind": "added", "head": head}),
        HookOutcome::Blocked { head } => json!({"kind": "blocked", "head": head}),
        HookOutcome::Asked { head } => json!({"kind": "asked", "head": head}),
        HookOutcome::Denied { head } => json!({"kind": "denied", "head": head}),
        HookOutcome::Rewritten {
            call,
            rewritten_arguments,
        } => json!({
            "kind": "rewritten",
            "call": call.as_str(),
            "rewritten_arguments": rewritten_arguments,
        }),
        HookOutcome::Filtered {
            call,
            original_bytes,
            filtered_bytes,
        } => json!({
            "kind": "filtered",
            "call": call.as_str(),
            "original_bytes": original_bytes,
            "filtered_bytes": filtered_bytes,
        }),
        HookOutcome::Continued { nth, of, head } => {
            json!({"kind": "continued", "nth": nth, "of": of, "head": head})
        }
        HookOutcome::StopBoundReached { max, head } => {
            json!({"kind": "stop_bound_reached", "max": max, "head": head})
        }
        HookOutcome::Failed { error, detail } => {
            json!({"kind": "failed", "error": error.name(), "detail": detail})
        }
    };
    json!({
        "event": name,
        "hook_event": hook_event.name(),
        "hook": hook,
        "origin": origin,
        "tool": tool.map(ToolName::as_str),
        "entry": entry.map(ToString::to_string),
        "outcome": outcome_json,
    })
}

/// A `checked` line: the note, when one was written, and what the check came to.
fn checked_json(name: &str, entry: Option<&EntryId>, check: &StopCheck) -> Value {
    json!({"event": name, "entry": entry.map(ToString::to_string), "check": check_json(check)})
}

/// What a stop check came to, as the `checked` line and the run's `result` say it.
pub(crate) fn check_json(check: &StopCheck) -> Value {
    match check {
        StopCheck::Clean { lines } => json!({"kind": "clean", "lines": lines}),
        StopCheck::Returned { nth, lines } => {
            json!({"kind": "returned", "nth": nth, "lines": lines})
        }
        StopCheck::Failing { lines } => json!({"kind": "failing", "lines": lines}),
        StopCheck::NotChecked { pages, why } => {
            json!({"kind": "not_checked", "pages": pages, "why": why_json(why)})
        }
        StopCheck::Held { checks, why } => {
            json!({"kind": "not_checked", "checks": checks, "why": why_json(why)})
        }
    }
}

/// Why nothing was checked, as the `not_checked` kinds say it.
fn why_json(why: &NotChecked) -> Value {
    match why {
        NotChecked::Off => json!({"kind": "off"}),
        NotChecked::NoBrowser(detail) => json!({"kind": "no_browser", "detail": detail}),
        NotChecked::NotPermitted(detail) => json!({"kind": "not_permitted", "detail": detail}),
        NotChecked::Failed(detail) => json!({"kind": "failed", "detail": detail}),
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
            of,
            after,
            cause,
            why,
        } => json!({
            "kind": "retry",
            "attempt": attempt,
            "of": of,
            "after_ms": after.get(),
            "status": cause.status(),
            "why": why.text(),
        }),
        Wait::Summary => json!({"kind": "summary"}),
        Wait::Approval { call } => json!({"kind": "approval", "call": call.as_str()}),
        Wait::Tool { call } => json!({"kind": "tool", "call": call.as_str()}),
    }
}

/// One effect of a plan, by its kind; a path is as the model is shown it.
fn effect_json(effect: &Effect) -> Value {
    match effect {
        Effect::Read(path) => json!({"kind": "read", "path": path.shown()}),
        Effect::Write(path) => json!({"kind": "write", "path": path.shown()}),
        Effect::Move { from, to } => {
            json!({"kind": "move", "from": from.shown(), "to": to.shown()})
        }
        Effect::Network { host } => json!({"kind": "network", "host": host}),
        Effect::Process { command, cwd } => {
            json!({"kind": "process", "command": command, "cwd": cwd.shown()})
        }
        Effect::Browser { page } => json!({"kind": "browser", "page": page}),
        Effect::Host { class } => json!({"kind": "host", "class": class}),
        Effect::Mcp { server, tool } => {
            json!({"kind": "mcp", "server": server.as_str(), "tool": tool.as_str()})
        }
        Effect::Memory {
            act,
            scope,
            file,
            text,
        } => json!({
            "kind": "memory",
            "act": match act {
                MemoryAct::Save => "save",
                MemoryAct::Forget => "forget",
            },
            "scope": scope.word(),
            "file": file,
            "text": text,
        }),
        Effect::Skill { name } => json!({"kind": "skill", "name": name}),
    }
}

fn effects_json(effects: &[Effect]) -> Value {
    Value::Array(effects.iter().map(effect_json).collect())
}

fn allowance_json(allowance: &Allowance) -> Value {
    match allowance {
        Allowance::ByPolicy => json!({"kind": "by_policy"}),
        Allowance::Once => json!({"kind": "once"}),
        Allowance::Granted => json!({"kind": "granted"}),
        Allowance::Always(key) => json!({"kind": "always", "key": key.to_string()}),
        Allowance::ByRule(rule) => json!({"kind": "by_rule", "rule": rule}),
        Allowance::ByMode(mode) => json!({"kind": "by_mode", "mode": mode.word()}),
    }
}

fn answer_json(answer: &ApprovalAnswer) -> Value {
    match answer {
        ApprovalAnswer::Allowed(allowance) => {
            json!({"kind": "allowed", "allowance": allowance_json(allowance)})
        }
        ApprovalAnswer::Rejected { why } => json!({"kind": "rejected", "why": why}),
        ApprovalAnswer::Withdrawn => json!({"kind": "withdrawn"}),
        ApprovalAnswer::Failed { refusal } => {
            json!({"kind": "failed", "refusal": refusal.text(), "name": refusal.name()})
        }
    }
}

/// What the next request on a head reads again, in the verdict's words; a time or a count that is not known is `null`.
fn price_json(price: &Price) -> Value {
    match price {
        Price::Floor {
            prompt,
            floor,
            reread,
            time,
        } => json!({
            "kind": "floor",
            "prompt": prompt.get(),
            "floor": floor.get(),
            "reread": reread.get(),
            "time_ms": time.map(Millis::get),
        }),
        Price::NoFloor { prompt, time } => json!({
            "kind": "no_floor",
            "prompt": prompt.get(),
            "time_ms": time.map(Millis::get),
        }),
        Price::NotReported => json!({"kind": "not_reported"}),
        Price::Unknown { missing } => json!({"kind": "unknown", "missing": value_of(missing)}),
        Price::ImageUnavailable { entry, why } => json!({
            "kind": "image_unavailable",
            "entry": entry.to_string(),
            "why": value_of(why),
        }),
    }
}

fn outcome_json(outcome: &CallOutcome) -> Value {
    match outcome {
        CallOutcome::Output {
            exit,
            bytes,
            preview,
            took,
            images,
            // What a screen shows beside a failed call's row is not in the log: its format is as it was.
            said: _,
        } => json!({
            "kind": "output",
            "exit": exit,
            "bytes": bytes.get(),
            "preview": &**preview,
            "took_ms": took.get(),
            "images": images
                .iter()
                .map(|image| json!({
                    "media": image.media.name(),
                    "width": image.width,
                    "height": image.height,
                    "bytes": image.bytes.get(),
                }))
                .collect::<Vec<_>>(),
        }),
        CallOutcome::Failed {
            error,
            refusal,
            took,
        } => json!({
            "kind": "failed",
            "error": error.as_str(),
            "refusal": refusal.text(),
            "name": refusal.name(),
            "took_ms": took.map(Millis::get),
        }),
        CallOutcome::Rejected { why, remembered } => {
            json!({"kind": "rejected", "why": why, "remembered": remembered})
        }
        CallOutcome::Cancelled { took } => {
            json!({"kind": "cancelled", "took_ms": took.map(Millis::get)})
        }
        CallOutcome::NotRun => json!({"kind": "not_run"}),
    }
}

fn branched_json(
    name: &str,
    head: &HeadName,
    at: &EntryId,
    entry: &EntryId,
    price: &Price,
) -> Value {
    json!({
        "event": name,
        "head": head.as_str(),
        "at": at.to_string(),
        "entry": entry.to_string(),
        "price": price_json(price),
    })
}

fn switched_json(
    name: &str,
    from: &HeadName,
    head: &HeadName,
    to: &EntryId,
    entry: &EntryId,
    price: &Price,
) -> Value {
    json!({
        "event": name,
        "from": from.as_str(),
        "head": head.as_str(),
        "to": to.to_string(),
        "entry": entry.to_string(),
        "price": price_json(price),
    })
}

fn finished_json(
    name: &str,
    call: &CallId,
    tool: &ToolName,
    entry: &EntryId,
    outcome: &CallOutcome,
) -> Value {
    json!({
        "event": name,
        "call": call.as_str(),
        "tool": tool.as_str(),
        "entry": entry.to_string(),
        "outcome": outcome_json(outcome),
    })
}

/// The word a run's start is logged as.
const fn how_word(how: RunStart) -> &'static str {
    match how {
        RunStart::Prompt => "prompt",
        RunStart::Resume => "resume",
        RunStart::Compaction => "compaction",
    }
}

/// The JSON of a summary request asked once more: why, and the first request's counts.
fn again_json(name: &str, why: Again, usage: &Usage) -> Value {
    json!({"event": name, "why": why.name(), "usage": value_of(usage)})
}

/// The JSON of a compaction: the entry that holds the summary, how many turns it stands for, whether the turn kept had
/// its answer, and the summary request's counts.
fn compacted_json(
    name: &str,
    entry: &EntryId,
    summarized: u32,
    kept: Kept,
    usage: &Usage,
) -> Value {
    json!({"event": name, "entry": entry.to_string(), "summarized": summarized, "kept": kept.name(), "usage": value_of(usage)})
}

/// The JSON of a question the approver was asked: the call, the tool and its arguments, what the effects would be, what
/// "always" would cover, and the protected path that made it ask (`guard`), when one did.
fn requested_json(name: &str, call: &CallId, request: &ApprovalRequest) -> Value {
    json!({
        "event": name,
        "call": call.as_str(),
        "tool": request.tool().as_str(),
        "arguments": request.arguments(),
        "effects": effects_json(request.effects()),
        "always": request.always_key().to_string(),
        "guard": request.guard().map(Guard::words),
    })
}

/// The JSON of an event: its fields as [`fields`] has them, and the model a response named, which only a `turn_ended`
/// whose server named one carries. A line without it is the line every earlier build wrote, and a reader that does not
/// know the key reads it as `unknown_field` (the optional-field rule of design §3).
pub(crate) fn json(event: &Event) -> Value {
    let mut line = fields(event);
    if let Event::TurnEnded {
        model: Some(model), ..
    } = event
        && let Some(object) = line.as_object_mut()
    {
        object.insert("model".to_owned(), json!(model.as_str()));
    }
    line
}

/// The fields of an event that every build wrote.
fn fields(event: &Event) -> Value {
    let name = kind(event);
    match event {
        Event::RunStarted { how, engine } => {
            json!({"event": name, "how": how_word(*how), "engine": value_of(engine)})
        }
        Event::Noted { entry, note, text } => noted_json(name, entry, *note, text),
        Event::Checked { entry, check } => checked_json(name, entry.as_ref(), check),
        Event::Hooked {
            event,
            hook,
            origin,
            tool,
            entry,
            outcome,
        } => hooked_json(
            name,
            *event,
            (hook, *origin),
            tool.as_ref(),
            entry.as_ref(),
            outcome,
        ),
        Event::Received {
            entry,
            from,
            offset,
            text,
        } => received_json(name, entry, from, *offset, text),
        Event::InboxRefused {
            offset,
            bytes,
            refusal,
        } => refused_json(name, *offset, *bytes, refusal),
        Event::Posted { call, turn, text } => posted_json(name, call, *turn, text),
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
            speed,
            ..
        } => turn_ended_json(
            name,
            (*turn, entry, end),
            usage,
            *reread,
            (verdict, speed.as_ref()),
        ),
        Event::Slip { call, tool, error } => slip_json(name, call, tool, error.as_str()),
        Event::CallPlanned {
            call,
            tool,
            effects,
        } => {
            json!({"event": name, "call": call.as_str(), "tool": tool.as_str(), "effects": effects_json(effects)})
        }
        Event::ApprovalRequested { call, request } => requested_json(name, call, request),
        Event::ApprovalDecided { call, answer } => {
            json!({"event": name, "call": call.as_str(), "answer": answer_json(answer)})
        }
        Event::CallStarted {
            call,
            tool,
            allowance,
        } => {
            json!({"event": name, "call": call.as_str(), "tool": tool.as_str(), "allowance": allowance_json(allowance)})
        }
        Event::CallFinished {
            call,
            tool,
            entry,
            outcome,
            ..
        } => finished_json(name, call, tool, entry, outcome),
        Event::RepeatBlocked { call, tool } => {
            json!({"event": name, "call": call.as_str(), "tool": tool.as_str()})
        }
        Event::SummaryAgain { why, usage } => again_json(name, *why, usage),
        Event::Compacted {
            entry,
            summarized,
            kept,
            usage,
        } => compacted_json(name, entry, *summarized, *kept, usage),
        Event::RunEnded { stop, turns } => {
            json!({"event": name, "stop": stop.name(), "turns": turns})
        }
        Event::RunFailed { refusal } | Event::CompactionStopped { refusal } => {
            json!({"event": name, "refusal": refusal.text(), "name": refusal.name()})
        }
        Event::JournalRepaired { .. } | Event::Branched { .. } | Event::HeadSwitched { .. } => {
            tree_fields(name, event)
        }
        Event::Lagged { dropped } => json!({"event": name, "dropped": dropped}),
    }
}

/// Fields of journal-tree lifecycle events (`journal_repaired`, `branched`, `head_switched`).
fn tree_fields(name: &str, event: &Event) -> Value {
    match event {
        Event::JournalRepaired {
            cut,
            calls,
            blobs_removed,
        } => repaired_json(name, *cut, calls, *blobs_removed),
        Event::Branched {
            head,
            at,
            entry,
            price,
        } => branched_json(name, head, at, entry, price),
        Event::HeadSwitched {
            from,
            head,
            to,
            entry,
            price,
        } => switched_json(name, from, head, to, entry, price),
        Event::RunStarted { .. }
        | Event::Noted { .. }
        | Event::Checked { .. }
        | Event::Hooked { .. }
        | Event::Received { .. }
        | Event::InboxRefused { .. }
        | Event::TurnStarted { .. }
        | Event::Waiting { .. }
        | Event::FirstToken { .. }
        | Event::TextDelta { .. }
        | Event::ThoughtDelta { .. }
        | Event::CallStart { .. }
        | Event::CallArgs { .. }
        | Event::TurnEnded { .. }
        | Event::Slip { .. }
        | Event::Posted { .. }
        | Event::CallPlanned { .. }
        | Event::ApprovalRequested { .. }
        | Event::ApprovalDecided { .. }
        | Event::CallStarted { .. }
        | Event::CallFinished { .. }
        | Event::RepeatBlocked { .. }
        | Event::SummaryAgain { .. }
        | Event::Compacted { .. }
        | Event::RunEnded { .. }
        | Event::RunFailed { .. }
        | Event::CompactionStopped { .. }
        | Event::Lagged { .. } => json!({"event": name}),
    }
}

/// The `slip` event: the call, the tool it named and the error its `tool` entry carries.
fn slip_json(name: &str, call: &CallId, tool: &ToolName, error: &str) -> Value {
    json!({
        "event": name,
        "call": call.as_str(),
        "tool": tool.as_str(),
        "error": error,
    })
}

/// The `journal_repaired` event: the bytes cut, the calls the repair answered and the image files removed.
fn repaired_json(name: &str, cut: Bytes, calls: &[RepairedCall], blobs_removed: u32) -> Value {
    json!({
        "event": name,
        "cut_bytes": cut.get(),
        "blobs_removed": blobs_removed,
        "calls": calls
            .iter()
            .map(|repaired| json!({"call": repaired.call.as_str(), "result": value_of(&repaired.result)}))
            .collect::<Vec<_>>(),
    })
}

/// The `noted` event: the note's entry, its kind and the text the model reads.
fn noted_json(name: &str, entry: &EntryId, note: NoteKind, text: &str) -> Value {
    json!({
        "event": name,
        "entry": entry.to_string(),
        "note": note.as_str(),
        "text": text,
    })
}

/// The `received` event: the note's entry, the sender, the position past the line and what it says.
fn received_json(name: &str, entry: &EntryId, from: &Sender, offset: Offset, text: &str) -> Value {
    json!({
        "event": name,
        "entry": entry.to_string(),
        "from": from.as_str(),
        "offset": offset.get(),
        "text": text,
    })
}

/// The `inbox_refused` event: the position past the skipped line, its size and the refusal's text and name.
fn refused_json(name: &str, offset: Offset, bytes: u64, refusal: &Refusal) -> Value {
    json!({
        "event": name,
        "offset": offset.get(),
        "bytes": bytes,
        "refusal": refusal.text(),
        "name": refusal.name(),
    })
}

/// The `posted` event: the `tell` call, its turn and the text written to the outbox.
fn posted_json(name: &str, call: &CallId, turn: u32, text: &str) -> Value {
    json!({"event": name, "call": call.as_str(), "turn": turn, "text": text})
}

/// The `turn_ended` event: the turn with its entry and how it ended (`turn`), the counts, the re-read, the verdict and
/// the speed of the request.
fn turn_ended_json(
    name: &str,
    (turn, entry, end): (u32, &EntryId, &TurnEnd),
    usage: &Usage,
    reread: Option<Tokens>,
    (verdict, speed): (&Verdict, Option<&Speed>),
) -> Value {
    json!({
        "event": name,
        "turn": turn,
        "entry": entry.to_string(),
        "end": lines::end(end),
        "usage": value_of(usage),
        "reread": reread.map(Tokens::get),
        "verdict": value_of(verdict),
        "speed": speed::request_json(speed),
    })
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
