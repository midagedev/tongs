//! The menu a command opens over the status rule, as one type for every command that has one.
//!
//! `/mode` (the modes) and `/model` (the engines of the config file) answer with a list the person chooses from, not rows
//! that go into the transcript at once. What they share is here: the rows a menu draws ([`Rows`], one option row a
//! choice, the cursor marked `▸` and the choice in force marked `✓`), the open menu's cursor ([`OpenMenu`]: up and down
//! move it and stop at the ends, so a key is never a surprise at the first or the last option) and what Enter chose
//! ([`Choice`]). What each command lists, and what choosing does, is that command's own: [`crate::permission`] has the
//! modes and [`crate::slash::rows`] the engines. How many rows a short terminal gives a menu is [`crate::layout`]'s.
//!
//! The keys while a menu is open and the composer is empty: Up and Down move the cursor, Enter chooses, Esc closes (the
//! menu then goes into the transcript whole, as the answer of the command), and Shift-Tab still cycles the mode, which
//! moves the cursor of an open `/mode` menu with the mode in force. The hint row says so ([`HOW_TO`]) in the rows it has.

use crate::permission::ApprovalMode;
use crate::style::{Palette, Role, Style};
use crate::text::Line;
use crate::width::{clean, display_width};

/// The keys of a menu that has them, as the hint row names them.
pub(crate) const HOW_TO: [(&str, &str); 3] = [("↑↓", "move"), ("⏎", "choose"), ("esc", "close")];

/// What a menu lists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    /// `/mode`: the four permission modes.
    Mode,
    /// `/model`: the engines of the config file.
    Engine,
    /// `/theme`: the colour schemes, each previewed as the cursor reaches it.
    Theme {
        /// The palette in force when the menu opened: Esc goes back to it.
        saved: Palette,
    },
}

impl Kind {
    /// Whether the menu has a row under its options (the theme's preview of code, a diff and the cache marks).
    pub(crate) fn has_footer(self) -> bool {
        match self {
            Kind::Theme { .. } => true,
            Kind::Mode | Kind::Engine => false,
        }
    }
}

/// The menu that is open: what it lists, which option the cursor is on, and whether a blank row sets it off from the prose
/// above it. It holds no rows: they are drawn from what the host last said, at the width and palette of the moment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenMenu {
    /// What it lists.
    pub(crate) kind: Kind,
    /// The option the cursor is on, an index into what the kind lists (kept inside it when it is drawn).
    pub(crate) cursor: usize,
    /// Whether a blank row sets it off from the prose above it.
    pub(crate) lead_blank: bool,
}

impl OpenMenu {
    /// The cursor one option up, stopping at the first, in a list of `len` options.
    #[must_use]
    pub(crate) fn up(self, len: usize) -> OpenMenu {
        OpenMenu {
            cursor: self.cursor.min(len.saturating_sub(1)).saturating_sub(1),
            ..self
        }
    }

    /// The cursor one option down, stopping at the last, in a list of `len` options.
    #[must_use]
    pub(crate) fn down(self, len: usize) -> OpenMenu {
        OpenMenu {
            cursor: (self.cursor + 1).min(len.saturating_sub(1)),
            ..self
        }
    }
}

/// What Enter chose in an open menu: what typing the same command with the option's name would have asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    /// `/mode NAME`.
    Mode(ApprovalMode),
    /// `/model NAME`.
    Engine(String),
    /// This colour scheme, which the preview already shows.
    Theme,
}

/// What a menu draws: a title that names what is in force, one option row a choice, and the option the cursor is on.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Rows {
    /// `mode edits`.
    pub(crate) title: Line,
    /// One row a choice.
    pub(crate) options: Vec<Line>,
    /// The index of the option the cursor is on among the options.
    pub(crate) selected: usize,
    /// A row under the options, shown when the terminal has room for it.
    pub(crate) footer: Option<Line>,
}

/// How an option row is marked in its first two cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    /// The cursor is on it: `▸`.
    Cursor,
    /// It is the one in force and the cursor is elsewhere: `✓`.
    InForce,
    /// Neither.
    Plain,
}

impl Mark {
    /// The mark of option `index` with the cursor on `cursor` and the choice in force at `in_force`, when one is.
    pub(crate) fn of(index: usize, cursor: usize, in_force: Option<usize>) -> Mark {
        if index == cursor {
            Mark::Cursor
        } else if in_force == Some(index) {
            Mark::InForce
        } else {
            Mark::Plain
        }
    }

    const fn glyph(self) -> &'static str {
        match self {
            Mark::Cursor => "▸ ",
            Mark::InForce => "✓ ",
            Mark::Plain => "  ",
        }
    }
}

/// An option row: set in by two cells as `/help`'s rows are, the mark, the name (padded to `name_cells` so what it says
/// lines up under the others') and what it means in ash, the whole cut to `width`.
pub(crate) fn option_row(
    mark: Mark,
    name: &str,
    name_cells: u16,
    says: &str,
    width: u16,
    palette: Palette,
) -> Line {
    let name = clean(name);
    let pad = usize::from(name_cells.saturating_sub(display_width(&name)));
    let mut line = Line::styled("  ", Style::DEFAULT);
    line.push_text(
        &format!("{}{name}{}", mark.glyph(), " ".repeat(pad)),
        palette.style(Role::Text),
    );
    if !says.is_empty() {
        line.push_text(&format!(" {says}"), palette.style(Role::Dim));
    }
    line.truncated(width)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn menu(cursor: usize) -> OpenMenu {
        OpenMenu {
            kind: Kind::Mode,
            cursor,
            lead_blank: false,
        }
    }

    #[test]
    fn the_cursor_moves_one_option_and_stops_at_both_ends() {
        assert_eq!(menu(0).up(4).cursor, 0, "up from the first stays");
        assert_eq!(menu(3).down(4).cursor, 3, "down from the last stays");
        assert_eq!(menu(1).up(4).cursor, 0);
        assert_eq!(menu(1).down(4).cursor, 2);
        // A list that shrank under the cursor (the engines were told again) pulls it in on the next key.
        assert_eq!(menu(9).up(4).cursor, 2);
        assert_eq!(menu(9).down(4).cursor, 3);
        assert_eq!(
            menu(5).up(0).cursor,
            0,
            "an empty list has no cursor to move"
        );
        assert_eq!(menu(5).down(0).cursor, 0);
    }

    #[test]
    fn a_row_marks_the_cursor_over_the_choice_in_force() {
        assert_eq!(Mark::of(2, 2, Some(2)), Mark::Cursor);
        assert_eq!(Mark::of(2, 1, Some(2)), Mark::InForce);
        assert_eq!(Mark::of(0, 1, Some(2)), Mark::Plain);
        assert_eq!(Mark::of(0, 1, None), Mark::Plain);
    }
}
