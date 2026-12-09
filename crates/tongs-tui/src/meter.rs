//! The reuse meter on each turn's footer: how much of the prompt the engine kept warm and how much it read again.
//!
//! `████████████████████  99% warm · 41k reused · 312 re-read` after a turn that kept its prefix, and
//! `████████████░░░░░░░░  62% warm · 8.8k reused · 5.4k re-read — branch switch` after one that did not, with the
//! cause named. The numbers are the engine's, the bar and the percentage are integer arithmetic (never full or 100 %
//! while something was re-read, never empty while something was reused), and the line shrinks in whole pieces as the
//! terminal narrows: it never cuts a number. Too narrow for one row, the counts and the cause take a second row.
//!
//! With motion the meter fills before it settles into the scrollback: the bar grows with a white-hot edge, the
//! percentage counts up, and a turn that kept nearly everything glows once. Every frame has the final line's length;
//! the last frame is the final line.

use crate::event::{Tokens, UiVerdict};
use crate::style::{EMBER_HEAT, Palette, Role, Style};
use crate::text::Line;

/// A re-read price as people read it: `up to 14k`. A price is an upper bound (see [`crate::Price`]), and says so.
pub(crate) fn at_most(tokens: Tokens) -> String {
    format!("up to {}", format_tokens(tokens))
}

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

/// The share reused, in whole percent, rounded down: never 100 while something was re-read, never 0 while something
/// was reused.
pub(crate) fn percent_warm(reused: u64, reread: u64) -> u8 {
    let total = reused.saturating_add(reread);
    if total == 0 {
        return 0;
    }
    let floor = reused.saturating_mul(100) / total;
    let pct = if reused > 0 { floor.max(1) } else { floor };
    u8::try_from(pct).unwrap_or(100)
}

/// The cause the meter names after a dash, when there is a verdict and it is not "met". Without a verdict (no floor
/// to compare with) the meter names none.
fn cause(verdict: Option<&UiVerdict>) -> Option<String> {
    match verdict? {
        UiVerdict::Met => None,
        UiVerdict::Missed => Some("below floor".to_owned()),
        UiVerdict::Displaced { why } => Some(why.clone()),
        UiVerdict::Unknown => Some("shared engine".to_owned()),
    }
}

/// The frames of the fill: the bar grows over these ticks, then holds and settles.
pub(crate) const FILL_TICKS: u64 = 8;
/// Ticks from the start of the fill to the meter's commit.
pub(crate) const SETTLE_TICKS: u64 = FILL_TICKS + 4;
/// A turn that kept at least this share glows once when its bar is full.
const GLOW_PERCENT: u8 = 90;

/// One frame of the meter: how far the fill has come (`None`: settled, the final line).
#[derive(Clone, Copy, Debug)]
struct Fill {
    /// Cells of the bar filled so far.
    cells: u16,
    /// The percentage shown so far.
    percent: u8,
    /// The heat of the filled cells behind the edge.
    body: u8,
    /// Whether the last filled cell is the white-hot edge.
    edge: bool,
}

/// The meter's pieces for one turn, ready to be laid out at a width.
struct Meter<'a> {
    reused: Tokens,
    reread: Tokens,
    verdict: Option<&'a UiVerdict>,
    /// How many requests the turn made; the counts are the last one's.
    requests: u32,
    palette: Palette,
}

impl Meter<'_> {
    fn met(&self) -> bool {
        matches!(self.verdict, Some(UiVerdict::Met))
    }

    /// A verdict that is not "met". Without a verdict nothing is a miss: the counts stand in neutral colours.
    fn missed(&self) -> bool {
        self.verdict
            .is_some_and(|verdict| *verdict != UiVerdict::Met)
    }

    /// The re-read count's role: cold only when it is a miss's cost.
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

    fn fill_at(&self, cells: u16, tick: Option<u64>) -> Fill {
        let filled = filled_cells(self.reused.0, self.reread.0, cells);
        let percent = self.percent();
        let Some(tick) = tick else {
            return Fill {
                cells: filled,
                percent,
                body: EMBER_HEAT,
                edge: false,
            };
        };
        if tick < FILL_TICKS {
            let step = tick + 1;
            let shown = u64::from(filled) * step;
            let shown = u16::try_from(shown.div_ceil(FILL_TICKS)).unwrap_or(filled);
            let pct = u64::from(percent) * step / FILL_TICKS;
            return Fill {
                cells: shown,
                percent: u8::try_from(pct).unwrap_or(percent),
                body: EMBER_HEAT,
                edge: shown > 0,
            };
        }
        let glow = self.met() && percent >= GLOW_PERCENT && tick < FILL_TICKS + 2;
        Fill {
            cells: filled,
            percent,
            body: if glow { EMBER_HEAT + 1 } else { EMBER_HEAT },
            edge: false,
        }
    }

    fn bar(&self, line: &mut Line, cells: u16, fill: Fill) {
        let palette = self.palette;
        for cell in 0..cells {
            if cell < fill.cells {
                let level = if fill.edge && cell + 1 == fill.cells {
                    6
                } else if fill.edge && cell + 2 == fill.cells {
                    5
                } else {
                    fill.body
                };
                line.push_text("█", palette.heat(level));
            } else {
                line.push_text("░", palette.style(Role::Cold));
            }
        }
    }

    /// `62% warm`, the headline: hot when nearly everything was kept.
    fn headline(&self, line: &mut Line, fill: Fill) {
        let palette = self.palette;
        let strong = self.met() && self.percent() >= GLOW_PERCENT;
        let number = if strong {
            palette.style(Role::Hot)
        } else {
            palette.style(Role::Text).bold()
        };
        let digits = self.percent().to_string().len();
        line.push_text(&format!("{:>digits$}%", fill.percent), number);
        let word = if strong { Role::Accent } else { Role::Dim };
        line.push_text(" warm", palette.style(word));
    }

    /// `8.8k reused · 5.4k re-read`.
    fn counts(&self, line: &mut Line) {
        let palette = self.palette;
        line.push_text(&format_tokens(self.reused), palette.style(Role::Text));
        line.push_text(" reused", palette.style(Role::Dim));
        line.push_text(" · ", palette.style(Role::Faint));
        line.push_text(
            &format_tokens(self.reread),
            palette.style(self.reread_role()),
        );
        line.push_text(" re-read", palette.style(Role::Dim));
    }

    /// ` — branch switch`.
    fn cause(&self, line: &mut Line) {
        if let Some(text) = cause(self.verdict) {
            line.push_text(" — ", self.palette.style(Role::Faint));
            line.push_text(&text, self.palette.style(Role::Cold));
        }
    }

    fn row_head(&self, cells: u16, tick: Option<u64>) -> Line {
        let mut line = Line::new();
        if cells > 0 {
            self.bar(&mut line, cells, self.fill_at(cells, tick));
            line.push_text("  ", Style::DEFAULT);
        }
        self.headline(&mut line, self.fill_at(cells, tick));
        line
    }

    /// The meter's rows at `width`, at a tick of the fill or settled.
    fn rows(&self, width: u16, tick: Option<u64>) -> Vec<Line> {
        let palette = self.palette;
        let mut tail = Line::new();
        self.counts(&mut tail);
        let mut tail_cause = tail.clone();
        self.cause(&mut tail_cause);
        // A turn of several requests says so last, and loses it first.
        let tail_all = (self.requests > 1).then(|| {
            let mut all = tail_cause.clone();
            all.push_text(" · ", palette.style(Role::Faint));
            all.push_text(
                &format!("last of {} requests", self.requests),
                palette.style(Role::Dim),
            );
            all
        });
        let mut short_tail = Line::styled(
            &format_tokens(self.reread),
            palette.style(self.reread_role()),
        );
        short_tail.push_text(" re-read", palette.style(Role::Dim));
        // The bar's length is the width's alone, so meters one above another line up.
        let head = self.row_head(bar_cells(width), tick);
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
        let fill = self.fill_at(0, tick);
        let mut short = Line::new();
        self.headline(&mut short, fill);
        short.push_text(" · ", palette.style(Role::Faint));
        short.push_text(
            &format_tokens(self.reread),
            palette.style(self.reread_role()),
        );
        short.push_text(" re-read", palette.style(Role::Dim));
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

/// The bar's cells at a width: long on a wide terminal, short on a phone-sized one.
fn bar_cells(width: u16) -> u16 {
    if width >= 64 {
        20
    } else if width >= 34 {
        12
    } else {
        6
    }
}

/// The settled meter for a turn at `width` columns: one row, or two when the counts do not fit beside the bar.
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
    .rows(width, None)
}

/// The meter `tick` ticks into its fill; from [`SETTLE_TICKS`] on it is [`meter_rows`].
pub(crate) fn meter_frame(
    reused: Tokens,
    reread: Tokens,
    verdict: Option<&UiVerdict>,
    requests: u32,
    tick: u64,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let meter = Meter {
        reused,
        reread,
        verdict,
        requests,
        palette,
    };
    meter.rows(width, (tick < SETTLE_TICKS).then_some(tick))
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
            ["███████████████████░  99% warm · 41k reused · 312 re-read"],
            "a turn that kept its prefix: a full-looking bar and the share warm"
        );
        let switch = UiVerdict::Displaced {
            why: "branch switch".to_owned(),
        };
        assert_eq!(
            rows(8_800, 5_400, &switch, 100),
            ["████████████░░░░░░░░  61% warm · 8.8k reused · 5.4k re-read — branch switch"],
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
                "███████░░░░░  61% warm",
                "8.8k reused · 5.4k re-read — branch switch"
            ],
            "a narrow row has a shorter bar and puts the counts and the cause on a second row"
        );
        assert_eq!(
            rows(8_800, 5_400, &switch, 30),
            ["████░░  61% warm", "8.8k reused · 5.4k re-read"],
            "then the cause goes and the bar is shortest"
        );
        assert_eq!(
            rows(8_800, 5_400, &switch, 22),
            ["████░░  61% warm", "5.4k re-read"],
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
    fn the_fill_grows_to_the_settled_meter() {
        let plain = |lines: Vec<Line>| lines.iter().map(Line::plain).collect::<Vec<_>>();
        let at = |tick| {
            meter_frame(
                Tokens(41_200),
                Tokens(312),
                Some(&UiVerdict::Met),
                1,
                tick,
                100,
                palette(),
            )
        };
        let settled = meter_rows(
            Tokens(41_200),
            Tokens(312),
            Some(&UiVerdict::Met),
            1,
            100,
            palette(),
        );
        assert_eq!(
            at(SETTLE_TICKS),
            settled,
            "the last frame is the settled meter, styles and all"
        );
        assert_eq!(
            plain(at(0)),
            ["███░░░░░░░░░░░░░░░░░  12% warm · 41k reused · 312 re-read"],
            "the first frame has a sliver of bar and a small number"
        );
        assert_eq!(
            plain(at(FILL_TICKS)),
            plain(settled.clone()),
            "the fill ends on the settled text"
        );
        for tick in 0..SETTLE_TICKS {
            assert_eq!(
                at(tick).iter().map(Line::width).collect::<Vec<_>>(),
                settled.iter().map(Line::width).collect::<Vec<_>>(),
                "tick {tick}: every frame has the settled meter's shape, so nothing jumps"
            );
        }
        let edge = at(3);
        let hot = palette().heat(6);
        assert!(
            edge.first()
                .is_some_and(|line| line.spans().iter().any(|span| span.style() == hot)),
            "the growing edge is white-hot"
        );
        let glow = at(FILL_TICKS);
        assert!(
            glow.first()
                .is_some_and(|line| line.spans().first().map(crate::text::Span::style)
                    == Some(palette().heat(EMBER_HEAT + 1))),
            "a turn that kept nearly everything glows once when full"
        );
        let honest = meter_frame(
            Tokens(8_800),
            Tokens(5_400),
            Some(&UiVerdict::Missed),
            1,
            FILL_TICKS,
            100,
            palette(),
        );
        assert!(
            honest
                .first()
                .is_some_and(|line| line.spans().first().map(crate::text::Span::style)
                    == Some(palette().heat(EMBER_HEAT))),
            "a turn that re-read does not glow"
        );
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
            ["██████████████░░░░░░  68% warm · 30k reused · 14k re-read"],
            "no floor to compare with: no verdict word, no dash"
        );
        assert_eq!(
            plain(None, 3, 100),
            ["██████████████░░░░░░  68% warm · 30k reused · 14k re-read · last of 3 requests"],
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
            ["██████████████░░░░░░  68% warm · 30k reused · 14k re-read"],
            "and drops that first"
        );
    }
}
