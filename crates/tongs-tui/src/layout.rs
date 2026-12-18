use crate::style::{Palette, Role};
use crate::text::Line;
use crate::todo::BLANK_FROM;

pub(crate) const COMPOSER_MAX_ROWS: u16 = 5;
pub(crate) const QUEUED_ROWS: u16 = 2;
pub(crate) const TOOL_ROWS: u16 = 2;
pub(crate) const CARD_MIN_ROWS: u16 = 6;
pub(crate) const HINT_MIN_ROWS: u16 = 8;
// PIN(2026-12-13): design value read off the snapshot sizes (100x30, 80x24, 40x12, 20x3), not a timing. At 12 rows and
// fewer the header row pushed one line of code off the screen (`stopping_20x3`, `turn_done_*`, `cancel_*` and
// `streaming_markdown_*` lost the `if let Ok(src)` line against a527743); at 24 and 30 rows nothing is lost. 13 is the first
// height above the tallest short size. It trades the language's name (the fence's first line of code still shows it) for
// one more line of the code itself on a screen of a dozen rows.
pub(crate) const CODE_HEADER_MIN_ROWS: u16 = 13;
pub(crate) const RULE_MIN_ROWS: u16 = 3;
pub(crate) const ANSWER_MIN_ROWS: u16 = 4;
pub(crate) const POPUP_MIN_ROWS: u16 = 14;
pub(crate) const POPUP_MAX_ROWS: u16 = 5;
// PIN(2026-12-16): design value, not a timing, from the screen audit of 0.1.5 [r: audit]: five rows showed four commands
// and `… 17 more` on a 24-row screen; eight rows show seven commands and the count of the rest.
pub(crate) const POPUP_TALL_ROWS: u16 = 24;
pub(crate) const POPUP_MAX_TALL_ROWS: u16 = 8;

pub(crate) const fn popup_max(rows: u16) -> u16 {
    if rows >= POPUP_TALL_ROWS {
        POPUP_MAX_TALL_ROWS
    } else {
        POPUP_MAX_ROWS
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowSlice {
    pub(crate) start: usize,
    pub(crate) end: usize,
    pub(crate) above: usize,
    pub(crate) below: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuWant {
    pub(crate) options: u16,
    pub(crate) title: bool,
    pub(crate) footer: u16,
    pub(crate) lead_blank: bool,
    pub(crate) trail_blank: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wants {
    pub(crate) rows: u16,
    pub(crate) composer: u16,
    pub(crate) card: u16,
    pub(crate) deciding: bool,
    pub(crate) tools: u16,
    pub(crate) reasoning: u16,
    pub(crate) queued: u16,
    pub(crate) settle: u16,
    pub(crate) menu: Option<MenuWant>,
    pub(crate) popup: u16,
    pub(crate) answers: bool,
    pub(crate) above: u16,
    pub(crate) todo: u16,
    pub(crate) jobs: u16,
    pub(crate) answer: u16,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuShare {
    pub(crate) options: u16,
    pub(crate) title: bool,
    pub(crate) footer: u16,
    pub(crate) lead_blank: bool,
    pub(crate) trail_blank: bool,
}

impl MenuShare {
    pub(crate) fn rows(self) -> u16 {
        self.options
            + u16::from(self.title)
            + self.footer
            + u16::from(self.lead_blank)
            + u16::from(self.trail_blank)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shares {
    pub(crate) status: u16,
    pub(crate) composer: u16,
    pub(crate) card: u16,
    pub(crate) tools: u16,
    pub(crate) reasoning: u16,
    pub(crate) queued: u16,
    pub(crate) settle: u16,
    pub(crate) note: u16,
    pub(crate) hint: u16,
    pub(crate) menu: MenuShare,
    pub(crate) popup: u16,
    pub(crate) todo: u16,
    pub(crate) jobs: u16,
    pub(crate) todo_blank: u16,
    pub(crate) tail: u16,
}

pub(crate) fn share(wants: &Wants) -> Shares {
    let rows = wants.rows;
    let status = u16::from(rows >= RULE_MIN_ROWS || (rows == 2 && wants.deciding));
    let cap = rows.saturating_sub(status + 1).clamp(1, COMPOSER_MAX_ROWS);
    let composer = wants.composer.clamp(1, cap);
    let mut shares = Shares {
        status,
        composer,
        ..Shares::default()
    };
    if rows < RULE_MIN_ROWS {
        return shares;
    }
    let mut free = rows.saturating_sub(status + composer);
    let mut take = |want: u16| {
        let got = want.min(free);
        free -= got;
        got
    };
    let hint_from = if wants.answers {
        ANSWER_MIN_ROWS
    } else {
        HINT_MIN_ROWS
    };
    let menu = wants.menu.filter(|menu| menu.options > 0);
    let selected = menu.map_or(0, |_| take(1));
    shares.card = take(wants.card.min((rows / 2).max(CARD_MIN_ROWS)));
    shares.note = take(u16::from(wants.above > 0));
    shares.tools = take(wants.tools.min(TOOL_ROWS));
    shares.queued = take(wants.queued.min(QUEUED_ROWS));
    shares.settle = take(wants.settle);
    if let Some(menu) = menu {
        let more = take(menu.options.saturating_sub(selected));
        let options = selected + more;
        let whole = options == menu.options;
        shares.hint = take(u16::from(rows >= hint_from));
        let title = whole && menu.title && take(1) == 1;
        let footer = if title && menu.footer > 0 { take(1) } else { 0 };
        let lead_blank = title && menu.lead_blank && take(1) == 1;
        let trail_blank = title && menu.trail_blank && take(1) == 1;
        shares.menu = MenuShare {
            options,
            title,
            footer,
            lead_blank,
            trail_blank,
        };
    } else {
        shares.hint = take(u16::from(rows >= hint_from));
        if rows >= POPUP_MIN_ROWS && wants.card == 0 && wants.popup > 0 {
            shares.popup = take(wants.popup.min(popup_max(rows)));
        }
    }
    shares.reasoning = take(wants.reasoning);
    let keep = wants.answer;
    shares.todo = wants.todo.min(free.saturating_sub(keep));
    free -= shares.todo;
    shares.jobs = wants.jobs.min(free.saturating_sub(keep));
    free -= shares.jobs;
    let docked = shares.todo + shares.jobs;
    shares.todo_blank = u16::from(docked > 0 && rows >= BLANK_FROM && free > keep);
    free -= shares.todo_blank;
    shares.tail = free;
    shares
}

pub(crate) fn more(count: usize, palette: Palette) -> Line {
    Line::styled(&format!("  … {count} more"), palette.style(Role::Dim))
}

pub(crate) fn more_row(count: usize, palette: Palette) -> Line {
    more(count, palette)
}

pub(crate) fn window_slice(count: usize, selected: usize, budget: usize) -> WindowSlice {
    let span = span(count, selected, budget, Cell::LINE);
    WindowSlice {
        start: span.first,
        end: span.first + span.shown,
        above: span.above,
        below: span.below,
    }
}

pub(crate) fn above_rows(written: u16, room: u16) -> u16 {
    written.saturating_sub(room)
}

pub(crate) fn above_line(count: u16, palette: Palette) -> Line {
    let noun = if count == 1 { "line" } else { "lines" };
    Line::styled(
        &format!("  ↑ {count} {noun} above"),
        palette.style(Role::Dim),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) first: usize,
    pub(crate) shown: usize,
    pub(crate) above: usize,
    pub(crate) below: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    pub(crate) rows: usize,
    pub(crate) gap: usize,
}

impl Cell {
    pub(crate) const LINE: Cell = Cell { rows: 1, gap: 0 };
}

pub(crate) fn span(count: usize, selected: usize, budget: usize, cell: Cell) -> Span {
    if budget == 0 || count == 0 {
        return Span::default();
    }
    if budget + cell.gap >= count * (cell.rows + cell.gap) {
        return Span {
            first: 0,
            shown: count,
            above: 0,
            below: 0,
        };
    }
    let selected = selected.min(count - 1);
    let fit = |markers: usize| (budget + cell.gap).saturating_sub(markers) / (cell.rows + cell.gap);
    let one = fit(1);
    if one > 0 && selected < one {
        return Span {
            first: 0,
            shown: one,
            above: 0,
            below: count - one,
        };
    }
    if one > 0 && selected >= count - one {
        return Span {
            first: count - one,
            shown: one,
            above: count - one,
            below: 0,
        };
    }
    if one == 0 {
        return Span {
            first: selected,
            shown: 1,
            above: 0,
            below: 0,
        };
    }
    let both = fit(2);
    if both == 0 {
        return Span {
            first: selected,
            shown: 1,
            above: 0,
            below: count - 1,
        };
    }
    let start = selected.saturating_sub(both / 2).min(count - both);
    Span {
        first: start,
        shown: both,
        above: start,
        below: count - start - both,
    }
}

pub(crate) fn lines(
    span: Span,
    palette: Palette,
    mut option: impl FnMut(usize) -> Line,
) -> Vec<Line> {
    let mut rows = Vec::with_capacity(span.shown + 2);
    if span.above > 0 {
        rows.push(more(span.above, palette));
    }
    rows.extend((span.first..span.first + span.shown).map(&mut option));
    if span.below > 0 {
        rows.push(more(span.below, palette));
    }
    rows
}

pub(crate) fn window(
    options: &[Line],
    selected: usize,
    budget: usize,
    palette: Palette,
) -> Vec<Line> {
    let span = span(options.len(), selected, budget, Cell::LINE);
    lines(span, palette, |at| {
        options.get(at).cloned().unwrap_or_else(Line::new)
    })
}

#[cfg(test)]
mod tests;
