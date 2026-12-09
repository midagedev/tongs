//! The status line: one clock, one spinner, one grammar for waits and refusals.
//!
//! All motion in the UI is a function of the latest tick, so a recorded log replays to the same frames and a test can
//! name any instant. The spinner is the *ember*: a point that warms, glows and cools like metal held in tongs; with
//! reduced motion it is a steady glow and the elapsed counter alone says time is passing.

use crate::event::{Mono, WaitKind};
use crate::meter::format_tokens;
use crate::style::{Palette, Role};
use crate::text::Line;
use crate::width::display_width;

/// Milliseconds between ticks while something moves: every ember frame is one tick.
pub(crate) const TICK_MS: u64 = 80;

/// Whether things move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// The ember breathes and elapsed counters tick.
    Full,
    /// A steady glow; counters still tick (they are text, not motion).
    Reduced,
}

const EMBER: [(&str, Role); 8] = [
    ("∙", Role::Dim),
    ("•", Role::Accent),
    ("●", Role::Accent),
    ("◉", Role::Hot),
    ("◉", Role::Hot),
    ("●", Role::Accent),
    ("•", Role::Accent),
    ("∙", Role::Dim),
];

/// The glyph and role of the ember at an instant.
pub(crate) fn ember(now: Mono, motion: Motion) -> (&'static str, Role) {
    match motion {
        Motion::Reduced => ("●", Role::Accent),
        Motion::Full => {
            let frame = usize::try_from(now.0 / TICK_MS).unwrap_or(0) % EMBER.len();
            EMBER.get(frame).copied().unwrap_or(("●", Role::Accent))
        }
    }
}

/// `4s`, `1m05s`, `2h03m`.
pub(crate) fn elapsed(ms: u64) -> String {
    let secs = ms / 1000;
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m{:02}s", secs / 60, secs % 60)
    } else {
        format!("{}h{:02}m", secs / 3600, (secs % 3600) / 60)
    }
}

/// What a wait is for, in words: the part between `waiting: ` and the elapsed counter.
pub(crate) fn wait_what(kind: &WaitKind) -> String {
    match kind {
        WaitKind::FirstToken => "first token".to_owned(),
        WaitKind::Engine { reread } => {
            format!("engine re-reading {} tokens", format_tokens(*reread))
        }
        WaitKind::Approval { what } => format!("approval ({what})"),
        WaitKind::Tool { name } => format!("tool {name}"),
        WaitKind::Retry { attempt } => format!("retry, attempt {attempt}"),
    }
}

/// The wait in one word, for a row too narrow for the whole.
fn wait_short(kind: &WaitKind) -> &'static str {
    match kind {
        WaitKind::FirstToken => "first token",
        WaitKind::Engine { .. } => "engine",
        WaitKind::Approval { .. } => "approval",
        WaitKind::Tool { .. } => "tool",
        WaitKind::Retry { .. } => "retry",
    }
}

/// The whole status line of a wait: `<ember> waiting: <what> (<elapsed>)`. The elapsed counter is never the part that
/// is cut: a row too narrow for the whole says `waiting: <word> (<elapsed>)`, then `<word> (<elapsed>)`.
pub(crate) fn wait_line(
    kind: &WaitKind,
    waited_ms: u64,
    now: Mono,
    motion: Motion,
    width: u16,
    palette: Palette,
) -> Line {
    let (glyph, role) = ember(now, motion);
    let time = format!("({})", elapsed(waited_ms));
    let forms = [
        format!("waiting: {} ", wait_what(kind)),
        format!("waiting: {} ", wait_short(kind)),
        format!("{} ", wait_short(kind)),
    ];
    let words = forms
        .iter()
        .find(|words| 2 + display_width(words) + display_width(&time) <= width)
        .unwrap_or(&forms[0]);
    let mut line = Line::styled(glyph, palette.style(role));
    line.push_text(" ", palette.style(Role::Text));
    line.push_text(words, palette.style(Role::Text));
    line.push_text(&time, palette.style(Role::Dim));
    line.truncated(width)
}

/// A turn is running and nothing in particular is awaited.
pub(crate) fn working_line(since_ms: u64, now: Mono, motion: Motion, palette: Palette) -> Line {
    let (glyph, role) = ember(now, motion);
    let mut line = Line::styled(glyph, palette.style(role));
    line.push_text(" working ", palette.style(Role::Text));
    line.push_text(
        &format!("({})", elapsed(since_ms)),
        palette.style(Role::Dim),
    );
    line
}

/// The refusal grammar: `refused: <reason> — <next step>`, as the pieces of a line (the reason in the error colour).
pub(crate) fn refusal_pieces(
    reason: &str,
    next_step: &str,
    palette: Palette,
) -> Vec<(String, crate::style::Style)> {
    vec![
        (format!("refused: {reason}"), palette.style(Role::Error)),
        ("—".to_owned(), palette.style(Role::Dim)),
        (next_step.to_owned(), palette.style(Role::Text)),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Tokens;
    use crate::style::{Depth, Theme};

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    #[test]
    fn elapsed_forms() {
        assert_eq!(elapsed(0), "0s", "zero");
        assert_eq!(elapsed(4_999), "4s", "whole seconds, truncated");
        assert_eq!(elapsed(65_000), "1m05s", "minutes and padded seconds");
        assert_eq!(elapsed(7_380_000), "2h03m", "hours and padded minutes");
    }

    #[test]
    fn the_ember_is_a_function_of_the_tick() {
        let frames: Vec<&str> = (0..8)
            .map(|i| ember(Mono(i * TICK_MS), Motion::Full).0)
            .collect();
        assert_eq!(
            frames,
            ["∙", "•", "●", "◉", "◉", "●", "•", "∙"],
            "one breath is eight ticks"
        );
        assert_eq!(
            ember(Mono(8 * TICK_MS), Motion::Full),
            ember(Mono(0), Motion::Full),
            "and it repeats"
        );
        assert_eq!(
            ember(Mono(0), Motion::Reduced),
            ember(Mono(3 * TICK_MS), Motion::Reduced),
            "reduced motion is one glyph at every instant"
        );
    }

    #[test]
    fn wait_and_refusal_grammar() {
        let engine = WaitKind::Engine {
            reread: Tokens(14_000),
        };
        let wait = wait_line(&engine, 6_400, Mono(0), Motion::Full, 80, palette());
        assert_eq!(
            wait.plain(),
            "∙ waiting: engine re-reading 14k tokens (6s)",
            "waiting: <what> (<elapsed>)"
        );
        let wait = wait_line(
            &WaitKind::Approval {
                what: "shell cargo test".to_owned(),
            },
            0,
            Mono(0),
            Motion::Reduced,
            80,
            palette(),
        );
        assert_eq!(
            wait.plain(),
            "● waiting: approval (shell cargo test) (0s)",
            "an approval names what is approved"
        );
        let text: String = refusal_pieces("context_full", "compact, or branch earlier", palette())
            .iter()
            .map(|(t, _)| t.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(
            text, "refused: context_full — compact, or branch earlier",
            "refused: <reason> — <next step>"
        );
    }

    #[test]
    fn a_narrow_wait_keeps_its_elapsed_counter() {
        let engine = WaitKind::Engine {
            reread: Tokens(14_000),
        };
        let at = |width| wait_line(&engine, 6_400, Mono(0), Motion::Full, width, palette()).plain();
        assert_eq!(
            at(44),
            "∙ waiting: engine re-reading 14k tokens (6s)",
            "whole when it fits"
        );
        assert_eq!(
            at(26),
            "∙ waiting: engine (6s)",
            "then the kind in one word"
        );
        assert_eq!(at(14), "∙ engine (6s)", "then without the word waiting");
        for width in 0..60 {
            assert!(
                at(width).chars().count() <= usize::from(width).max(1) || width == 0,
                "width {width}: {:?}",
                at(width)
            );
        }
    }
}
