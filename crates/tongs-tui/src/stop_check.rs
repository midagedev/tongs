use crate::cards::wrap_pieces;
use crate::style::{Palette, Role, Style};
use crate::text::Line;
use crate::width::clean;

const HANDED_BACK: &str = " (handed back to the model, ";

#[derive(Debug, PartialEq, Eq)]
struct Check<'a> {
    name: &'a str,
    command: &'a str,
    end: End<'a>,
    handed_back: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
enum End<'a> {
    Passed { took: &'a str },
    Exited { code: &'a str, took: &'a str },
    Signaled { signal: &'a str, took: &'a str },
    TimedOut { after: &'a str },
    Cancelled,
}

fn end_of(words: &str) -> Option<End<'_>> {
    if words == "was cancelled" {
        return Some(End::Cancelled);
    }
    if let Some(rest) = words.strip_prefix("did not end in ") {
        let after = rest.strip_suffix(" and was ended")?;
        return Some(End::TimedOut { after });
    }
    if let Some(rest) = words.strip_prefix("was ended by signal ") {
        let (signal, took) = rest.split_once(" in ")?;
        return Some(End::Signaled { signal, took });
    }
    let (code, took) = words.strip_prefix("exited ")?.split_once(" in ")?;
    Some(if code == "0" {
        End::Passed { took }
    } else {
        End::Exited { code, took }
    })
}

// WHY: the words are the run's own, the same in `tongs run` and the journal; a line of another form is drawn whole by the
// caller.
fn check_of(line: &str) -> Option<Check<'_>> {
    let said = line
        .strip_prefix("checked: ")
        .or_else(|| line.strip_prefix("failing: "))?;
    let (said, handed_back) = match said.rsplit_once(HANDED_BACK) {
        Some((said, nth)) => (said, Some(nth.strip_suffix(')')?)),
        None => (said, None),
    };
    let (name, rest) = said.split_once(" (")?;
    let (command, end) = rest
        .rmatch_indices(") ")
        .find_map(|(at, _)| Some((rest.get(..at)?, end_of(rest.get(at + 2..)?)?)))?;
    Some(Check {
        name,
        command,
        end,
        handed_back,
    })
}

pub(crate) fn stop_check_rows(
    line: &str,
    most: usize,
    width: u16,
    palette: Palette,
) -> Option<Vec<Line>> {
    let Check {
        name,
        command,
        end,
        handed_back,
    } = check_of(line)?;
    let (mark, role, outcome, took) = match end {
        End::Passed { took } => ("✓ ", Role::Ok, String::new(), took),
        End::Exited { code, took } => ("✗ ", Role::Error, format!("exit {code}"), took),
        End::Signaled { signal, took } => ("✗ ", Role::Error, format!("signal {signal}"), took),
        End::TimedOut { after } => ("✗ ", Role::Error, "timed out".to_owned(), after),
        End::Cancelled => ("◌ ", Role::Dim, "cancelled".to_owned(), ""),
    };
    let dim = palette.style(Role::Dim);
    let text = |words: &str, style: Style| (!words.is_empty()).then(|| (clean(words), style));
    let back = handed_back.map(|nth| format!("handed back to the model, {nth}"));
    let head = [
        text("stop check", palette.style(Role::Text).bold()),
        text(name, palette.style(Role::Code)),
    ];
    let command = text(&format!("({command})"), dim);
    let tail = [
        text(&outcome, palette.style(role)),
        text(took, dim),
        back.and_then(|back| text(&back, dim)),
    ];
    let marked = || Line::styled(mark, palette.style(role));
    let mut whole = marked();
    for (words, style) in head.iter().chain([&command]).flatten() {
        if whole.width() > 2 {
            whole.push_text(" ", Style::DEFAULT);
        }
        whole.push_text(words, *style);
    }
    for (words, style) in tail.iter().flatten() {
        whole.push_text("  ", Style::DEFAULT);
        whole.push_text(words, *style);
    }
    if whole.width() <= width {
        return Some(vec![whole]);
    }
    // WHY: where the row wraps and may be cut, the command goes last: the outcome is what must stay.
    let pieces: Vec<(String, Style)> = head
        .into_iter()
        .chain(tail)
        .chain([command])
        .flatten()
        .collect();
    let mut rows = wrap_pieces(&pieces, width.saturating_sub(2).max(1));
    if rows.len() > most {
        rows.truncate(most);
        if let Some(last) = rows.last_mut() {
            last.push_text(" …", dim);
        }
    }
    let rows = rows.into_iter().enumerate().map(|(at, row)| {
        let mut line = if at == 0 {
            marked()
        } else {
            Line::styled("  ", Style::DEFAULT)
        };
        line.append(&row);
        line.truncated(width)
    });
    Some(rows.collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Theme};

    fn rows(line: &str, width: u16) -> Vec<String> {
        let palette = Palette::new(Theme::Dark, Depth::TrueColor);
        stop_check_rows(line, 3, width, palette)
            .unwrap_or_default()
            .iter()
            .map(Line::plain)
            .collect()
    }

    #[test]
    fn a_check_reads_by_how_its_command_ended_not_by_the_turns_word() {
        for (line, row) in [
            (
                "checked: test (cargo test) exited 0 in 12.3 s",
                "✓ stop check test (cargo test)  12.3 s",
            ),
            (
                "failing: test (cargo test) exited 101 in 3.2 s",
                "✗ stop check test (cargo test)  exit 101  3.2 s",
            ),
            (
                "failing: fmt (cargo fmt --check) exited 0 in 0.4 s",
                "✓ stop check fmt (cargo fmt --check)  0.4 s",
            ),
            (
                "checked: test (make) exited 2 in 3.2 s (handed back to the model, 1 of 2)",
                "✗ stop check test (make)  exit 2  3.2 s  handed back to the model, 1 of 2",
            ),
            (
                "failing: t (sh -c '(a) exited 0 in b') was ended by signal 9 in 1.0 s",
                "✗ stop check t (sh -c '(a) exited 0 in b')  signal 9  1.0 s",
            ),
            (
                "failing: t (make) did not end in 120.0 s and was ended",
                "✗ stop check t (make)  timed out  120.0 s",
            ),
            (
                "failing: t (make) was cancelled",
                "◌ stop check t (make)  cancelled",
            ),
        ] {
            assert_eq!(rows(line, 100), [row], "{line}");
        }
    }

    #[test]
    fn a_line_of_another_form_is_left_to_the_note() {
        for line in [
            "not checked: test: the mode would ask",
            "failing: a.rs: 2 findings open at its last syntax check (rustc)",
            "before your turn ended, tongs ran the check test your config names",
            "checked: test (make) ended somehow",
        ] {
            assert_eq!(rows(line, 100), [""; 0], "{line}");
        }
    }

    #[test]
    fn a_narrow_row_keeps_the_outcome_and_cuts_the_command() {
        let line = format!(
            "failing: test ({}) exited 101 in 3.2 s",
            "cargo test --workspace ".repeat(9).trim()
        );
        for width in [20u16, 40, 60] {
            let rows = rows(&line, width);
            assert!(
                rows.len() == 3
                    && rows
                        .iter()
                        .all(|row| row.chars().count() <= usize::from(width)),
                "{width}: {rows:?}"
            );
            assert!(
                rows[..2].join(" ").contains("exit 101"),
                "{width}: {rows:?}"
            );
            assert!(rows[2].ends_with('…'), "{width}: {rows:?}");
        }
    }
}
