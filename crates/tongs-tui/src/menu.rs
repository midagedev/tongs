//! The menu a command opens over the status rule, as one type for every command that has one.
//!
//! `/mode` (the modes), `/model` (the engines of the config file) and `/theme` (the colour schemes) answer with a list
//! the person chooses from, not rows that go into the transcript at once. What they share is here: the rows a menu
//! draws ([`Rows`], one option row a choice, built by [`option_row`] alone: the cursor marked `▸` on the selected band
//! and the choice in force marked `✓`), the open menu's cursor ([`OpenMenu`]: up and down move it and stop at the ends,
//! so a key is never a surprise at the first or the last option) and what Enter chose ([`Choice`]). What each command
//! lists, and what choosing does, is that command's own: [`crate::permission`] has the modes and [`crate::slash::rows`]
//! the engines and the schemes. How many rows a short terminal gives a menu is [`crate::layout`]'s.
//!
//! The keys while a menu is open and the composer is empty: Up and Down move the cursor, Enter chooses, Esc closes (the
//! menu then goes into the transcript whole, as the answer of the command; the theme's Esc goes back to the scheme it
//! opened on), and Shift-Tab still cycles the mode, which moves the cursor of an open `/mode` menu with the mode in
//! force. The hint row says so ([`how_to`], by the menu's kind) in the rows it has.

use crate::permission::ApprovalMode;
use crate::style::{Palette, Role, Style, Tint};
use crate::text::Line;
use crate::width::{clean, display_width};

/// The keys of the `/mode` and `/model` menus, as the hint row names them: Esc closes, and the menu goes into the
/// transcript.
const HOW_TO_CHOOSE: [(&str, &str); 3] = [("↑↓", "move"), ("⏎", "choose"), ("esc", "close")];

/// The keys of the `/theme` menu: Tab flips dark and light, and Esc cancels, since it puts the scheme back.
const HOW_TO_THEME: [(&str, &str); 4] = [
    ("↑↓", "move"),
    ("tab", "dark/light"),
    ("⏎", "choose"),
    ("esc", "cancel"),
];

/// The keys of a menu of `kind` that has them, as the hint row names them: what its keys do.
pub(crate) const fn how_to(kind: Kind) -> &'static [(&'static str, &'static str)] {
    match kind {
        Kind::Mode | Kind::Engine => &HOW_TO_CHOOSE,
        Kind::Theme { .. } => &HOW_TO_THEME,
    }
}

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
    /// The cursor is on it: `▸`, on the selected band across the width.
    Cursor,
    /// It is the one in force and the cursor is elsewhere: `✓`.
    InForce,
    /// It is the one in force in an answer written to the transcript, which has no cursor: `▸`, and no band, since
    /// nothing in the transcript is selected.
    Answered,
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
            Mark::Cursor | Mark::Answered => "▸ ",
            Mark::InForce => "✓ ",
            Mark::Plain => "  ",
        }
    }
}

/// An option row, the one look of every menu: set in by two cells as `/help`'s rows are, the mark, the name (padded to
/// `name_cells` so what follows lines up under the others'), the `middle` segment when the menu has one (`/theme`'s
/// swatches, built by the caller; set off by two cells on each side) and what it means in ash, the whole cut to `width`.
/// The row the cursor is on is the selected one: `▸` in the accent and the name in bold, on the selected tint across the
/// whole width. A terminal that draws no surfaces has the `▸` alone.
pub(crate) fn option_row(
    mark: Mark,
    name: &str,
    name_cells: u16,
    middle: Option<&Line>,
    says: &str,
    width: u16,
    palette: Palette,
) -> Line {
    let picked = mark == Mark::Cursor;
    let (space, mark_style, name_style, says_style) = if picked {
        (
            palette.surface_style(Tint::Selected),
            palette.on(Role::Accent, Tint::Selected).bold(),
            palette.on(Role::Text, Tint::Selected).bold(),
            palette.on(Role::Dim, Tint::Selected),
        )
    } else {
        (
            Style::DEFAULT,
            palette.style(Role::Text),
            palette.style(Role::Text),
            palette.style(Role::Dim),
        )
    };
    let name = clean(name);
    let pad = usize::from(name_cells.saturating_sub(display_width(&name)));
    let mut line = Line::styled("  ", space);
    line.push_text(mark.glyph(), mark_style);
    line.push_text(&name, name_style);
    line.push_text(&" ".repeat(pad), space);
    if let Some(middle) = middle {
        line.push_text("  ", space);
        line.append(middle);
    }
    if !says.is_empty() {
        let gap = if middle.is_some() { "  " } else { " " };
        line.push_text(&format!("{gap}{says}"), says_style);
    }
    let mut line = line.truncated(width);
    if picked {
        line.pad_surface(width, Tint::Selected, palette);
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::Engine;
    use crate::permission::mode_menu;
    use crate::slash::rows::{engine_menu, theme_menu};
    use crate::style::{Color, Depth, Scheme, Theme};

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

    fn dark() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    /// The first span of `line` whose text is `text`.
    fn span<'a>(line: &'a Line, text: &str) -> &'a crate::text::Span {
        line.spans()
            .iter()
            .find(|span| span.text() == text)
            .unwrap_or_else(|| panic!("the row has a span `{text}`: {:?}", line.plain()))
    }

    #[test]
    fn the_three_menus_draw_the_cursor_row_with_one_look() {
        // 2026-12-13: written with the quieting pass. `/mode` and `/model` drew the cursor as a bare `▸`; only `/theme`
        // had the selected band, drawn by hand. FAIL-first: `option_row` made no band and no bold name.
        let palette = dark();
        let width = 60;
        let engines: Vec<Engine> = ["fast", "local", "zai"]
            .map(|name| Engine {
                name: name.to_owned(),
            })
            .to_vec();
        let menus = [
            (
                "/mode",
                mode_menu(ApprovalMode::Edits, 2, width, palette),
                "plan",
            ),
            (
                "/model",
                engine_menu(
                    ("qwen-27b", "bloomery", Some("local")),
                    &engines,
                    2,
                    width,
                    palette,
                ),
                "zai",
            ),
            (
                "/theme",
                theme_menu(width, palette, 2),
                Scheme::ALL[2].word(),
            ),
        ];
        let selected = palette.tint(Tint::Selected);
        for (what, menu, name) in &menus {
            let row = menu.options.get(menu.selected).expect("the cursor's row");
            assert_eq!(
                row.width(),
                width,
                "{what}: the cursor's row is the selected band across the whole width"
            );
            assert!(
                row.plain().starts_with(&format!("  ▸ {name}")),
                "{what}: the cursor's row starts with the mark and the name: {:?}",
                row.plain()
            );
            assert_eq!(
                span(row, "▸ ").style(),
                palette.on(Role::Accent, Tint::Selected).bold(),
                "{what}: the mark is the accent, bold, on the band"
            );
            assert_eq!(
                span(row, name).style(),
                palette.on(Role::Text, Tint::Selected).bold(),
                "{what}: the name is the text tone, bold, on the band"
            );
            assert_eq!(
                row.spans().first().map(|span| span.style().bg),
                Some(selected),
                "{what}: the indent is on the band too"
            );
            assert_eq!(
                row.spans().last().map(|span| span.style().bg),
                Some(selected),
                "{what}: the band runs to the width"
            );
            for (index, other) in menu.options.iter().enumerate() {
                if index != menu.selected {
                    assert!(
                        other
                            .spans()
                            .iter()
                            .all(|span| span.style().bg == Color::Default),
                        "{what}: row {index} is not selected and has no band: {:?}",
                        other.plain()
                    );
                }
            }
        }
        // The choice in force, with the cursor elsewhere, keeps the `✓` and no band.
        let (_, mode, _) = &menus[0];
        let forced = mode.options.get(1).expect("the mode in force");
        assert!(
            forced.plain().starts_with("  ✓ edits"),
            "{:?}",
            forced.plain()
        );
        assert!(
            forced
                .spans()
                .iter()
                .all(|span| span.style().bg == Color::Default),
            "the `✓` row has no band"
        );
    }

    #[test]
    fn a_surface_less_palette_has_the_mark_alone() {
        // No colour, or a palette with surfaces off: the `▸` is the cursor, and no cell is tinted or padded.
        let palette = dark().with_surfaces(false);
        let row = option_row(Mark::Cursor, "plan", 5, None, "nothing runs", 60, palette);
        assert!(
            row.plain().starts_with("  ▸ plan"),
            "the mark is there: {:?}",
            row.plain()
        );
        assert!(
            row.width() < 60
                && row
                    .spans()
                    .iter()
                    .all(|span| span.style().bg == Color::Default),
            "and nothing is tinted or padded: {:?}",
            row.plain()
        );
    }

    #[test]
    fn the_theme_menus_title_names_what_is_in_force_and_no_key() {
        let palette = dark();
        let title = theme_menu(80, palette, 0).title.plain();
        assert_eq!(
            title,
            format!(
                "  theme {} ({})",
                palette.scheme().word(),
                palette.theme().word()
            ),
            "the title is the word, the scheme and the theme"
        );
        for key in ["tab", "⏎", "esc", "·", "apply", "cancel"] {
            assert!(
                !title.contains(key),
                "the keys are the hint row's, not the title's: {title:?}"
            );
        }
    }

    #[test]
    fn each_menu_names_its_own_keys_and_the_themes_include_tab_and_cancel() {
        let theme = Kind::Theme { saved: dark() };
        let joined = |kind| {
            how_to(kind)
                .iter()
                .map(|(key, does)| format!("{key} {does}"))
                .collect::<Vec<_>>()
                .join("  ")
        };
        assert_eq!(joined(Kind::Mode), "↑↓ move  ⏎ choose  esc close");
        assert_eq!(joined(Kind::Engine), "↑↓ move  ⏎ choose  esc close");
        assert_eq!(
            joined(theme),
            "↑↓ move  tab dark/light  ⏎ choose  esc cancel",
            "Esc reverts the theme, so it says cancel, and Tab flips dark and light"
        );
    }

    #[test]
    fn a_row_marks_the_cursor_over_the_choice_in_force() {
        assert_eq!(Mark::of(2, 2, Some(2)), Mark::Cursor);
        assert_eq!(Mark::of(2, 1, Some(2)), Mark::InForce);
        assert_eq!(Mark::of(0, 1, Some(2)), Mark::Plain);
        assert_eq!(Mark::of(0, 1, None), Mark::Plain);
    }
}
