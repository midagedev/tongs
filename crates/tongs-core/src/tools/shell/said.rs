use super::oom::MEMORY_KILL_NOTICE;
use super::{
    INVALID_UTF8, KEPT_JOB, NO_OUTPUT, OUTPUT_HELD_OPEN, STOPPED_BACKGROUND_NOTICE,
    STOPPED_NOTHING, Said, Sandbox,
};

const STATUS: &str = "exit_code: ";

// WHY: a result in no form of the tool's is one another build or a hook wrote; its whole text is read.
#[must_use]
pub fn said_of(text: &str, exit: Option<i32>) -> Said {
    said_in(text).unwrap_or_else(|| match exit {
        Some(0) | None => Said::Nothing,
        Some(_) => Said::last_lines(text.lines()),
    })
}

// WHY: the row of a call is read from the result's text in the chat that ran it and in a reopened one alike, so the two
// do not differ. A job is read only from a result that is no more than the job's own line: under a status a command may
// have printed the same words.
#[must_use]
pub(crate) fn said_in(text: &str) -> Option<Said> {
    let (has_stop, rest) = after_stop_line(text);
    if has_stop && rest.is_empty() {
        return Some(Said::Nothing);
    }
    if let Some(row) = job_row(rest.trim_end()) {
        return Some(Said::job(&row));
    }
    let (status, body) = rest
        .strip_prefix(STATUS)
        .map(|rest| rest.split_once('\n').unwrap_or((rest, "")))?;
    let lines: Vec<&str> = body.lines().collect();
    let mut lines = lines.as_slice();
    let hint = Sandbox::ALL.into_iter().find(|level| {
        let hint = level.hint();
        peel(&mut lines, |line| hint == Some(line.trim())).is_some()
    });
    if status == "0" || status.starts_with("none") {
        return Some(Said::Nothing);
    }
    if let Some(forms) = hint.and_then(Sandbox::hint_forms) {
        return Some(Said::Sandbox(forms));
    }
    let is_note = |line: &str, notice: &str| {
        line.strip_prefix("note: ")
            .is_some_and(|note| note.starts_with(notice))
    };
    peel(&mut lines, |line| is_note(line, STOPPED_BACKGROUND_NOTICE));
    peel(&mut lines, |line| is_note(line, MEMORY_KILL_NOTICE));
    peel(&mut lines, |line| line == OUTPUT_HELD_OPEN);
    peel(&mut lines, |line| line == INVALID_UTF8);
    if let [first, rest @ ..] = lines
        && first.starts_with("note: timeout_s ")
        && first.ends_with(" was used")
    {
        lines = rest;
    }
    if lines == [NO_OUTPUT] {
        return Some(Said::Nothing);
    }
    let Some(at) = lines.iter().position(|line| is_cut_mark(line)) else {
        return Some(Said::last_lines(lines.iter().copied()));
    };
    let (head, tail) = lines.split_at(at);
    // WHY: bytes were left out between the two, so a line of the head beside one of the tail would read as its neighbour.
    Some(match Said::last_lines(tail.iter().skip(1).copied()) {
        Said::Nothing => Said::last_lines(head.iter().copied()),
        said @ (Said::Line(_) | Said::Sandbox(_) | Said::Job(_)) => said,
    })
}

fn after_stop_line(text: &str) -> (bool, &str) {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let is_stop = first == STOPPED_NOTHING || first.starts_with("stopped [");
    if is_stop
        && (rest.is_empty() || rest.starts_with(STATUS) || job_row(rest.trim_end()).is_some())
    {
        (true, rest)
    } else {
        (false, text)
    }
}

fn peel(lines: &mut &[&str], is_it: impl Fn(&str) -> bool) -> Option<()> {
    let (last, rest) = lines.split_last()?;
    is_it(last).then(|| *lines = rest)
}

fn is_cut_mark(line: &str) -> bool {
    let Some((dropped, rest)) = line
        .strip_prefix("[... ")
        .and_then(|rest| rest.split_once(" of "))
    else {
        return false;
    };
    let is_count = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    is_count(dropped)
        && rest
            .split_once(" output bytes not shown")
            .is_some_and(|(total, end)| is_count(total) && end.ends_with(']'))
}

fn job_row(line: &str) -> Option<String> {
    let (number, rest) = line.strip_prefix('[')?.split_once("] ")?;
    let rest = rest.strip_prefix("still ").unwrap_or(rest);
    let (pid, rest) = rest
        .strip_prefix("running in the background: pid ")?
        .split_once(", log ")?;
    let name = format!("shell-{number}.log");
    let end = rest.find(&format!("{name}."))? + name.len();
    let (log, after) = rest.split_at_checked(end)?;
    let kept = if after.strip_prefix('.')?.starts_with(KEPT_JOB) {
        " · stays after tongs"
    } else {
        ""
    };
    Some(format!(
        "[{number}] running · pid {pid} · {}{kept}",
        near(log)
    ))
}

// WHY: a screen row names the log by its folder and file (`logs/shell-3.log`); the model's line keeps the whole path.
fn near(path: &str) -> &str {
    path.rmatch_indices(['/', '\\'])
        .nth(1)
        .and_then(|(at, _)| path.get(at + 1..))
        .unwrap_or(path)
}
