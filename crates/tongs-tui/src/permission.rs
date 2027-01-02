use serde::{Deserialize, Serialize};

use crate::menu::{Mark, Rows, option_row};
use crate::msg::{Key, KeyCode, Mods};
use crate::style::{Palette, Role, Style};
use crate::text::{Line, first_fitting};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    Ask,
    Edits,
    Plan,
    All,
}

impl ApprovalMode {
    pub const MODES: [Self; 4] = [Self::Ask, Self::Edits, Self::Plan, Self::All];

    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Plan => "plan",
            Self::All => "all",
        }
    }

    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::MODES.into_iter().find(|mode| mode.word() == word)
    }

    #[must_use]
    pub const fn means(self) -> &'static str {
        match self {
            Self::Ask => "reads here; asks for edits, commands, MCP, outside",
            Self::Edits => "edits here; asks for commands, MCP, outside, protected paths",
            Self::Plan => "reads only, changes nothing",
            Self::All => "asks only about a frozen path or when a hook says so",
        }
    }

    const fn role(self) -> Role {
        match self {
            Self::Ask => Role::Dim,
            Self::Edits => Role::Accent,
            Self::Plan => Role::Cold,
            Self::All => Role::Warn,
        }
    }
}

pub(crate) fn cycles_mode(key: Key) -> bool {
    key.code == KeyCode::Tab
        && key.mods
            == Mods {
                shift: true,
                ctrl: false,
                alt: false,
            }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ModeShown {
    #[default]
    Hidden,
    Is(ApprovalMode),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SandboxShown {
    #[default]
    Quiet,
    Unconfined {
        reason: String,
    },
    Refused {
        reason: String,
    },
}

impl SandboxShown {
    pub(crate) fn forms(&self, palette: Palette) -> Vec<Line> {
        let (head, reason) = match self {
            Self::Quiet => return Vec::new(),
            Self::Unconfined { reason } => ("no sandbox", reason),
            Self::Refused { reason } => ("sandbox refused", reason),
        };
        let style = palette.style(Role::Warn).bold();
        let mut full = Line::styled(head, style);
        full.push_text(": ", palette.style(Role::Dim));
        full.push_text(reason, style);
        vec![full, Line::styled(head, style)]
    }
}

pub(crate) fn with_sandbox(
    forms: &[Line],
    mode: Option<Line>,
    room: u16,
    palette: Palette,
) -> Option<Line> {
    let mode_width = mode.as_ref().map_or(0, Line::width);
    let joiner = if mode.is_some() { SEPARATOR } else { 0 };
    let beside = forms
        .iter()
        .find(|form| form.width() + joiner + mode_width <= room);
    match (beside, mode) {
        (Some(word), Some(mode)) => {
            let mut line = word.clone();
            line.push_text(" · ", palette.style(Role::Faint));
            line.append(&mode);
            Some(line)
        }
        (Some(word), None) => Some(word.clone()),
        (None, mode) => forms
            .iter()
            .find(|form| form.width() <= room)
            .cloned()
            .or(mode),
    }
}

pub(crate) const SEPARATOR: u16 = 3;

// PIN(2026-12-11): the full form is 6 to 10 cells; at 40 columns it leaves the left words 25 to 29 of them.
const FULL_FORM_FROM: u16 = 40;

pub(crate) fn mode_forms(mode: ApprovalMode, palette: Palette) -> [Line; 2] {
    let style = if mode == ApprovalMode::Ask {
        palette.style(mode.role())
    } else {
        palette.style(mode.role()).bold()
    };
    let bare = Line::styled(mode.word(), style);
    let mut full = Line::styled("mode ", palette.style(Role::Dim));
    full.append(&bare);
    [full, bare]
}

// WHY: `all` alone beside a model's name does not read as the mode that runs everything, so it keeps the word before it.
pub(crate) fn mode_beside(mode: ApprovalMode, palette: Palette) -> Line {
    let [full, bare] = mode_forms(mode, palette);
    match mode {
        ApprovalMode::Ask => Line::styled(mode.word(), palette.style(Role::Text)),
        ApprovalMode::Edits | ApprovalMode::Plan => bare,
        ApprovalMode::All => full,
    }
}

pub(crate) fn mode_word(mode: ApprovalMode, palette: Palette) -> Line {
    let [_, bare] = mode_forms(mode, palette);
    if mode == ApprovalMode::Ask {
        Line::styled(mode.word(), palette.style(Role::Text))
    } else {
        bare
    }
}

pub(crate) fn mode_line(mode: ApprovalMode, width: u16, palette: Palette) -> Line {
    let [full, bare] = mode_forms(mode, palette);
    if width >= FULL_FORM_FROM { full } else { bare }
}

pub(crate) fn mode_fitting(mode: ApprovalMode, room: u16, palette: Palette) -> Option<Line> {
    mode_forms(mode, palette)
        .into_iter()
        .find(|form| form.width() <= room)
}

pub(crate) fn mode_index(mode: ApprovalMode) -> usize {
    ApprovalMode::MODES
        .iter()
        .position(|listed| *listed == mode)
        .unwrap_or(0)
}

pub(crate) fn offered_modes(all_allowed: bool, shown: ApprovalMode) -> Vec<ApprovalMode> {
    ApprovalMode::MODES
        .into_iter()
        .filter(|mode| *mode != ApprovalMode::All || all_allowed || shown == ApprovalMode::All)
        .collect()
}

fn mode_options(
    modes: &[ApprovalMode],
    mark: impl Fn(usize) -> Mark,
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    modes
        .iter()
        .copied()
        .enumerate()
        .map(|(index, mode)| {
            option_row(
                mark(index),
                mode.word(),
                5,
                None,
                mode.means(),
                width,
                palette,
            )
        })
        .collect()
}

fn mode_title(width: u16, palette: Palette) -> Line {
    let mut title = Line::styled("  ", Style::DEFAULT);
    title.push_text("mode", palette.style(Role::Text).bold());
    let mut full = title.clone();
    full.push_text(
        "  a rule, a hook or an earlier \"always\" can change this",
        palette.style(Role::Dim),
    );
    first_fitting([full, title], width)
}

pub(crate) fn mode_menu(
    shown: ApprovalMode,
    modes: &[ApprovalMode],
    cursor: usize,
    width: u16,
    palette: Palette,
) -> Rows {
    let in_force = Some(mode_index(shown));
    Rows {
        title: mode_title(width, palette),
        options: mode_options(
            modes,
            |index| Mark::of(index, cursor, in_force),
            width,
            palette,
        ),
        selected: cursor.min(modes.len().saturating_sub(1)),
        footer: None,
    }
}

pub(crate) fn mode_rows(
    shown: ApprovalMode,
    modes: &[ApprovalMode],
    width: u16,
    palette: Palette,
) -> Vec<Line> {
    let in_force = mode_index(shown);
    let mut rows = vec![mode_title(width, palette)];
    rows.extend(mode_options(
        modes,
        |index| {
            if index == in_force {
                Mark::InForce
            } else {
                Mark::Plain
            }
        },
        width,
        palette,
    ));
    rows
}

pub(crate) fn unknown_mode_refusal(word: &str, modes: &[ApprovalMode]) -> (String, String) {
    let words: Vec<&str> = modes.iter().map(|mode| mode.word()).collect();
    (
        format!("/mode {word}: not a mode"),
        format!("the modes are {}", words.join(", ")),
    )
}

pub(crate) fn no_modes_refusal() -> (String, String) {
    (
        "this chat has no permission modes".to_owned(),
        "a chat started with --no-tools has no tools to ask about".to_owned(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::style::{Depth, Theme};

    fn palette() -> Palette {
        Palette::new(Theme::Dark, Depth::TrueColor)
    }

    #[test]
    fn the_words_round_trip_and_nothing_else_parses() {
        for mode in ApprovalMode::MODES {
            assert_eq!(ApprovalMode::parse(mode.word()), Some(mode));
        }
        for bad in ["", "Ask", "edit", "plan ", "yolo"] {
            assert_eq!(ApprovalMode::parse(bad), None, "{bad:?} is not a mode");
        }
    }

    #[test]
    fn the_label_is_the_word_alone_on_a_narrow_row_and_says_mode_on_a_wide_one() {
        let plain = |mode, width| mode_line(mode, width, palette()).plain();
        assert_eq!(plain(ApprovalMode::Plan, 20), "plan");
        assert_eq!(plain(ApprovalMode::Plan, 39), "plan");
        assert_eq!(plain(ApprovalMode::Edits, 40), "mode edits");
    }

    #[test]
    fn every_mode_has_a_word_the_screen_can_read_without_colour() {
        let words: Vec<String> = ApprovalMode::MODES
            .map(|mode| mode_line(mode, 80, palette()).plain())
            .into();
        assert_eq!(words, ["mode ask", "mode edits", "mode plan", "mode all"]);
    }
}
