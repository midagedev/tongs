//! How a headless run ended, said once: the exit code it gets, the `result` object `--json` ends with and the summary line
//! of the default output. Both are made from the same [`Report`], which is made from the run's [`Tally`], so they cannot
//! disagree with each other or with the events that came before them.
//!
//! The exit is decided by one total match ([`exit_of`]); the table, in order of what outranks what:
//!
//! | what happened | exit |
//! |---|---|
//! | a signal stopped the run | the signal's (130, 143, 129, 131) |
//! | `--timeout` ran out | `timed_out` (81) |
//! | the run stopped before the model ended its turn (`--max-turns`, the slip and repeat guards, the length limit), or ended with no text | `incomplete` (79) |
//! | the answer is whole, and a call was refused | `refused` (80) |
//! | the answer is whole, and nothing was refused | `ok` (0) |
//! | the engine, the journal or the output failed | that failure's own code, before any of these |

use std::num::NonZeroU64;

use serde_json::{Value, json};
use tongs_core::ids::SessionId;
use tongs_core::run::{Stop, StopCheck};
use tongs_core::tools::{SandboxState, Unavailable};
use tongs_core::units::Millis;
use tongs_tui::Show;

use super::tally::{Sum, Tally};
use crate::exit::Exit;
use crate::player::Incomplete;
use crate::speed;

/// What stopped a run that the run did not stop itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// A signal, with its exit.
    Signal(Exit),
    /// `--timeout`, with the seconds it was given.
    Timeout(NonZeroU64),
}

/// How the run's own part ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// No run began: a signal came while the engine was being reached or the servers started.
    NotStarted,
    /// The run returned, stopped as the core says.
    Stopped(Stop),
    /// The run failed (the engine, the journal): its failure is the exit.
    Failed,
}

impl Ended {
    /// The word the result and the summary line use.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::NotStarted => "not_started",
            Self::Stopped(stop) => stop.name(),
            Self::Failed => "failed",
        }
    }
}

/// The exit of a run that ended without failing: `cause` is what stopped it, if anything did; `whole` is the check of its
/// answer ([`Incomplete::of_end`]); `refused` is how many calls were refused.
pub(crate) fn exit_of(cause: Option<Cause>, whole: &Result<(), Incomplete>, refused: u32) -> Exit {
    match (cause, whole, refused) {
        (Some(Cause::Signal(exit)), _, _) => exit,
        (Some(Cause::Timeout(_)), _, _) => Exit::TimedOut,
        (None, Err(incomplete), _) => incomplete.exit(),
        (None, Ok(()), 0) => Exit::Ok,
        (None, Ok(()), 1..) => Exit::Refused,
    }
}

/// The keys of the `result` object `--json` ends with and what each holds: `tongs run --help` prints them, and a test holds
/// the table to the object [`Report::result_json`] writes, so the help cannot say what the object does not.
pub(crate) const RESULT: [(&str, &str); 21] = [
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
    ("text", "the final text: the last turn's, as stdout has it"),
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
        "how many times a refused request (429, 502, 503, 504, 529, or a lost connection after an answer) was sent again; 0 when none",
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
];

/// What held the run's `shell` commands, as the `result` says it. It is the one state the chat settles its own with
/// ([`SandboxState`], by [`crate::chat::tools_of`]), read once before the first model turn: a run and a chat in one folder
/// on one machine never part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Sandboxing {
    /// `--no-tools`: no command runs, so nothing is asked of the machine and nothing is confined.
    NoTools,
    /// Commands ran confined to the work folder and the session's temp folder.
    Enforced,
    /// The person asked for no sandbox.
    Off,
    /// Nothing was asked, this machine cannot enforce the default, and commands ran unconfined for this named reason.
    NoSandbox {
        /// The reason's name (`sandbox_kernel_too_old`, ...).
        reason: &'static str,
    },
}

impl Sandboxing {
    /// What holds the commands of a run whose tools are given or not (`no_tools`) under `state`.
    ///
    /// # Errors
    ///
    /// The [`Unavailable`] reason of [`SandboxState::Refused`]: `work-folder` was asked for by name and this machine cannot
    /// give it, so no command may run and the run does not start (the caller's [`crate::failure::Failure::SandboxRun`]).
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

    /// The `sandbox` key of the `result`.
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

/// The bounds a run ran under, reported whether or not it reached them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bounds {
    /// `--max-turns`, or the harness's own limit.
    pub(crate) max_turns: u32,
    /// `--timeout`, in seconds, when given.
    pub(crate) timeout: Option<NonZeroU64>,
    /// How many identical results of one call end the run's patience with it (the repeat guard).
    pub(crate) repeats: u32,
    /// How many turns in a row with no usable call end the run (the slip guard).
    pub(crate) slips: u32,
}

/// What the automatic compaction after the run did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Compaction {
    /// It was not asked for: the policy is off, the window is not known, the prompt is under the share, the run did not
    /// end with a whole answer, or the history held nothing before the kept turn yet (no failure, as in the chat).
    NotDue,
    /// The summary was written.
    Done,
    /// It was asked for and did not give a summary: the refusal's text. The run's exit does not change.
    Failed(String),
}

/// Everything the result and the summary line say.
pub(crate) struct Report<'a> {
    pub(crate) session: Option<SessionId>,
    pub(crate) ended: Ended,
    pub(crate) cause: Option<Cause>,
    pub(crate) exit: Exit,
    pub(crate) bounds: Bounds,
    pub(crate) compaction: Compaction,
    /// The failure's text, when the run failed or ended by a named refusal.
    pub(crate) error: Option<String>,
    /// What held the run's commands.
    pub(crate) sandbox: &'a Sandboxing,
    pub(crate) tally: &'a Tally,
    /// What the summary line shows of the speed (`show.speed`): the result and `/stats` carry every figure whatever it is.
    pub(crate) show: Show,
    /// Validated JSON string extracted under `--output-schema`, overriding raw `tally.text()` on stdout and `result.text`.
    pub(crate) validated_json: Option<&'a str>,
}

impl Report<'_> {
    /// The final text emitted on stdout and as `result.text`: validated JSON when `--output-schema` matched, else the
    /// last turn's text.
    pub(crate) fn text(&self) -> &str {
        self.validated_json.unwrap_or_else(|| self.tally.text())
    }
    /// The word for what stopped the run beyond the run itself: `timeout`, `signal`, or none.
    const fn cause_name(&self) -> Option<&'static str> {
        match self.cause {
            Some(Cause::Timeout(_)) => Some("timeout"),
            Some(Cause::Signal(_)) => Some("signal"),
            None => None,
        }
    }

    /// The `result` object `--json` ends with: one line, keys sorted.
    pub(crate) fn result_json(&self) -> String {
        let tally = self.tally;
        let kinds: serde_json::Map<String, Value> = tally
            .refusals_by_kind()
            .into_iter()
            .map(|(kind, count)| (kind.name().to_owned(), json!(count)))
            .chain([("total".to_owned(), json!(tally.refusals()))])
            .collect();
        let cache: serde_json::Map<String, Value> = tally
            .verdicts()
            .map(|(name, count)| (name.to_owned(), json!(count)))
            .collect();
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
        })
        .to_string()
    }

    /// The line that says what the run changed in the work folder, for a run that did not end whole and clean (a bound, a
    /// timeout, a signal, a failure or a refused call: its exit is not `ok`), so a caller knows whether a partial result
    /// exists. None for a run that ended as it should, and for one that never began. It is the refusal grammar, `<name>:
    /// <what> — <next step>`, and the exit does not change.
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

    /// The lines of the run's last stop check, each a line on stderr before the summary: `checked: …`, `failing: …` or `not
    /// checked: …`; none when nothing was due.
    pub(crate) fn check_lines(&self) -> Vec<String> {
        self.tally.check().map(StopCheck::lines).unwrap_or_default()
    }

    /// The summary line of the default output, the last line on stderr: what the run did and what it cost, in words a
    /// `grep` finds.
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
        // What the run's requests measured, as the chat's end line says it; a figure that was not measured is not here, and a
        // part `show.speed` leaves out is not either. The result (`--json`) carries them all.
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
        if let Some(id) = self.session {
            parts.push(format!("session {id}"));
        }
        parts.join(" · ")
    }
}

/// `31 s`, `2.5 s`: the waits' sum in seconds, to a tenth, as the summary line says it.
fn seconds(wait: Millis) -> String {
    let tenths = wait.get() / 100;
    if tenths.is_multiple_of(10) {
        format!("{} s", tenths / 10)
    } else {
        format!("{}.{} s", tenths / 10, tenths % 10)
    }
}

/// A summed count, or `-` where no request reported it.
fn shown(sum: Sum) -> String {
    sum.get().map_or_else(|| "-".to_owned(), |n| n.to_string())
}

#[cfg(test)]
mod tests;
