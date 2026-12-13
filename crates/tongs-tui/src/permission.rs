//! The permission mode as the screen knows it: the four words, what the status rule says of the one in force and of the
//! sandbox beside it, and the rows `/mode` answers with. The UI holds no policy: the host owns the mode and tells the UI which one is in force
//! ([`crate::UiEvent::ModeIs`]); the UI asks for a change ([`crate::Effect::CycleMode`], [`crate::Effect::SetMode`]).

use serde::{Deserialize, Serialize};

use crate::layout::Menu;
use crate::msg::{Key, KeyCode, Mods};
use crate::style::{Palette, Role, Style, Tint};
use crate::text::Line;

/// How much the chat may do without asking. The words are the ones a person types (`/mode edits`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalMode {
    /// Everything but a read asks. The default.
    Ask,
    /// A file write or move inside the work folder runs without asking; a command and an MCP call still ask.
    Edits,
    /// Nothing that changes anything runs, and nobody is asked: the model is told the chat is in plan mode.
    Plan,
    /// Nothing asks. The chat must have been started to allow it.
    All,
}

impl ApprovalMode {
    /// The modes, in the order the cycle and `/mode` list them.
    pub const MODES: [Self; 4] = [Self::Ask, Self::Edits, Self::Plan, Self::All];

    /// The word of the mode.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Edits => "edits",
            Self::Plan => "plan",
            Self::All => "all",
        }
    }

    /// The mode `word` names, when it names one: lower case, exactly as [`ApprovalMode::word`] writes it.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        Self::MODES.into_iter().find(|mode| mode.word() == word)
    }

    /// What the mode lets the chat do, in a phrase.
    #[must_use]
    pub const fn means(self) -> &'static str {
        match self {
            Self::Ask => "asks before anything that changes something",
            Self::Edits => "writes and moves in the folder run; commands and MCP calls ask",
            Self::Plan => "nothing that changes anything runs, and nothing asks",
            Self::All => "nothing asks",
        }
    }

    /// The colour of the mode's word: the word says it, the colour only helps.
    const fn role(self) -> Role {
        match self {
            Self::Ask => Role::Dim,
            Self::Edits => Role::Accent,
            Self::Plan => Role::Cold,
            Self::All => Role::Warn,
        }
    }
}

/// Whether `key` is Shift-Tab: the one key that cycles the mode, with no other modifier.
pub(crate) fn cycles_mode(key: Key) -> bool {
    key.code == KeyCode::Tab
        && key.mods
            == Mods {
                shift: true,
                ctrl: false,
                alt: false,
            }
}

/// What the status rule says of the mode: nothing when the host offers none (a chat with no tools has nothing to ask
/// about), or the mode in force.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ModeShown {
    /// The host has not said: the chat has no modes (`--no-tools`), or no session has opened yet.
    #[default]
    Hidden,
    /// The host said this one is in force.
    Is(ApprovalMode),
}

/// What the status rule says of the sandbox that holds the `shell` tool's commands to the work folder: nothing while it
/// works or was switched off by the person, and loudly, by name, when this machine could not give it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SandboxShown {
    /// Nothing to say: the sandbox works, the person asked for none, or the chat has no tools.
    #[default]
    Quiet,
    /// Nothing was asked, the machine cannot enforce the default, and commands run unconfined: `no sandbox` and why.
    Unconfined {
        /// The named reason (`sandbox_kernel_too_old`), as the core names it.
        reason: String,
    },
    /// The sandbox was asked for by name, the machine cannot enforce it, and no command runs: `sandbox refused` and why.
    Refused {
        /// The named reason, as the core names it.
        reason: String,
    },
}

impl SandboxShown {
    /// The status rule's words for this state, widest first: `no sandbox: sandbox_kernel_too_old`, then `no sandbox`.
    /// Empty when there is nothing to say. Never faint: the words are the signal, so they read on a screen with no colour.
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

/// The right end of the status rule: the sandbox's words (`forms`, widest first) beside the mode label, in `room` cells.
/// The longest sandbox form that fits beside the label is used. A row too narrow for both keeps the sandbox's words and
/// drops the mode word (a commands-unconfined state is the one to read, and `/mode` still names the mode); a row too
/// narrow for even the short form keeps the label alone. The reserve the caller keeps for the shortest form is what
/// makes the words stay on a narrow row.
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

/// The cells of ` · ` between the sandbox's words and the mode word.
pub(crate) const SEPARATOR: u16 = 3;

/// The width from which the status rule says `mode ask` and not `ask`.
// PIN(2026-12-11): the full form is 6 to 10 cells; at 40 columns it leaves the left words 25 to 29 of them.
const FULL_FORM_FROM: u16 = 40;

/// The status rule's right end for `mode`, in the forms it can take, widest first: `mode edits`, then `edits`. Never
/// faint: the word is the signal, so it reads on a screen with no colour.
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

/// The form of the label a row of `width` cells carries when nothing else claims the row: `mode edits` from
/// [`FULL_FORM_FROM`] columns, the word alone below.
pub(crate) fn mode_line(mode: ApprovalMode, width: u16, palette: Palette) -> Line {
    let [full, bare] = mode_forms(mode, palette);
    if width >= FULL_FORM_FROM { full } else { bare }
}

/// The widest form of the label that fits in `room` cells, when one does.
pub(crate) fn mode_fitting(mode: ApprovalMode, room: u16, palette: Palette) -> Option<Line> {
    mode_forms(mode, palette)
        .into_iter()
        .find(|form| form.width() <= room)
}

/// The index of `mode` in [`ApprovalMode::MODES`].
pub(crate) fn mode_index(mode: ApprovalMode) -> usize {
    ApprovalMode::MODES
        .iter()
        .position(|candidate| *candidate == mode)
        .unwrap_or(0)
}

/// `/mode`'s interactive menu for the mode in force, with `cursor` highlighted (`Tint::Selected` when surfaces are on),
/// each row cut to `width`.
pub(crate) fn mode_menu(shown: ApprovalMode, cursor: usize, width: u16, palette: Palette) -> Menu {
    let cursor = cursor.min(ApprovalMode::MODES.len().saturating_sub(1));
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let mut title = Line::styled("  ", Style::DEFAULT);
    title.push_text("mode", ash);
    title.push_text(&format!(" {}", shown.word()), text.bold());
    let title = title.truncated(width);
    let options = ApprovalMode::MODES
        .into_iter()
        .enumerate()
        .map(|(idx, mode)| {
            let picked = idx == cursor;
            let active = mode == shown;
            let mark = if picked { "▸ " } else { "  " };
            let (lead_style, word_style, desc_style) = if picked {
                (
                    palette.on(Role::Accent, Tint::Selected).bold(),
                    palette.on(Role::Text, Tint::Selected).bold(),
                    palette.on(Role::Dim, Tint::Selected),
                )
            } else {
                (Style::DEFAULT, text, ash)
            };
            let mut line = Line::styled("  ", if picked { lead_style } else { Style::DEFAULT });
            line.push_text(mark, lead_style);
            line.push_text(&format!("{:<5}", mode.word()), word_style);
            line.push_text(&format!(" {}", mode.means()), desc_style);
            if active && !picked {
                line.push_text(" (active)", palette.style(Role::Accent));
            }
            let mut line = line.truncated(width);
            if picked {
                line.pad_surface(width, Tint::Selected, palette);
            }
            line
        })
        .collect();
    Menu {
        title,
        options,
        selected: cursor,
        footer: None,
    }
}

/// `/mode`'s answer as the rows the transcript keeps: the title, then one row a mode (no surface tint).
pub(crate) fn mode_rows(shown: ApprovalMode, width: u16, palette: Palette) -> Vec<Line> {
    let ash = palette.style(Role::Dim);
    let text = palette.style(Role::Text);
    let row = |pieces: &[(String, Style)]| {
        let mut line = Line::styled("  ", Style::DEFAULT);
        for (piece, style) in pieces {
            line.push_text(piece, *style);
        }
        line.truncated(width)
    };
    let mut rows = vec![row(&[
        ("mode".to_owned(), ash),
        (format!(" {}", shown.word()), text.bold()),
    ])];
    for mode in ApprovalMode::MODES {
        let mark = if mode == shown { "▸ " } else { "  " };
        rows.push(row(&[
            (format!("{mark}{:<5}", mode.word()), text),
            (format!(" {}", mode.means()), ash),
        ]));
    }
    rows
}

/// The refusal of `/mode` given a word that is no mode.
pub(crate) fn unknown_mode_refusal(word: &str) -> (String, String) {
    (
        format!("/mode {word}: not a mode"),
        format!(
            "the modes are {}",
            ApprovalMode::MODES.map(ApprovalMode::word).join(", ")
        ),
    )
}

/// The refusal of `/mode` and of Shift-Tab in a chat that has no modes.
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
