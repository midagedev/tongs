use std::fmt;
use std::sync::Arc;

use crate::tools::{
    Admission, BUILTIN, Captured, Ended, Judgment, Plan, Rule, Sandbox, ShellReport, ShellTool,
    StopCheckSpec, Tool, ToolError, Toolbox, Unpaid, push_fmt,
};
use crate::units::{Millis, UnixMillis};

use super::NotChecked;

// PIN(2026-12-13): design value, the bound of the check that follows a write (`tools::check::run`): 8 KiB holds a
// compiler error with its context many times over and is about 2k tokens at 4 bytes a token [d].
pub(super) const TAIL_BYTES: usize = 8 * 1024;

pub(super) struct Ran {
    spec: Arc<StopCheckSpec>,
    report: ShellReport,
    took: Millis,
}

impl Ran {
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

    pub(super) fn name(&self) -> &str {
        self.spec.name()
    }

    pub(super) fn command(&self) -> &str {
        self.spec.command()
    }

    pub(super) fn found(&self) -> bool {
        !matches!(self.report.ended, Ended::Exited { code: 0 })
    }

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
            Ended::Cancelled => "was cancelled".to_owned(),
        }
    }

    pub(super) fn line(&self) -> String {
        format!(
            "{} ({}) {}",
            self.spec.name(),
            self.spec.command(),
            self.how()
        )
    }

    pub(super) fn passed(&self) -> bool {
        !self.found()
    }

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

pub(super) fn tail(output: &Captured) -> (String, u64) {
    let kept = if output.dropped_bytes == 0 {
        format!("{}{}", output.head, output.tail)
    } else {
        output.tail.clone()
    };
    let bytes = kept.as_bytes();
    let mut start = bytes.len().saturating_sub(TAIL_BYTES);
    while start > 0 && bytes.get(start).is_some_and(|byte| byte & 0xC0 == 0x80) {
        start -= 1;
    }
    // WHY: `start` was moved back to a boundary of a whole character of this text, so the slice is on one.
    let last = kept.get(start..).unwrap_or(kept.as_str());
    let shown = u64::try_from(last.len()).unwrap_or(u64::MAX);
    (last.to_owned(), output.total_bytes.saturating_sub(shown))
}

pub(super) fn arguments(spec: &StopCheckSpec) -> String {
    serde_json::json!({
        "command": spec.command(),
        "timeout_s": spec.timeout().get().div_ceil(1000),
    })
    .to_string()
}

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

pub(super) struct Planned {
    pub(super) run: Vec<(Arc<StopCheckSpec>, Cleared)>,
    pub(super) said: Vec<(String, NotChecked)>,
}

pub(super) struct Cleared {
    plan: Plan,
}

impl Cleared {
    pub(super) const fn plan(&self) -> &Plan {
        &self.plan
    }
}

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

#[derive(Clone, Copy, Debug)]
struct Seconds(Millis);

impl fmt::Display for Seconds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let tenths = self.0.get().saturating_add(50) / 100;
        write!(f, "{}.{} s", tenths / 10, tenths % 10)
    }
}
