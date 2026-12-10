//! The session list: saved sessions as resume cards on the alternate screen, each saying where it was, how big it is
//! and what resuming it costs.
//!
//! ```text
//! tongs · sessions                                         ↑↓ move  ⏎ resume  esc close
//!
//! ▸ fix the parser on empty input                                     12 turns · 41k
//!   ~/src/parser · qwen3.8-27b · 2 min ago                ● warm · resumes at once
//!
//!   port the lexer to nom                                              7 turns · 18k
//!   ~/src/parser · qwen3.8-27b · yesterday            ○ cold · re-reads up to 18k ≈ 8 s
//! ```

use crate::buffer::Buffer;
use crate::event::{SessionCard, SessionId, Tokens};
use crate::meter::{at_most, format_tokens};
use crate::style::{Palette, Role, Style};
use crate::text::{Line, first_fitting};
use crate::width::clean;

/// Rows a card takes: its title, its facts, a blank.
const CARD_ROWS: u16 = 3;

/// The listed sessions and the selection.
#[derive(Debug, Default)]
pub(crate) struct SessionsModel {
    sessions: Vec<SessionCard>,
    selected: usize,
}

/// `just now`, `4 min ago`, `3 h ago`, `yesterday`, `5 days ago`.
pub(crate) fn age(secs: u64) -> String {
    const MINUTE: u64 = 60;
    const HOUR: u64 = 60 * MINUTE;
    const DAY: u64 = 24 * HOUR;
    if secs < MINUTE {
        "just now".to_owned()
    } else if secs < HOUR {
        format!("{} min ago", secs / MINUTE)
    } else if secs < DAY {
        format!("{} h ago", secs / HOUR)
    } else if secs < 2 * DAY {
        "yesterday".to_owned()
    } else {
        format!("{} days ago", secs / DAY)
    }
}

/// Puts `right` at the right edge of a row that has `left`, when both fit with two cells between.
pub(crate) fn put_pair(buf: &mut Buffer, y: u16, left: &Line, right: Option<&Line>) {
    let width = buf.width();
    let right = right.filter(|right| left.width() + right.width() + 2 <= width);
    buf.put_line(0, y, &left.truncated(width), width);
    if let Some(right) = right {
        buf.put_line(width - right.width(), y, right, width);
    }
}

/// The key hints: keys in text, what they do in ash.
pub(crate) fn hints(pairs: &[(&str, &str)], palette: Palette) -> Line {
    let mut line = Line::new();
    for (i, (key, does)) in pairs.iter().enumerate() {
        if i > 0 {
            line.push_text("  ", Style::DEFAULT);
        }
        line.push_text(key, palette.style(Role::Text));
        line.push_text(" ", Style::DEFAULT);
        line.push_text(does, palette.style(Role::Dim));
    }
    line
}

/// An overlay's title: the wordmark, then what the overlay is.
pub(crate) fn overlay_title(what: &str, palette: Palette) -> Line {
    let mut line = Line::styled("tongs", palette.style(Role::Accent).bold());
    line.push_text(" · ", palette.style(Role::Faint));
    line.push_text(what, palette.style(Role::Text).bold());
    line
}

impl SessionsModel {
    pub(crate) fn new(sessions: Vec<SessionCard>) -> SessionsModel {
        SessionsModel {
            sessions,
            selected: 0,
        }
    }

    pub(crate) fn selected_id(&self) -> Option<SessionId> {
        self.sessions.get(self.selected).map(|card| card.id)
    }

    pub(crate) fn move_selection(&mut self, down: bool) {
        let last = self.sessions.len().saturating_sub(1);
        self.selected = if down {
            (self.selected + 1).min(last)
        } else {
            self.selected.saturating_sub(1)
        };
    }

    fn price(card: &SessionCard, palette: Palette) -> Line {
        let Some(reread) = card.price.reread else {
            let mut line = Line::styled("? ", palette.style(Role::Dim));
            line.push_text("price unknown", palette.style(Role::Dim));
            return line;
        };
        if reread.0 == 0 {
            let mut line = Line::styled("● ", palette.style(Role::Accent));
            line.push_text("warm", palette.style(Role::Accent).bold());
            line.push_text(" · resumes at once", palette.style(Role::Dim));
            line
        } else {
            let secs = card
                .price
                .seconds
                .map_or(String::new(), |s| format!(" ≈ {s} s"));
            let mut line = Line::styled("○ ", palette.style(Role::Cold));
            line.push_text("cold", palette.style(Role::Cold).bold());
            line.push_text(
                &format!(" · re-reads {}{secs}", at_most(reread)),
                palette.style(Role::Cold),
            );
            line
        }
    }

    fn draw_card(&self, buf: &mut Buffer, y: u16, index: usize, palette: Palette) {
        let Some(card) = self.sessions.get(index) else {
            return;
        };
        let selected = index == self.selected;
        let mut title = if selected {
            Line::styled("▸ ", palette.style(Role::Hot))
        } else {
            Line::styled("  ", Style::DEFAULT)
        };
        let title_style = if selected {
            palette.style(Role::Text).bold()
        } else {
            palette.style(Role::Text)
        };
        title.push_text(&clean(&card.title), title_style);
        let mut size = Line::styled(
            &format!(
                "{} {}",
                card.turns,
                if card.turns == 1 { "turn" } else { "turns" }
            ),
            palette.style(Role::Dim),
        );
        size.push_text(" · ", palette.style(Role::Faint));
        size.push_text(
            &card.tokens.map_or_else(|| "?".to_owned(), format_tokens),
            palette.style(Role::Text),
        );
        put_pair(buf, y, &title, Some(&size));
        let mut facts = Line::styled("  ", Style::DEFAULT);
        let dim = palette.style(Role::Dim);
        for (i, part) in [clean(&card.folder), clean(&card.model), age(card.age_secs)]
            .iter()
            .filter(|part| !part.is_empty())
            .enumerate()
        {
            if i > 0 {
                facts.push_text(" · ", palette.style(Role::Faint));
            }
            facts.push_text(part, dim);
        }
        let price = Self::price(card, palette);
        if facts.width() + price.width() + 2 <= buf.width() {
            put_pair(buf, y + 1, &facts, Some(&price));
        } else {
            let mut alone = Line::styled("  ", Style::DEFAULT);
            alone.append(&price);
            put_pair(buf, y + 1, &alone, None);
        }
    }

    /// Draws the list over the whole buffer, the selected card in view, and what resuming it means on the last row.
    pub(crate) fn draw(&self, buf: &mut Buffer, palette: Palette) {
        let (w, h) = (buf.width(), buf.height());
        if w == 0 || h == 0 {
            return;
        }
        let keys = hints(
            &[("↑↓", "move"), ("⏎", "resume"), ("esc", "close")],
            palette,
        );
        put_pair(buf, 0, &overlay_title("sessions", palette), Some(&keys));
        if self.sessions.is_empty() {
            if h >= 3 {
                let none = Line::styled("no saved sessions yet", palette.style(Role::Dim));
                buf.put_line(0, 2, &none.truncated(w), w);
            }
            return;
        }
        let list_top = if h >= 6 { 2 } else { 1 };
        let footer = u16::from(h >= 6);
        let room = h.saturating_sub(list_top + footer);
        let visible = usize::from((room / CARD_ROWS).max(1));
        let first = (self.selected + 1).saturating_sub(visible);
        for (slot, index) in (first..self.sessions.len()).take(visible).enumerate() {
            let y = list_top + u16::try_from(slot).unwrap_or(0) * CARD_ROWS;
            if y < h {
                self.draw_card(buf, y, index, palette);
            }
        }
        if footer > 0
            && let Some(card) = self.sessions.get(self.selected)
        {
            let (long, short, role) = match card.price.reread {
                Some(Tokens(0)) => (
                    "the engine still holds it".to_owned(),
                    "warm".to_owned(),
                    Role::Accent,
                ),
                Some(reread) => {
                    let tokens = at_most(reread);
                    (
                        format!("the engine re-reads {tokens} tokens first"),
                        format!("re-reads {tokens}"),
                        Role::Cold,
                    )
                }
                None => ("price unknown".to_owned(), "price ?".to_owned(), Role::Dim),
            };
            let title = clean(&card.title);
            let form = |title: Option<&str>, price: &str| {
                let mut line = Line::styled("⏎ ", palette.style(Role::Text));
                line.push_text("resumes", palette.style(Role::Dim));
                if let Some(title) = title {
                    line.push_text(" ", Style::DEFAULT);
                    line.push_text(title, palette.style(Role::Text));
                }
                line.push_text(" · ", palette.style(Role::Faint));
                line.push_text(price, palette.style(role));
                line
            };
            let line = first_fitting(
                [
                    form(Some(&title), &long),
                    form(Some(&title), &short),
                    form(None, &short),
                ],
                w,
            );
            buf.put_line(0, h - 1, &line, w);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Price, Tokens};
    use crate::style::{Depth, Theme};

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    fn card(id: u64, title: &str, age_secs: u64, reread: u64) -> SessionCard {
        SessionCard {
            id: SessionId(id),
            title: title.to_owned(),
            folder: "~/src/parser".to_owned(),
            model: "qwen3.8-27b".to_owned(),
            age_secs,
            turns: 12,
            tokens: Some(Tokens(41_200)),
            price: Price {
                reread: Some(Tokens(reread)),
                seconds: (reread > 0).then_some(8),
            },
        }
    }

    fn model() -> SessionsModel {
        SessionsModel::new(vec![
            card(1, "fix the parser on empty input", 120, 0),
            card(2, "port the lexer to nom", 90_000, 18_000),
            card(3, "release notes", 300_000, 63_000),
        ])
    }

    fn screen(model: &SessionsModel, w: u16, h: u16) -> Vec<String> {
        let mut buf = Buffer::new(w, h);
        model.draw(&mut buf, palette());
        (0..h).map(|y| buf.row_text(y)).collect()
    }

    #[test]
    fn ages_read_like_speech() {
        assert_eq!(
            [
                age(5),
                age(240),
                age(3 * 3600 + 5),
                age(90_000),
                age(5 * 86_400)
            ],
            [
                "just now",
                "4 min ago",
                "3 h ago",
                "yesterday",
                "5 days ago"
            ],
            "seconds become the words a person uses"
        );
    }

    #[test]
    fn a_card_draws_no_fact_the_host_does_not_know() {
        let bare = SessionCard {
            folder: String::new(),
            model: String::new(),
            tokens: None,
            ..card(1, "a session never run", 120, 0)
        };
        let rows = screen(&SessionsModel::new(vec![bare]), 90, 12);
        assert!(
            rows[2].ends_with("12 turns · ?"),
            "a size no count covers is unknown, never zero: {:?}",
            rows[2]
        );
        assert!(
            rows[3].starts_with("  2 min ago") && !rows[3].contains(" · 2 min"),
            "no folder and no model, and no separator left for them: {:?}",
            rows[3]
        );
    }

    #[test]
    fn a_card_says_what_resuming_costs() {
        let rows = screen(&model(), 90, 12);
        assert!(
            rows[2].starts_with("▸ fix the parser on empty input")
                && rows[2].ends_with("12 turns · 41k"),
            "the selected card's title and size: {:?}",
            rows[2]
        );
        assert!(
            rows[3].contains("~/src/parser · qwen3.8-27b · 2 min ago")
                && rows[3].ends_with("● warm · resumes at once"),
            "where, on what, when, and warm: {:?}",
            rows[3]
        );
        assert!(
            rows[6].ends_with("○ cold · re-reads up to 18k ≈ 8 s"),
            "a cold session names its price: {:?}",
            rows[6]
        );
        assert_eq!(
            rows[11], "⏎ resumes fix the parser on empty input · the engine still holds it",
            "the last row says what Enter does"
        );
    }

    #[test]
    fn the_selection_stays_in_view_and_in_range() {
        let mut list = model();
        list.move_selection(true);
        list.move_selection(true);
        list.move_selection(true);
        assert_eq!(
            list.selected_id(),
            Some(SessionId(3)),
            "down stops at the last"
        );
        let rows = screen(&list, 60, 6);
        assert!(
            rows.iter().any(|row| row.starts_with("▸ release notes")),
            "a short screen scrolls to the selection: {rows:?}"
        );
        for _ in 0..5 {
            list.move_selection(false);
        }
        assert_eq!(
            list.selected_id(),
            Some(SessionId(1)),
            "up stops at the first"
        );
    }

    #[test]
    fn a_narrow_list_keeps_the_price() {
        let rows = screen(&model(), 34, 12);
        assert!(
            rows[3].contains("● warm · resumes at once"),
            "the price outranks the folder on a narrow screen: {:?}",
            rows[3]
        );
        for w in 1..100 {
            for h in 1..14 {
                let mut buf = Buffer::new(w, h);
                model().draw(&mut buf, palette());
            }
        }
    }

    #[test]
    fn the_opening_picture_reads_a_price_as_the_list_does() {
        use crate::event::Held;
        for (price, held, said) in [
            (
                Price {
                    reread: Some(Tokens(0)),
                    seconds: None,
                },
                Some(Held::Warm),
                "the engine still holds it",
            ),
            (
                Price {
                    reread: Some(Tokens(18_000)),
                    seconds: Some(8),
                },
                Some(Held::Cold),
                "the engine re-reads",
            ),
            (
                Price {
                    reread: None,
                    seconds: None,
                },
                None,
                "price unknown",
            ),
        ] {
            assert_eq!(
                Held::of(price),
                held,
                "{price:?}: the opening reads the price as the list's footer does"
            );
            let card = SessionCard {
                price,
                ..card(1, "a session", 120, 0)
            };
            let rows = screen(&SessionsModel::new(vec![card]), 90, 12);
            let footer = rows.last().cloned().unwrap_or_default();
            assert!(
                footer.contains(said),
                "{price:?}: the list's footer says `{said}`: {footer:?}"
            );
        }
    }
}
