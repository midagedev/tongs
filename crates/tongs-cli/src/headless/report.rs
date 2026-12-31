use std::borrow::Cow;
use std::num::NonZeroU64;

use serde_json::{Value, json};
use tongs_core::engine::Released;
use tongs_core::ids::SessionId;
use tongs_core::run::{Stop, StopCheck};
use tongs_core::tools::{JobsLeft, SandboxState, Unavailable};
use tongs_core::units::Millis;
use tongs_tui::Show;

use super::tally::{Sum, Tally};
use crate::exit::Exit;
use crate::player::Incomplete;
use crate::speed;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    Signal(Exit),
    Timeout(NonZeroU64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    NotStarted,
    Stopped(Stop),
    Failed,
}

impl Ended {
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Stopped(stop) => stop.name(),
            Self::Failed => "failed",
        }
    }
}

pub(crate) fn exit_of(cause: Option<Cause>, whole: &Result<(), Incomplete>, refused: u32) -> Exit {
    match (cause, whole, refused) {
        (Some(Cause::Signal(exit)), _, _) => exit,
        (Some(Cause::Timeout(_)), _, _) => Exit::TimedOut,
        (None, Err(incomplete), _) => incomplete.exit(),
        (None, Ok(()), 0) => Exit::Ok,
        (None, Ok(()), 1..) => Exit::Refused,
    }
}

pub(crate) const RESULT: [(&str, &str); 23] = [
    ("event", "always `result`"),
    (
        "stop",
        "how the run ended: end_turn, length, turn_limit, slip_limit, repeat_limit, cancelled, failed, or not_started (a signal came before the run began)",
    ),
    (
        "cause",
        "null, or `timeout` or `signal` when the run was stopped from outside",
    ),
    ("exit", "the exit's name; its number is `code`"),
    ("code", "the process's exit code"),
    ("session", "the session id, null when none was made"),
    (
        "text",
        "the final text, as stdout has it: the last turn's, after the answer given before a note on jobs left running",
    ),
    ("turns", "model turns taken"),
    ("tool_calls", "calls that ended, run or not"),
    (
        "refusals",
        "calls refused: total, needs_approval, frozen, rejected_before, denied_by_rule, denied_by_hook, plan_mode",
    ),
    (
        "tokens",
        "prompt, cached and completion, summed over the requests that reported them, null where none did",
    ),
    ("cache", "how many requests each cache verdict named got"),
    (
        "retries",
        "how many times a refused request (429, 502, 503, 504, 520 to 524, 529, 530, or a lost connection after an answer), or one whose stream broke off, went silent or named a load, was sent again; 0 when none",
    ),
    (
        "retry_wait_ms",
        "the waits those retries were given, summed in milliseconds (a wait cut short by a signal or --timeout counts whole)",
    ),
    (
        "speed",
        "decode_tps and prompt_tps (tokens a second: the run's tokens over its time, over the requests that had the figure), decode_source and prompt_source (`server` where the engine said it, `clock` where tongs timed it: only decode can be `clock`), decode_sample and prompt_sample (true when the rate is over fewer than 32 completion tokens or 100 computed prompt tokens, so it is a sample and not a rate: the value stays, and the summary line leaves it out), first_token_ms (the first request's wait); each null when it was not measured",
    ),
    (
        "bounds",
        "max_turns, timeout_seconds (null when not given), repeat_limit, slip_limit",
    ),
    (
        "compaction",
        "null, or the automatic compaction after the run: `outcome` done or failed, and `error`",
    ),
    (
        "error",
        "the named line of the failure or refusal that ended the run, or null",
    ),
    (
        "changed",
        "what the run changed in the work folder, from its own tool calls: written, edited, moved (from, to), interrupted (cut off while running, so maybe changed) and unlisted (the number of shell and MCP calls, whose changes cannot be listed)",
    ),
    (
        "check",
        "null when nothing was due, or the last stop check of the run's last turn, as the `checked` event says it: {kind: clean, lines} (each page opened, each command of stop_checks run, without a finding), {kind: returned, nth, lines}, {kind: failing, lines} (the findings stayed when the run ended), {kind: not_checked, pages, why} or {kind: not_checked, checks, why} (the commands not run)",
    ),
    (
        "sandbox",
        "what held the `shell` tool's commands: null with --no-tools (no command runs); else `state` enforced (confined to the work folder and the session's temp folder), off (asked off) or no_sandbox (nothing was asked, this machine cannot enforce it, commands ran unconfined), and `reason`, null or the name of why no_sandbox",
    ),
    (
        "jobs",
        "the background jobs at the end of the run: `stopped`, the names of those tongs stopped, and `kept`, each job started with keep that still runs ({name, pgid, log})",
    ),
    (
        "released",
        "what the server gave back when the run asked it to drop the session's cache at its end, after the jobs were stopped (only a server whose /props declares `cache_release`): {states, slots, host_bytes, slot_positions, gave_back, pending}, gave_back in bytes or null; null when nothing was asked or the request failed, which changes nothing else",
    ),
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Sandboxing {
    NoTools,
    Enforced,
    Off,
    NoSandbox { reason: &'static str },
}

impl Sandboxing {
    pub(crate) fn of(no_tools: bool, state: &SandboxState) -> Result<Self, Unavailable> {
        if no_tools {
            return Ok(Self::NoTools);
        }
        match state {
            SandboxState::Off => Ok(Self::Off),
            SandboxState::Enforced { .. } => Ok(Self::Enforced),
            SandboxState::NoSandbox(why) => Ok(Self::NoSandbox { reason: why.name() }),
            SandboxState::Refused(why) => Err(why.clone()),
        }
    }

    fn json(&self) -> Value {
        let (state, reason) = match self {
            Self::NoTools => return Value::Null,
            Self::Enforced => ("enforced", None),
            Self::Off => ("off", None),
            Self::NoSandbox { reason } => ("no_sandbox", Some(*reason)),
        };
        json!({"state": state, "reason": reason})
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bounds {
    pub(crate) max_turns: u32,
    pub(crate) timeout: Option<NonZeroU64>,
    pub(crate) repeats: u32,
    pub(crate) slips: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Compaction {
    NotDue,
    Done,
    Failed(String),
}

pub(crate) struct Report<'a> {
    pub(crate) session: Option<SessionId>,
    pub(crate) ended: Ended,
    pub(crate) cause: Option<Cause>,
    pub(crate) exit: Exit,
    pub(crate) bounds: Bounds,
    pub(crate) compaction: Compaction,
    pub(crate) error: Option<String>,
    pub(crate) sandbox: &'a Sandboxing,
    pub(crate) tally: &'a Tally,
    pub(crate) show: Show,
    pub(crate) validated_json: Option<&'a str>,
    pub(crate) jobs: JobsLeft,
    pub(crate) released: Option<Released>,
}

impl Report<'_> {
    pub(crate) fn text(&self) -> Cow<'_, str> {
        self.validated_json
            .map_or_else(|| self.tally.text(), Cow::Borrowed)
    }
    const fn cause_name(&self) -> Option<&'static str> {
        match self.cause {
            Some(Cause::Timeout(_)) => Some("timeout"),
            Some(Cause::Signal(_)) => Some("signal"),
            None => None,
        }
    }

    pub(crate) fn result_json(&self) -> String {
        let tally = self.tally;
        let mut kinds = serde_json::Map::new();
        kinds.extend(
            tally
                .refusals_by_kind()
                .into_iter()
                .map(|(kind, count)| (kind.name().to_owned(), json!(count)))
                .chain([("total".to_owned(), json!(tally.refusals()))]),
        );
        let mut cache = serde_json::Map::new();
        cache.extend(
            tally
                .verdicts()
                .map(|(name, count)| (name.to_owned(), json!(count))),
        );
        let compaction = match &self.compaction {
            Compaction::NotDue => Value::Null,
            Compaction::Done => json!({"outcome": "done"}),
            Compaction::Failed(error) => json!({"outcome": "failed", "error": error}),
        };
        json!({
            "event": "result",
            "stop": self.ended.name(),
            "cause": self.cause_name(),
            "exit": self.exit.name(),
            "code": self.exit.code(),
            "session": self.session.map(|id| id.to_string()),
            "text": self.text(),
            "turns": tally.turns(),
            "tool_calls": tally.calls(),
            "refusals": kinds,
            "tokens": {
                "prompt": tally.prompt().get(),
                "cached": tally.cached().get(),
                "completion": tally.completion().get(),
            },
            "cache": cache,
            "retries": tally.retries(),
            "retry_wait_ms": tally.retry_wait().get(),
            "speed": speed::totals_json(tally.speed()),
            "bounds": {
                "max_turns": self.bounds.max_turns,
                "timeout_seconds": self.bounds.timeout.map(NonZeroU64::get),
                "repeat_limit": self.bounds.repeats,
                "slip_limit": self.bounds.slips,
            },
            "compaction": compaction,
            "error": self.error,
            "changed": tally.changed().json(),
            "check": tally.check().map_or(Value::Null, crate::eventlog::check_json),
            "sandbox": self.sandbox.json(),
            "jobs": {
                "stopped": self.jobs.stopped,
                "kept": self.jobs.kept.iter().map(|job| json!({"name": job.name, "pgid": job.pgid, "log": job.log})).collect::<Vec<_>>(),
            },
            "released": crate::release::json(self.released.as_ref()),
        })
        .to_string()
    }

    pub(crate) fn partial_line(&self) -> Option<String> {
        if self.exit == Exit::Ok || self.ended == Ended::NotStarted {
            return None;
        }
        let next = self.session.map_or_else(
            || "the session holds the run so far".to_owned(),
            |id| {
                format!(
                    "the session holds the run so far; `tongs run --session {id}` goes on from it"
                )
            },
        );
        Some(format!(
            "partial_result: as far as it got, the run {} — {next}",
            self.tally.changed().words()
        ))
    }

    pub(crate) fn check_lines(&self) -> Vec<String> {
        self.tally.check().map(StopCheck::lines).unwrap_or_default()
    }

    pub(crate) fn summary(&self) -> String {
        let tally = self.tally;
        let mut parts = vec![match self.cause {
            Some(Cause::Timeout(seconds)) => {
                format!("stop {} (timeout {seconds} s)", self.ended.name())
            }
            Some(Cause::Signal(exit)) => format!("stop {} ({})", self.ended.name(), exit.name()),
            None => format!("stop {}", self.ended.name()),
        }];
        parts.push(format!("turns {}", tally.turns()));
        parts.push(format!("tool calls {}", tally.calls()));
        parts.push(if tally.refusals() == 0 {
            "refusals 0".to_owned()
        } else {
            let kinds: Vec<String> = tally
                .refusals_by_kind()
                .into_iter()
                .filter(|(_, count)| *count > 0)
                .map(|(kind, count)| format!("{} {count}", kind.name()))
                .collect();
            format!("refusals {} ({})", tally.refusals(), kinds.join(", "))
        });
        parts.push(format!(
            "tokens prompt {}, cached {}, completion {}",
            shown(tally.prompt()),
            shown(tally.cached()),
            shown(tally.completion())
        ));
        parts.extend(
            speed::totals_figures(tally.speed())
                .masked(self.show.speed)
                .parts(),
        );
        let verdicts: Vec<String> = tally
            .verdicts()
            .map(|(name, count)| format!("{name} {count}"))
            .collect();
        parts.push(if verdicts.is_empty() {
            "cache -".to_owned()
        } else {
            format!("cache {}", verdicts.join(", "))
        });
        if tally.retries() > 0 {
            parts.push(format!(
                "retries {} (waited {})",
                tally.retries(),
                seconds(tally.retry_wait())
            ));
        }
        if !self.jobs.stopped.is_empty() {
            parts.push(format!("jobs stopped {}", self.jobs.stopped.join(", ")));
        }
        for job in &self.jobs.kept {
            parts.push(format!(
                "kept {} (process group {}, log {})",
                job.name, job.pgid, job.log
            ));
        }
        if let Some(words) = self.released.as_ref().and_then(crate::release::words) {
            parts.push(format!("released {words}"));
        }
        if let Some(id) = self.session {
            parts.push(format!("session {id}"));
        }
        parts.join(" · ")
    }
}

fn seconds(wait: Millis) -> String {
    let tenths = wait.get() / 100;
    if tenths.is_multiple_of(10) {
        format!("{} s", tenths / 10)
    } else {
        format!("{}.{} s", tenths / 10, tenths % 10)
    }
}

fn shown(sum: Sum) -> String {
    sum.get().map_or_else(|| "-".to_owned(), |n| n.to_string())
}

#[cfg(test)]
mod tests;
