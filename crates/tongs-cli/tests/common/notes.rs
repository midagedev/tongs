#![cfg(test)]

use std::path::Path;
use std::process::Command;

use super::Res;

// WHY: a cgroup may limit the test as it limits the binary it starts, so the expected sentence reads the limits with the
// binary's own reader.
#[path = "../../src/situation/limits.rs"]
mod limits;

pub(crate) const LEAD: &str = "Context from tongs, not from the user: ";

pub(crate) const UNATTENDED: &str = "Context from tongs, not from the user: this run is unattended. Nobody can answer a question or approve a step. Do not ask: decide, go on, and state what you assumed in your last message. A call that would need approval is refused; go on without it and say so.";

pub(crate) const ATTENDED: &str = "Context from tongs, not from the user: a person is at the terminal again. Questions and approvals can be answered.";

pub(crate) const MEMORY_LEAD: &str = "Context from tongs, not from the user: notes saved by earlier sessions (they may be out of date; check before relying on them).";

pub(crate) fn limit(turns: u32) -> String {
    format!(
        "{LEAD}this run has reached its limit of {turns} turns. Do not call a tool. Say what is done, what is not, and the next step."
    )
}

pub(crate) fn utc_date() -> Res<String> {
    let out = Command::new("date").args(["-u", "+%F"]).output()?;
    let text = String::from_utf8(out.stdout)?.trim().to_owned();
    if out.status.success() && text.len() == 10 {
        Ok(text)
    } else {
        Err(format!("`date -u +%F` said {text:?}").into())
    }
}

pub(crate) fn between(before: &str, after: &str) -> Vec<String> {
    let mut days = vec![before.to_owned()];
    if after != before {
        days.push(after.to_owned());
    }
    days
}

#[derive(Clone, Copy)]
pub(crate) enum Git {
    Inside,
    Outside,
}

pub(crate) fn place(work: &Path, date: &str, git: Git) -> String {
    let note = place_saying(work, date, git, "commands run with sh; ");
    match top_level(work) {
        Some(overview) => format!("{note}\n\n{overview}"),
        None => note,
    }
}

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

pub(crate) fn place_without_tools(work: &Path, date: &str, git: Git) -> String {
    place_saying(work, date, git, "")
}

fn place_saying(work: &Path, date: &str, git: Git, shell: &str) -> String {
    let repository = match git {
        Git::Inside => "the work folder is inside a git repository",
        Git::Outside => "the work folder is not in a git repository",
    };
    // WHY: 2026-12-12: the note names the folder by where it leads (on macOS a temp folder under /var is /private/var), so
    // the expectation resolves the name the test made the same way.
    let resolved = std::fs::canonicalize(work).unwrap_or_else(|_| work.to_path_buf());
    let limited = match limits::Limits::here().clause() {
        Some(clause) if !shell.is_empty() => format!(", and {clause}"),
        _ => String::new(),
    };
    format!(
        "{LEAD}the work folder is {}; the system is {} {}{limited}; {shell}today is {date} (UTC); {repository}.",
        resolved.display(),
        std::env::consts::OS,
        std::env::consts::ARCH,
    )
}

pub(crate) fn is_on_one_of(days: &[String], actual: &str, build: impl Fn(&str) -> String) -> bool {
    days.iter().any(|day| build(day) == actual)
}
