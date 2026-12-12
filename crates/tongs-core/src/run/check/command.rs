//! The command kind of the stop check: a row of [`crate::tools::StopChecks`] planned and run as a `shell` call of the model's is, and
//! read into one report. The rule that makes a row due, the account of a stop and its note are in the parent.

use std::sync::Arc;

use crate::tools::{
    Admission, BUILTIN, Captured, Ended, Judgment, Plan, Rule, Sandbox, Seconds, ShellReport,
    ShellTool, StopCheckSpec, Tool, ToolError, Toolbox, Unpaid, push_fmt,
};
use crate::units::{Millis, UnixMillis};

use super::NotChecked;

/// The most bytes of a command's output a report keeps: its end, where a build or a test names what went wrong.
// PIN(2026-12-13): design value, the bound of the check that follows a write (`tools::check::run`): 8 KiB holds a
// compiler error with its context many times over and is about 2k tokens at 4 bytes a token [d].
pub(super) const TAIL_BYTES: usize = 8 * 1024;

/// A stop check that ran: its row, what the `shell` tool reports of the command, and how long it took.
pub(super) struct Ran {
    spec: Arc<StopCheckSpec>,
    report: ShellReport,
    took: Millis,
}

impl Ran {
    /// The report of a command that ran between `started` and `ended`, two reads of the clock seat.
    pub(super) fn new(
        spec: Arc<StopCheckSpec>,
        report: ShellReport,
        started: UnixMillis,
        ended: UnixMillis,
    ) -> Self {
        Self {
            spec,
            report,
            took: Millis::new(ended.checked_sub(started).map_or(0, UnixMillis::get)),
        }
    }

    /// The row's name.
    pub(super) fn name(&self) -> &str {
        self.spec.name()
    }

    /// The command as the person wrote it.
    pub(super) fn command(&self) -> &str {
        self.spec.command()
    }

    /// Whether the command did not vouch for the work: any exit but 0, a signal, or its time running out.
    pub(super) fn found(&self) -> bool {
        !matches!(self.report.ended, Ended::Exited { code: 0 })
    }

    /// How the command ended, as a line and a report say it.
    fn how(&self) -> String {
        match self.report.ended {
            Ended::Exited { code } => format!("exited {code} in {}", Seconds(self.took)),
            Ended::Signaled { signal } => {
                format!("was ended by signal {signal} in {}", Seconds(self.took))
            }
            Ended::TimedOut => format!(
                "did not end in {} and was ended",
                Seconds(self.report.timeout)
            ),
            // A cancelled call is the tool's error, never a report: nothing is built from one.
            Ended::Cancelled => "was cancelled".to_owned(),
        }
    }

    /// The line a person reads: the check, its command, and how it ended.
    pub(super) fn line(&self) -> String {
        format!(
            "{} ({}) {}",
            self.spec.name(),
            self.spec.command(),
            self.how()
        )
    }

    /// Whether the command passed.
    pub(super) fn passed(&self) -> bool {
        !self.found()
    }

    /// The report the model reads: what ran, how it ended, and the end of what it wrote, each on its own lines.
    pub(super) fn text(&self) -> String {
        let mut out = format!(
            "stop check {} ({}) {}.\n",
            self.spec.name(),
            self.spec.command(),
            self.how()
        );
        let (tail, cut) = tail(&self.report.output);
        if cut > 0 {
            push_fmt(
                &mut out,
                format_args!(
                    "[... {cut} of {} bytes of its output are not shown; what follows is its end ...]\n",
                    self.report.output.total_bytes
                ),
            );
        }
        if self.report.output.total_bytes == 0 {
            out.push_str("(it wrote nothing)\n");
        } else {
            out.push_str(&tail);
            if !tail.ends_with('\n') {
                out.push('\n');
            }
        }
        if let Some(line) = self.report.held_open() {
            out.push_str(line);
            out.push('\n');
        }
        if self.report.output.invalid_utf8 {
            out.push_str("[output had bytes that are not valid UTF-8; they are shown as U+FFFD]\n");
        }
        if let Some(hint) = self.report.denial_hint.and_then(Sandbox::hint) {
            out.push_str(hint);
            if !hint.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    }
}

/// The last of what a command wrote, at most [`TAIL_BYTES`] of it, and how many bytes before it are not shown. What
/// the `shell` tool kept is the head and the tail under its cap; a stop check keeps the tail alone and counts the rest.
pub(super) fn tail(output: &Captured) -> (String, u64) {
    let kept = if output.dropped_bytes == 0 {
        format!("{}{}", output.head, output.tail)
    } else {
        output.tail.clone()
    };
    let bytes = kept.as_bytes();
    let mut start = bytes.len().saturating_sub(TAIL_BYTES);
    // A byte of a multi-byte character that was cut is left out with the rest: the text starts at a whole character.
    while start > 0 && bytes.get(start).is_some_and(|byte| byte & 0xC0 == 0x80) {
        start -= 1;
    }
    // R4 reason: `start` was moved back to a boundary of a whole character of this text, so the slice is on one.
    let last = kept.get(start..).unwrap_or(kept.as_str());
    let shown = u64::try_from(last.len()).unwrap_or(u64::MAX);
    (last.to_owned(), output.total_bytes.saturating_sub(shown))
}

/// The `shell` tool's arguments of the row's command, with the row's time as the call's `timeout_s`: whole seconds,
/// rounded up and never under one.
pub(super) fn arguments(spec: &StopCheckSpec) -> String {
    serde_json::json!({
        "command": spec.command(),
        "timeout_s": spec.timeout().get().div_ceil(1000),
    })
    .to_string()
}

/// What the due rows came to before any ran: those that may run, each with the `shell` tool's plan of its command, and
/// those said not checked at this stop, by name with the reason. A row the gate holds is said once for its reason in the
/// session and judged again at every stop; a row the tool refuses before it starts is said once and not tried again.
pub(super) fn planned(
    toolbox: &Toolbox,
    shell: &Result<ShellTool, ToolError>,
    commands: &[Arc<StopCheckSpec>],
) -> Planned {
    let unpaid: &Unpaid = toolbox.cx().unpaid();
    let mut planned = Planned {
        run: Vec::new(),
        said: Vec::new(),
    };
    for spec in commands {
        if unpaid.is_unstarted(spec.name()) {
            continue;
        }
        let made = match shell {
            Ok(shell) => {
                Tool::plan(shell, &arguments(spec), toolbox.cx()).map_err(|error| error.to_string())
            }
            Err(error) => Err(error.to_string()),
        };
        let plan = match made {
            Ok(plan) => plan,
            Err(error) => {
                unpaid.not_started(spec.name());
                planned.said.push((
                    spec.name().to_owned(),
                    NotChecked::Failed(format!("could not be started ({error})")),
                ));
                continue;
            }
        };
        if let Some(why) = held(toolbox, spec, &plan) {
            if unpaid.held(spec.name(), &super::reason_words(&why)) {
                planned.said.push((spec.name().to_owned(), why));
            }
            continue;
        }
        planned.run.push((Arc::clone(spec), Cleared { plan }));
    }
    planned
}

/// What the due rows came to before any ran.
pub(super) struct Planned {
    /// The rows that may run, each with the `shell` tool's plan of its command as the gate cleared it, in the order
    /// written.
    pub(super) run: Vec<(Arc<StopCheckSpec>, Cleared)>,
    /// The rows said not checked at this stop, by name with the reason.
    pub(super) said: Vec<(String, NotChecked)>,
}

/// The plan of a stop check's command that the gate allowed without asking anyone: the only plan `run_commands` takes,
/// and only `planned` makes one, once `held` found nothing to hold the row for. A stop check never asks the person, so
/// `Toolbox::admit` (which asks on an `Ask` verdict) is not its way, and `Toolbox::run` hands back rendered text where
/// the note is built from the typed report; this type stands for the gate's answer here as `Admitted` does for a
/// model's call, so a row cannot run on a verdict nobody gave.
pub(super) struct Cleared {
    plan: Plan,
}

impl Cleared {
    /// The plan the gate allowed.
    pub(super) const fn plan(&self) -> &Plan {
        &self.plan
    }
}

/// Why the gate holds a planned command, when it does: asked as it is for the model's own call, without asking anyone.
pub(super) fn held(toolbox: &Toolbox, spec: &StopCheckSpec, plan: &Plan) -> Option<NotChecked> {
    let gate = toolbox.gate();
    let mode = gate.mode();
    let name = spec.name();
    match gate.judge_under(plan, mode) {
        Judgment::Settled(Admission::Allowed(_)) => None,
        Judgment::Settled(Admission::Rejected { why, .. }) => {
            Some(NotChecked::NotPermitted(format!(
                "the stop check {name} is refused by an answer of the person that stands ({why})"
            )))
        }
        Judgment::Settled(Admission::Barred(bar)) => Some(NotChecked::NotPermitted(format!(
            "the stop check {name} is barred ({})",
            bar.text()
        ))),
        Judgment::Ask(_) => {
            let rule = format!("shell({})", spec.command());
            let allowed = Rule::allow(&rule, &BUILTIN).is_ok_and(|rule| rule.matches(plan));
            let how = if allowed {
                format!(
                    "allow the rule {rule:?}, answer always to a shell call with this very command, or use mode all"
                )
            } else {
                "a command with an operator (; & | < > and the like) matches no allow rule: use mode all".to_owned()
            };
            Some(NotChecked::NotPermitted(format!(
                "the stop check {name} asks for approval in mode {}; {how}",
                mode.word()
            )))
        }
    }
}
