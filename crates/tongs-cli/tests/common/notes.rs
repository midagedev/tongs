#![cfg(test)]
//! The notes `tongs` writes, as a test expects them (design §7.6). The texts are written out here, never read from the
//! binary's own constants, so a change of a word is a change of a test. The date is the one `date -u` says: an oracle
//! that shares nothing with the binary's own arithmetic. The platform is the test binary's own target, which is the
//! binary's.

use std::path::Path;
use std::process::Command;

use super::Res;

/// What every note begins with.
pub(crate) const LEAD: &str = "Context from tongs, not from the user: ";

/// The note a `tongs run` writes when its session was not unattended before.
pub(crate) const UNATTENDED: &str = "Context from tongs, not from the user: this run is unattended. Nobody can answer a question or approve a step. Do not ask: decide, go on, and state what you assumed in your last message. A call that would need approval is refused; go on without it and say so.";

/// The note a chat run writes when the session was unattended before.
pub(crate) const ATTENDED: &str = "Context from tongs, not from the user: a person is at the terminal again. Questions and approvals can be answered.";

/// What the memory note begins with, before the headings: the exact words, written out here.
pub(crate) const MEMORY_LEAD: &str = "Context from tongs, not from the user: notes saved by earlier sessions (they may be out of date; check before relying on them).";

/// The note of a run that reached its limit of `turns` turns.
pub(crate) fn limit(turns: u32) -> String {
    format!(
        "{LEAD}this run has reached its limit of {turns} turns. Do not call a tool. Say what is done, what is not, and the next step."
    )
}

/// Today's date in UTC as `date -u +%F` writes it.
///
/// # Errors
///
/// When `date` cannot be run or does not answer a date.
pub(crate) fn utc_date() -> Res<String> {
    let out = Command::new("date").args(["-u", "+%F"]).output()?;
    let text = String::from_utf8(out.stdout)?.trim().to_owned();
    if out.status.success() && text.len() == 10 {
        Ok(text)
    } else {
        Err(format!("`date -u +%F` said {text:?}").into())
    }
}

/// The dates a run that began after `before` and ended before `after` may have written: the same one, or two when the
/// run crossed midnight UTC.
pub(crate) fn between(before: &str, after: &str) -> Vec<String> {
    let mut days = vec![before.to_owned()];
    if after != before {
        days.push(after.to_owned());
    }
    days
}

/// Whether the work folder is in a git repository, as the place note says it.
#[derive(Clone, Copy)]
pub(crate) enum Git {
    Inside,
    Outside,
}

/// The place note of a session with tools whose work folder is `work`, on `date`: with the folder's top level after it
/// (2026-12-13: the `overview` key, on by default), as the folder stands when this is called.
pub(crate) fn place(work: &Path, date: &str, git: Git) -> String {
    let note = place_saying(work, date, git, "commands run with sh; ");
    match top_level(work) {
        Some(overview) => format!("{note}\n\n{overview}"),
        None => note,
    }
}

/// The top level as the note shows it, read here on its own and not by the code under test: names in order, folders
/// marked with `/`, files with their size; `None` for an empty folder.
fn top_level(work: &Path) -> Option<String> {
    let mut found: Vec<(String, String)> = std::fs::read_dir(work)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let meta = entry.metadata().ok()?;
            let line = if meta.is_dir() {
                format!("{name}/")
            } else {
                format!("{name} ({} bytes)", meta.len())
            };
            Some((name, line))
        })
        .filter(|(name, _)| name != ".git")
        .collect();
    if found.is_empty() {
        return None;
    }
    found.sort();
    let lines: Vec<String> = found.into_iter().map(|(_, line)| line).collect();
    let entries = if lines.len() == 1 { "entry" } else { "entries" };
    Some(format!(
        "The work folder's top level ({} {entries}, as `list` shows them):\n{}",
        lines.len(),
        lines.join("\n")
    ))
}

/// The place note of a session with no tool: the same words without the clause about the shell, which the session does
/// not have (2026-12-12).
pub(crate) fn place_without_tools(work: &Path, date: &str, git: Git) -> String {
    place_saying(work, date, git, "")
}

/// The place note with `shell` between the platform and the date: the clause that commands run with sh, or nothing.
fn place_saying(work: &Path, date: &str, git: Git, shell: &str) -> String {
    let repository = match git {
        Git::Inside => "the work folder is inside a git repository",
        Git::Outside => "the work folder is not in a git repository",
    };
    // 2026-12-12: the note names the folder by where it leads (on macOS a temp folder under /var is /private/var), so
    // the expectation resolves the name the test made the same way.
    let resolved = std::fs::canonicalize(work).unwrap_or_else(|_| work.to_path_buf());
    format!(
        "{LEAD}the work folder is {}; the system is {} {}; {shell}today is {date} (UTC); {repository}.",
        resolved.display(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

/// Whether `actual` is `build(date)` for one of `days`.
pub(crate) fn is_on_one_of(days: &[String], actual: &str, build: impl Fn(&str) -> String) -> bool {
    days.iter().any(|day| build(day) == actual)
}
