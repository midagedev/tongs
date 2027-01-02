use crate::event::{Tokens, UiVerdict};
use crate::style::{EMBER_HEAT, Palette, Role, Style};
use crate::text::Line;
use crate::width::display_width;

// PIN(2026-12-14): design value [d]: one token to 4 bytes of text, the ratio the fake server and the sizes of the notes
// count by (design §15.1). It varies with the tokenizer and the language, so every figure made from it wears a `~`.
const BYTES_PER_TOKEN: u64 = 4;

pub(crate) fn estimated_tokens(text_bytes: usize) -> Option<Tokens> {
    let text_bytes = u64::try_from(text_bytes).unwrap_or(u64::MAX);
    (text_bytes > 0).then(|| Tokens(text_bytes.div_ceil(BYTES_PER_TOKEN)))
}

pub(crate) fn estimate_words(estimate: Tokens) -> String {
    let noun = if estimate.0 == 1 { "token" } else { "tokens" };
    format!("~{} {noun}", format_tokens(estimate))
}

pub(crate) fn push_estimate(
    line: &mut Line,
    estimate: Option<Tokens>,
    end: u16,
    words_style: Style,
    palette: Palette,
) -> bool {
    let Some(estimate) = estimate else {
        return false;
    };
    let words = estimate_words(estimate);
    let needs = display_width(" · ").saturating_add(display_width(&words));
    if needs > end.saturating_sub(line.width()) {
        return false;
    }
    line.push_text(" · ", palette.style(Role::Faint));
    line.push_text(&words, words_style);
    true
}

pub(crate) fn at_most(tokens: Tokens) -> String {
    format!("up to {}", format_tokens(tokens))
}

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

pub(crate) fn percent_warm(reused: u64, reread: u64) -> u8 {
    let total = reused.saturating_add(reread);
    if total == 0 {
        return 0;
    }
    let floor = reused.saturating_mul(100) / total;
    let pct = if reused > 0 { floor.max(1) } else { floor };
    u8::try_from(pct).unwrap_or(100)
}

fn cause(verdict: Option<&UiVerdict>) -> Option<String> {
    match verdict? {
        UiVerdict::Met => None,
        UiVerdict::Missed => Some("below floor".to_owned()),
        UiVerdict::Displaced { why } => Some(why.clone()),
        UiVerdict::Unknown => Some("shared engine".to_owned()),
    }
}

const STRONG_PERCENT: u8 = 90;

struct Meter<'a> {
    reused: Tokens,
    reread: Tokens,
    verdict: Option<&'a UiVerdict>,
    requests: u32,
    palette: Palette,
}

impl Meter<'_> {
    fn met(&self) -> bool {
        matches!(self.verdict, Some(UiVerdict::Met))
    }

    fn missed(&self) -> bool {
        self.verdict
            .is_some_and(|verdict| *verdict != UiVerdict::Met)
    }

    fn reread_role(&self) -> Role {
        if self.reread.0 > 0 && self.missed() {
            Role::Cold
        } else {
            Role::Text
        }
    }

    fn percent(&self) -> u8 {
        percent_warm(self.reused.0, self.reread.0)
    }

    fn bar(&self, line: &mut Line, cells: u16) {
        let palette = self.palette;
        let filled = filled_cells(self.reused.0, self.reread.0, cells);
        for cell in 0..cells {
            if cell < filled {
                line.push_text("█", palette.heat(EMBER_HEAT));
            } else {
                line.push_text("░", palette.style(Role::Cold));
            }
        }
    }

    fn headline(&self, line: &mut Line) {
        let palette = self.palette;
        let strong = self.met() && self.percent() >= STRONG_PERCENT;
        let number = if strong {
            palette.style(Role::Hot)
        } else {
            palette.style(Role::Text).bold()
        };
        line.push_text(&format!("{}%", self.percent()), number);
        let word = if strong { Role::Accent } else { Role::Dim };
        line.push_text(" cached", palette.style(word));
    }

    fn counts(&self, line: &mut Line) {
        let palette = self.palette;
        line.push_text(&format_tokens(self.reused), palette.style(Role::Text));
        line.push_text(" reused", palette.style(Role::Dim));
        line.push_text(" · ", palette.style(Role::Faint));
        line.push_text(
            &format_tokens(self.reread),
            palette.style(self.reread_role()),
        );
        line.push_text(" reloaded", palette.style(Role::Dim));
    }

    fn cause(&self, line: &mut Line) {
        if let Some(text) = cause(self.verdict) {
            line.push_text(" — ", self.palette.style(Role::Faint));
            line.push_text(&text, self.palette.style(Role::Cold));
        }
    }

    fn row_head(&self, cells: u16) -> Line {
        let mut line = Line::new();
        if cells > 0 {
            self.bar(&mut line, cells);
            line.push_text("  ", Style::DEFAULT);
        }
        self.headline(&mut line);
        line
    }

    fn rows(&self, width: u16) -> Vec<Line> {
        let palette = self.palette;
        let mut tail = Line::new();
        self.counts(&mut tail);
        let mut tail_cause = tail.clone();
        self.cause(&mut tail_cause);
        let tail_all = (self.requests > 1).then(|| {
            let mut all = tail_cause.clone();
            all.push_text(" · ", palette.style(Role::Faint));
            all.push_text(
                &format!("request {0} of {0}", self.requests),
                palette.style(Role::Dim),
            );
            all
        });
        let mut short_tail = Line::styled(
            &format_tokens(self.reread),
            palette.style(self.reread_role()),
        );
        short_tail.push_text(" reloaded", palette.style(Role::Dim));
        let head = self.row_head(bar_cells(width));
        if head.width() <= width {
            for whole in tail_all.iter().chain(std::iter::once(&tail_cause)) {
                let mut one = head.clone();
                one.push_text(" · ", palette.style(Role::Faint));
                one.append(whole);
                if one.width() <= width {
                    return vec![one];
                }
            }
            if let Some(second) = tail_all
                .iter()
                .chain([&tail_cause, &tail, &short_tail])
                .find(|second| second.width() <= width)
            {
                return vec![head, second.clone()];
            }
        }
        let mut short = Line::new();
        self.headline(&mut short);
        short.push_text(" · ", palette.style(Role::Faint));
        short.push_text(
            &format_tokens(self.reread),
            palette.style(self.reread_role()),
        );
        short.push_text(" reloaded", palette.style(Role::Dim));
        let last = Line::styled(
            &format_tokens(self.reread),
            palette.style(self.reread_role()),
        );
        [short, last.clone()]
            .into_iter()
            .find(|line| line.width() <= width)
            .map_or_else(|| vec![last.truncated(width)], |line| vec![line])
    }
}

fn bar_cells(width: u16) -> u16 {
    if width >= 64 {
        20
    } else if width >= 34 {
        12
    } else {
        6
    }
}

pub(crate) fn meter_rows(
    reused: Tokens,
    reread: Tokens,
    verdict: Option<&UiVerdict>,
    requests: u32,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    Meter {
        reused,
        reread,
        verdict,
        requests,
        palette,
    }
    .rows(width)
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

    fn rows(reused: u64, reread: u64, verdict: &UiVerdict, width: u16) -> Vec<String> {
        meter_rows(
            Tokens(reused),
            Tokens(reread),
            Some(verdict),
            1,
            width,
            palette(),
        )
        .iter()
        .map(Line::plain)
        .collect()
    }

    #[test]
    fn the_percentage_is_never_a_lie() {
        assert_eq!(percent_warm(0, 0), 0, "no counts, nothing warm");
        assert_eq!(percent_warm(997, 3), 99, "something re-read is never 100");
        assert_eq!(percent_warm(1, 999_999), 1, "something reused is never 0");
        assert_eq!(percent_warm(10, 0), 100, "all reused is 100");
        assert_eq!(percent_warm(8_800, 5_400), 61, "rounded down");
    }

    #[test]
    fn the_good_and_the_bad_turn_read_at_a_glance() {
        assert_eq!(
            rows(41_200, 312, &UiVerdict::Met, 100),
            ["███████████████████░  99% cached · 41k reused · 312 reloaded"],
            "a turn that kept its prefix: a full-looking bar and the share warm"
        );
        let switch = UiVerdict::Displaced {
            why: "branch switch".to_owned(),
        };
        assert_eq!(
            rows(8_800, 5_400, &switch, 100),
            ["████████████░░░░░░░░  61% cached · 8.8k reused · 5.4k reloaded — branch switch"],
            "a turn that re-read says how much and why"
        );
    }

    #[test]
    fn the_meter_shrinks_in_whole_pieces_and_keeps_the_cause() {
        let switch = UiVerdict::Displaced {
            why: "branch switch".to_owned(),
        };
        assert_eq!(
            rows(8_800, 5_400, &switch, 60),
            [
                "███████░░░░░  61% cached",
                "8.8k reused · 5.4k reloaded — branch switch"
            ],
            "a narrow row has a shorter bar and puts the counts and the cause on a second row"
        );
        assert_eq!(
            rows(8_800, 5_400, &switch, 30),
            ["████░░  61% cached", "8.8k reused · 5.4k reloaded"],
            "then the cause goes and the bar is shortest"
        );
        assert_eq!(
            rows(8_800, 5_400, &switch, 22),
            ["████░░  61% cached", "5.4k reloaded"],
            "then the second row keeps what was re-read"
        );
        assert_eq!(
            rows(8_800, 5_400, &switch, 6),
            ["5.4k"],
            "then only what was re-read"
        );
        assert_eq!(
            meter_rows(Tokens(1), Tokens(1), Some(&switch), 1, 70, palette())
                .first()
                .map(|line| line
                    .plain()
                    .chars()
                    .filter(|c| matches!(c, '█' | '░'))
                    .count()),
            meter_rows(
                Tokens(9_000),
                Tokens(1),
                Some(&UiVerdict::Met),
                1,
                70,
                palette()
            )
            .first()
            .map(|line| line
                .plain()
                .chars()
                .filter(|c| matches!(c, '█' | '░'))
                .count()),
            "two meters at one width have one bar length, whatever their text"
        );
    }

    #[test]
    fn every_width_fits_and_never_cuts_a_number() {
        let verdicts = [
            Some(UiVerdict::Met),
            Some(UiVerdict::Missed),
            Some(UiVerdict::Displaced {
                why: "compaction".to_owned(),
            }),
            None,
        ];
        for (verdict, requests) in verdicts.iter().zip([1, 3, 1, 12]) {
            for (reused, reread) in [
                (0u64, 0u64),
                (8_800, 1_200),
                (123_456, 0),
                (0, 999_999),
                (1, 1),
            ] {
                for width in 0..=120u16 {
                    let lines = meter_rows(
                        Tokens(reused),
                        Tokens(reread),
                        verdict.as_ref(),
                        requests,
                        width,
                        palette(),
                    );
                    for line in &lines {
                        assert!(
                            line.width() <= width,
                            "width {width}: the meter is {} wide: {:?}",
                            line.width(),
                            line.plain()
                        );
                    }
                    let text: String = lines.iter().map(Line::plain).collect();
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

    #[test]
    fn without_a_verdict_the_counts_stand_alone_and_requests_are_counted() {
        let plain = |verdict: Option<&UiVerdict>, requests, width| {
            meter_rows(
                Tokens(30_000),
                Tokens(14_000),
                verdict,
                requests,
                width,
                palette(),
            )
            .iter()
            .map(Line::plain)
            .collect::<Vec<_>>()
        };
        assert_eq!(
            plain(None, 1, 100),
            ["██████████████░░░░░░  68% cached · 30k reused · 14k reloaded"],
            "no floor to compare with: no verdict word, no dash"
        );
        assert_eq!(
            plain(None, 3, 100),
            ["██████████████░░░░░░  68% cached · 30k reused · 14k reloaded · request 3 of 3"],
            "a turn of three requests says the counts are the last one's"
        );
        let neutral = meter_rows(Tokens(30_000), Tokens(14_000), None, 1, 100, palette());
        let reread = neutral
            .first()
            .and_then(|line| line.spans().iter().find(|span| span.text() == "14k"))
            .map(crate::text::Span::style);
        assert_eq!(
            reread,
            Some(palette().style(Role::Text)),
            "no verdict is no miss: the re-read count is not cold"
        );
        assert_eq!(
            plain(None, 3, 70),
            ["██████████████░░░░░░  68% cached · 30k reused · 14k reloaded"],
            "and drops that first"
        );
    }
}
