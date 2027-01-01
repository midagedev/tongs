use serde_json::{Value, json};
use tongs_core::compaction::{Again, Kept};
use tongs_core::engine::{CallId, Counted, ToolName};
use tongs_core::entry::{HeadName, NoteKind};
use tongs_core::events::{
    ApprovalAnswer, CallOutcome, Event, HookOutcome, Overflow, Overflowed, Refusal, Remedy,
    RunStart, TurnEnd, Wait,
};
use tongs_core::hooks::{HookEvent, HookOrigin};
use tongs_core::ids::{EntryId, SessionId};
use tongs_core::inbox::{Offset, Sender};
use tongs_core::journal::RepairedCall;
use tongs_core::outcome::{CacheBreak, PrefixDiff, ServerCause, Usage, Verdict};
use tongs_core::run::{Capacity, NotChecked, Price, Size, StopCheck};
use tongs_core::speed::Speed;
use tongs_core::tools::{Allowance, ApprovalRequest, Effect, Guard, MemoryAct, Millis};
use tongs_core::units::{Bytes, Tokens};

use crate::lines;
use crate::speed;

pub(crate) const EVENTS: [(&str, &str); 34] = [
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
        "budget_lifted",
        "turn (the request sent with no cap on its thinking, counted as in turn_started), cap (the tokens the request before it was capped at, its budget), thought (about how many tokens its thought was: the reply's completion tokens in the share its reasoning's bytes are of the reply's bytes, at least a sixteenth under the budget); sent after turn_started when the reply before ended in a tool call and the thought had reached the budget, so the thought is finished once; the request after it has the budget again",
    ),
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
        "turn, entry, end (the outcome line's last field: the finish reason, `refused:<type>` for an answer the engine could not read, `empty:asked`, `empty:twice` or `empty:barred` for an answer with no text and no call), usage (prompt, cached, completion: each only when reported), reread, verdict (as the journal writes it), speed ({decode_tps, decode_source, decode_sample, prompt_tps, prompt_source, prompt_sample, first_token_ms}: this request's own figures, each null when it was not measured; the sources are `server` or `clock`; a `_sample` is true when the rate is over too few tokens to be one (under 32 completion or 100 computed prompt tokens); null as a whole for a request that was cut or refused), model (the `model` the response's chunks named, as sent, only when it named one: what the server says answered, which a router or a swap can make another than the one asked for), cache_break (present only when prefix reuse broke against the previous request on this engine: {side: client_moved, kind: header_changed|top_field_changed|item_diverged|shortened, ...} or {side: server_dropped, matched_items, matched_bytes, cause: {kind: template_reasoning_strip|cache_refused|unexplained}})",
    ),
    ("slip", "call, tool, error"),
    (
        "posted",
        "call (the `tell` call), turn, text; one line written to the run's outbox, before the call's call_finished",
    ),
    (
        "call_planned",
        "call, tool, effects: [{kind: read, path} or {kind: write, path} or {kind: network, host} or {kind: process, command, cwd} or {kind: host, class}]",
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
        "entry (the compaction header), summarized (the turns the summary covers), kept (answered or unfinished: whether the turn kept after the summary had its answer; round: a turn with no answer yet was cut inside its tool loop, and its opening and its last rounds were kept), usage (as in turn_ended); the chat's /compact, a run's own compaction between two rounds, and `tongs run PROMPT`'s after its answer",
    ),
    (
        "compaction_stopped",
        "refusal (the text after `tongs: `), name; a run did not compact its own tool loop and goes on: after a summary that could not be had it asks again when the context has grown, so the event may come more than once; after a spent quota, a window that left it no room or a next request still at the line it compacts no more",
    ),
    (
        "images_let_go",
        "count (the oldest images the request no longer carries), carried (the images it carries); a request carries at most 20, and a note stands where each was",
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

pub(crate) const fn kind(event: &Event) -> &'static str {
    match event {
        Event::RunStarted { .. } => "run_started",
        Event::Noted { .. } => "noted",
        Event::Checked { .. } => "checked",
        Event::Hooked { .. } => "hooked",
        Event::Received { .. } => "received",
        Event::InboxRefused { .. } => "inbox_refused",
        Event::TurnStarted { .. } => "turn_started",
        Event::BudgetLifted { .. } => "budget_lifted",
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
        Event::ImagesLetGo { .. } => "images_let_go",
        Event::ContextCounted { .. } => "context_counted",
        Event::ContextOverflow { .. } => "context_overflow",
        Event::JournalRepaired { .. } => "journal_repaired",
        Event::Branched { .. } => "branched",
        Event::HeadSwitched { .. } => "head_switched",
        Event::Lagged { .. } => "lagged",
    }
}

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

fn checked_json(name: &str, entry: Option<&EntryId>, check: &StopCheck) -> Value {
    json!({"event": name, "entry": entry.map(ToString::to_string), "check": check_json(check)})
}

pub(crate) fn check_json(check: &StopCheck) -> Value {
    match check {
        StopCheck::Clean { lines } => json!({"kind": "clean", "lines": lines}),
        StopCheck::Returned { nth, lines } => {
            json!({"kind": "returned", "nth": nth, "lines": lines})
        }
        StopCheck::Failing { lines } => json!({"kind": "failing", "lines": lines}),
        StopCheck::NotChecked { why } => json!({"kind": "not_checked", "why": why_json(why)}),
        StopCheck::Held { checks, why } => {
            json!({"kind": "not_checked", "checks": checks, "why": why_json(why)})
        }
    }
}

fn why_json(why: &NotChecked) -> Value {
    match why {
        NotChecked::NotPermitted(detail) => json!({"kind": "not_permitted", "detail": detail}),
        NotChecked::Failed(detail) => json!({"kind": "failed", "detail": detail}),
    }
}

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

fn effect_json(effect: &Effect) -> Value {
    match effect {
        Effect::Read(path) => json!({"kind": "read", "path": path.shown()}),
        Effect::ReadOutside(path) => {
            json!({"kind": "read", "path": path.shown(), "outside": true})
        }
        Effect::Write(path) => json!({"kind": "write", "path": path.shown()}),
        Effect::Network { host } => json!({"kind": "network", "host": host}),
        Effect::Process { command, cwd, .. } => {
            json!({"kind": "process", "command": command, "cwd": cwd.shown()})
        }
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

const fn how_word(how: RunStart) -> &'static str {
    match how {
        RunStart::Prompt => "prompt",
        RunStart::Resume => "resume",
        RunStart::Compaction => "compaction",
    }
}

fn again_json(name: &str, why: Again, usage: &Usage) -> Value {
    json!({"event": name, "why": why.name(), "usage": value_of(usage)})
}

fn compacted_json(
    name: &str,
    entry: &EntryId,
    summarized: u32,
    kept: Kept,
    usage: &Usage,
) -> Value {
    json!({"event": name, "entry": entry.to_string(), "summarized": summarized, "kept": kept.name(), "usage": value_of(usage)})
}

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

pub(crate) fn json(event: &Event) -> Value {
    let mut line = fields(event);
    if let Event::TurnEnded {
        model, cache_break, ..
    } = event
        && let Some(object) = line.as_object_mut()
    {
        if let Some(model) = model {
            object.insert("model".to_owned(), json!(model.as_str()));
        }
        if let Some(cache_break) = cache_break {
            object.insert("cache_break".to_owned(), cache_break_json(cache_break));
        }
    }
    line
}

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
        Event::BudgetLifted { turn, cap, thought } => lifted_json(name, *turn, *cap, *thought),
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
        Event::ImagesLetGo { count, carried } => let_go_json(name, *count, *carried),
        Event::ContextCounted { counted } => counted_json(name, counted),
        Event::ContextOverflow { overflow } => overflow_json(name, overflow),
        Event::JournalRepaired { .. } | Event::Branched { .. } | Event::HeadSwitched { .. } => {
            tree_fields(name, event)
        }
        Event::Lagged { dropped } => json!({"event": name, "dropped": dropped}),
    }
}

fn counted_json(name: &str, counted: &Counted) -> Value {
    json!({
        "event": name,
        "tokens": match counted {
            Counted::Tokens(tokens) => Some(tokens.get()),
            Counted::Refused(_) => None,
        },
        "refused": match counted {
            Counted::Tokens(_) => Value::Null,
            Counted::Refused(why) => json!(why.to_string()),
        },
    })
}

fn overflow_json(name: &str, overflow: &Overflow) -> Value {
    let (request_from, request) = match overflow.request {
        Size::Reported(tokens) => (Some("reported"), Some(tokens)),
        Size::Counted(tokens) => (Some("counted"), Some(tokens)),
        Size::Estimated(tokens) => (Some("estimated"), Some(tokens)),
        Size::Unknown => (None, None),
    };
    let (window_from, window) = match overflow.window {
        Capacity::Reported(tokens) => (Some("reported"), Some(tokens)),
        Capacity::Planned(tokens) => (Some("planned"), Some(tokens)),
        Capacity::Unknown => (None, None),
    };
    json!({
        "event": name,
        "refusal": overflow.text(),
        "cause": match overflow.cause {
            Overflowed::Refused => "refused",
            Overflowed::EmptyAtLength => "empty_at_length",
            Overflowed::Counted => "counted",
        },
        "request_tokens": request.map(Tokens::get),
        "request_from": request_from,
        "window_tokens": window.map(Tokens::get),
        "window_from": window_from,
        "remedy": match overflow.remedy {
            Remedy::Compacts => "compacts",
            Remedy::Spent => "spent",
            Remedy::Nothing => "nothing",
        },
    })
}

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
        | Event::BudgetLifted { .. }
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
        | Event::ImagesLetGo { .. }
        | Event::ContextCounted { .. }
        | Event::ContextOverflow { .. }
        | Event::Lagged { .. } => json!({"event": name}),
    }
}

fn let_go_json(name: &str, count: usize, carried: usize) -> Value {
    json!({"event": name, "count": count, "carried": carried})
}

fn slip_json(name: &str, call: &CallId, tool: &ToolName, error: &str) -> Value {
    json!({
        "event": name,
        "call": call.as_str(),
        "tool": tool.as_str(),
        "error": error,
    })
}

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

fn noted_json(name: &str, entry: &EntryId, note: NoteKind, text: &str) -> Value {
    json!({
        "event": name,
        "entry": entry.to_string(),
        "note": note.as_str(),
        "text": text,
    })
}

fn received_json(name: &str, entry: &EntryId, from: &Sender, offset: Offset, text: &str) -> Value {
    json!({
        "event": name,
        "entry": entry.to_string(),
        "from": from.as_str(),
        "offset": offset.get(),
        "text": text,
    })
}

fn refused_json(name: &str, offset: Offset, bytes: u64, refusal: &Refusal) -> Value {
    json!({
        "event": name,
        "offset": offset.get(),
        "bytes": bytes,
        "refusal": refusal.text(),
        "name": refusal.name(),
    })
}

fn lifted_json(name: &str, turn: u32, cap: Tokens, thought: Tokens) -> Value {
    json!({"event": name, "turn": turn, "cap": cap.get(), "thought": thought.get()})
}

fn posted_json(name: &str, call: &CallId, turn: u32, text: &str) -> Value {
    json!({"event": name, "call": call.as_str(), "turn": turn, "text": text})
}

#[inline(never)]
fn cache_break_json(cache_break: &CacheBreak) -> Value {
    let mut map = serde_json::Map::new();
    match cache_break {
        CacheBreak::ClientMoved { diff } => {
            map.insert("side".to_owned(), Value::String("client_moved".to_owned()));
            match diff {
                PrefixDiff::HeaderChanged { part } => {
                    map.insert(
                        "kind".to_owned(),
                        Value::String("header_changed".to_owned()),
                    );
                    map.insert("part".to_owned(), Value::String(part.as_str().to_owned()));
                }
                PrefixDiff::TopFieldChanged { field } => {
                    map.insert(
                        "kind".to_owned(),
                        Value::String("top_field_changed".to_owned()),
                    );
                    map.insert("field".to_owned(), Value::String(field.as_str().to_owned()));
                }
                PrefixDiff::ItemDiverged {
                    index,
                    role,
                    matched_bytes,
                    why,
                } => {
                    map.insert("kind".to_owned(), Value::String("item_diverged".to_owned()));
                    map.insert("index".to_owned(), Value::from(*index));
                    map.insert("role".to_owned(), Value::String(role.as_str().to_owned()));
                    map.insert("matched_bytes".to_owned(), Value::from(matched_bytes.get()));
                    map.insert(
                        "why".to_owned(),
                        why.map_or(Value::Null, |w| Value::String(w.as_str().to_owned())),
                    );
                }
                PrefixDiff::Shortened {
                    kept_items,
                    prev_items,
                    matched_bytes,
                    why,
                } => {
                    map.insert("kind".to_owned(), Value::String("shortened".to_owned()));
                    map.insert("kept_items".to_owned(), Value::from(*kept_items));
                    map.insert("prev_items".to_owned(), Value::from(*prev_items));
                    map.insert("matched_bytes".to_owned(), Value::from(matched_bytes.get()));
                    map.insert(
                        "why".to_owned(),
                        why.map_or(Value::Null, |w| Value::String(w.as_str().to_owned())),
                    );
                }
            }
        }
        CacheBreak::ServerDropped {
            matched_items,
            matched_bytes,
            cause,
        } => {
            map.insert(
                "side".to_owned(),
                Value::String("server_dropped".to_owned()),
            );
            map.insert("matched_items".to_owned(), Value::from(*matched_items));
            map.insert("matched_bytes".to_owned(), Value::from(matched_bytes.get()));
            let mut cause_map = serde_json::Map::new();
            match cause {
                ServerCause::TemplateReasoningStrip {
                    last_assistant_index,
                } => {
                    cause_map.insert(
                        "kind".to_owned(),
                        Value::String("template_reasoning_strip".to_owned()),
                    );
                    cause_map.insert(
                        "last_assistant_index".to_owned(),
                        Value::from(*last_assistant_index),
                    );
                }
                ServerCause::CacheRefused => {
                    cause_map.insert("kind".to_owned(), Value::String("cache_refused".to_owned()));
                }
                ServerCause::Unexplained => {
                    cause_map.insert("kind".to_owned(), Value::String("unexplained".to_owned()));
                }
            }
            map.insert("cause".to_owned(), Value::Object(cause_map));
        }
    }
    Value::Object(map)
}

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

pub(crate) fn line(event: &Event) -> String {
    json(event).to_string()
}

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
