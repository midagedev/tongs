//! The status line: one clock, one spinner, one grammar for waits and refusals.
//!
//! All motion in the UI is a function of the latest tick, so a recorded log replays to the same frames and a test can
//! name any instant. The spinner is the *ember*: a point that warms, glows and cools like metal held in tongs, its
//! colour climbing the heat scale and falling back; with reduced motion it is a steady ember and the elapsed counter
//! alone says time is passing. It is drawn on the rows of the tools that run, on the thinking row and at the output's
//! cursor. At the rule's own left end stand Gleed's eyes, two cells wide ([`crate::gleed::Eyes`]): they wink while the
//! machine works and the rule is the row that moves, and are still otherwise. Every elapsed time shown while something
//! runs is a live clock, and a live clock is quiet: the dim ash, not bold, on no surface.

use crate::event::{Mono, RetryWhy, WaitKind};
use crate::meter::format_tokens;
use crate::show::SpeedParts;
use crate::speed::{Figures, wait_words};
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

/// Whose turn it is, as the rule's glow shows it: the machine's, so it breathes, or the person's, so it holds still.
/// Nothing moves on the person's turn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pulse {
    /// The machine works or waits: the ember breathes and the rule's glow with it.
    Breathing,
    /// The person decides: the ember and the glow stand at one heat.
    Held,
}

/// The rule's glow while the person decides, on the heat scale: the held ember's step.
const HELD_HEAT: u8 = 5;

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

/// Ticks the rule waits after a turn that ended well before it says how long the turn took: Gleed's eyes show the
/// turn done in the rule's first cells for them, and then the words take the cells.
pub(crate) const COOL_TICKS: u64 = 4;

/// The cells of rule that stay beside the words of a finished turn, for the row to still read as a rule.
const DONE_RULE: u16 = 4;

/// The shortest turn the rule says the time of whatever it measured, in milliseconds: under it the elapsed text is `0s`,
/// which a person reads as a timer that never ran. A quicker turn is said only for the speed it measured (see
/// [`Said::of`]), in tenths of a second or milliseconds.
const SAID_MS: u64 = 1_000;

/// The narrowest row that says any speed beside `done in`: under it the speed parts are left out and the words stay.
// PIN(2026-12-12): design value: 60 columns; below it a row has no room for a rate beside the time, so the time alone
// is said.
const SPEED_MIN_COLS: u16 = 60;

/// How long a turn took, as the status rule says it, and the speed it measured. A turn of a second or more has one; a
/// quicker turn has one only when it measured a rate that is no sample, so no `done in 0s` can be made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Said {
    took: u64,
    speed: Figures,
}

impl Said {
    /// The same time with the speed parts `parts` leaves out removed (the person's `show.speed`): the time is said as it
    /// was, and a part not in the set is as if it had not been measured.
    pub(crate) fn masked(self, parts: SpeedParts) -> Said {
        Said {
            speed: self.speed.masked(parts),
            ..self
        }
    }

    /// The time of a turn that took `took_ms` and measured `speed`, when the rule says it: a turn of a second or more
    /// always, a quicker one when `speed` holds a rate that is no sample (the speed is what it speaks for: a turn with
    /// only samples, or with no rate, stays silent).
    pub(crate) const fn of(took_ms: u64, speed: Figures) -> Option<Said> {
        if took_ms >= SAID_MS || speed.has_rate() {
            Some(Said {
                took: took_ms,
                speed,
            })
        } else {
            None
        }
    }
}

/// The left end of the status rule after a turn that ended well, in the longest form the row holds: `done in 14s ·
/// 142 tok/s · pp 2.1k tok/s · first token 0.4s`, the speed parts leaving from the right as the row narrows and all of
/// them under [`SPEED_MIN_COLS`], then `done in 14s`, then `14s`, then nothing.
pub(crate) fn done_line(took: Said, width: u16, palette: Palette) -> Option<Line> {
    // Under a second the time is in tenths of a second or milliseconds, as the waits are: `0.4s`, never `0s`.
    let time = if took.took >= SAID_MS {
        elapsed(took.took)
    } else {
        wait_words(took.took)
    };
    let parts = if width >= SPEED_MIN_COLS {
        took.speed.parts()
    } else {
        Vec::new()
    };
    let mut forms: Vec<String> = (0..=parts.len())
        .rev()
        .map(|kept| {
            let mut words = format!("done in {time}");
            for part in parts.iter().take(kept) {
                words.push_str(" · ");
                words.push_str(part);
            }
            words
        })
        .collect();
    forms.push(time);
    forms
        .into_iter()
        .find(|words| display_width(words) + 1 + DONE_RULE <= width)
        .map(|words| Line::styled(&words, palette.style(Role::Dim)))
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

/// A retry in words, the row's and `tongs run`'s: `rate limited · retry 2 of 5 in 4s`. The wait is shown to the nearest
/// second, and never as `0s` for a wait that is not none: `Retry-After: 0` is the only `0s`.
#[must_use]
pub fn retry_words(why: RetryWhy, attempt: u32, of: u32, after_ms: u64) -> String {
    let shown = if after_ms == 0 {
        0
    } else {
        after_ms.saturating_add(500).max(1_000) / 1_000 * 1_000
    };
    format!(
        "{} · retry {attempt} of {of} in {}",
        why.words(),
        elapsed(shown)
    )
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
        Awaited::Core(WaitKind::Retry {
            attempt,
            of,
            after_ms,
            why,
        }) => retry_words(*why, *attempt, *of, *after_ms),
        Awaited::Core(WaitKind::Summary) => "summary".to_owned(),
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
        Awaited::Core(WaitKind::Summary) => "summary",
        Awaited::Decision(Shown::OnCard | Shown::Here(_)) => "approval",
    }
}

/// The whole status line of a wait: `<lead>waiting: <what> (<elapsed>)`. `lead` is what stands at the rule's left end
/// before the words: Gleed's eyes and a space, three cells ([`crate::gleed::Eyes::lead`]), or nothing on a terminal too
/// narrow for them, where the words start at the rule's first cell. The elapsed counter is never the part that is cut: a row too
/// narrow for the whole says `waiting: <word> (<elapsed>)`, then `<word> (<elapsed>)`.
///
/// While the machine waits ([`Awaited::Core`]), `waiting` shimmers along the heat scale; while the person decides
/// ([`Awaited::Decision`]), nothing moves. In both the elapsed counter is a live clock and is drawn quiet: the dim ash,
/// not bold, on no surface, so it is never louder than the words it times.
pub(crate) fn wait_line(
    lead: &Line,
    awaited: Awaited<'_>,
    waited_ms: u64,
    now: Mono,
    motion: Motion,
    width: u16,
    palette: Palette,
) -> Line {
    let time = format!("({})", elapsed(waited_ms));
    let forms = [
        format!("waiting: {} ", wait_what(awaited)),
        format!("waiting: {} ", wait_short(awaited)),
        format!("{} ", wait_short(awaited)),
    ];
    let words = forms
        .iter()
        .find(|words| lead.width() + display_width(words) + display_width(&time) <= width)
        .unwrap_or(&forms[0]);
    let mut line = lead.clone();
    match (awaited, words.strip_prefix("waiting: ")) {
        (Awaited::Core(_), Some(rest)) => {
            line.append(&glowing_word(
                "waiting",
                now,
                motion,
                palette,
                Emphasis::Plain,
            ));
            line.push_text(": ", palette.style(Role::Faint));
            line.push_text(rest, palette.style(Role::Text));
        }
        _ => {
            line.push_text(words, palette.style(Role::Text));
        }
    }
    line.push_text(&time, palette.style(Role::Dim));
    line.truncated(width)
}

/// A turn is running and nothing in particular is awaited: `<lead>working (<elapsed>)` while the rule's indicator is
/// the one that moves (`lit`), `<lead><elapsed>` while it is not: a row below or the output's cursor carries the ember,
/// the word goes, and a quiet live clock stays in its column. `lead` is what stands at the rule's left end before the
/// words ([`wait_line`]).
pub(crate) fn working_line(
    lead: &Line,
    since_ms: u64,
    lit: bool,
    now: Mono,
    motion: Motion,
    palette: Palette,
) -> Line {
    let mut line = lead.clone();
    if !lit {
        line.push_text(&elapsed(since_ms), palette.style(Role::Dim));
        return line;
    }
    line.append(&glowing_word(
        "working",
        now,
        motion,
        palette,
        Emphasis::Plain,
    ));
    line.push_text(" ", Style::DEFAULT);
    line.push_text(
        &format!("({})", elapsed(since_ms)),
        palette.style(Role::Dim),
    );
    line
}

/// Font weight for a [`glowing_word`] shimmer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Emphasis {
    /// Regular weight (e.g. `thinking`).
    Plain,
    /// Bold weight (e.g. an active tool name on a live HUD row).
    Bold,
}

/// A word with a molten glow passing along it, letter by letter, once a breath, on the terminal's own background; it
/// rests on the ember under reduced motion.
pub(crate) fn glowing_word(
    word: &str,
    now: Mono,
    motion: Motion,
    palette: Palette,
    emphasis: Emphasis,
) -> Line {
    let mut line = Line::new();
    let letters = word.chars().count();
    let period = u64::try_from(letters).unwrap_or(8) + 6;
    let head = tick_of(now) % period;
    for (i, letter) in word.chars().enumerate() {
        let base = match motion {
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
        let style = match emphasis {
            Emphasis::Plain => base,
            Emphasis::Bold => base.bold(),
        };
        line.push_text(letter.encode_utf8(&mut [0; 4]), style);
    }
    line
}

/// The thinking indicator: `<ember> thinking (<elapsed>) · <the line being thought>`, the thought cut from its start
/// so its newest words show. A live row: it stands on the terminal's own background, with no band, and its clock is the
/// quiet one of every live clock.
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
    line.append(&glowing_word(
        "thinking",
        now,
        motion,
        palette,
        Emphasis::Plain,
    ));
    line.push_text(" ", Style::DEFAULT);
    line.push_text(
        &format!("({})", elapsed(thought_ms)),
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

/// How the status rule's horizontal line (`─`) is illuminated at this instant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuleGlow {
    /// Quiet faint iron across the whole rule.
    Still,
    /// Steady left hearth glow while the person decides on a tool card.
    Held {
        /// Peak heat at cell 0 (`0..=6`).
        peak: u8,
    },
    /// Active turn: breathing left hearth combined with a silky traveling ember wave across the rule.
    Breathing {
        /// Breathing hearth peak at cell 0 (`3..=5`).
        peak: u8,
        /// Current animation tick from [`tick_of`].
        tick: u64,
    },
    /// One-shot horizon sweep (turn cooling afterglow or interactive theme-switch shimmer).
    Wave {
        /// Peak heat of the sweeping crest (`1..=6`).
        peak: u8,
        /// Current step (`1..=span`).
        progress: u16,
        /// Total steps in the sweep.
        span: u16,
    },
}

/// The heat level (`0..=6`) of cell `cell` inside a `fill`-cell status rule.
fn rule_heat(glow: RuleGlow, cell: u16, fill: u16) -> u8 {
    match glow {
        RuleGlow::Still => 0,
        RuleGlow::Held { peak } => peak.saturating_sub(u8::try_from(cell / 2).unwrap_or(u8::MAX)),
        RuleGlow::Breathing { peak, tick } => {
            let hearth = peak.saturating_sub(u8::try_from(cell / 2).unwrap_or(u8::MAX));
            let comet = if fill < 6 {
                0
            } else {
                // Silky traveling luminous spark gliding left-to-right across the rule with a brief breath between sweeps.
                let step = if fill < 24 { 2 } else { 3 };
                let travel = u64::from(fill) + 6;
                let head = tick.wrapping_mul(step) % travel;
                let c = u64::from(cell);
                if c == head {
                    6
                } else if c == head + 1 {
                    4
                } else if c == head + 2 {
                    2
                } else if c < head {
                    match head - c {
                        1 => 5,
                        2 | 3 => 4,
                        4 | 5 => 3,
                        6 | 7 => 2,
                        8..=10 => 1,
                        _ => 0,
                    }
                } else {
                    0
                }
            };
            hearth.max(comet)
        }
        RuleGlow::Wave {
            peak,
            progress,
            span,
        } => {
            if fill == 0 || span == 0 || peak == 0 {
                return 0;
            }
            let head = (u32::from(fill) + 8) * u32::from(progress) / u32::from(span);
            let c = u32::from(cell);
            if c == head {
                peak.saturating_add(1).min(6)
            } else if c < head {
                let drop = u8::try_from((head - c) / 3).unwrap_or(u8::MAX);
                peak.saturating_sub(drop)
            } else if c == head + 1 {
                peak.saturating_sub(2)
            } else {
                0
            }
        }
    }
}

/// A run of the status rule at a heat level: faint at rest.
fn rule_style(level: Option<u8>, palette: Palette) -> Style {
    match level {
        Some(level) if level > 0 => palette.heat(level),
        Some(_) | None => palette.style(Role::Faint),
    }
}

/// The status rule: `<left> ───────── <right> ─`, a faint rule with the state inset at its left and the path at its
/// right. While a turn runs, the rule breathes beside the eyes and sends a soft luminous wave across its span;
/// one-shot sweeps announce turn completion and theme switches. As the row narrows the right piece goes first, then the
/// rule.
pub(crate) fn status_rule(
    left: Option<&Line>,
    right: Option<&Line>,
    glow: RuleGlow,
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
        let level = rule_heat(glow, cell, fill);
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

/// The rule's glow at an instant: the ember's own heat, breathing while the machine works, steady while the person
/// decides.
pub(crate) fn rule_glow(pulse: Pulse, now: Mono, motion: Motion) -> u8 {
    match (pulse, motion) {
        (Pulse::Held, Motion::Full) => HELD_HEAT,
        (Pulse::Breathing, Motion::Full) => breath(tick_of(now), 8, 3, 5),
        (Pulse::Held | Pulse::Breathing, Motion::Reduced) => 3,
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
    use crate::gleed::Eyes;
    use crate::style::{Attrs, Color, Depth, Theme};

    /// The rule's lead on a terminal that draws Gleed: the eyes of `eyes` at the clock's first instant, in full motion,
    /// and the space after them.
    fn lead(eyes: Eyes) -> Line {
        eyes.lead(Mono(0), Motion::Full, palette())
    }

    /// The rule's lead on a terminal too narrow for Gleed: nothing, and the words start at the first cell.
    fn no_lead() -> Line {
        Line::new()
    }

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
        // 2026-12-12: re-pinned. The rule's lead was the ember's glyph and a space, two cells; it is Gleed's eyes and a
        // space, three, so every word after it stands one cell further right. FAIL-first: red against a lead of the
        // eyes alone (`▗▗waiting: engine re-reading 14k tokens (6s)`) and against the old one (`● waiting: …`).
        let wait = wait_line(
            &lead(Eyes::Working),
            Awaited::Core(&engine),
            6_400,
            Mono(0),
            Motion::Full,
            80,
            palette(),
        );
        assert_eq!(
            wait.plain(),
            "▗▗ waiting: engine re-reading 14k tokens (6s)",
            "waiting: <what> (<elapsed>)"
        );
        let wait = wait_line(
            &lead(Eyes::Waiting),
            Awaited::Decision(Shown::Here("shell cargo test")),
            0,
            Mono(0),
            Motion::Full,
            80,
            palette(),
        );
        assert_eq!(
            wait.plain(),
            "▐▐ waiting: approval (shell cargo test) (0s)",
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
    fn a_retry_wait_says_why_which_retry_of_how_many_and_in_how_long() {
        let retry = |why, attempt, after_ms| {
            let kind = WaitKind::Retry {
                attempt,
                of: 5,
                after_ms,
                why,
            };
            wait_line(
                &lead(Eyes::Working),
                Awaited::Core(&kind),
                2_400,
                Mono(0),
                Motion::Full,
                80,
                palette(),
            )
            .plain()
        };
        // 2026-12-12: re-pinned. The rule's lead was the ember's glyph and a space, two cells; it is Gleed's eyes and a
        // space, three, so every word after it stands one cell further right. FAIL-first: red against the old lead
        // (`∙ waiting: rate limited · retry 2 of 5 in 4s (2s)`).
        assert_eq!(
            retry(RetryWhy::RateLimited, 2, 4_000),
            "▗▗ waiting: rate limited · retry 2 of 5 in 4s (2s)",
            "waiting: <why> · retry <n> of <of> in <wait> (<elapsed>)"
        );
        assert_eq!(
            retry(RetryWhy::Unavailable, 1, 1_000),
            "▗▗ waiting: server unavailable · retry 1 of 5 in 1s (2s)"
        );
        assert_eq!(
            retry(RetryWhy::NoAnswer, 5, 16_000),
            "▗▗ waiting: no answer · retry 5 of 5 in 16s (2s)"
        );
        let narrow = |width| {
            let kind = WaitKind::Retry {
                attempt: 2,
                of: 5,
                after_ms: 4_000,
                why: RetryWhy::RateLimited,
            };
            wait_line(
                &lead(Eyes::Working),
                Awaited::Core(&kind),
                2_400,
                Mono(0),
                Motion::Full,
                width,
                palette(),
            )
            .plain()
        };
        assert_eq!(
            narrow(26),
            "▗▗ waiting: retry (2s)",
            "a row too narrow for the whole says the word"
        );
    }

    #[test]
    fn a_wait_shows_to_the_nearest_second_and_only_a_wait_of_none_is_0s() {
        let shown = |after_ms| retry_words(RetryWhy::RateLimited, 1, 5, after_ms);
        for (after_ms, want) in [
            (0, "0s"),
            (1, "1s"),
            (800, "1s"),
            (1_200, "1s"),
            (1_500, "2s"),
            (4_800, "5s"),
            (19_200, "19s"),
            (60_000, "1m00s"),
        ] {
            assert_eq!(
                shown(after_ms),
                format!("rate limited · retry 1 of 5 in {want}"),
                "{after_ms} ms"
            );
        }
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
        let rule = |width| {
            status_rule(Some(&left), Some(&right), RuleGlow::Still, width, palette()).plain()
        };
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
            for glow in [
                RuleGlow::Still,
                RuleGlow::Held { peak: 5 },
                RuleGlow::Breathing { peak: 4, tick: 7 },
                RuleGlow::Wave {
                    peak: 5,
                    progress: 4,
                    span: 8,
                },
            ] {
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
    fn the_horizon_wave_advances_across_ticks_and_sweeps_cleanly() {
        let fill = 50;
        let t0: Vec<u8> = (0..fill)
            .map(|c| rule_heat(RuleGlow::Breathing { peak: 4, tick: 5 }, c, fill))
            .collect();
        let t1: Vec<u8> = (0..fill)
            .map(|c| rule_heat(RuleGlow::Breathing { peak: 4, tick: 8 }, c, fill))
            .collect();
        assert_ne!(t0, t1, "breathing wave moves along the rule across ticks");
        assert_eq!(t0[15], 6, "tick 5 crest sits at cell 15");
        assert_eq!(t1[24], 6, "tick 8 crest advances to cell 24");
        let early = rule_heat(
            RuleGlow::Wave {
                peak: 5,
                progress: 1,
                span: 8,
            },
            40,
            fill,
        );
        let late = rule_heat(
            RuleGlow::Wave {
                peak: 5,
                progress: 6,
                span: 8,
            },
            40,
            fill,
        );
        assert_eq!(early, 0, "wave has not reached far right at step 1");
        assert!(late >= 3, "wave illuminates far right by step 6: {late}");
    }

    #[test]
    fn a_narrow_wait_keeps_its_elapsed_counter() {
        // 2026-12-12: re-pinned. The lead is Gleed's eyes and a space, three cells, where it was the ember's glyph and
        // a space, two: every form fits one column later (`∙ …` became `▗▗ …`). A terminal too narrow for the eyes has
        // no lead, and every form fits three columns sooner than with it. Derived before the run: the whole wait is 38
        // cells of words and 4 of time, the kind in one word 16 and 4, the word alone 7 and 4.
        let engine = WaitKind::Engine {
            reread: Tokens(14_000),
        };
        let with = |width| {
            wait_line(
                &lead(Eyes::Working),
                Awaited::Core(&engine),
                6_400,
                Mono(0),
                Motion::Full,
                width,
                palette(),
            )
            .plain()
        };
        let without = |width| {
            wait_line(
                &no_lead(),
                Awaited::Core(&engine),
                6_400,
                Mono(0),
                Motion::Full,
                width,
                palette(),
            )
            .plain()
        };
        // The eyes and their space are three cells; without them each form is the same text from its fourth cell.
        let whole = "▗▗ waiting: engine re-reading 14k tokens (6s)";
        let short = "▗▗ waiting: engine (6s)";
        let least = "▗▗ engine (6s)";
        let bare = |with_eyes: &str| with_eyes.chars().skip(3).collect::<String>();
        assert_eq!(with(45), whole, "with the eyes: whole when it fits");
        assert_eq!(with(26), short, "with the eyes: then the kind in one word");
        assert_eq!(
            with(14),
            least,
            "with the eyes: then without the word waiting"
        );
        assert_eq!(
            without(42),
            bare(whole),
            "without the eyes: whole three columns sooner"
        );
        assert_eq!(
            without(20),
            bare(short),
            "without the eyes: the kind in one word"
        );
        assert_eq!(
            without(11),
            bare(least),
            "without the eyes: without the word waiting"
        );
        // Each form has its first width with the eyes (3 + 38 + 4, 3 + 16 + 4 and 3 + 7 + 4), and three columns sooner
        // without them.
        for (text, from) in [(whole, 45), (short, 23), (least, 14)] {
            assert_eq!(
                with(from),
                text,
                "with the eyes `{text}` fits from {from} and not before"
            );
            assert_ne!(
                with(from - 1),
                text,
                "one column less does not hold `{text}` with the eyes"
            );
            assert_eq!(
                without(from - 3),
                bare(text),
                "without the eyes `{}` fits from {}",
                bare(text),
                from - 3
            );
            assert_ne!(
                without(from - 4),
                bare(text),
                "one column less does not hold `{}` without the eyes",
                bare(text)
            );
        }
        for width in 0..60 {
            for (what, row) in [
                ("with the eyes", with(width)),
                ("without them", without(width)),
            ] {
                assert!(
                    row.chars().count() <= usize::from(width).max(1) || width == 0,
                    "width {width}, {what}: the row fits: {row:?}"
                );
            }
        }
    }

    /// The eyes' cells and the rule's glow at each of `count` consecutive ticks.
    fn ticks(eyes: Eyes, pulse: Pulse, motion: Motion, count: u64) -> Vec<(&'static str, u8)> {
        (0..count)
            .map(|tick| {
                let now = Mono(tick * TICK_MS);
                (eyes.text(now, motion), rule_glow(pulse, now, motion))
            })
            .collect()
    }

    #[test]
    fn the_glow_and_the_eyes_hold_still_while_the_person_decides_and_move_while_the_machine_waits()
    {
        // 2026-12-12: replaces `the_held_ember_is_one_glyph_at_one_heat_and_the_machine_s_breathes`: the
        // ember that stood at the rule's left end is Gleed's eyes. What it pinned holds: nothing moves on the person's
        // turn, the glow moves on the machine's, and reduced motion is one steady state.
        let held = ticks(Eyes::Waiting, Pulse::Held, Motion::Full, 16);
        assert!(
            held.iter().all(|frame| frame == &held[0]),
            "the person's turn: the same eyes and the same glow on 16 ticks: {held:?}"
        );
        assert_eq!(
            held[0],
            ("▐▐", HELD_HEAT),
            "the eyes narrowed to slits, the glow at the held heat"
        );
        let machine = ticks(Eyes::Working, Pulse::Breathing, Motion::Full, 16);
        assert_eq!(
            machine.iter().map(|(eyes, _)| *eyes).collect::<Vec<_>>(),
            [
                "▗▗", "▗▗", "▗▗", "▗▗", "╺▗", "╺▗", "╺▗", "╺▗", "▗▗", "▗▗", "▗▗", "▗▗", "▗╺", "▗╺",
                "▗╺", "▗╺"
            ],
            "the machine's turn: the eyes wink, one frame every four ticks"
        );
        assert!(
            machine.iter().any(|(_, glow)| *glow != machine[0].1),
            "and the glow moves with the turn: {machine:?}"
        );
        assert_eq!(
            ticks(Eyes::Working, Pulse::Held, Motion::Reduced, 16),
            ticks(Eyes::Working, Pulse::Breathing, Motion::Reduced, 16),
            "reduced motion has one steady state whoever's turn it is"
        );
        assert_eq!(
            ticks(Eyes::Working, Pulse::Breathing, Motion::Reduced, 16)[0],
            ("▗╺", 3),
            "reduced motion holds the wink's last frame, and the glow stands at one heat"
        );
    }

    #[test]
    fn the_done_line_gives_way_in_whole_forms_and_always_fits() {
        let said = |ms, width| {
            done_line(Said::of(ms, Figures::NONE).expect("said"), width, palette())
                .map(|line| line.plain())
        };
        assert_eq!(said(14_000, 72).as_deref(), Some("done in 14s"), "wide");
        assert_eq!(
            said(65_000, 72).as_deref(),
            Some("done in 1m05s"),
            "minutes"
        );
        assert_eq!(
            said(14_000, 16).as_deref(),
            Some("done in 14s"),
            "the long form needs its rule beside it"
        );
        assert_eq!(
            said(14_000, 15).as_deref(),
            Some("14s"),
            "narrower: the time alone"
        );
        assert_eq!(said(14_000, 8).as_deref(), Some("14s"), "still");
        assert_eq!(said(14_000, 7), None, "narrower still: nothing");
        assert_eq!(said(14_000, 0), None, "none at all");
        for width in 0..=100u16 {
            if let Some(line) = done_line(
                Said::of(14_000, Figures::NONE).expect("said"),
                width,
                palette(),
            ) {
                assert!(
                    line.width() < width,
                    "width {width}: a rule cell stays beside the words: {:?}",
                    line.plain()
                );
            }
        }
        assert_eq!(
            done_line(
                Said::of(14_000, Figures::NONE).expect("said"),
                72,
                palette()
            )
            .map(|line| line
                .spans()
                .iter()
                .map(crate::text::Span::style)
                .collect::<Vec<_>>()),
            Some(vec![palette().style(Role::Dim)]),
            "in the ash role"
        );
    }

    #[test]
    fn only_a_turn_of_a_second_or_more_has_a_time_to_say() {
        // 2026-12-12: of a turn that measured no rate (`Figures::NONE`); a quicker turn that measured one is said too,
        // which `a_turn_under_a_second_says_its_line_when_it_measured_a_rate_that_is_no_sample` holds.
        for (took_ms, said) in [
            (0, false),
            (999, false),
            (1_000, true),
            (1_001, true),
            (u64::MAX, true),
        ] {
            assert_eq!(
                Said::of(took_ms, Figures::NONE).is_some(),
                said,
                "{took_ms} ms: `done in 0s` is never made, `done in 1s` is"
            );
        }
        assert_eq!(
            done_line(
                Said::of(1_000, Figures::NONE).expect("a second is said"),
                72,
                palette()
            )
            .map(|line| line.plain()),
            Some("done in 1s".to_owned()),
            "the shortest said time reads as a second"
        );
    }

    /// The span of `line` whose text is `text`.
    fn span_of<'a>(line: &'a Line, text: &str) -> &'a crate::text::Span {
        line.spans()
            .iter()
            .find(|span| span.text() == text)
            .unwrap_or_else(|| panic!("the line has a span `{text}`: {:?}", line.plain()))
    }

    #[test]
    fn every_live_clock_is_the_quiet_dim_ash_never_bold_and_on_no_surface() {
        // 2026-12-13: written with the quieting pass. A live clock (the time of a wait, a working turn, a thought) was
        // bold, hot or warm, on a badge or the code surface: louder than the words it times. It is the style the clocks
        // had before the TUI merge: the dim ash, nothing else. FAIL-first: each of these was `Role::Hot` or `Role::Warn`
        // or `Role::Accent` on a tint, bold.
        let quiet = palette().style(Role::Dim);
        let cases = [
            (
                "a machine wait",
                wait_line(
                    &lead(Eyes::Working),
                    Awaited::Core(&WaitKind::FirstToken),
                    6_400,
                    Mono(0),
                    Motion::Full,
                    72,
                    palette(),
                ),
                "(6s)",
            ),
            (
                "a decision",
                wait_line(
                    &lead(Eyes::Waiting),
                    Awaited::Decision(Shown::OnCard),
                    6_400,
                    Mono(0),
                    Motion::Full,
                    72,
                    palette(),
                ),
                "(6s)",
            ),
            (
                "working, the word shown",
                working_line(&no_lead(), 6_400, true, Mono(0), Motion::Full, palette()),
                "(6s)",
            ),
            (
                "working, another row has the ember",
                working_line(&no_lead(), 6_400, false, Mono(0), Motion::Full, palette()),
                "6s",
            ),
            (
                "thinking",
                thinking_line(
                    "Look at the failing test.",
                    6_400,
                    Mono(0),
                    Motion::Full,
                    72,
                    palette(),
                ),
                "(6s)",
            ),
        ];
        for (what, line, time) in &cases {
            let style = span_of(line, time).style();
            assert_eq!(
                style, quiet,
                "{what}: the clock is the dim ash, as the words it times are not louder than it"
            );
            assert!(
                !style.attrs.contains(Attrs::BOLD),
                "{what}: the clock is not bold"
            );
            assert_eq!(
                style.bg,
                Color::Default,
                "{what}: the clock is on no surface"
            );
        }
        // The words keep their roles: a decision's words are the text tone, and the clock is the only thing that went quiet.
        let decision = &cases[1].1;
        assert_eq!(
            span_of(decision, "waiting: approval ").style(),
            palette().style(Role::Text),
            "the words of a decision keep the text tone"
        );
    }

    #[test]
    fn the_thinking_row_stands_on_the_terminals_own_background_with_no_band() {
        // 2026-12-13: written with the quieting pass. The thinking row was painted on the code surface across the width
        // (`Tint::Code` on every span and a row fill): a band means a selected row or a block of content, and a live
        // row is neither. FAIL-first: every span had the code tint and the row had a fill.
        for (what, thought, width) in [
            ("a short thought", "Look at the test.", 72),
            (
                "a long thought, cut from its start",
                "Look at the failing test first, then the parser, then the empty input case it forgot.",
                40,
            ),
            ("no thought yet", "", 72),
        ] {
            let line = thinking_line(thought, 6_400, Mono(0), Motion::Full, width, palette());
            assert_eq!(
                line.fill(),
                Color::Default,
                "{what}: no row fill past the last span"
            );
            for span in line.spans() {
                assert_eq!(
                    span.style().bg,
                    Color::Default,
                    "{what}: the span `{}` has no tint",
                    span.text()
                );
            }
        }
        // What stays: the ember glyph, the word and the shape of the row.
        let line = thinking_line(
            "Look at the test.",
            6_400,
            Mono(0),
            Motion::Full,
            72,
            palette(),
        );
        assert!(
            line.plain()
                .starts_with("∙ thinking (6s) · Look at the test."),
            "the glyph, the verb, the clock and the thought: {:?}",
            line.plain()
        );
    }
}
