//! The one rule for sharing the rows of a short terminal.
//!
//! The live region is never taller than the terminal. Each widget says what it wants ([`Wants`]); [`share`] decides
//! what each gets, and nothing else in the crate decides it. A part that does not get a row is not drawn, and a
//! widget never counts rows of its own.
//!
//! # The priority, kept longest first
//!
//! 1. the input line with the caret (a window of the composer's rows around it when the text has more);
//! 2. a menu's selected row, and an approval card's question and choices;
//! 3. the status rule;
//! 4. the approval card's other rows, then the dim line that says how many rows of an answer scrolled out of sight
//!    above ([`Wants::above`]), then the running tools, queued messages and the settling piece, in that order, then a
//!    menu's other rows as a window around the selected one ([`window`]), which says what it hides with one dim line
//!    `… N more` above and below, each counted in the rows;
//! 5. the hint row, from [`HINT_MIN_ROWS`] rows up, or from [`ANSWER_MIN_ROWS`] when it holds the answer to what is
//!    being typed; while a menu has the keys the hint row is the menu's how-to (move, choose, close);
//! 6. a menu's title, then the blank row that sets it off above and the one below;
//! 7. the thinking rows (a thought's head and the newest of its text), after everything above: they yield before the
//!    card, the input line, the rule and the tool rows;
//! 8. the todo checklist ([`Wants::todo`], docked above the popup and the status rule), then the blank row above it from
//!    [`crate::todo::BLANK_FROM`] rows: it gives way before every part above, and never takes the streaming answer's
//!    last row ([`Wants::answer`]);
//! 9. the streaming tail, with what is left.
//!
//! The overlays (the conversation tree and the session list) take the whole screen and share it by the same rule for
//! their lists: [`span`] says which options show and what is hidden, whatever height an option has.
//!
//! Under [`RULE_MIN_ROWS`] rows the input line stands alone: the rule has no row, and a card's one-row question is
//! the one thing that takes the second row of two (the person must read what they are asked).

use crate::style::{Palette, Role};
use crate::text::Line;
use crate::todo::BLANK_FROM;

/// The composer shows this many rows at most; a longer text scrolls to keep the caret's row in view.
pub(crate) const COMPOSER_MAX_ROWS: u16 = 5;
/// Queued messages shown one per row; more than this fold into the last row's count.
pub(crate) const QUEUED_ROWS: u16 = 2;
/// Running-tool rows.
pub(crate) const TOOL_ROWS: u16 = 2;
/// The approval card's fewest rows when the terminal has them: the head, a few lines of the call and the choices.
pub(crate) const CARD_MIN_ROWS: u16 = 6;
/// A terminal this tall or taller has a hint row under the composer.
pub(crate) const HINT_MIN_ROWS: u16 = 8;
/// A terminal this tall or taller draws the language header row of a fenced code block; a shorter one starts the block
/// with its first line of code, in the same tint and with the same left edge.
// PIN(2026-12-13): design value read off the snapshot sizes (100x30, 80x24, 40x12, 20x3), not a timing. At 12 rows and
// fewer the header row pushed one line of code off the screen (`stopping_20x3`, `turn_done_*`, `cancel_*` and
// `streaming_markdown_*` lost the `if let Ok(src)` line against a527743); at 24 and 30 rows nothing is lost. 13 is the first
// height above the tallest short size. It trades the language's name (the fence's first line of code still shows it) for
// one more line of the code itself on a screen of a dozen rows.
pub(crate) const CODE_HEADER_MIN_ROWS: u16 = 13;
/// A terminal this tall or taller has a status rule over the composer.
pub(crate) const RULE_MIN_ROWS: u16 = 3;
/// A terminal this tall or taller has the hint row for the answer to what is being typed (a command's completion, a file,
/// a search), which is worth a row before the key hints are.
pub(crate) const ANSWER_MIN_ROWS: u16 = 4;
/// A terminal this tall or taller shows a multi-row inline popup for `/` commands and `@` file mentions above the
/// status rule.
pub(crate) const POPUP_MIN_ROWS: u16 = 14;
/// Maximum rows an inline completion popup may take.
pub(crate) const POPUP_MAX_ROWS: u16 = 5;

/// Which slice of `0..count` fits inside `budget` rows around `selected`, and how many rows are hidden on each side.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct WindowSlice {
    /// First visible option index.
    pub(crate) start: usize,
    /// Exclusive end of visible option indices.
    pub(crate) end: usize,
    /// Hidden options before `start` (drawn as one `… N more` row when non-zero).
    pub(crate) above: usize,
    /// Hidden options after `end` (drawn as one `… N more` row when non-zero).
    pub(crate) below: usize,
}

/// What an open menu wants: its option rows (the selected one among them), a title, and the blank rows around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuWant {
    /// How many option rows there are.
    pub(crate) options: u16,
    /// Whether it has a title row.
    pub(crate) title: bool,
    /// Preview/footer rows wanted below the options (0 or 1).
    pub(crate) footer: u16,
    /// Whether a blank row sets it off from the text above.
    pub(crate) lead_blank: bool,
    /// Whether a blank row follows it.
    pub(crate) trail_blank: bool,
}

/// What the widgets want of a terminal of `rows` rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Wants {
    /// The terminal's rows.
    pub(crate) rows: u16,
    /// The rows the composer's text takes at this width.
    pub(crate) composer: u16,
    /// The approval card's whole height, 0 with none.
    pub(crate) card: u16,
    /// Whether a card waits for the person: its question may then take the rule's row of a two-row terminal.
    pub(crate) deciding: bool,
    /// Running-tool rows wanted.
    pub(crate) tools: u16,
    /// Thinking rows wanted: a thought's head row and the text rows under it, 0 with none.
    pub(crate) reasoning: u16,
    /// Queued messages.
    pub(crate) queued: u16,
    /// The settling piece's rows.
    pub(crate) settle: u16,
    /// An open menu.
    pub(crate) menu: Option<MenuWant>,
    /// Rows wanted by an inline `/` or `@` popup above the status rule (0 when none).
    pub(crate) popup: u16,
    /// Whether the hint row would hold the answer to what is being typed, not the key hints.
    pub(crate) answers: bool,
    /// How many rows of the answer the person just asked for are above the top of the screen, 0 when none: the one dim
    /// line `↑ N lines above` is wanted until the next key.
    pub(crate) above: u16,
    /// Rows the live todo checklist wants (0 when no run works on a list).
    pub(crate) todo: u16,
    /// Rows of the streaming answer the checklist leaves it: 1 while an answer streams (its last row), else 0.
    pub(crate) answer: u16,
}

/// The rows of a menu that were given room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuShare {
    /// Rows for the options, `… N more` lines included (at most the options there are).
    pub(crate) options: u16,
    /// The title row is shown.
    pub(crate) title: bool,
    /// Preview/footer rows shown below the options (0 or 1).
    pub(crate) footer: u16,
    /// The blank row above.
    pub(crate) lead_blank: bool,
    /// The blank row below.
    pub(crate) trail_blank: bool,
}

impl MenuShare {
    /// All the rows the menu takes.
    pub(crate) fn rows(self) -> u16 {
        self.options
            + u16::from(self.title)
            + self.footer
            + u16::from(self.lead_blank)
            + u16::from(self.trail_blank)
    }
}

/// What each part of the live region gets. The sum of every field but `tail` and of the menu's rows is at most the
/// terminal's rows, and so is the sum of all of them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Shares {
    /// The status rule (0 or 1).
    pub(crate) status: u16,
    /// Composer rows shown, at least one.
    pub(crate) composer: u16,
    /// Approval card rows.
    pub(crate) card: u16,
    /// Running-tool rows.
    pub(crate) tools: u16,
    /// Thinking rows: the head and the text rows under it (0 with no thought shown).
    pub(crate) reasoning: u16,
    /// Rows of messages queued behind the running turn.
    pub(crate) queued: u16,
    /// Rows of the settling piece shown.
    pub(crate) settle: u16,
    /// The line that says rows of an answer are above the screen (0 or 1), over the status rule.
    pub(crate) note: u16,
    /// The hint row (0 or 1).
    pub(crate) hint: u16,
    /// What an open menu gets.
    pub(crate) menu: MenuShare,
    /// Rows given to an inline `/` or `@` popup above the status rule.
    pub(crate) popup: u16,
    /// Rows given to the todo checklist, above the popup.
    pub(crate) todo: u16,
    /// The blank row above the checklist (0 or 1).
    pub(crate) todo_blank: u16,
    /// Rows the streaming tail may take.
    pub(crate) tail: u16,
}

/// Shares out `wants.rows` rows by the priority in the module's head.
pub(crate) fn share(wants: &Wants) -> Shares {
    let rows = wants.rows;
    let status = u16::from(rows >= RULE_MIN_ROWS || (rows == 2 && wants.deciding));
    // One row stays free when the terminal has it: the second row of the priority (a menu's selected row, a card).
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
    // The card takes about half the terminal at most: the live region is drawn below the conversation, so a card as
    // tall as the screen scrolls the conversation into the scrollback, and once it is answered the screen is empty
    // above the composer. What does not fit is cut with a count, and `v` shows all of it.
    shares.card = take(wants.card.min((rows / 2).max(CARD_MIN_ROWS)));
    shares.note = take(u16::from(wants.above > 0));
    shares.tools = take(wants.tools.min(TOOL_ROWS));
    shares.queued = take(wants.queued.min(QUEUED_ROWS));
    shares.settle = take(wants.settle);
    if let Some(menu) = menu {
        let more = take(menu.options.saturating_sub(selected));
        let options = selected + more;
        // Only a menu that shows every option has room left for what sets it off.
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
            shares.popup = take(wants.popup.min(POPUP_MAX_ROWS));
        }
    }
    // The thinking rows are the last to get a row before the tail's leftover, so they are the first to lose one.
    shares.reasoning = take(wants.reasoning);
    // The todo checklist gives way first: what is left after every part above, less the streaming answer's last row.
    let keep = wants.answer;
    shares.todo = wants.todo.min(free.saturating_sub(keep));
    free -= shares.todo;
    shares.todo_blank = u16::from(shares.todo > 0 && rows >= BLANK_FROM && free > keep);
    free -= shares.todo_blank;
    shares.tail = free;
    shares
}

/// `… 3 more`, in the dim tone, indented as the options are.
pub(crate) fn more(count: usize, palette: Palette) -> Line {
    Line::styled(&format!("  … {count} more"), palette.style(Role::Dim))
}

/// [`more`], by the name the popups call it.
pub(crate) fn more_row(count: usize, palette: Palette) -> Line {
    more(count, palette)
}

/// [`span`] with one row an option, as the indices shown: the popups' window.
pub(crate) fn window_slice(count: usize, selected: usize, budget: usize) -> WindowSlice {
    let span = span(count, selected, budget, Cell::LINE);
    WindowSlice {
        start: span.first,
        end: span.first + span.shown,
        above: span.above,
        below: span.below,
    }
}

/// How many of `written` rows of an answer are above the screen when `room` rows are free for them above the live region:
/// the ones that do not fit, the top of the answer. 0 when all fit.
pub(crate) fn above_rows(written: u16, room: u16) -> u16 {
    written.saturating_sub(room)
}

/// `↑ 18 lines above`, in the dim tone, indented as the options are: the one line that says an answer is longer than the
/// screen.
pub(crate) fn above_line(count: u16, palette: Palette) -> Line {
    let noun = if count == 1 { "line" } else { "lines" };
    Line::styled(
        &format!("  ↑ {count} {noun} above"),
        palette.style(Role::Dim),
    )
}

/// Which options of a list show, and what is hidden: the result of [`span`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    /// The first option shown.
    pub(crate) first: usize,
    /// How many options are shown.
    pub(crate) shown: usize,
    /// The options hidden above, counted on the `… N more` line over the shown ones; 0 draws no line.
    pub(crate) above: usize,
    /// The options hidden below, counted on the line under the shown ones; 0 draws no line.
    pub(crate) below: usize,
}

/// How tall one option of a list is: `rows` rows, and `gap` blank rows between it and the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cell {
    /// The rows of an option.
    pub(crate) rows: usize,
    /// The blank rows between two options. The line that counts the hidden ones is set where the gap would be.
    pub(crate) gap: usize,
}

impl Cell {
    /// One row an option, none between them.
    pub(crate) const LINE: Cell = Cell { rows: 1, gap: 0 };
}

/// The options of `count` that show in `budget` rows when each is a [`Cell`] tall, with the one at `selected` always
/// among them: every option when they fit; otherwise a window that keeps the selected one in view and says what it
/// hides with a `… N more` line above and one below, each of them one of the `budget` rows. With room for one option
/// and a line only, and options hidden on both sides, the one line says how many are hidden in all. A budget that
/// cannot hold the selected option whole still shows it, cut by the screen, with no line.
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
    // The options that fit whole beside `markers` count lines.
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

/// The rows of `span` one row an option: the `… N more` line above, the shown options as `option` draws them, the line
/// below.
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

/// `options` in `budget` rows with the one at `selected` always among them ([`span`] with one row an option).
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
