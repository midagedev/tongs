//! The transcript's furniture: the lines that are not the model's prose. The prompt echo, the fork rule, the resume
//! card, a finished tool call, a collapsed reasoning and the approval card. Each is a pure function of its facts and a
//! width; at every width it shrinks in whole pieces and keeps what a person needs (the exit code, the turn number).

use crate::event::Tokens;
use crate::meter::format_tokens;
use crate::status::elapsed;
use crate::style::{Palette, Role, Style};
use crate::text::Line;
use crate::width::{clean, display_width, wrap_words};

/// The prompt a person sent, echoed above the answer: `› ` on the first row, an indent on the rest. Newlines are kept;
/// long rows wrap by words.
pub(crate) fn prompt_echo(text: &str, width: u16, palette: Palette) -> Vec<Line> {
    let avail = width.saturating_sub(2).max(1);
    let mut out = Vec::new();
    for source in text.trim_end().split('\n') {
        for row in wrap_words(&clean(source), avail) {
            let first = out.is_empty();
            let mut line =
                Line::styled(if first { "› " } else { "  " }, palette.style(Role::Accent));
            line.push_text(&row, palette.style(Role::Text));
            out.push(line);
        }
    }
    out
}

/// Fills rows with styled pieces, word by word: the style of a word is its piece's, the spaces between are plain, a
/// word longer than a row is cut by cells.
pub(crate) fn wrap_pieces(pieces: &[(String, Style)], width: u16) -> Vec<Line> {
    let width = width.max(1);
    let mut rows: Vec<Line> = Vec::new();
    let mut row = Line::new();
    for (text, style) in pieces {
        for word in text.split(' ').filter(|word| !word.is_empty()) {
            for part in wrap_words(&clean(word), width) {
                let gap = u16::from(!row.is_empty());
                if row.width() + gap + display_width(&part) > width && !row.is_empty() {
                    rows.push(std::mem::take(&mut row));
                }
                if !row.is_empty() {
                    row.push_text(" ", Style::DEFAULT);
                }
                row.push_text(&part, *style);
            }
        }
    }
    rows.push(row);
    rows
}

/// A refusal in the transcript: its grammar, wrapped (a refusal is read, never cut).
pub(crate) fn refusal_rows(
    reason: &str,
    next_step: &str,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    wrap_pieces(
        &crate::status::refusal_pieces(reason, next_step, palette),
        width,
    )
}

/// The fork rule: where the conversation branched and what the engine kept warm of the shared prefix.
pub(crate) fn fork_rule(from_turn: u32, kept: Tokens, width: u16, palette: Palette) -> Line {
    let kept = format_tokens(kept);
    let forms = [
        format!("──┬── forked from turn {from_turn} (kept {kept} tokens warm) "),
        format!("──┬── fork @{from_turn} · {kept} warm "),
        format!("┬ fork @{from_turn} "),
        format!("┬ @{from_turn}"),
    ];
    let text = forms
        .iter()
        .find(|form| display_width(form) <= width)
        .cloned()
        .unwrap_or_else(|| "┬".to_owned());
    let fill = usize::from(width.min(72).saturating_sub(display_width(&text)));
    let mut line = Line::styled(&text, palette.style(Role::Accent));
    if fill > 0 && text.ends_with(' ') {
        line.push_text(&"─".repeat(fill), palette.style(Role::Dim));
    }
    line.truncated(width)
}

/// The card shown when a session is opened again: what was restored and whether the engine is warm.
pub(crate) fn resume_card(
    turns: u32,
    warm: Tokens,
    will_reread: Tokens,
    seconds: Option<u32>,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let mut head = Line::styled("↺ ", palette.style(Role::Accent));
    head.push_text(
        &format!(
            "resumed · {turns} {}",
            if turns == 1 { "turn" } else { "turns" }
        ),
        palette.style(Role::Text),
    );
    let (kept, reread) = (format_tokens(warm), format_tokens(will_reread));
    let secs = seconds.map_or(String::new(), |s| format!(" (≈ {s} s)"));
    let (state, role, forms): (&str, Role, Vec<String>) = if warm.0 > 0 && will_reread.0 == 0 {
        (
            "engine warm",
            Role::Ok,
            vec![format!(" · {kept} tokens kept"), format!(" · {kept} kept")],
        )
    } else {
        let kept_part = if warm.0 > 0 {
            format!(" · {kept} kept")
        } else {
            String::new()
        };
        (
            "engine cold",
            Role::Warn,
            vec![
                format!(" · will re-read {reread} tokens{secs}{kept_part}"),
                format!(" · will re-read {reread} tokens{secs}"),
                format!(" · re-read {reread}{secs}"),
                format!(" · re-read {reread}"),
            ],
        )
    };
    let mut line = Line::styled("  ", palette.style(Role::Text));
    let short = if role == Role::Ok { "warm" } else { "cold" };
    let fits = |label: &str, form: &str| display_width(label) + display_width(form) + 2 <= width;
    let (label, form) = forms
        .iter()
        .map(|form| (state, form.as_str()))
        .chain(forms.iter().map(|form| (short, form.as_str())))
        .find(|(label, form)| fits(label, form))
        .unwrap_or((short, ""));
    line.push_text(label, palette.style(role));
    line.push_text(form, palette.style(Role::Dim));
    vec![head.truncated(width), line.truncated(width)]
}

/// How a tool call ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToolEnd {
    /// It finished; a command's exit code, when it has one.
    Done(Option<i32>),
    /// The turn ended while it was running.
    Interrupted,
    /// The core reported a finish for a call the UI never saw start.
    Unknown,
}

/// A finished tool call: `✓ shell cargo test  3s` or `✗ shell cargo test  exit 101  3s`. The command is cut to fit;
/// the outcome and the time are not.
pub(crate) fn tool_done(
    name: &str,
    command: Option<&str>,
    end: ToolEnd,
    took_ms: u64,
    width: u16,
    palette: Palette,
) -> Line {
    let failed = !matches!(end, ToolEnd::Done(None | Some(0)));
    let (glyph, role) = if failed {
        ("✗ ", Role::Error)
    } else {
        ("✓ ", Role::Ok)
    };
    let outcome = match end {
        ToolEnd::Done(Some(code)) if code != 0 => format!("  exit {code}"),
        ToolEnd::Interrupted => "  interrupted".to_owned(),
        ToolEnd::Unknown => "  not seen starting".to_owned(),
        ToolEnd::Done(_) => String::new(),
    };
    let time = if matches!(end, ToolEnd::Unknown) {
        String::new()
    } else {
        format!("  {}", elapsed(took_ms))
    };
    let glyph_w = display_width(glyph);
    // What goes first when the row is too narrow: the command, then the time, then the end of the name.
    let tail = if glyph_w + display_width(name) + display_width(&outcome) + display_width(&time)
        <= width
    {
        format!("{outcome}{time}")
    } else {
        outcome
    };
    let name = Line::styled(name, palette.style(Role::Text))
        .truncated(width.saturating_sub(glyph_w + display_width(&tail)));
    let mut line = Line::styled(glyph, palette.style(role));
    line.append(&name);
    if let Some(command) = command {
        let room = width.saturating_sub(line.width() + display_width(&tail) + 1);
        let shown = Line::styled(&clean(command), palette.style(Role::Code)).truncated(room);
        if room >= 4 && !shown.is_empty() {
            line.push_text(" ", palette.style(Role::Text));
            line.append(&shown);
        }
    }
    line.push_text(
        &tail,
        palette.style(if failed { Role::Error } else { Role::Dim }),
    );
    line
}

/// Reasoning, collapsed to its last line when it is done.
pub(crate) fn reasoning_done(last_line: &str, lines: usize, width: u16, palette: Palette) -> Line {
    let dim = palette.style(Role::Dim).italic();
    let mut line = Line::styled("· thought: ", dim);
    line.push_text(last_line.trim(), dim);
    if lines > 1 {
        line.push_text(&format!(" (+{} more)", lines - 1), palette.style(Role::Dim));
    }
    line.truncated(width)
}

/// The approval card: what would run, and the keys that decide.
pub(crate) fn approval_card(tool: &str, summary: &str, width: u16, palette: Palette) -> Vec<Line> {
    let mut ask = Line::styled("? ", palette.style(Role::Warn));
    ask.push_text(&format!("approve {tool}: "), palette.style(Role::Text));
    let room = width.saturating_sub(ask.width());
    ask.append(&Line::styled(&clean(summary), palette.style(Role::Code)).truncated(room));
    let mut keys = Line::styled("  ", palette.style(Role::Text));
    keys.push_text("y", palette.style(Role::Accent));
    keys.push_text(" allow   ", palette.style(Role::Dim));
    keys.push_text("n", palette.style(Role::Accent));
    keys.push_text(" deny", palette.style(Role::Dim));
    vec![ask, keys.truncated(width)]
}

/// The approval card on one row, for a terminal with no room for two.
pub(crate) fn approval_compact(tool: &str, summary: &str, width: u16, palette: Palette) -> Line {
    let mut line = Line::styled("? ", palette.style(Role::Warn));
    line.push_text(&format!("{tool} "), palette.style(Role::Text));
    let tail = " [y/n]";
    let room = width.saturating_sub(line.width() + display_width(tail));
    line.append(&Line::styled(&clean(summary), palette.style(Role::Code)).truncated(room));
    line.push_text(tail, palette.style(Role::Accent));
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Theme};

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    #[test]
    fn prompt_echo_wraps_and_indents() {
        let lines: Vec<String> = prompt_echo("one two three four\nsecond", 12, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            lines,
            ["› one two", "  three four", "  second"],
            "words wrap inside the indent; a newline starts a row"
        );
        let wide: Vec<String> = prompt_echo("한글한글한글", 8, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            wide,
            ["› 한글한", "  글한글"],
            "a long word is cut by cells, never through a wide character"
        );
    }

    #[test]
    fn a_refusal_wraps_and_keeps_every_word() {
        let rows: Vec<String> = refusal_rows(
            "context_full",
            "branch from an earlier turn or compact",
            20,
            palette(),
        )
        .iter()
        .map(Line::plain)
        .collect();
        assert_eq!(
            rows,
            [
                "refused:",
                "context_full —",
                "branch from an",
                "earlier turn or",
                "compact"
            ],
            "wrapped by words at 20 columns, none cut"
        );
        let wide: Vec<String> = refusal_rows("context_full", "compact", 80, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            wide,
            ["refused: context_full — compact"],
            "one row when it fits"
        );
    }

    #[test]
    fn fork_rule_shrinks_by_pieces() {
        let at = |w| fork_rule(5, Tokens(12_400), w, palette()).plain();
        assert!(
            at(72).starts_with("──┬── forked from turn 5 (kept 12k tokens warm) ─"),
            "the full rule, filled with a dim line: {:?}",
            at(72)
        );
        assert!(
            at(30).starts_with("──┬── fork @5 · 12k warm ─") && at(30).chars().count() == 30,
            "the short form fills the rest of the row: {:?}",
            at(30)
        );
        assert_eq!(
            at(10),
            "┬ fork @5 ",
            "then the glyph, the word and the turn"
        );
        assert_eq!(at(9), "┬ @5", "then the glyph and the turn alone");
        assert_eq!(at(3), "┬", "and the glyph when nothing else fits");
        for w in 0..100 {
            assert!(
                fork_rule(5, Tokens(12_400), w, palette()).width() <= w,
                "width {w}: the rule must fit"
            );
        }
    }

    #[test]
    fn resume_card_says_warm_or_cold() {
        let warm: Vec<String> = resume_card(12, Tokens(8_800), Tokens(0), None, 60, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            warm,
            ["↺ resumed · 12 turns", "  engine warm · 8.8k tokens kept"],
            "a warm engine keeps its tokens"
        );
        let cold: Vec<String> = resume_card(1, Tokens(0), Tokens(14_000), Some(6), 60, palette())
            .iter()
            .map(Line::plain)
            .collect();
        assert_eq!(
            cold,
            [
                "↺ resumed · 1 turn",
                "  engine cold · will re-read 14k tokens (≈ 6 s)"
            ],
            "a cold engine says what it will re-read and how long"
        );
    }

    #[test]
    fn tool_line_keeps_exit_and_time_when_the_command_is_cut() {
        let line = tool_done(
            "shell",
            Some("cargo test --workspace --all-features"),
            ToolEnd::Done(Some(101)),
            3_200,
            30,
            palette(),
        );
        assert_eq!(
            line.plain(),
            "✗ shell cargo t…  exit 101  3s",
            "the command is cut, the outcome is not"
        );
        assert!(line.width() <= 30, "and it fits");
        let ok = tool_done("read", None, ToolEnd::Done(None), 400, 20, palette());
        assert_eq!(
            ok.plain(),
            "✓ read  0s",
            "a tool without a command or an exit code"
        );
        let cut = tool_done(
            "shell",
            Some("sleep 9"),
            ToolEnd::Interrupted,
            2_000,
            40,
            palette(),
        );
        assert_eq!(
            cut.plain(),
            "✗ shell sleep 9  interrupted  2s",
            "a call the turn outlived says so"
        );
    }

    #[test]
    fn reasoning_collapses_to_its_last_line() {
        assert_eq!(
            reasoning_done("so the answer is 4", 5, 60, palette()).plain(),
            "· thought: so the answer is 4 (+4 more)",
            "last line, and how much was folded"
        );
    }
}
