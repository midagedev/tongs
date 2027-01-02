use crate::event::{Mono, RetryWhy, Tokens, WaitKind};
use crate::meter::{format_tokens, push_estimate};
use crate::show::SpeedParts;
use crate::speed::{Figures, wait_words};
use crate::style::{EMBER_HEAT, Palette, Role, Style, breath};
use crate::text::Line;
use crate::width::{display_width, suffix_within};

pub(crate) const TICK_MS: u64 = 80;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Full,
    Reduced,
}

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Pulse {
    Breathing,
    Held,
}

const HELD_HEAT: u8 = 5;

pub(crate) fn tick_of(now: Mono) -> u64 {
    now.0 / TICK_MS
}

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

pub(crate) const COOL_TICKS: u64 = 4;

const DONE_RULE: u16 = 4;

const SAID_MS: u64 = 1_000;

// PIN(2026-12-12): design value: 60 columns; below it a row has no room for a rate beside the time, so the time alone
// is said.
const SPEED_MIN_COLS: u16 = 60;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Said {
    took: u64,
    speed: Figures,
}

impl Said {
    pub(crate) fn masked(self, parts: SpeedParts) -> Said {
        Said {
            speed: self.speed.masked(parts),
            ..self
        }
    }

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

pub(crate) fn done_line(took: Said, width: u16, palette: Palette) -> Option<Line> {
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Awaited<'a> {
    Core(&'a WaitKind),
    Decision(Shown<'a>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Shown<'a> {
    OnCard,
    Here(&'a str),
}

const YOUR_ANSWER: &str = "your answer";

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
        Awaited::Decision(Shown::OnCard) => YOUR_ANSWER.to_owned(),
        Awaited::Decision(Shown::Here(what)) => format!("{YOUR_ANSWER}: {what}"),
    }
}

const fn wait_short(awaited: Awaited<'_>) -> &'static str {
    match awaited {
        Awaited::Core(WaitKind::FirstToken) => "first token",
        Awaited::Core(WaitKind::Engine { .. }) => "engine",
        Awaited::Core(WaitKind::Tool { .. }) => "tool",
        Awaited::Core(WaitKind::Retry { .. }) => "retry",
        Awaited::Core(WaitKind::Summary) => "summary",
        Awaited::Decision(Shown::OnCard | Shown::Here(_)) => YOUR_ANSWER,
    }
}

pub(crate) fn wait_line(
    lead: &Line,
    awaited: Awaited<'_>,
    waited_ms: u64,
    now: Mono,
    motion: Motion,
    width: u16,
    palette: Palette,
) -> Line {
    let (lead_words, time) = match awaited {
        Awaited::Core(_) => ("waiting: ", format!("({})", elapsed(waited_ms))),
        Awaited::Decision(_) => ("waiting for ", elapsed(waited_ms)),
    };
    let forms = [
        format!("{lead_words}{} ", wait_what(awaited)),
        format!("{lead_words}{} ", wait_short(awaited)),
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Emphasis {
    Plain,
    Bold,
}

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

pub(crate) fn thinking_line(
    thought: &str,
    thought_ms: u64,
    estimate: Option<Tokens>,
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
    let estimate_shown = push_estimate(
        &mut line,
        estimate,
        width,
        palette.style(Role::Dim),
        palette,
    );
    let estimate_gave_way = estimate.is_some() && !estimate_shown;
    let room = width.saturating_sub(line.width() + 3);
    let whole = display_width(thought) <= room;
    let shown = if whole {
        thought
    } else {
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
    if !estimate_gave_way && room >= 8 && !shown.is_empty() {
        line.push_text(" · ", palette.style(Role::Faint));
        if !whole {
            line.push_text("…", palette.style(Role::Faint));
        }
        line.push_text(shown, palette.style(Role::Dim).italic());
    }
    line.truncated(width)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RuleGlow {
    Still,
    Held { peak: u8 },
    Breathing { peak: u8, tick: u64 },
    Wave { peak: u8, progress: u16, span: u16 },
}

fn rule_heat(glow: RuleGlow, cell: u16, fill: u16) -> u8 {
    match glow {
        RuleGlow::Still => 0,
        RuleGlow::Held { peak } => peak.saturating_sub(u8::try_from(cell / 2).unwrap_or(u8::MAX)),
        RuleGlow::Breathing { peak, tick } => {
            let hearth = peak.saturating_sub(u8::try_from(cell / 2).unwrap_or(u8::MAX));
            let comet = if fill < 6 {
                0
            } else {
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

fn rule_style(level: Option<u8>, palette: Palette) -> Style {
    match level {
        Some(level) if level > 0 => palette.heat(level),
        Some(_) | None => palette.style(Role::Faint),
    }
}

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

pub(crate) fn right_room(left: Option<&Line>, width: u16) -> u16 {
    let left = left.map_or(0, |left| left.width().min(width));
    let gap = u16::from(left > 0 && left < width);
    width.saturating_sub(left + gap).saturating_sub(4)
}

pub(crate) fn rule_glow(pulse: Pulse, now: Mono, motion: Motion) -> u8 {
    match (pulse, motion) {
        (Pulse::Held, Motion::Full) => HELD_HEAT,
        (Pulse::Breathing, Motion::Full) => breath(tick_of(now), 8, 3, 5),
        (Pulse::Held | Pulse::Breathing, Motion::Reduced) => 3,
    }
}

// WHY: a reason that ends with its internal id, `words (id)`, is a message in words: the row leads with the words, the
// id follows the next step dim, and it is not called a refusal; any other reason is a refusal and keeps `refused:`.
pub(crate) fn refusal_pieces(
    reason: &str,
    next_step: &str,
    palette: Palette,
) -> Vec<(String, crate::style::Style)> {
    let (lead, id) = match words_and_id(reason) {
        Some((words, id)) => (words.to_owned(), Some(id)),
        None => (format!("refused: {reason}"), None),
    };
    let mut pieces = vec![
        (lead, palette.style(Role::Error)),
        ("—".to_owned(), palette.style(Role::Dim)),
        (next_step.to_owned(), palette.style(Role::Text)),
    ];
    if let Some(id) = id {
        pieces.push((format!("({id})"), palette.style(Role::Dim)));
    }
    pieces
}

// WHY: a note is information the person did not ask to be refused anything: its words lead, the next step (when it has
// one) follows, and its id, when it has one, ends the row dim. No `refused:`.
pub(crate) fn note_pieces(
    id: Option<&str>,
    reason: &str,
    next_step: &str,
    palette: Palette,
) -> Vec<(String, crate::style::Style)> {
    let mut pieces = vec![(reason.to_owned(), palette.style(Role::Warn))];
    if !next_step.is_empty() {
        pieces.push(("—".to_owned(), palette.style(Role::Dim)));
        pieces.push((next_step.to_owned(), palette.style(Role::Text)));
    }
    if let Some(id) = id {
        pieces.push((format!("({id})"), palette.style(Role::Dim)));
    }
    pieces
}

fn words_and_id(reason: &str) -> Option<(&str, &str)> {
    let body = reason.strip_suffix(')')?;
    let at = body.rfind(" (")?;
    let (words, id) = (&body[..at], &body[at + 2..]);
    (!words.is_empty() && is_id(id)).then_some((words, id))
}

fn is_id(text: &str) -> bool {
    let mut bytes = text.bytes();
    bytes.next().is_some_and(|first| first.is_ascii_lowercase())
        && bytes.all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gleed::Eyes;
    use crate::meter::estimated_tokens;
    use crate::style::{Attrs, Color, Depth, Theme};

    fn lead(eyes: Eyes) -> Line {
        eyes.lead(Mono(0), Motion::Full, palette())
    }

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
        // RE-PIN(2026-12-12): The rule's lead was the ember's glyph and a space, two cells; it is Gleed's eyes and a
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
            "▐▐ waiting for your answer: shell cargo test 0s",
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

    fn pieces_of(reason: &str, next_step: &str) -> Vec<(String, Style)> {
        refusal_pieces(reason, next_step, palette())
    }

    #[test]
    fn a_message_in_words_ends_with_its_id_dim_and_is_not_called_a_refusal() {
        let p = palette();
        assert_eq!(
            pieces_of(
                "nothing to compact yet: this chat has fewer than two turns (nothing_to_compact)",
                "keep talking, or compact later"
            ),
            vec![
                (
                    "nothing to compact yet: this chat has fewer than two turns".to_owned(),
                    p.style(Role::Error)
                ),
                ("—".to_owned(), p.style(Role::Dim)),
                (
                    "keep talking, or compact later".to_owned(),
                    p.style(Role::Text)
                ),
                ("(nothing_to_compact)".to_owned(), p.style(Role::Dim)),
            ],
            "words, a dash, the next step, then the id dim and last; no `refused:` lead"
        );
    }

    #[test]
    fn a_note_leads_with_its_words_and_ends_with_its_id_and_is_never_called_a_refusal() {
        let p = palette();
        assert_eq!(
            note_pieces(
                Some("empty_answer"),
                "the model answered with no text and no call",
                "say it another way",
                p
            ),
            vec![
                (
                    "the model answered with no text and no call".to_owned(),
                    p.style(Role::Warn)
                ),
                ("—".to_owned(), p.style(Role::Dim)),
                ("say it another way".to_owned(), p.style(Role::Text)),
                ("(empty_answer)".to_owned(), p.style(Role::Dim)),
            ],
            "the words, a dash, the next step, then the id dim and last"
        );
        assert_eq!(
            note_pieces(None, "hooks: 2 in this repository, not trusted", "", p),
            vec![(
                "hooks: 2 in this repository, not trusted".to_owned(),
                p.style(Role::Warn)
            )],
            "an information row with no next step and no id is its words, with no dash and no invented next step"
        );
    }

    #[test]
    fn a_reason_with_no_id_last_is_a_refusal_and_the_old_id_first_shape_is_as_it_was() {
        let text = |reason: &str| {
            pieces_of(reason, "next")
                .iter()
                .map(|(t, _)| t.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(
            text("/new needs no turn running"),
            "refused: /new needs no turn running — next",
            "the UI's own no keeps its lead"
        );
        assert_eq!(
            text("busy: a run is on in session 1"),
            "refused: busy: a run is on in session 1 — next",
            "a reason that still leads with an id and ends with none is the old shape"
        );
        assert_eq!(
            text("zai: connection refused (connect_failed)"),
            "zai: connection refused — next (connect_failed)",
            "a word and a colon at the head is not an id: the id is the one at the end"
        );
        assert_eq!(
            text("a tool of the server (Mcp Echo)"),
            "refused: a tool of the server (Mcp Echo) — next",
            "a trailing parenthesis that is not a snake-case id is words"
        );
        assert_eq!(
            text("(oops_id)"),
            "refused: (oops_id) — next",
            "an id with no words before it is not a message in words"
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
        // RE-PIN(2026-12-12): The rule's lead was the ember's glyph and a space, two cells; it is Gleed's eyes and a
        // space, three, so every word after it stands one cell further right. FAIL-first: red against the old lead (`∙
        // waiting: rate limited · retry 2 of 5 in 4s (2s)`).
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
            thinking_line(
                thought,
                3_000,
                None,
                Mono(0),
                Motion::Reduced,
                width,
                palette(),
            )
            .plain()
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
            for estimate in [None, estimated_tokens(thought.len())] {
                let line = thinking_line(
                    thought,
                    3_000,
                    estimate,
                    Mono(0),
                    Motion::Full,
                    width,
                    palette(),
                );
                assert!(line.width() <= width, "width {width}: {:?}", line.plain());
            }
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
        // RE-PIN(2026-12-12): The lead is Gleed's eyes and a space, three cells, where it was the ember's glyph and a
        // space, two: every form fits one column later (`∙ …` became `▗▗ …`). A terminal too narrow for the eyes has no
        // lead, and every form fits three columns sooner than with it. Derived before the run: the whole wait is 38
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

    fn span_of<'a>(line: &'a Line, text: &str) -> &'a crate::text::Span {
        line.spans()
            .iter()
            .find(|span| span.text() == text)
            .unwrap_or_else(|| panic!("the line has a span `{text}`: {:?}", line.plain()))
    }

    #[test]
    fn every_live_clock_is_the_quiet_dim_ash_never_bold_and_on_no_surface() {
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
                "6s",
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
                    None,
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
        let decision = &cases[1].1;
        assert_eq!(
            span_of(decision, "waiting for your answer ").style(),
            palette().style(Role::Text),
            "the words of a decision keep the text tone"
        );
    }

    #[test]
    fn the_thinking_row_stands_on_the_terminals_own_background_with_no_band() {
        for (what, thought, width) in [
            ("a short thought", "Look at the test.", 72),
            (
                "a long thought, cut from its start",
                "Look at the failing test first, then the parser, then the empty input case it forgot.",
                40,
            ),
            ("no thought yet", "", 72),
        ] {
            let line = thinking_line(
                thought,
                6_400,
                estimated_tokens(thought.len()),
                Mono(0),
                Motion::Full,
                width,
                palette(),
            );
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
        let line = thinking_line(
            "Look at the test.",
            6_400,
            estimated_tokens("Look at the test.".len()),
            Mono(0),
            Motion::Full,
            72,
            palette(),
        );
        assert!(
            line.plain()
                .starts_with("∙ thinking (6s) · ~5 tokens · Look at the test."),
            "the glyph, the verb, the clock, the estimate and the thought: {:?}",
            line.plain()
        );
    }
}
