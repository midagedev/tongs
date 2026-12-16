use super::{Compose, Last, Mode, Overlay, State, Tail, ThemePulse};
use crate::composer::{KeyUse, key_use};
use crate::menu::{Choice, Kind, OpenMenu, Rows};
use crate::msg::{Effect, Key, KeyCode};
use crate::permission::{ApprovalMode, ModeShown, mode_index, mode_menu, mode_rows, offered_modes};
use crate::slash::rows::{engine_menu, model_rows, theme_menu, theme_rows};
use crate::style::{Palette, Scheme, Theme};
use crate::text::Line;

impl State {
    fn served(&self) -> Option<(&str, &str)> {
        match (&self.model, &self.engine) {
            (Some(model), Some(engine)) => Some((model, engine)),
            (None, _) | (_, None) => None,
        }
    }

    pub(super) fn engines_to_choose(&self) -> bool {
        self.served().is_some() && self.engines.len() > 1
    }

    pub(crate) fn offered_modes(&self) -> Vec<ApprovalMode> {
        let shown = match self.shown_mode {
            ModeShown::Is(mode) => mode,
            ModeShown::Hidden => ApprovalMode::Ask,
        };
        offered_modes(self.all_allowed, shown)
    }

    pub(crate) fn menu_len(&self) -> usize {
        match self.menu.map(|open| open.kind) {
            Some(Kind::Mode) => match self.shown_mode {
                ModeShown::Is(_) => self.offered_modes().len(),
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

    pub(crate) fn menu_rows(&self) -> Option<Rows> {
        let open = self.menu?;
        match open.kind {
            Kind::Mode => match self.shown_mode {
                ModeShown::Is(mode) => Some(mode_menu(
                    mode,
                    &self.offered_modes(),
                    open.cursor,
                    self.cols,
                    self.palette,
                )),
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

    fn menu_transcript(&self, kind: Kind) -> Option<Vec<Line>> {
        match kind {
            Kind::Mode => match self.shown_mode {
                ModeShown::Is(mode) => Some(mode_rows(
                    mode,
                    &self.offered_modes(),
                    self.cols,
                    self.palette,
                )),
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

    pub(super) fn open_menu(&mut self, kind: Kind) {
        self.flush_menu();
        let lead_blank = self.last == Last::Prose && self.ends_with_text();
        self.commit_settle();
        self.before_menu = Some((self.last, self.tail));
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

    pub(super) fn mode_is(&mut self, mode: ApprovalMode, all_allowed: bool) {
        self.shown_mode = ModeShown::Is(mode);
        self.all_allowed = all_allowed;
        if let Some(open) = self.menu.as_mut()
            && open.kind == Kind::Mode
        {
            open.cursor = mode_index(mode);
        }
    }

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

    #[must_use]
    pub(crate) fn chooses(&self, key: Key) -> bool {
        self.menu_has_keys() && key_use(key) == Some(KeyUse::Sends)
    }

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

    pub(super) fn repaint(&mut self, next: Palette) {
        if next != self.palette {
            self.palette = next;
            self.theme_pulse = ThemePulse::start(self.now, self.motion);
        }
    }

    fn preview(&mut self) {
        if let Some(open) = self.menu
            && matches!(open.kind, Kind::Theme { .. })
            && let Some(scheme) = Scheme::ALL.get(open.cursor)
        {
            self.repaint(self.palette.with_scheme(*scheme));
        }
    }

    pub(super) fn dismiss_menu(&mut self) -> bool {
        let Some(open) = self.menu.take() else {
            return false;
        };
        if let Kind::Theme { saved } = open.kind {
            self.palette = saved;
        }
        if let Some((last, tail)) = self.before_menu.take() {
            self.last = last;
            self.tail = tail;
        }
        true
    }

    pub(super) fn menu_choice(&self) -> Option<Choice> {
        let open = self.menu?;
        let at = open.cursor.min(self.menu_len().checked_sub(1)?);
        match open.kind {
            Kind::Mode => self.offered_modes().get(at).map(|mode| Choice::Mode(*mode)),
            Kind::Engine => self
                .engines
                .get(at)
                .map(|engine| Choice::Engine(engine.name.clone())),
            Kind::Theme { .. } => Scheme::ALL.get(at).map(|_| Choice::Theme),
        }
    }
}
