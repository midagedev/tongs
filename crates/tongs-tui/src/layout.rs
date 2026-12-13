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
//! 4. the card's other rows, the running tools, the thinking row, queued messages and the settling piece, in that
//!    order, then a menu's other rows as a window around the selected one ([`window`]), which says what it hides with
//!    one dim line `… N more` above and below, each counted in the rows;
//! 5. the hint row, from [`HINT_MIN_ROWS`] rows up, or from [`ANSWER_MIN_ROWS`] when it holds the answer to what is
//!    being typed;
//! 6. a menu's title, then the blank row that sets it off above and the one below;
//! 7. the streaming tail, with what is left.
//!
//! Under [`RULE_MIN_ROWS`] rows the input line stands alone: the rule has no row, and a card's one-row question is
//! the one thing that takes the second row of two (the person must read what they are asked).

use crate::style::{Palette, Role};
use crate::text::Line;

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
/// A terminal this tall or taller has a status rule over the composer.
pub(crate) const RULE_MIN_ROWS: u16 = 3;
/// A terminal this tall or taller has the hint row for the answer to what is being typed (a command's completion, a file,
/// a search), which is worth a row before the key hints are.
pub(crate) const ANSWER_MIN_ROWS: u16 = 4;

/// What an open menu wants: its option rows (the selected one among them), a title, and the blank rows around it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuWant {
    /// How many option rows there are.
    pub(crate) options: u16,
    /// Whether it has a title row.
    pub(crate) title: bool,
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
    /// Whether a thinking row is wanted.
    pub(crate) reasoning: bool,
    /// Queued messages.
    pub(crate) queued: u16,
    /// The settling piece's rows.
    pub(crate) settle: u16,
    /// An open menu.
    pub(crate) menu: Option<MenuWant>,
    /// Whether the hint row would hold the answer to what is being typed, not the key hints.
    pub(crate) answers: bool,
}

/// The rows of a menu that were given room.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MenuShare {
    /// Rows for the options, `… N more` lines included (at most the options there are).
    pub(crate) options: u16,
    /// The title row is shown.
    pub(crate) title: bool,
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
    /// A thinking row (0 or 1).
    pub(crate) reasoning: u16,
    /// Rows of messages queued behind the running turn.
    pub(crate) queued: u16,
    /// Rows of the settling piece shown.
    pub(crate) settle: u16,
    /// The hint row (0 or 1).
    pub(crate) hint: u16,
    /// What an open menu gets.
    pub(crate) menu: MenuShare,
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
    shares.tools = take(wants.tools.min(TOOL_ROWS));
    shares.reasoning = take(u16::from(wants.reasoning));
    shares.queued = take(wants.queued.min(QUEUED_ROWS));
    shares.settle = take(wants.settle);
    if let Some(menu) = menu {
        let more = take(menu.options.saturating_sub(selected));
        let options = selected + more;
        // Only a menu that shows every option has room left for what sets it off.
        let whole = options == menu.options;
        shares.hint = take(u16::from(rows >= hint_from));
        let title = whole && menu.title && take(1) == 1;
        let lead_blank = title && menu.lead_blank && take(1) == 1;
        let trail_blank = title && menu.trail_blank && take(1) == 1;
        shares.menu = MenuShare {
            options,
            title,
            lead_blank,
            trail_blank,
        };
    } else {
        shares.hint = take(u16::from(rows >= hint_from));
    }
    shares.tail = free;
    shares
}

/// `… 3 more`, in the dim tone, indented as the options are.
fn more(count: usize, palette: Palette) -> Line {
    Line::styled(&format!("  … {count} more"), palette.style(Role::Dim))
}

/// `options` in `budget` rows with the one at `selected` always among them: every option when they fit; otherwise a
/// window that keeps the selected one in view and says what it hides with a `… N more` line above and one below, each
/// of them one of the `budget` rows. With two rows and options hidden on both sides, the one line says how many are
/// hidden in all.
pub(crate) fn window(
    options: &[Line],
    selected: usize,
    budget: usize,
    palette: Palette,
) -> Vec<Line> {
    let count = options.len();
    if budget == 0 || count == 0 {
        return Vec::new();
    }
    if budget >= count {
        return options.to_vec();
    }
    let selected = selected.min(count - 1);
    let show = |from: usize, to: usize| options.get(from..to).unwrap_or(&[]).to_vec();
    let one = budget - 1;
    if one > 0 && selected < one {
        let mut lines = show(0, one);
        lines.push(more(count - one, palette));
        return lines;
    }
    if one > 0 && selected >= count - one {
        let mut lines = vec![more(count - one, palette)];
        lines.extend(show(count - one, count));
        return lines;
    }
    if one == 0 {
        return show(selected, selected + 1);
    }
    if budget == 2 {
        let mut lines = show(selected, selected + 1);
        lines.push(more(count - 1, palette));
        return lines;
    }
    let both = budget - 2;
    let start = selected.saturating_sub(both / 2).min(count - both);
    let mut lines = vec![more(start, palette)];
    lines.extend(show(start, start + both));
    lines.push(more(count - start - both, palette));
    lines
}

#[cfg(test)]
mod tests;
