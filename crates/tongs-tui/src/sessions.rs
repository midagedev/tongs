use crate::buffer::Buffer;
use crate::event::{Cost, LeftOut, SessionCard, SessionId, Tail};
use crate::fuzzy::{FilterStep, ListFilter, match_score, push_highlighted};
use crate::layout::{Cell, more, span};
use crate::meter::{at_most, format_tokens};
use crate::style::{Palette, Role, Style, Tint};
use crate::text::{Line, first_fitting};
use crate::width::{clean, display_width};

const CARD_ROWS: u16 = 3;

#[derive(Debug, Default)]
pub(crate) struct SessionsModel {
    sessions: Vec<SessionCard>,
    selected: usize,
    left_out: LeftOut,
    filter: ListFilter,
}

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

pub(crate) fn put_pair(buf: &mut Buffer, y: u16, left: &Line, right: Option<&Line>) {
    let width = buf.width();
    let right = right.filter(|right| left.width() + right.width() + 2 <= width);
    buf.put_line(0, y, &left.truncated(width), width);
    if let Some(right) = right {
        buf.put_line(width - right.width(), y, right, width);
    }
}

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

// WHY: a hint is dropped whole, the last one (the way out) last, so a key name is never cut.
pub(crate) fn hints_within(pairs: &[(&str, &str)], room: u16, palette: Palette) -> Option<Line> {
    (0..pairs.len())
        .filter_map(|from| pairs.get(from..))
        .map(|kept| hints(kept, palette))
        .find(|line| line.width() <= room)
}

pub(crate) fn overlay_title(what: &str, palette: Palette) -> Line {
    let mut line = Line::styled("tongs", palette.style(Role::Accent).bold());
    line.push_text(" · ", palette.style(Role::Faint));
    line.push_text(what, palette.style(Role::Text).bold());
    line
}

fn score_session_card(query: &str, card: &SessionCard) -> Option<i32> {
    let title = match_score(query, &card.title).map(|m| m.score);
    let folder = match_score(query, &card.folder).map(|m| m.score - 5);
    let model = match_score(query, &card.model).map(|m| m.score - 5);
    title.into_iter().chain(folder).chain(model).max()
}

impl SessionsModel {
    pub(crate) fn new(sessions: Vec<SessionCard>) -> SessionsModel {
        SessionsModel {
            sessions,
            selected: 0,
            left_out: LeftOut::default(),
            filter: ListFilter::Off,
        }
    }

    pub(crate) fn left_out(self, left_out: LeftOut) -> SessionsModel {
        SessionsModel { left_out, ..self }
    }

    fn left_out_line(&self, width: u16, palette: Palette) -> Option<Line> {
        let LeftOut {
            other_folders,
            unrecorded,
        } = self.left_out;
        let plural = |n: u32| if n == 1 { "session" } else { "sessions" };
        let what = match (other_folders, unrecorded) {
            (0, 0) => return None,
            (1, 0) => "1 more session in another folder".to_owned(),
            (others, 0) => format!("{others} more sessions in other folders"),
            (0, none) => format!("{none} more {} with no recorded folder", plural(none)),
            (others, none) => format!(
                "{} more sessions in other folders or with no recorded folder",
                others.saturating_add(none)
            ),
        };
        let form = |what: &str, command: &str| {
            let mut line = Line::styled(what, palette.style(Role::Dim));
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(command, palette.style(Role::Dim));
            line
        };
        Some(first_fitting(
            [
                form(&what, "`tongs sessions` lists them"),
                form(
                    &format!("{} more elsewhere", self.left_out.total()),
                    "`tongs sessions`",
                ),
            ],
            width,
        ))
    }

    pub(crate) const fn is_filtering(&self) -> bool {
        self.filter.is_on()
    }

    pub(crate) fn start_filter(&mut self) {
        self.filter.start(self.sessions.len(), self.selected);
    }

    pub(crate) fn filter_push(&mut self, c: char) {
        let sessions = &self.sessions;
        let fallback = self.selected;
        self.filter.push(c, sessions.len(), fallback, |query, idx| {
            score_session_card(query, sessions.get(idx)?)
        });
    }

    pub(crate) fn filter_pop(&mut self) {
        let sessions = &self.sessions;
        let fallback = self.selected;
        self.filter.pop(sessions.len(), fallback, |query, idx| {
            score_session_card(query, sessions.get(idx)?)
        });
    }

    pub(crate) fn clear_filter(&mut self) {
        if let Some(idx) = self.filter.close() {
            self.selected = idx;
        }
    }

    fn active_index(&self) -> Option<usize> {
        match &self.filter {
            ListFilter::On(active) => active.selected(),
            ListFilter::Off => (self.selected < self.sessions.len()).then_some(self.selected),
        }
    }

    pub(crate) fn selected_id(&self) -> Option<SessionId> {
        let idx = self.active_index()?;
        self.sessions.get(idx).map(|card| card.id)
    }

    pub(crate) fn move_selection(&mut self, down: bool) {
        if self.filter.step(down) == FilterStep::Moved {
            return;
        }
        let last = self.sessions.len().saturating_sub(1);
        self.selected = if down {
            (self.selected + 1).min(last)
        } else {
            self.selected.saturating_sub(1)
        };
    }

    fn prices(card: &SessionCard, palette: Palette, selected: bool) -> Vec<Line> {
        let on = |role: Role| {
            if selected {
                palette.on(role, Tint::Selected)
            } else {
                palette.style(role)
            }
        };
        let form = |(mark, word, role): (&str, &str, Role), rest: &str, rest_role: Role| {
            let mut line = Line::styled(mark, on(role));
            line.push_text(word, on(role).bold());
            line.push_text(rest, on(rest_role));
            line
        };
        match card.price.cost() {
            Cost::Unknown => Vec::new(),
            Cost::Warm(tail) => {
                let rest = match tail {
                    Tail::Nothing => " · resumes at once".to_owned(),
                    Tail::Reads(reread) => format!(" · reloads {}", at_most(reread.tokens)),
                };
                let cached = ("● ", "cached", Role::Accent);
                vec![
                    form(cached, &rest, Role::Dim),
                    form(cached, "", Role::Dim),
                    form(("●", "", Role::Accent), "", Role::Dim),
                ]
            }
            Cost::Cold(reread) => {
                let tokens = at_most(reread.tokens);
                let not_cached = ("○ ", "not cached", Role::Cold);
                let rests = match reread.seconds {
                    Some(s) => vec![
                        format!(" · ~{s} s to reload {tokens}"),
                        format!(" · reload ~{s} s"),
                        String::new(),
                    ],
                    None => vec![format!(" · reloads {tokens}"), String::new()],
                };
                rests
                    .iter()
                    .map(|rest| form(not_cached, rest, Role::Cold))
                    .chain([form(("○", "", Role::Cold), "", Role::Cold)])
                    .collect()
            }
        }
    }

    fn draw_card(&self, buf: &mut Buffer, y: u16, index: usize, selected: bool, palette: Palette) {
        let Some(card) = self.sessions.get(index) else {
            return;
        };
        let on = |role: Role| {
            if selected {
                palette.on(role, Tint::Selected)
            } else {
                palette.style(role)
            }
        };
        let space_style = if selected {
            palette.surface_style(Tint::Selected)
        } else {
            Style::DEFAULT
        };
        let mut title = if selected {
            Line::styled("▸ ", on(Role::Hot))
        } else {
            Line::styled("  ", Style::DEFAULT)
        };
        let title_style = if selected {
            on(Role::Text).bold()
        } else {
            on(Role::Text)
        };
        let clean_title = clean(&card.title);
        if let Some(query) = self.filter.non_empty_query()
            && let Some(matched) = match_score(query, &clean_title)
        {
            push_highlighted(
                &mut title,
                &clean_title,
                &matched.positions,
                title_style,
                on(Role::Accent).bold(),
            );
        } else {
            title.push_text(&clean_title, title_style);
        }
        let mut size = Line::styled(
            &format!(
                "{} {}",
                card.turns,
                if card.turns == 1 { "turn" } else { "turns" }
            ),
            on(Role::Dim),
        );
        if let Some(tokens) = card.tokens {
            size.push_text(" · ", on(Role::Faint));
            size.push_text(&format_tokens(tokens), on(Role::Text));
        }
        put_card_row(buf, y, &title, Some(&size), selected, space_style, palette);

        let facts_of = |parts: &[String]| {
            let mut facts = Line::styled("  ", space_style);
            for (i, part) in parts.iter().filter(|part| !part.is_empty()).enumerate() {
                if i > 0 {
                    facts.push_text(" · ", on(Role::Faint));
                }
                facts.push_text(part, on(Role::Dim));
            }
            facts
        };
        let parts = [clean(&card.folder), clean(&card.model), age(card.age_secs)];
        let (all, no_folder) = (facts_of(&parts), facts_of(&parts[1..]));
        let prices = Self::prices(card, palette, selected);
        let width = buf.width();
        let more_than_a_word = prices.get(..prices.len().saturating_sub(2)).unwrap_or(&[]);
        let pairs = [(&all, more_than_a_word), (&no_folder, prices.as_slice())];
        let beside = pairs.into_iter().find_map(|(facts, prices)| {
            prices
                .iter()
                .find(|price| facts.width() + price.width() + 2 <= width)
                .map(|price| (facts.clone(), Some(price)))
        });
        // WHY: the mark alone is the price's shortest form, so the model is cut no more than it must be.
        let shortest = prices.last();
        let alone = || {
            [&all, &no_folder]
                .into_iter()
                .find(|facts| prices.is_empty() && facts.width() <= width)
                .map(|facts| (facts.clone(), None))
        };
        let (facts, price) = beside.or_else(alone).unwrap_or_else(|| {
            let [_, model, time] = &parts;
            let beside_model =
                2 + display_width(time) + 3 + shortest.map_or(0, |price| price.width() + 2);
            let room = width.saturating_sub(beside_model);
            let model = Line::styled(model, Style::DEFAULT).truncated(room).plain();
            let facts = facts_of(&[model, time.clone()]);
            let price = shortest.filter(|price| facts.width() + price.width() + 2 <= width);
            (facts, price)
        });
        put_card_row(buf, y + 1, &facts, price, selected, space_style, palette);
    }

    pub(crate) fn draw(&self, buf: &mut Buffer, palette: Palette) {
        let (w, h) = (buf.width(), buf.height());
        if w == 0 || h == 0 {
            return;
        }
        let active_filter = self.filter.active();
        let keys: &[(&str, &str)] = if active_filter.is_some() {
            &[("↑↓", "move"), ("enter", "resume"), ("esc", "clear")]
        } else {
            &[
                ("↑↓", "move"),
                ("/", "search"),
                ("enter", "resume"),
                ("esc", "close"),
            ]
        };
        let title = overlay_title("sessions", palette);
        let keys = hints_within(keys, w.saturating_sub(title.width() + 2), palette);
        put_pair(buf, 0, &title, keys.as_ref());
        if let Some(active) = active_filter
            && h >= 4
        {
            let mut bar = Line::styled("  / ", palette.style(Role::Accent).bold());
            bar.push_text(&clean(active.query()), palette.style(Role::Text));
            bar.push_text(
                &format!("  ({}/{})", active.hits().len(), self.sessions.len()),
                palette.style(Role::Dim),
            );
            buf.put_line(0, 1, &bar.truncated(w), w);
        }
        let note = self.left_out_line(w, palette).filter(|_| h >= 4);
        let note_rows = u16::from(note.is_some());
        if let Some(note) = &note {
            buf.put_line(0, h - 1, &note.truncated(w), w);
        }
        if self.sessions.is_empty() {
            if h >= 3 {
                let words = if self.left_out.total() == 0 {
                    "no saved sessions yet"
                } else {
                    "no saved sessions in this folder yet"
                };
                let empty = Line::styled(words, palette.style(Role::Dim));
                buf.put_line(0, 2, &empty.truncated(w), w);
            }
            return;
        }
        let list_top = if h >= 6 || (active_filter.is_some() && h >= 4) {
            2
        } else {
            1
        };
        let footer = u16::from(h >= 6);
        let room = h.saturating_sub(list_top + footer + note_rows);
        let (visible_len, cursor) = match active_filter {
            Some(active) => (active.hits().len(), active.cursor()),
            None => (self.sessions.len(), self.selected),
        };
        if active_filter.is_some_and(|a| a.hits().is_empty()) && list_top < h {
            let empty = Line::styled("  no matching session", palette.style(Role::Dim));
            buf.put_line(0, list_top, &empty.truncated(w), w);
        }
        let span = span(
            visible_len,
            cursor,
            usize::from(room),
            Cell {
                rows: usize::from(CARD_ROWS - 1),
                gap: 1,
            },
        );
        let mut y = list_top;
        if span.above > 0 && y < h {
            buf.put_line(0, y, &more(span.above, palette), w);
            y += 1;
        }
        for vis_idx in span.first..span.first + span.shown {
            let card_idx = match active_filter {
                Some(active) => match active.hits().get(vis_idx).copied() {
                    Some(idx) => idx,
                    None => continue,
                },
                None => vis_idx,
            };
            if y < h {
                self.draw_card(buf, y, card_idx, vis_idx == cursor, palette);
            }
            y += CARD_ROWS;
        }
        if span.below > 0 && y > list_top && y - 1 < h {
            buf.put_line(0, y - 1, &more(span.below, palette), w);
        }
        if footer > 0
            && let Some(card_idx) = self.active_index()
            && let Some(card) = self.sessions.get(card_idx)
        {
            draw_session_footer(card, buf, h - 1 - note_rows, w, palette);
        }
    }
}

fn draw_session_footer(card: &SessionCard, buf: &mut Buffer, y: u16, w: u16, palette: Palette) {
    let priced = match card.price.cost() {
        Cost::Warm(Tail::Nothing) => Some((
            "the engine still holds it".to_owned(),
            "cached".to_owned(),
            Role::Accent,
        )),
        Cost::Warm(Tail::Reads(reread)) => {
            let tokens = at_most(reread.tokens);
            Some((
                format!("the engine keeps it and reloads {tokens} tokens"),
                format!("cached, reloads {tokens}"),
                Role::Accent,
            ))
        }
        Cost::Cold(reread) => {
            let tokens = at_most(reread.tokens);
            Some((
                format!("the engine reloads {tokens} tokens first"),
                format!("reloads {tokens}"),
                Role::Cold,
            ))
        }
        Cost::Unknown => None,
    };
    let title = clean(&card.title);
    let form = |title: Option<&str>, price: Option<(&str, Role)>| {
        let mut line = Line::styled("enter ", palette.style(Role::Text));
        line.push_text("resumes", palette.style(Role::Dim));
        if let Some(title) = title {
            line.push_text(" ", Style::DEFAULT);
            line.push_text(title, palette.style(Role::Text));
        }
        if let Some((price, role)) = price {
            line.push_text(" · ", palette.style(Role::Faint));
            line.push_text(price, palette.style(role));
        }
        line
    };
    let line = match &priced {
        Some((long, short, role)) => first_fitting(
            [
                form(Some(&title), Some((long, *role))),
                form(Some(&title), Some((short, *role))),
                form(None, Some((short, *role))),
            ],
            w,
        ),
        None => first_fitting([form(Some(&title), None), form(None, None)], w),
    };
    buf.put_line(0, y, &line, w);
}

fn put_card_row(
    buf: &mut Buffer,
    y: u16,
    left: &Line,
    right: Option<&Line>,
    selected: bool,
    space_style: Style,
    palette: Palette,
) {
    if !selected {
        put_pair(buf, y, left, right);
        return;
    }
    let width = buf.width();
    let right = right.filter(|r| left.width() + r.width() + 2 <= width);
    let mut row = left.truncated(width);
    if let Some(right) = right {
        let gap = width.saturating_sub(row.width() + right.width());
        if gap > 0 {
            row.push_known(" ".repeat(usize::from(gap)), space_style);
        }
        row.append(right);
    }
    row.pad_surface(width, Tint::Selected, palette);
    buf.put_line(0, y, &row, width);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{Held, Price, Tokens};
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
                kept: None,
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
            rows[2].ends_with("12 turns"),
            "a size no count covers says nothing of the size: no zero and no question mark: {:?}",
            rows[2]
        );
        assert!(
            rows[3].starts_with("  2 min ago") && !rows[3].contains(" · 2 min"),
            "no folder and no model, and no separator left for them: {:?}",
            rows[3]
        );
    }

    #[test]
    fn a_price_the_engine_did_not_state_is_not_said_in_a_row_or_a_footer() {
        let unknown = SessionCard {
            price: Price::default(),
            ..card(1, "port the lexer to nom", 90_000, 0)
        };
        for width in [90, 40, 20] {
            let rows = screen(&SessionsModel::new(vec![unknown.clone()]), width, 12);
            for row in &rows {
                assert!(
                    !row.contains("price") && !row.contains('?'),
                    "{width} columns: a word nobody can act on in {row:?}"
                );
            }
        }
        let rows = screen(&SessionsModel::new(vec![unknown]), 90, 12);
        assert_eq!(
            rows[3].trim_end(),
            "  ~/src/parser · qwen3.8-27b · yesterday",
            "the row says where, on what and when, and no price"
        );
        assert_eq!(
            rows.last().map(|row| row.trim_end()),
            Some("enter resumes port the lexer to nom"),
            "the footer says what Enter does"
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
                && rows[3].ends_with("● cached · resumes at once"),
            "where, on what, when, and cached: {:?}",
            rows[3]
        );
        // RE-PIN(2026-12-12): The price's "about" mark is `~`, one cell in every terminal, where it was `≈`, which is
        // East Asian Ambiguous (one or two cells by the terminal).
        assert!(
            rows[6].ends_with("○ not cached · ~8 s to reload up to 18k"),
            "a cold session names its price: {:?}",
            rows[6]
        );
        assert_eq!(
            rows[11], "enter resumes fix the parser on empty input · the engine still holds it",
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
            rows[3].starts_with("  qwen3.8-27b · 2 min ago") && rows[3].ends_with('●'),
            "the price keeps its mark on a narrow screen, beside the model and the time: {:?}",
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
    fn a_session_the_engine_keeps_is_warm_with_its_tail_named_and_one_that_it_does_not_is_cold() {
        let kept = SessionCard {
            price: Price {
                reread: Some(Tokens(22)),
                kept: Some(Tokens(2_200)),
                seconds: None,
            },
            ..card(1, "a session", 120, 0)
        };
        let lost = SessionCard {
            price: Price {
                reread: Some(Tokens(2_222)),
                kept: Some(Tokens(0)),
                seconds: Some(3),
            },
            ..card(2, "another", 240, 0)
        };
        let rows = screen(&SessionsModel::new(vec![kept, lost]), 90, 12);
        assert!(
            rows[3].ends_with("● cached · reloads up to 22"),
            "kept: warm, and the tail it reads: {:?}",
            rows[3]
        );
        assert!(
            rows[6].ends_with("○ not cached · ~3 s to reload up to 2.2k"),
            "not kept: cold, as before: {:?}",
            rows[6]
        );
        let footer = rows.last().cloned().unwrap_or_default();
        assert!(
            footer.contains("the engine keeps it and reloads up to 22 tokens"),
            "the footer of the selected one says it too: {footer:?}"
        );
    }

    #[test]
    fn a_price_is_warm_while_the_engine_keeps_at_least_what_it_may_read_again() {
        let held = |reread: Option<u64>, kept: Option<u64>| {
            Price {
                reread: reread.map(Tokens),
                kept: kept.map(Tokens),
                seconds: None,
            }
            .held()
        };
        assert_eq!(
            held(Some(22), Some(22)),
            Held::Warm,
            "as much kept as may be read again is warm"
        );
        assert_eq!(
            held(Some(22), Some(21)),
            Held::Cold,
            "one token less kept than may be read again is cold"
        );
        assert_eq!(
            held(Some(0), Some(0)),
            Held::Warm,
            "nothing to read again is warm with nothing kept"
        );
        assert_eq!(
            held(Some(0), None),
            Held::Warm,
            "nothing to read again is warm with no kept count"
        );
        assert_eq!(
            held(Some(22), Some(2_200)),
            Held::Warm,
            "a tail read again against a long kept prefix is warm"
        );
        assert_eq!(
            held(Some(14_000), Some(300)),
            Held::Cold,
            "a little kept under a lot read again is cold"
        );
        assert_eq!(
            held(Some(14_000), None),
            Held::Cold,
            "no kept count and something to read again: cold, never a guess"
        );
        assert_eq!(
            held(Some(14_000), Some(0)),
            Held::Cold,
            "nothing kept: cold"
        );
        assert_eq!(
            held(None, Some(2_200)),
            Held::Unknown,
            "no re-read count: unknown, whatever is kept"
        );
    }

    #[test]
    fn the_opening_picture_reads_a_price_as_the_list_does() {
        for (price, held, said) in [
            (
                Price {
                    reread: Some(Tokens(0)),
                    kept: None,
                    seconds: None,
                },
                Held::Warm,
                Some("the engine still holds it"),
            ),
            (
                Price {
                    reread: Some(Tokens(18_000)),
                    kept: None,
                    seconds: Some(8),
                },
                Held::Cold,
                Some("the engine reloads"),
            ),
            (
                Price {
                    reread: None,
                    kept: None,
                    seconds: None,
                },
                Held::Unknown,
                None,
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
            match said {
                Some(said) => assert!(
                    footer.contains(said),
                    "{price:?}: the list's footer says `{said}`: {footer:?}"
                ),
                None => assert_eq!(
                    footer.trim_end(),
                    "enter resumes a session",
                    "{price:?}: a price the engine did not state is not said: the footer only says what Enter does"
                ),
            }
        }
    }

    #[test]
    fn a_list_that_leaves_sessions_out_says_how_many_and_where_to_find_them() {
        let left = |other_folders, unrecorded| {
            model().left_out(LeftOut {
                other_folders,
                unrecorded,
            })
        };
        for ((others, none), said) in [
            (
                (1, 0),
                "1 more session in another folder · `tongs sessions` lists them",
            ),
            (
                (3, 0),
                "3 more sessions in other folders · `tongs sessions` lists them",
            ),
            (
                (0, 1),
                "1 more session with no recorded folder · `tongs sessions` lists them",
            ),
            (
                (0, 2),
                "2 more sessions with no recorded folder · `tongs sessions` lists them",
            ),
            (
                (2, 1),
                "3 more sessions in other folders or with no recorded folder · `tongs sessions` lists them",
            ),
        ] {
            let rows = screen(&left(others, none), 100, 12);
            assert_eq!(
                rows[11].trim_end(),
                said,
                "{others} elsewhere and {none} unrecorded: one quiet line on the last row"
            );
            assert!(
                rows[10].starts_with("enter resumes fix the parser on empty input"),
                "the resume line moves up one row: {:?}",
                rows[10]
            );
        }
        let rows = screen(&model(), 100, 12);
        assert!(
            rows[11].starts_with("enter resumes")
                && rows.iter().all(|row| !row.contains("tongs sessions")),
            "a list that leaves nothing out says nothing of it, and keeps its resume line last: {:?}",
            rows[11]
        );
        let rows = screen(&left(2, 1), 44, 12);
        assert_eq!(
            rows[11].trim_end(),
            "3 more elsewhere · `tongs sessions`",
            "a narrow screen gets the short form"
        );
    }

    #[test]
    fn an_empty_list_with_sessions_elsewhere_says_it_is_empty_here_and_names_the_rest() {
        let rows = screen(
            &SessionsModel::new(Vec::new()).left_out(LeftOut {
                other_folders: 2,
                unrecorded: 0,
            }),
            100,
            12,
        );
        assert_eq!(
            rows[2].trim_end(),
            "no saved sessions in this folder yet",
            "this folder has none, and the line does not say the whole state directory has none"
        );
        assert_eq!(
            rows[11].trim_end(),
            "2 more sessions in other folders · `tongs sessions` lists them"
        );
        let rows = screen(&SessionsModel::new(Vec::new()), 100, 12);
        assert_eq!(
            rows[2].trim_end(),
            "no saved sessions yet",
            "a state directory with no session at all is as it was"
        );
        for w in 1..100 {
            for h in 1..14 {
                let mut buf = Buffer::new(w, h);
                model()
                    .left_out(LeftOut {
                        other_folders: 1,
                        unrecorded: 1,
                    })
                    .draw(&mut buf, palette());
            }
        }
    }

    #[test]
    fn a_price_never_pushes_out_the_model_or_the_time() {
        for reread in [0, 7_700, 63_000] {
            let list = SessionsModel::new(vec![card(1, "fix the parser", 10_900, reread)]);
            for width in 40..=120 {
                let rows = screen(&list, width, 10);
                let row = &rows[3];
                assert!(
                    row.contains("qwen3.8-27b · 3 h ago") && row.contains("cached"),
                    "{width} columns: {row:?}"
                );
                assert!(
                    width < 72 || row.contains("~/src/parser"),
                    "{width} columns: the folder fits beside the short price: {row:?}"
                );
            }
        }
    }

    #[test]
    fn a_long_model_is_cut_with_a_mark_and_the_time_stays_whole() {
        let long = SessionCard {
            model: "qwen3.8-27b-instruct-q4km".to_owned(),
            ..card(1, "fix the parser", 10_900, 7_700)
        };
        let unpriced = SessionCard {
            price: Price::default(),
            ..long.clone()
        };
        for (card, width) in [&long, &unpriced]
            .into_iter()
            .flat_map(|card| (16..=60).map(move |width| (card, width)))
        {
            let list = SessionsModel::new(vec![card.clone()]);
            let row = screen(&list, width, 10).swap_remove(3);
            let said = row
                .trim_start()
                .split(" · ")
                .next()
                .unwrap_or("")
                .to_owned();
            assert!(row.contains("3 h ago"), "{width} columns: {row:?}");
            assert!(
                row.contains("qwen3.8-27b-instruct-q4km") || said.ends_with('…'),
                "{width} columns: {row:?}"
            );
            assert!(
                width < 24 || row.contains("qwen"),
                "{width} columns: {row:?}"
            );
        }
    }
}
