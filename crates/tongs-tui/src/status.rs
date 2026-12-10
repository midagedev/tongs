//! The status line: one clock, one spinner, one grammar for waits and refusals.
//!
//! All motion in the UI is a function of the latest tick, so a recorded log replays to the same frames and a test can
//! name any instant. The spinner is the *ember*: a point that warms, glows and cools like metal held in tongs, its
//! colour climbing the heat scale and falling back; with reduced motion it is a steady ember and the elapsed counter
//! alone says time is passing.

use crate::event::{Mono, WaitKind};
use crate::meter::format_tokens;
use crate::style::{EMBER_HEAT, Palette, Role, Style, breath};
use crate::text::Line;
use crate::width::{display_width, suffix_within};

/// Milliseconds between ticks while something moves: every ember frame is one tick.
pub(crate) const TICK_MS: u64 = 80;

/// Whether things move.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    /// The ember breathes, words heat into place, the meter fills.
    Full,
    /// Every animation is its end state; counters still tick (they are text, not motion).
    Reduced,
}

/// The ember's eight frames: its size and its step on the heat scale.
const EMBER: [(&str, u8); 8] = [
    ("∙", 2),
    ("•", 3),
    ("●", 4),
    ("◉", 5),
    ("◉", 6),
    ("●", 5),
    ("•", 4),
    ("∙", 3),
];

/// The tick count of an instant on the one clock.
pub(crate) fn tick_of(now: Mono) -> u64 {
    now.0 / TICK_MS
}

/// The glyph and style of the ember at an instant.
pub(crate) fn ember(now: Mono, motion: Motion, palette: Palette) -> (&'static str, Style) {
    match motion {
        Motion::Reduced => ("●", palette.style(Role::Accent)),
        Motion::Full => {
            let frame = usize::try_from(tick_of(now)).unwrap_or(0) % EMBER.len();
            let (glyph, heat) = EMBER.get(frame).copied().unwrap_or(("●", EMBER_HEAT));
            (glyph, palette.heat(heat))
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

/// What the status line says the turn waits for: something the core named, or the person's decision on the card up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Awaited<'a> {
    /// What the core waits for.
    Core(&'a WaitKind),
    /// The person's decision on a tool call.
    Decision(Shown<'a>),
}

/// Whether the status line names the call a decision is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown<'a> {
    /// The card above says what, so the status line does not.
    OnCard,
    /// The card is cut to one row: the status line names the call in a few words (`shell cargo test`).
    Here(&'a str),
}

/// What a wait is for, in words: the part between `waiting: ` and the elapsed counter.
pub(crate) fn wait_what(awaited: Awaited<'_>) -> String {
    match awaited {
        Awaited::Core(WaitKind::FirstToken) => "first token".to_owned(),
        Awaited::Core(WaitKind::Engine { reread }) => {
            format!("engine re-reading {} tokens", format_tokens(*reread))
        }
        Awaited::Core(WaitKind::Tool { name }) => format!("tool {name}"),
        Awaited::Core(WaitKind::Retry { attempt }) => format!("retry, attempt {attempt}"),
        Awaited::Decision(Shown::OnCard) => "approval".to_owned(),
        Awaited::Decision(Shown::Here(what)) => format!("approval ({what})"),
    }
}

/// The wait in one word, for a row too narrow for the whole.
const fn wait_short(awaited: Awaited<'_>) -> &'static str {
    match awaited {
        Awaited::Core(WaitKind::FirstToken) => "first token",
        Awaited::Core(WaitKind::Engine { .. }) => "engine",
        Awaited::Core(WaitKind::Tool { .. }) => "tool",
        Awaited::Core(WaitKind::Retry { .. }) => "retry",
        Awaited::Decision(Shown::OnCard | Shown::Here(_)) => "approval",
    }
}

/// The whole status line of a wait: `<ember> waiting: <what> (<elapsed>)`. The elapsed counter is never the part that
/// is cut: a row too narrow for the whole says `waiting: <word> (<elapsed>)`, then `<word> (<elapsed>)`.
pub(crate) fn wait_line(
    awaited: Awaited<'_>,
    waited_ms: u64,
    now: Mono,
    motion: Motion,
    width: u16,
    palette: Palette,
) -> Line {
    let (glyph, style) = ember(now, motion, palette);
    let time = format!("({})", elapsed(waited_ms));
    let forms = [
        format!("waiting: {} ", wait_what(awaited)),
        format!("waiting: {} ", wait_short(awaited)),
        format!("{} ", wait_short(awaited)),
    ];
    let words = forms
        .iter()
        .find(|words| 2 + display_width(words) + display_width(&time) <= width)
        .unwrap_or(&forms[0]);
    let mut line = Line::styled(glyph, style);
    line.push_text(" ", palette.style(Role::Text));
    line.push_text(words, palette.style(Role::Text));
    line.push_text(&time, palette.style(Role::Dim));
    line.truncated(width)
}

/// A turn is running and nothing in particular is awaited.
pub(crate) fn working_line(
    since_ms: u64,
    now: Mono,
    motion: Motion,
    lit: bool,
    palette: Palette,
) -> Line {
    // Unlit, the indicator gives way: a row below or the output's cursor carries the ember, the word goes, and a
    // quiet clock stays in its column.
    if !lit {
        let mut line = Line::styled("  ", Style::DEFAULT);
        line.push_text(&elapsed(since_ms), palette.style(Role::Dim));
        return line;
    }
    let (glyph, style) = ember(now, motion, palette);
    let mut line = Line::styled(glyph, style);
    line.push_text(" working ", palette.style(Role::Text));
    line.push_text(
        &format!("({})", elapsed(since_ms)),
        palette.style(Role::Dim),
    );
    line
}

/// The word `thinking` with a glow passing along it, letter by letter, once a breath; at rest it is the ember.
fn glowing_word(word: &str, now: Mono, motion: Motion, palette: Palette) -> Line {
    let mut line = Line::new();
    let letters = word.chars().count();
    let period = u64::try_from(letters).unwrap_or(8) + 6;
    let head = tick_of(now) % period;
    for (i, letter) in word.chars().enumerate() {
        let style = match motion {
            Motion::Reduced => palette.style(Role::Accent),
            Motion::Full => {
                let distance = head.abs_diff(u64::try_from(i).unwrap_or(0) + 2);
                let level = match distance {
                    0 => 6,
                    1 => 5,
                    _ => EMBER_HEAT,
                };
                palette.heat(level)
            }
        };
        line.push_text(letter.encode_utf8(&mut [0; 4]), style);
    }
    line
}

/// The thinking indicator: `<ember> thinking (<elapsed>) · <the line being thought>`, the thought cut from its start
/// so its newest words show.
pub(crate) fn thinking_line(
    thought: &str,
    thought_ms: u64,
    now: Mono,
    motion: Motion,
    width: u16,
    palette: Palette,
) -> Line {
    let (glyph, style) = ember(now, motion, palette);
    let mut line = Line::styled(glyph, style);
    line.push_text(" ", Style::DEFAULT);
    line.append(&glowing_word("thinking", now, motion, palette));
    line.push_text(
        &format!(" ({})", elapsed(thought_ms)),
        palette.style(Role::Dim),
    );
    let room = width.saturating_sub(line.width() + 3);
    let whole = display_width(thought) <= room;
    // The newest words matter: a long thought keeps its end, behind an ellipsis.
    let shown = if whole {
        thought
    } else {
        // Start at a word: a cut inside one drops its tail too.
        let tail = suffix_within(thought, room.saturating_sub(1));
        let mid_word = thought
            .get(..thought.len() - tail.len())
            .and_then(|head| head.chars().last())
            .is_some_and(|c| !c.is_whitespace());
        let tail = if mid_word {
            tail.split_once(' ').map_or("", |(_, rest)| rest)
        } else {
            tail
        };
        tail.trim_start()
    };
    if room >= 8 && !shown.is_empty() {
        line.push_text(" · ", palette.style(Role::Faint));
        if !whole {
            line.push_text("…", palette.style(Role::Faint));
        }
        line.push_text(shown, palette.style(Role::Dim).italic());
    }
    line.truncated(width)
}

/// A run of the status rule at a heat level: faint at rest.
fn rule_style(level: Option<u8>, palette: Palette) -> Style {
    match level {
        Some(level) if level > 0 => palette.heat(level),
        Some(_) | None => palette.style(Role::Faint),
    }
}

/// The status rule: `<left> ───────── <right> ─`, a faint rule with the state inset at its left and the path at its
/// right. While a turn runs, the rule glows next to the ember, its heat falling off with distance and breathing with
/// it. As the row narrows the right piece goes first, then the rule.
pub(crate) fn status_rule(
    left: Option<&Line>,
    right: Option<&Line>,
    glow: Option<u8>,
    width: u16,
    palette: Palette,
) -> Line {
    let room = right_room(left, width);
    let mut line = left.map_or_else(Line::new, |left| left.truncated(width));
    if !line.is_empty() && line.width() < width {
        line.push_text(" ", Style::DEFAULT);
    }
    let right = right.filter(|right| right.width() <= room);
    let tail = right.map_or(0, |right| right.width() + 3);
    let fill = width.saturating_sub(line.width()).saturating_sub(tail);
    // One span per run of a heat level, not one per cell: a span is cleaned and allocated, and this row is drawn
    // every frame.
    let mut run = String::new();
    let mut run_level = None;
    for cell in 0..fill {
        let level = glow.map_or(0, |peak| {
            peak.saturating_sub(u8::try_from(cell / 2).unwrap_or(u8::MAX))
        });
        if run_level.is_some_and(|last| last != level) {
            line.push_known(std::mem::take(&mut run), rule_style(run_level, palette));
        }
        run_level = Some(level);
        run.push('─');
    }
    line.push_known(run, rule_style(run_level, palette));
    if let Some(right) = right {
        line.push_text(" ", Style::DEFAULT);
        line.append(right);
        line.push_text(" ─", palette.style(Role::Faint));
    }
    line
}

/// The cells the status rule has for its right piece beside `left`: the row less the left and the space after it, a
/// space before the piece, a cell of rule and the ` ─` after it.
pub(crate) fn right_room(left: Option<&Line>, width: u16) -> u16 {
    let left = left.map_or(0, |left| left.width().min(width));
    let gap = u16::from(left > 0 && left < width);
    width.saturating_sub(left + gap).saturating_sub(4)
}

/// The rule's glow at an instant: the ember's own heat, breathing, while a turn runs.
pub(crate) fn rule_glow(now: Mono, motion: Motion) -> u8 {
    match motion {
        Motion::Reduced => 3,
        Motion::Full => breath(tick_of(now), 8, 3, 5),
    }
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
            .map(|i| ember(Mono(i * TICK_MS), Motion::Full, palette()).0)
            .collect();
        assert_eq!(
            frames,
            ["∙", "•", "●", "◉", "◉", "●", "•", "∙"],
            "one breath is eight ticks"
        );
        assert_eq!(
            ember(Mono(8 * TICK_MS), Motion::Full, palette()),
            ember(Mono(0), Motion::Full, palette()),
            "and it repeats"
        );
        assert_eq!(
            ember(Mono(0), Motion::Reduced, palette()),
            ember(Mono(3 * TICK_MS), Motion::Reduced, palette()),
            "reduced motion is one glyph at every instant"
        );
    }

    #[test]
    fn wait_and_refusal_grammar() {
        let engine = WaitKind::Engine {
            reread: Tokens(14_000),
        };
        let wait = wait_line(
            Awaited::Core(&engine),
            6_400,
            Mono(0),
            Motion::Full,
            80,
            palette(),
        );
        assert_eq!(
            wait.plain(),
            "∙ waiting: engine re-reading 14k tokens (6s)",
            "waiting: <what> (<elapsed>)"
        );
        let wait = wait_line(
            Awaited::Decision(Shown::Here("shell cargo test")),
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
    fn the_thinking_row_keeps_the_newest_words() {
        let thought = "Look at the failing test first, then at what scan returns for nothing";
        let row = |width| {
            thinking_line(thought, 3_000, Mono(0), Motion::Reduced, width, palette()).plain()
        };
        assert_eq!(
            row(100),
            format!("● thinking (3s) · {thought}"),
            "a thought that fits is whole"
        );
        assert_eq!(
            row(50),
            "● thinking (3s) · …what scan returns for nothing",
            "a long one keeps its end from a whole word, behind an ellipsis"
        );
        assert_eq!(
            row(22),
            "● thinking (3s)",
            "a narrow row keeps only the word and time"
        );
        for width in 0..=100u16 {
            let line = thinking_line(thought, 3_000, Mono(0), Motion::Full, width, palette());
            assert!(line.width() <= width, "width {width}: {:?}", line.plain());
        }
    }

    #[test]
    fn the_status_rule_drops_the_path_before_the_state() {
        let left = Line::styled("● working (2s)", palette().style(Role::Text));
        let right = Line::styled("start › fix parser", palette().style(Role::Dim));
        let rule = |width| status_rule(Some(&left), Some(&right), None, width, palette()).plain();
        assert_eq!(
            rule(50),
            "● working (2s) ────────────── start › fix parser ─",
            "the state at the left, the path at the right, a rule between"
        );
        assert_eq!(
            rule(30),
            "● working (2s) ───────────────",
            "a narrow row drops the path first"
        );
        assert_eq!(rule(10), "● working…", "then cuts the state, and says so");
        for width in 0..=100u16 {
            for glow in [None, Some(5)] {
                let line = status_rule(Some(&left), Some(&right), glow, width, palette());
                assert!(
                    line.width() <= width,
                    "width {width}: the rule is built to fit, the view does not cut it: {:?}",
                    line.plain()
                );
            }
        }
    }

    #[test]
    fn a_narrow_wait_keeps_its_elapsed_counter() {
        let engine = WaitKind::Engine {
            reread: Tokens(14_000),
        };
        let at = |width| {
            wait_line(
                Awaited::Core(&engine),
                6_400,
                Mono(0),
                Motion::Full,
                width,
                palette(),
            )
            .plain()
        };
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
