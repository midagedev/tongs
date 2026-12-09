//! The reuse meter on each turn's footer: how much of the prompt the engine kept and how much it read again.
//!
//! `████░░ 8.8k reused · 1.2k re-read (branch switch)`. The numbers are the engine's, the bar is integer arithmetic
//! (never full while something was re-read, never empty while something was reused) and the line shrinks in whole
//! pieces as the terminal narrows: it never cuts a number.

use crate::event::{Tokens, UiVerdict};
use crate::style::{Palette, Role};
use crate::text::Line;

/// Tokens as people read them: `999`, `8.8k`, `12k`, `123k`, `1.2M`.
pub(crate) fn format_tokens(tokens: Tokens) -> String {
    let n = tokens.0;
    if n < 1_000 {
        n.to_string()
    } else if n < 9_950 {
        let tenths = (n + 50) / 100;
        format!("{}.{}k", tenths / 10, tenths % 10)
    } else if n < 999_500 {
        format!("{}k", (n + 500) / 1_000)
    } else if n < 9_950_000 {
        let tenths = (n + 50_000) / 100_000;
        format!("{}.{}M", tenths / 10, tenths % 10)
    } else {
        format!("{}M", (n + 500_000) / 1_000_000)
    }
}

/// How many of `cells` are filled for `reused` of `reused + reread`.
pub(crate) fn filled_cells(reused: u64, reread: u64, cells: u16) -> u16 {
    let total = reused.saturating_add(reread);
    if total == 0 {
        return 0;
    }
    let cells64 = u64::from(cells);
    let rounded =
        (reused.saturating_mul(cells64 * 2).saturating_add(total)) / (total.saturating_mul(2));
    let mut filled = u16::try_from(rounded.min(cells64)).unwrap_or(cells);
    if reread > 0 && filled == cells {
        filled = cells.saturating_sub(1);
    }
    if reused > 0 && filled == 0 {
        filled = 1.min(cells);
    }
    filled
}

fn cause(verdict: &UiVerdict) -> Option<String> {
    match verdict {
        UiVerdict::Met => None,
        UiVerdict::Missed => Some("below floor".to_owned()),
        UiVerdict::Displaced { why } => Some(why.clone()),
        UiVerdict::Unknown => Some("shared engine".to_owned()),
        UiVerdict::NoFloor => Some("no floor".to_owned()),
        UiVerdict::NotReported => Some("counts not reported".to_owned()),
    }
}

/// The meter line for a turn at `width` columns. Pieces drop in this order as the width shrinks: the cause, the bar's
/// labels, the bar, `reused`/`re-read` words; the last form is just the re-read count.
pub(crate) fn meter_line(
    reused: Tokens,
    reread: Tokens,
    verdict: &UiVerdict,
    width: u16,
    palette: Palette,
) -> Line {
    let (used, read) = (format_tokens(reused), format_tokens(reread));
    let cells = if width >= 60 { 10u16 } else { 6 };
    let filled = filled_cells(reused.0, reread.0, cells);
    let bar = |line: &mut Line| {
        line.push_text(
            &"█".repeat(usize::from(filled)),
            palette.style(Role::Accent),
        );
        line.push_text(
            &"░".repeat(usize::from(cells - filled)),
            palette.style(Role::Dim),
        );
        line.push_text(" ", palette.style(Role::Text));
    };
    let cause_text = cause(verdict);
    let cause_role = if matches!(verdict, UiVerdict::Met) {
        Role::Dim
    } else {
        Role::Warn
    };
    let counts = |line: &mut Line| {
        line.push_text(&used, palette.style(Role::Text));
        line.push_text(" reused · ", palette.style(Role::Dim));
        line.push_text(&read, palette.style(Role::Text));
        line.push_text(" re-read", palette.style(Role::Dim));
    };
    let mut candidates: Vec<Line> = Vec::new();
    let mut full = Line::new();
    bar(&mut full);
    counts(&mut full);
    if let Some(text) = &cause_text {
        let mut with_cause = full.clone();
        with_cause.push_text(" (", palette.style(Role::Dim));
        with_cause.push_text(text, palette.style(cause_role));
        with_cause.push_text(")", palette.style(Role::Dim));
        candidates.push(with_cause);
    }
    candidates.push(full);
    let mut bare = Line::new();
    counts(&mut bare);
    candidates.push(bare);
    let mut short = Line::styled(&used, palette.style(Role::Text));
    short.push_text(" / ", palette.style(Role::Dim));
    short.push_text(&read, palette.style(Role::Text));
    candidates.push(short);
    let last = Line::styled(&read, palette.style(Role::Text));
    candidates.push(last.clone());
    candidates
        .into_iter()
        .find(|line| line.width() <= width)
        .unwrap_or_else(|| last.truncated(width))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Theme};

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    #[test]
    fn token_formats() {
        let f = |n| format_tokens(Tokens(n));
        assert_eq!(
            [
                f(0),
                f(999),
                f(1_000),
                f(8_832),
                f(9_949),
                f(9_950),
                f(12_400),
                f(123_456),
                f(999_499),
                f(1_230_000)
            ],
            [
                "0", "999", "1.0k", "8.8k", "9.9k", "10k", "12k", "123k", "999k", "1.2M"
            ],
            "three digits at most; one decimal under ten"
        );
    }

    #[test]
    fn the_bar_is_never_a_lie() {
        assert_eq!(filled_cells(0, 0, 6), 0, "no counts, nothing filled");
        assert_eq!(
            filled_cells(1, 999_999, 6),
            1,
            "something reused always shows one cell"
        );
        assert_eq!(
            filled_cells(999_999, 1, 6),
            5,
            "something re-read always leaves one cell empty"
        );
        assert_eq!(filled_cells(1, 1, 6), 3, "half is half");
        assert_eq!(filled_cells(10, 0, 6), 6, "all reused fills the bar");
        assert_eq!(filled_cells(0, 10, 6), 0, "all re-read leaves it empty");
        assert_eq!(
            filled_cells(88, 12, 10),
            9,
            "88 of 100 rounds to nine of ten"
        );
    }

    #[test]
    fn the_meter_reads_as_designed_and_shrinks_in_whole_pieces() {
        let verdict = UiVerdict::Displaced {
            why: "branch switch".to_owned(),
        };
        let at =
            |width| meter_line(Tokens(8_800), Tokens(1_200), &verdict, width, palette()).plain();
        assert_eq!(
            at(50),
            "█████░ 8.8k reused · 1.2k re-read (branch switch)",
            "the design's line"
        );
        assert_eq!(
            at(33),
            "█████░ 8.8k reused · 1.2k re-read",
            "the cause goes first"
        );
        assert_eq!(at(32), "8.8k reused · 1.2k re-read", "then the bar");
        assert_eq!(at(11), "8.8k / 1.2k", "then the words");
        assert_eq!(at(5), "1.2k", "then only what was re-read");
    }

    #[test]
    fn every_width_fits_and_never_cuts_a_number() {
        let verdicts = [
            UiVerdict::Met,
            UiVerdict::Missed,
            UiVerdict::Displaced {
                why: "compaction".to_owned(),
            },
            UiVerdict::NotReported,
        ];
        for verdict in &verdicts {
            for (reused, reread) in [
                (0u64, 0u64),
                (8_800, 1_200),
                (123_456, 0),
                (0, 999_999),
                (1, 1),
            ] {
                for width in 0..=120u16 {
                    let line =
                        meter_line(Tokens(reused), Tokens(reread), verdict, width, palette());
                    assert!(
                        line.width() <= width,
                        "width {width}: the meter is {} wide: {:?}",
                        line.width(),
                        line.plain()
                    );
                    let text = line.plain();
                    let read = format_tokens(Tokens(reread));
                    if width >= u16::try_from(read.len()).unwrap_or(0) {
                        assert!(
                            text.contains(&read),
                            "width {width}: the re-read count {read} must be whole in {text:?}"
                        );
                    }
                }
            }
        }
    }
}
