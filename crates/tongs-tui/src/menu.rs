use crate::permission::ApprovalMode;
use crate::style::{Palette, Role, Style, Tint};
use crate::text::Line;
use crate::width::{clean, display_width};

const HOW_TO_CHOOSE: [(&str, &str); 3] = [("↑↓", "move"), ("⏎", "choose"), ("esc", "close")];

const HOW_TO_THEME: [(&str, &str); 4] = [
    ("↑↓", "move"),
    ("tab", "dark/light"),
    ("⏎", "choose"),
    ("esc", "close"),
];

pub(crate) const fn how_to(kind: Kind) -> &'static [(&'static str, &'static str)] {
    match kind {
        Kind::Mode | Kind::Engine => &HOW_TO_CHOOSE,
        Kind::Theme { .. } => &HOW_TO_THEME,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Mode,
    Engine,
    Theme { saved: Palette },
}

impl Kind {
    pub(crate) fn has_footer(self) -> bool {
        match self {
            Kind::Theme { .. } => true,
            Kind::Mode | Kind::Engine => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OpenMenu {
    pub(crate) kind: Kind,
    pub(crate) cursor: usize,
    pub(crate) lead_blank: bool,
}

impl OpenMenu {
    #[must_use]
    pub(crate) fn up(self, len: usize) -> OpenMenu {
        OpenMenu {
            cursor: self.cursor.min(len.saturating_sub(1)).saturating_sub(1),
            ..self
        }
    }

    #[must_use]
    pub(crate) fn down(self, len: usize) -> OpenMenu {
        OpenMenu {
            cursor: (self.cursor + 1).min(len.saturating_sub(1)),
            ..self
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Mode(ApprovalMode),
    Engine(String),
    Theme,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Rows {
    pub(crate) title: Line,
    pub(crate) options: Vec<Line>,
    pub(crate) selected: usize,
    pub(crate) footer: Option<Line>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Cursor,
    CursorInForce,
    InForce,
    Plain,
}

const IN_USE: &str = "in use";

const LEAST_SAID: u16 = 6;

impl Mark {
    pub(crate) fn of(index: usize, cursor: usize, in_force: Option<usize>) -> Mark {
        match (index == cursor, in_force == Some(index)) {
            (true, true) => Mark::CursorInForce,
            (true, false) => Mark::Cursor,
            (false, true) => Mark::InForce,
            (false, false) => Mark::Plain,
        }
    }

    pub(crate) const fn picked(self) -> bool {
        match self {
            Mark::Cursor | Mark::CursorInForce => true,
            Mark::InForce | Mark::Plain => false,
        }
    }

    const fn in_force(self) -> bool {
        match self {
            Mark::CursorInForce | Mark::InForce => true,
            Mark::Cursor | Mark::Plain => false,
        }
    }

    const fn glyph(self) -> &'static str {
        if self.picked() { "▸ " } else { "  " }
    }
}

pub(crate) fn option_row(
    mark: Mark,
    name: &str,
    name_cells: u16,
    middle: Option<&Line>,
    says: &str,
    width: u16,
    palette: Palette,
) -> Line {
    let picked = mark.picked();
    let (space, accent, name_style, says_style) = if picked {
        (
            palette.surface_style(Tint::Selected),
            palette.on(Role::Accent, Tint::Selected).bold(),
            palette.on(Role::Text, Tint::Selected).bold(),
            palette.on(Role::Dim, Tint::Selected),
        )
    } else {
        (
            Style::DEFAULT,
            palette.style(Role::Accent).bold(),
            palette.style(Role::Text),
            palette.style(Role::Dim),
        )
    };
    let name = clean(name);
    let pad = usize::from(name_cells.saturating_sub(display_width(&name)));
    let mut line = Line::styled("  ", space);
    line.push_text(mark.glyph(), accent);
    line.push_text(&name, name_style);
    line.push_text(&" ".repeat(pad), space);
    if let Some(middle) = middle {
        line.push_text("  ", space);
        line.append(middle);
    }
    let word = if mark.in_force() {
        display_width(IN_USE) + 2
    } else {
        0
    };
    let room = width.saturating_sub(word);
    if !says.is_empty() && line.width() + LEAST_SAID < room {
        line.push_text(&format!("  {says}"), says_style);
    }
    let mut line = if mark.in_force() {
        let mut kept = line.truncated(room);
        kept.push_text("  ", space);
        kept.push_text(IN_USE, accent);
        kept.truncated(width)
    } else {
        line.truncated(width)
    };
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

    fn span<'a>(line: &'a Line, text: &str) -> &'a crate::text::Span {
        line.spans()
            .iter()
            .find(|span| span.text() == text)
            .unwrap_or_else(|| panic!("the row has a span `{text}`: {:?}", line.plain()))
    }

    #[test]
    fn the_three_menus_draw_the_cursor_row_with_one_look() {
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
                mode_menu(ApprovalMode::Edits, &ApprovalMode::MODES, 2, width, palette),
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
        let (_, mode, _) = &menus[0];
        let forced = mode.options.get(1).expect("the mode in force");
        assert!(
            forced.plain().starts_with("    edits") && forced.plain().ends_with("  in use"),
            "{:?}",
            forced.plain()
        );
        assert!(
            forced
                .spans()
                .iter()
                .all(|span| span.style().bg == Color::Default),
            "the row in use has no band"
        );
    }

    #[test]
    fn the_row_in_use_says_so_at_every_width_that_holds_the_words_and_cuts_its_sentence_first() {
        let row = |mark, width| {
            option_row(
                mark,
                "edits",
                5,
                None,
                ApprovalMode::Edits.means(),
                width,
                dark(),
            )
            .plain()
        };
        assert_eq!(
            row(Mark::InForce, 80),
            "    edits  edits files here; protected paths, commands and MCP calls ask  in use"
        );
        assert_eq!(row(Mark::InForce, 30), "    edits  edits file…  in use");
        assert_eq!(row(Mark::CursorInForce, 17), "  ▸ edits  in use");
        assert!(!row(Mark::Cursor, 80).contains("in use"));
        for width in 0..=90 {
            for mark in [Mark::CursorInForce, Mark::InForce] {
                let row = row(mark, width).trim_end().to_owned();
                assert!(display_width(&row) <= width, "{width}: {row:?}");
                assert!(width < 8 || row.ends_with("in use"), "{width}: {row:?}");
            }
        }
    }

    #[test]
    fn a_surface_less_palette_has_the_mark_alone() {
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
    fn each_menu_names_its_own_keys_and_the_themes_include_tab_and_close() {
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
            "↑↓ move  tab dark/light  ⏎ choose  esc close",
            "every menu says close for Esc, and Tab flips dark and light"
        );
    }

    #[test]
    fn a_row_marks_the_cursor_and_the_choice_in_force_apart() {
        assert_eq!(Mark::of(2, 2, Some(2)), Mark::CursorInForce);
        assert_eq!(Mark::of(2, 2, Some(1)), Mark::Cursor);
        assert_eq!(Mark::of(2, 1, Some(2)), Mark::InForce);
        assert_eq!(Mark::of(0, 1, Some(2)), Mark::Plain);
        assert_eq!(Mark::of(0, 1, None), Mark::Plain);
    }
}
