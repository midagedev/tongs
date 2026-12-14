//! CLI wiring for lifecycle hooks: building the [`tongs_core::hooks::Hooks`] implementation from user config,
//! discovering and trusting repository-level hook files behind per-folder + SHA-256 verification,
//! summarizing configured hooks for the start row and `/hooks`, and formatting hook outcomes in
//! plain words for `tongs chat` and `tongs run`.

pub(crate) mod project;

use tongs_core::engine::ToolName;
use tongs_core::entry::HookEntry;
use tongs_core::events::HookOutcome;
use tongs_core::hooks::{
    HookEvent, HookFailureKind, HookOrigin, HookSpec, head_line, hook_entry_said, hook_label,
};
use tongs_tui::{HookListing, HookRow, HookRowKind};

use crate::config::{HooksConfig, Origin, Resolved};

/// Plain-English label for a lifecycle event used in the start row and `/hooks`.
pub(crate) const fn event_words(event: HookEvent) -> &'static str {
    match event {
        HookEvent::SessionStart => "at start",
        HookEvent::UserPrompt => "on prompt",
        HookEvent::PreTool => "before tools",
        HookEvent::PostTool => "after tools",
        HookEvent::Stop => "at stop",
        HookEvent::PreCompact => "before compact",
        HookEvent::SessionEnd => "at end",
        HookEvent::Notify => "on notify",
    }
}

/// First-screen dim start row from an active slice of hooks, or `None` when empty.
pub(crate) fn start_count_row_from_specs(specs: &[HookSpec]) -> Option<String> {
    if specs.is_empty() {
        return None;
    }
    let mut parts = Vec::new();
    for event in HookEvent::ALL {
        let count = specs.iter().filter(|spec| spec.event() == event).count();
        if count > 0 {
            parts.push(format!("{count} {}", event_words(event)));
        }
    }
    Some(format!("hooks: {} ({})", specs.len(), parts.join(", ")))
}

/// Builds the `/hooks` listing from resolved user settings (never including `env` variable values).
pub(crate) fn listing(settings: &Resolved) -> HookListing {
    match &settings.hooks {
        HooksConfig::Off => {
            let why = if settings.origins.of("hooks") == Some(&Origin::Flag) {
                "--no-hooks"
            } else {
                "hooks: off in config"
            };
            HookListing {
                off: Some(why.to_owned()),
                hooks: Vec::new(),
                untrusted_project: None,
            }
        }
        HooksConfig::Absent => HookListing::default(),
        HooksConfig::Enabled(specs) => HookListing {
            off: None,
            hooks: specs
                .iter()
                .map(|spec| HookRow {
                    name: spec.name().to_owned(),
                    event: event_words(spec.event()).to_owned(),
                    matcher: spec.matcher().map(|m| m.source().to_owned()),
                    command: spec.command().join(" "),
                    failed_last_run: false,
                    project: spec.is_project(),
                })
                .collect(),
            untrusted_project: None,
        },
    }
}

/// Short phrase naming when a hook fired for the end of a row (e.g. `"before shell"`, `"at stop"`).
fn when_words(event: HookEvent, tool: Option<&ToolName>) -> String {
    match event {
        HookEvent::SessionStart => "at session start".to_owned(),
        HookEvent::UserPrompt => "on prompt".to_owned(),
        HookEvent::PreTool => match tool {
            Some(name) => format!("before {}", name.as_str()),
            None => "before a tool".to_owned(),
        },
        HookEvent::PostTool => match tool {
            Some(name) => format!("after {}", name.as_str()),
            None => "after a tool".to_owned(),
        },
        HookEvent::Stop => "at stop".to_owned(),
        HookEvent::PreCompact => "before compact".to_owned(),
        HookEvent::SessionEnd => "at session end".to_owned(),
        HookEvent::Notify => "on notify".to_owned(),
    }
}

/// Formats a timeout detail (normalizing any raw `"N ms"` / `"Nms"` into whole or tenth seconds).
fn format_timeout_phrase(detail: &str) -> String {
    let body = detail.trim();
    let Some(rest) = body.strip_prefix("timed out after ") else {
        return if body.is_empty() {
            "timed out".to_owned()
        } else {
            body.to_owned()
        };
    };
    let trimmed = rest.trim();
    if let Some(ms_str) = trimmed.strip_suffix("ms")
        && let Ok(ms) = ms_str.trim().parse::<u64>()
    {
        return format!("timed out after {}", format_seconds(ms));
    }
    format!("timed out after {trimmed}")
}

/// Formats milliseconds as human-readable seconds (`10 s`, `1.5 s`, `0.2 s`), never raw milliseconds.
fn format_seconds(ms: u64) -> String {
    if ms.is_multiple_of(1_000) {
        format!("{} s", ms / 1_000)
    } else {
        let tenths = (ms + 50) / 100;
        if tenths == 0 {
            "0.1 s".to_owned()
        } else if tenths.is_multiple_of(10) {
            format!("{} s", tenths / 10)
        } else {
            format!("{}.{} s", tenths / 10, tenths % 10)
        }
    }
}

/// Formats a failed hook invocation into plain human words with no internal error identifiers and no raw ms.
fn format_failure(
    event: HookEvent,
    hook: &str,
    origin: HookOrigin,
    tool: Option<&ToolName>,
    error: HookFailureKind,
    detail: &str,
) -> String {
    let label = hook_label(hook, origin);
    let when = when_words(event, tool);
    let detail = head_line(detail);
    match error {
        HookFailureKind::Timeout => {
            let phrase = format_timeout_phrase(&detail);
            format!("hook {label} {phrase} ({when})")
        }
        HookFailureKind::Exit => {
            if let Some(rest) = detail.strip_prefix("exited with status ") {
                if let Some((status, msg)) = rest.split_once(": ") {
                    if msg.trim().is_empty() {
                        format!("hook {label} exited with status {status} ({when})")
                    } else {
                        format!(
                            "hook {label} exited with status {status} ({when}): {}",
                            msg.trim()
                        )
                    }
                } else {
                    format!("hook {label} exited with status {rest} ({when})")
                }
            } else if detail.is_empty() {
                format!("hook {label} exited with an error ({when})")
            } else {
                format!("hook {label} exited with an error ({when}): {detail}")
            }
        }
        HookFailureKind::Signaled => {
            if let Some(sig) = detail.strip_prefix("terminated by signal ") {
                format!("hook {label} killed by signal {sig} ({when})")
            } else if detail.is_empty() {
                format!("hook {label} killed by signal ({when})")
            } else {
                format!("hook {label} killed by signal ({when}): {detail}")
            }
        }
        HookFailureKind::SpawnFailed => {
            if detail.is_empty() {
                format!("hook {label} could not start ({when})")
            } else {
                format!("hook {label} could not start ({when}): {detail}")
            }
        }
        HookFailureKind::BadOutput => {
            if detail.is_empty() {
                format!("hook {label} returned invalid output ({when})")
            } else {
                format!("hook {label} returned invalid output ({when}): {detail}")
            }
        }
        HookFailureKind::FilterTooLong => {
            if detail.is_empty() {
                format!("hook {label} returned a longer result ({when})")
            } else {
                format!("hook {label} {detail} ({when})")
            }
        }
        HookFailureKind::BadRewrite => {
            if detail.is_empty() {
                format!("hook {label} returned invalid rewritten arguments ({when})")
            } else {
                format!("hook {label} returned invalid rewritten arguments ({when}): {detail}")
            }
        }
        HookFailureKind::Io => {
            if detail.is_empty() {
                format!("hook {label} pipe error ({when})")
            } else {
                format!("hook {label} pipe error ({when}): {detail}")
            }
        }
        HookFailureKind::Unsupported => format!("hook {label} cannot run here ({when})"),
    }
}

/// Single owner for the wording of an added-context / compaction-note hook row, used by both live events
/// ([`format_hooked`]) and reopened journals ([`format_hook_entry`]).
fn added_context_row(
    event: HookEvent,
    hook: &str,
    origin: HookOrigin,
    tool: Option<&ToolName>,
    head: &str,
) -> Option<(String, HookRowKind)> {
    let label = hook_label(hook, origin);
    match event {
        HookEvent::SessionStart
        | HookEvent::PreTool
        | HookEvent::SessionEnd
        | HookEvent::Notify => None,
        HookEvent::UserPrompt | HookEvent::Stop => {
            let line = if head.is_empty() {
                format!("hook {label} added context")
            } else {
                format!("hook {label} added context: {head}")
            };
            Some((line, HookRowKind::Note))
        }
        HookEvent::PostTool => {
            let when = when_words(event, tool);
            let line = if head.is_empty() {
                format!("hook {label} added context ({when})")
            } else {
                format!("hook {label} added context ({when}): {head}")
            };
            Some((line, HookRowKind::Note))
        }
        HookEvent::PreCompact => {
            let line = if head.is_empty() {
                format!("hook {label} added compaction note")
            } else {
                format!("hook {label} added compaction note: {head}")
            };
            Some((line, HookRowKind::Note))
        }
    }
}

/// Single owner for the wording of a `stop` hook row that sent the model back, used by both live events
/// ([`format_hooked`]) and reopened journals ([`format_hook_entry`]).
fn sent_back_row(
    hook: &str,
    origin: HookOrigin,
    stop_return: Option<(u32, u32)>,
    head: &str,
) -> (String, HookRowKind) {
    let label = hook_label(hook, origin);
    let count = stop_return.map_or_else(String::new, |(nth, of)| format!(" ({nth} of {of})"));
    let line = if head.is_empty() {
        format!("hook {label} sent the model back{count}")
    } else {
        format!("hook {label} sent the model back{count}: {head}")
    };
    (line, HookRowKind::Action)
}

/// Formats one [`tongs_core::events::Event::Hooked`] into `Option<(line, HookRowKind)>` for `tongs chat`
/// and human `tongs run`.
///
/// Returns `None` when the event should not draw a standalone hook row:
/// - `pre_tool` deny: shown once on the tool row itself (`⊘ <tool> <target> · denied by hook <name>: <reason>`).
/// - `pre_tool` ask: shown on the approval card itself (`hook <name> asks: <reason>`).
/// - `session_start` context addition: announced by the `hooks: N (...)` start row, so no extra row at start.
pub(crate) fn format_hooked(
    event: HookEvent,
    hook: &str,
    origin: HookOrigin,
    tool: Option<&ToolName>,
    outcome: &HookOutcome,
) -> Option<(String, HookRowKind)> {
    match outcome {
        HookOutcome::Added { head } => added_context_row(event, hook, origin, tool, head),
        HookOutcome::Blocked { head } => {
            let label = hook_label(hook, origin);
            let line = if head.is_empty() {
                format!("hook {label} blocked the prompt")
            } else {
                format!("hook {label} blocked the prompt: {head}")
            };
            Some((line, HookRowKind::Action))
        }
        HookOutcome::Asked { .. }
        | HookOutcome::Denied { .. }
        | HookOutcome::Rewritten { .. }
        | HookOutcome::Filtered { .. } => None,
        HookOutcome::Continued { nth, of, head } => {
            Some(sent_back_row(hook, origin, Some((*nth, *of)), head))
        }
        HookOutcome::StopBoundReached { max, head } => {
            let label = hook_label(hook, origin);
            let line = if head.is_empty() {
                format!("hook {label} stopped sending the model back ({max} of {max})")
            } else {
                format!("hook {label} stopped sending the model back ({max} of {max}): {head}")
            };
            Some((line, HookRowKind::Action))
        }
        HookOutcome::Failed { error, detail } => Some((
            format_failure(event, hook, origin, tool, *error, detail),
            HookRowKind::Failed,
        )),
    }
}

/// Formats a journaled [`HookEntry`] for transcript restore (never re-running any hook), sharing the exact wording
/// helpers as live [`format_hooked`] so live and reopened rows match byte-for-byte.
pub(crate) fn format_hook_entry(entry: &HookEntry) -> Option<(String, HookRowKind)> {
    let head = head_line(hook_entry_said(&entry.text));
    match entry.event {
        HookEvent::Stop => Some(sent_back_row(
            &entry.hook,
            entry.origin,
            entry.stop_return.map(|r| (r.nth, r.of)),
            &head,
        )),
        other @ (HookEvent::SessionStart
        | HookEvent::UserPrompt
        | HookEvent::PreTool
        | HookEvent::PostTool
        | HookEvent::PreCompact
        | HookEvent::SessionEnd
        | HookEvent::Notify) => {
            added_context_row(other, &entry.hook, entry.origin, entry.tool.as_ref(), &head)
        }
    }
}

#[cfg(test)]
mod tests {
    use tongs_core::engine::ToolName;
    use tongs_core::events::HookOutcome;
    use tongs_core::hooks::{HookEvent, HookSpec};
    use tongs_core::tools::ToolMatcher;
    use tongs_core::units::Millis;

    use super::*;
    use tongs_core::tools::HOOK_TOOLS;

    #[test]
    fn hook_rows_read_in_plain_words_without_internal_names_or_raw_ms() {
        let added = format_hooked(
            HookEvent::UserPrompt,
            "env",
            HookOrigin::User,
            None,
            &HookOutcome::Added {
                head: "branch main".to_owned(),
            },
        );
        assert_eq!(
            added,
            Some((
                "hook env added context: branch main".to_owned(),
                HookRowKind::Note
            ))
        );

        let sent_back = format_hooked(
            HookEvent::Stop,
            "verify",
            HookOrigin::User,
            None,
            &HookOutcome::Continued {
                nth: 1,
                of: 2,
                head: "run cargo test before finishing".to_owned(),
            },
        );
        assert_eq!(
            sent_back,
            Some((
                "hook verify sent the model back (1 of 2): run cargo test before finishing"
                    .to_owned(),
                HookRowKind::Action,
            ))
        );

        let timed_out = format_hooked(
            HookEvent::PreTool,
            "slow",
            HookOrigin::User,
            Some(&ToolName::new("shell")),
            &HookOutcome::Failed {
                error: HookFailureKind::Timeout,
                detail: "timed out after 10000 ms".to_owned(),
            },
        );
        assert_eq!(
            timed_out,
            Some((
                "hook slow timed out after 10 s (before shell)".to_owned(),
                HookRowKind::Failed,
            ))
        );

        let bad_exit = format_hooked(
            HookEvent::Stop,
            "lint",
            HookOrigin::User,
            None,
            &HookOutcome::Failed {
                error: HookFailureKind::Exit,
                detail: "exited with status 1".to_owned(),
            },
        );
        assert_eq!(
            bad_exit,
            Some((
                "hook lint exited with status 1 (at stop)".to_owned(),
                HookRowKind::Failed,
            ))
        );

        // session_start context addition, pre_tool deny, and pre_tool ask draw no extra hook row.
        assert_eq!(
            format_hooked(
                HookEvent::SessionStart,
                "env",
                HookOrigin::User,
                None,
                &HookOutcome::Added {
                    head: "branch main".to_owned(),
                },
            ),
            None
        );
        assert_eq!(
            format_hooked(
                HookEvent::PreTool,
                "guard",
                HookOrigin::User,
                Some(&ToolName::new("shell")),
                &HookOutcome::Denied {
                    head: "rm forbidden".to_owned(),
                },
            ),
            None
        );
        assert_eq!(
            format_hooked(
                HookEvent::PreTool,
                "review",
                HookOrigin::User,
                Some(&ToolName::new("shell")),
                &HookOutcome::Asked {
                    head: Some("confirm push".to_owned()),
                },
            ),
            None
        );
    }

    #[test]
    fn start_count_row_groups_by_event_and_is_none_when_empty_or_off() {
        let start_count_row = |config: &HooksConfig| match config {
            HooksConfig::Enabled(specs) => start_count_row_from_specs(specs),
            HooksConfig::Absent | HooksConfig::Off => None,
        };
        assert_eq!(start_count_row(&HooksConfig::Absent), None);
        assert_eq!(start_count_row(&HooksConfig::Off), None);
        assert_eq!(start_count_row(&HooksConfig::Enabled(Vec::new())), None);

        let specs = vec![
            HookSpec::new(
                "guard".to_owned(),
                HookEvent::PreTool,
                Some(ToolMatcher::parse("shell(rm *)", &HOOK_TOOLS).unwrap()),
                vec!["/bin/true".to_owned()],
                Millis::new(10_000),
                Vec::new(),
            )
            .unwrap(),
            HookSpec::new(
                "review".to_owned(),
                HookEvent::PreTool,
                Some(ToolMatcher::parse("shell(git push *)", &HOOK_TOOLS).unwrap()),
                vec!["/bin/true".to_owned()],
                Millis::new(10_000),
                Vec::new(),
            )
            .unwrap(),
            HookSpec::new(
                "verify".to_owned(),
                HookEvent::Stop,
                None,
                vec!["/bin/true".to_owned()],
                Millis::new(10_000),
                Vec::new(),
            )
            .unwrap(),
        ];
        assert_eq!(
            start_count_row(&HooksConfig::Enabled(specs)),
            Some("hooks: 3 (2 before tools, 1 at stop)".to_owned())
        );
    }
}
