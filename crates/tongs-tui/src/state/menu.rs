//! The open menu in the state: opening it over the status rule, the keys it takes while it has them, and putting it into
//! the transcript. What a menu is (its rows, its cursor, what Enter chose) is [`crate::menu`]; what choosing does is
//! [`State::choose`], in `commands`, because it is what typing the command with the option's name does.
//!
//! A menu stays until anything else is written to the transcript or Esc is pressed: its rows then go into the transcript
//! whole, as the answer of the command, however few of them the live region had room for. It never outlives what it
//! lists: with no mode told to the UI (or no header, for the engines) it draws nothing and has no keys.

use super::{Compose, Last, Mode, Overlay, State, Tail, ThemePulse};
use crate::composer::{KeyUse, key_use};
use crate::menu::{Choice, Kind, OpenMenu, Rows};
use crate::msg::{Effect, Key, KeyCode};
use crate::permission::{ApprovalMode, ModeShown, mode_index, mode_menu, mode_rows};
use crate::slash::rows::{engine_menu, model_rows, theme_menu, theme_rows};
use crate::style::{Palette, Scheme, Theme};
use crate::text::Line;

impl State {
    /// What the UI knows of the model and the engine in use, when the header has said both.
    fn served(&self) -> Option<(&str, &str)> {
        match (&self.model, &self.engine) {
            (Some(model), Some(engine)) => Some((model, engine)),
            (None, _) | (_, None) => None,
        }
    }

    /// Whether `/model` has a choice to offer: the header has named the model and the engine, and the config file names
    /// more than one engine. With one there is nothing to choose, and the answer is the rows it always was.
    pub(super) fn engines_to_choose(&self) -> bool {
        self.served().is_some() && self.engines.len() > 1
    }

    /// How many options the open menu lists: 0 when it lists nothing now (no mode told, no header), and then it is not drawn.
    pub(crate) fn menu_len(&self) -> usize {
        match self.menu.map(|open| open.kind) {
            Some(Kind::Mode) => match self.shown_mode {
                ModeShown::Is(_) => ApprovalMode::MODES.len(),
                ModeShown::Hidden => 0,
            },
            Some(Kind::Engine) => {
                if self.served().is_some() {
                    self.engines.len()
                } else {
                    0
                }
            }
            Some(Kind::Theme { .. }) => Scheme::ALL.len(),
            None => 0,
        }
    }

    /// The option of `kind` that is in force, as an index into what it lists.
    fn in_force(&self, kind: Kind) -> Option<usize> {
        match kind {
            Kind::Mode => match self.shown_mode {
                ModeShown::Is(mode) => Some(mode_index(mode)),
                ModeShown::Hidden => None,
            },
            Kind::Engine => {
                let chosen = self.chosen.as_deref()?;
                self.engines.iter().position(|engine| engine.name == chosen)
            }
            Kind::Theme { .. } => Scheme::ALL
                .iter()
                .position(|scheme| *scheme == self.palette.scheme()),
        }
    }

    /// The open menu's rows at the width and palette of this instant.
    pub(crate) fn menu_rows(&self) -> Option<Rows> {
        let open = self.menu?;
        match open.kind {
            Kind::Mode => match self.shown_mode {
                ModeShown::Is(mode) => Some(mode_menu(mode, open.cursor, self.cols, self.palette)),
                ModeShown::Hidden => None,
            },
            Kind::Engine => {
                let (model, engine) = self.served()?;
                Some(engine_menu(
                    (model, engine, self.chosen.as_deref()),
                    &self.engines,
                    open.cursor,
                    self.cols,
                    self.palette,
                ))
            }
            Kind::Theme { .. } => Some(theme_menu(self.cols, self.palette, open.cursor)),
        }
    }

    /// The rows the transcript keeps of an open menu: what the command answered before it was a menu.
    fn menu_transcript(&self, kind: Kind) -> Option<Vec<Line>> {
        match kind {
            Kind::Mode => match self.shown_mode {
                ModeShown::Is(mode) => Some(mode_rows(mode, self.cols, self.palette)),
                ModeShown::Hidden => None,
            },
            Kind::Engine => {
                let (model, engine) = self.served()?;
                Some(model_rows(
                    model,
                    engine,
                    self.chosen.as_deref(),
                    &self.engines,
                    self.cols,
                    self.palette,
                ))
            }
            Kind::Theme { .. } => Some(theme_rows(self.cols, self.palette)),
        }
    }

    /// Opens a menu over the status rule, in the place its rows would take in the transcript: what is settling is final
    /// first, a blank row sets it off from prose, and the transcript ends with the blank row after it, as it does once the
    /// rows are written. The cursor starts on what is in force.
    pub(super) fn open_menu(&mut self, kind: Kind) {
        self.flush_menu();
        let lead_blank = self.last == Last::Prose && self.ends_with_text();
        self.commit_settle();
        self.tail = Tail::Blank;
        if self.last == Last::Card {
            self.last = Last::Spaced;
        }
        self.menu = Some(OpenMenu {
            kind,
            cursor: self.in_force(kind).unwrap_or(0),
            lead_blank,
        });
    }

    /// Writes the open menu's rows to the transcript, where they were to go, and closes it: the answer of the command is in
    /// the transcript whole, however few of its rows the live region had room for.
    pub(super) fn flush_menu(&mut self) {
        let Some(open) = self.menu.take() else {
            return;
        };
        if let Some(answer) = self.menu_transcript(open.kind) {
            let mut rows = Vec::new();
            if open.lead_blank {
                rows.push(Line::new());
            }
            rows.extend(answer);
            rows.push(Line::new());
            self.write(rows);
        }
    }

    /// The mode in force changed (the host said so: a Shift-Tab, `/mode NAME`, a menu's own choice): an open `/mode` menu's
    /// cursor goes to it, so the mark follows the mode.
    pub(super) fn mode_is(&mut self, mode: ApprovalMode) {
        self.shown_mode = ModeShown::Is(mode);
        if let Some(open) = self.menu.as_mut()
            && open.kind == Kind::Mode
        {
            open.cursor = mode_index(mode);
        }
    }

    /// Whether the open menu has the keys: it lists something, and the person has typed nothing (the composer is empty, no
    /// search is open, no overlay is up, no turn runs). Once the person types, the composer's keys are theirs again and
    /// the menu waits for Esc or for something to be written. The hint row and the keys read this one answer, so what the
    /// row says is what the keys do.
    #[must_use]
    pub(crate) fn menu_has_keys(&self) -> bool {
        self.menu.is_some()
            && self.menu_len() > 0
            && self.composer.is_empty()
            && !self.composer.is_searching()
            && matches!(
                &self.mode,
                Mode::Idle {
                    compose: Compose::Message { .. },
                    overlay: Overlay::Closed,
                }
            )
    }

    /// Whether `key` would choose from the open menu if it came now: a plain Enter while the menu has the keys. A host that
    /// holds keys back while a screen is not the one the person saw asks it of each held Enter, as it asks
    /// [`State::runs_command`]: a choice is made only on an Enter pressed on the menu the person saw.
    #[must_use]
    pub(crate) fn chooses(&self, key: Key) -> bool {
        self.menu_has_keys() && key_use(key) == Some(KeyUse::Sends)
    }

    /// A key for the open menu while it has the keys: Up and Down move the cursor (and stop at the ends), Enter chooses.
    /// Any other key is not the menu's, and the composer takes it as it always does (Esc closes the menu there).
    pub(super) fn menu_key(&mut self, key: Key) -> Option<Vec<Effect>> {
        if !self.menu_has_keys() {
            return None;
        }
        let open = self.menu?;
        let len = self.menu_len();
        if key == Key::plain(KeyCode::Up) {
            self.menu = Some(open.up(len));
            self.preview();
            Some(Vec::new())
        } else if key == Key::plain(KeyCode::Down) {
            self.menu = Some(open.down(len));
            self.preview();
            Some(Vec::new())
        } else if matches!(open.kind, Kind::Theme { .. })
            && [KeyCode::Left, KeyCode::Right, KeyCode::Tab]
                .into_iter()
                .any(|code| key == Key::plain(code))
        {
            let flipped = match self.palette.theme() {
                Theme::Dark => Theme::Light,
                Theme::Light => Theme::Dark,
            };
            self.repaint(self.palette.with_theme(flipped));
            Some(Vec::new())
        } else if self.chooses(key) {
            Some(self.choose())
        } else {
            None
        }
    }

    /// The palette changes to `next`, with the one shimmer that says so.
    pub(super) fn repaint(&mut self, next: Palette) {
        if next != self.palette {
            self.palette = next;
            self.theme_pulse = ThemePulse::start(self.now, self.motion);
        }
    }

    /// A `/theme` menu shows the scheme its cursor is on: the screen is the preview.
    fn preview(&mut self) {
        if let Some(open) = self.menu
            && matches!(open.kind, Kind::Theme { .. })
            && let Some(scheme) = Scheme::ALL.get(open.cursor)
        {
            self.repaint(self.palette.with_scheme(*scheme));
        }
    }

    /// Esc on an open menu: a `/theme` menu goes back to the palette it opened with and leaves nothing; the others are
    /// written to the transcript as the answer they are. Whether a menu was open.
    pub(super) fn dismiss_menu(&mut self) -> bool {
        match self.menu {
            Some(OpenMenu {
                kind: Kind::Theme { saved },
                ..
            }) => {
                self.palette = saved;
                self.menu = None;
                true
            }
            Some(_) => {
                self.flush_menu();
                true
            }
            None => false,
        }
    }

    /// The option the open menu's cursor is on, as what choosing it asks for.
    pub(super) fn menu_choice(&self) -> Option<Choice> {
        let open = self.menu?;
        let at = open.cursor.min(self.menu_len().checked_sub(1)?);
        match open.kind {
            Kind::Mode => ApprovalMode::MODES.get(at).map(|mode| Choice::Mode(*mode)),
            Kind::Engine => self
                .engines
                .get(at)
                .map(|engine| Choice::Engine(engine.name.clone())),
            Kind::Theme { .. } => Scheme::ALL.get(at).map(|_| Choice::Theme),
        }
    }
}
