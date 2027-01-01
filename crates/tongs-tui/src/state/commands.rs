use std::mem;

use super::{Compose, Last, Mode, Opened, Overlay, Queued, State, ThemePulse};
use crate::cards::{note_rows, refusal_rows};
use crate::composer::{HISTORY_LIMIT, Pushed};
use crate::jobs::JobsView;
use crate::layout::above_rows;
use crate::menu::{Choice, Kind};
use crate::msg::{Effect, Key, KeyCode};
use crate::permission::{
    ApprovalMode, ModeShown, mode_rows, no_modes_refusal, unknown_mode_refusal,
};
use crate::slash::rows::{
    busy_refusal, engine_rows, help_rows, key_rows, malformed_refusal, model_rows,
    set_bare_refusal, shell_refusal, theme_changed_rows, theme_rows, unknown_engine_refusal,
    unknown_refusal, unknown_theme_refusal,
};
use crate::slash::{self, Command, Name, Offer, Word};
use crate::style::Role;
use crate::text::Line;
use crate::view::needed;
use crate::width::clean;

enum Answered {
    Used(Vec<Effect>),
    Refused,
}

impl State {
    fn line_of(&self, text: &str) -> slash::Line {
        match &self.mode {
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            } => slash::Line::Message(text.to_owned()),
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            } => bare_word(slash::classify_with(text, &self.skills)),
            Mode::Running(_) => slash::classify_with(text, &self.skills),
        }
    }

    pub(super) fn submit(&mut self) -> Vec<Effect> {
        let Some(text) = self.composer.submission() else {
            return Vec::new();
        };
        let recalled = match &self.mode {
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            } => slash::escaped_with(text, &self.skills),
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            }
            | Mode::Running(_) => text.to_owned(),
        };
        let typed = text.trim_end().to_owned();
        let answered = match self.line_of(text) {
            slash::Line::Message(text) => Answered::Used(self.send(&text).into_iter().collect()),
            slash::Line::Command(command) => self.run(&command, &typed),
            slash::Line::Skill { name, text } => {
                let (prompt, typed) = match text {
                    Some(rest) => (
                        format!("Use the skill {name}. {rest}"),
                        format!("/{name} {rest}"),
                    ),
                    None => (format!("Use the skill {name}."), format!("/{name}")),
                };
                Answered::Used(
                    self.send_queued(&Queued::Skill { prompt, typed })
                        .into_iter()
                        .collect(),
                )
            }
            slash::Line::Unknown { name, near } => self.refuse(&unknown_refusal(&name, near)),
            slash::Line::Malformed { command, why } => {
                self.refuse(&malformed_refusal(command, why))
            }
            slash::Line::Shell(command) => Answered::Used(
                self.send_queued(&Queued::Shell(command))
                    .into_iter()
                    .collect(),
            ),
            slash::Line::ShellRefused(why) => self.refuse(&shell_refusal(why)),
        };
        match answered {
            Answered::Used(effects) => {
                let kept = recalled.clone();
                match self.composer.used_as(recalled).1 {
                    Pushed::New => {
                        if self.remembered.len() >= HISTORY_LIMIT {
                            self.remembered.remove(0);
                        }
                        self.remembered.push(kept);
                    }
                    Pushed::Repeat => {}
                }
                if self.menu.is_none() {
                    self.composer.show_due();
                }
                if !self.is_editing() {
                    self.return_draft_under_edit();
                }
                effects
            }
            Answered::Refused => {
                self.composer.kept();
                Vec::new()
            }
        }
    }

    #[must_use]
    pub fn runs_command(&self, key: Key) -> bool {
        (self.sends(key) && !matches!(self.line_of(self.composer.text()), slash::Line::Message(_)))
            || self.chooses(key)
    }

    pub(crate) fn offer(&self) -> Option<Offer> {
        let text = self.composer.text();
        if self.is_editing() || self.holds_keys() || self.offer_closed.as_deref() == Some(text) {
            None
        } else {
            slash::offer(text)
        }
    }

    pub(super) fn complete(&mut self) -> bool {
        let Some(Offer::Names(names)) = self.offer() else {
            return false;
        };
        let written = if let Some(idx) =
            self.slash_pick.index_for(self.composer.text(), names.len())
            && let Some(&name) = names.get(idx)
        {
            let candidate = slash::written_name(name);
            (candidate != self.composer.text()).then_some(candidate)
        } else {
            slash::completed(self.composer.text())
        };
        let Some(written) = written else {
            return false;
        };
        self.composer.write_over(&written);
        self.slash_pick.reset();
        true
    }

    pub(super) fn slash_popup_key(&mut self, key: Key) -> Option<Vec<Effect>> {
        if self.menu.is_some() {
            return None;
        }
        let Some(Offer::Names(names)) = self.offer() else {
            return None;
        };
        let plain = !key.mods.ctrl && !key.mods.alt && !key.mods.shift;
        if plain && key.code == KeyCode::Esc && matches!(self.mode, Mode::Idle { .. }) {
            self.slash_pick.reset();
            self.offer_closed = Some(self.composer.text().to_owned());
            return Some(Vec::new());
        }
        if names.len() <= 1 {
            return None;
        }
        let ctrl = key.mods.ctrl && !key.mods.alt && !key.mods.shift;
        let text = self.composer.text();
        let single_line = !text.contains('\n');
        let picked = self.slash_pick.index_for(text, names.len()).is_some();
        if (ctrl && key.code == KeyCode::Char('n'))
            || (plain && key.code == KeyCode::Down && single_line)
        {
            self.slash_pick.step_next(text, names.len());
            Some(Vec::new())
        } else if (ctrl && key.code == KeyCode::Char('p'))
            || (plain && key.code == KeyCode::Up && single_line && picked)
        {
            self.slash_pick.step_prev(text, names.len());
            Some(Vec::new())
        } else {
            None
        }
    }

    fn run(&mut self, command: &Command, typed: &str) -> Answered {
        if command.echoed() {
            self.echo(typed);
        }
        match command {
            Command::Help => {
                let rows = help_rows(self.echo_above(), self.cols, self.palette);
                self.put_notice(rows);
                Answered::Used(Vec::new())
            }
            Command::Model(None) => self.say_model(),
            Command::Model(Some(word)) => self.switch_engine(word.as_str()),
            Command::Mode(None) => self.say_mode(),
            Command::Mode(Some(word)) => {
                match (self.shown_mode, ApprovalMode::parse(word.as_str())) {
                    (ModeShown::Hidden, _) => self.refuse(&no_modes_refusal()),
                    (ModeShown::Is(_), Some(mode)) => {
                        Answered::Used(vec![Effect::SetMode { mode }])
                    }
                    (ModeShown::Is(_), None) => {
                        let refusal = unknown_mode_refusal(word.as_str(), &self.offered_modes());
                        self.refuse(&refusal)
                    }
                }
            }
            Command::Mcp => Answered::Used(vec![Effect::ListMcp]),
            Command::Memory => Answered::Used(vec![Effect::ListMemory]),
            Command::Todo(words) => match self.todo_command(words.as_ref().map(Word::as_str)) {
                Ok(effects) => Answered::Used(effects),
                Err(refusal) => self.refuse(&refusal),
            },
            Command::Jobs(None) if !self.jobs.is_empty() => {
                Answered::Used(self.open_overlay(Overlay::Jobs(JobsView::default())))
            }
            Command::Jobs(words) => Answered::Used(vec![Effect::Jobs {
                words: words
                    .as_ref()
                    .map_or_else(String::new, |words| words.as_str().to_owned()),
            }]),
            Command::Skills => Answered::Used(vec![Effect::ListSkills]),
            Command::Hooks(None) => Answered::Used(vec![Effect::ListHooks]),
            Command::Hooks(Some(word)) => {
                let parts: Vec<&str> = word.as_str().split_whitespace().collect();
                match parts.as_slice() {
                    ["trust"] => {
                        Answered::Used(vec![Effect::TrustProjectHooks { confirm_hash: None }])
                    }
                    ["trust", hash] => Answered::Used(vec![Effect::TrustProjectHooks {
                        confirm_hash: Some((*hash).to_owned()),
                    }]),
                    ["untrust"] => Answered::Used(vec![Effect::UntrustProjectHooks]),
                    _ => self.refuse(&(
                        format!(
                            "`/hooks {}` is not a hooks command (unknown_hooks_action)",
                            word.as_str()
                        ),
                        "use `/hooks`, `/hooks trust`, `/hooks trust <hash>`, or `/hooks untrust`"
                            .to_owned(),
                    )),
                }
            }
            Command::Stats => Answered::Used(vec![Effect::ListStats]),
            Command::Server => Answered::Used(vec![Effect::ListServer]),
            Command::Config => Answered::Used(vec![Effect::ListConfig]),
            Command::Set(Some((key, value))) => Answered::Used(vec![Effect::Set {
                key: key.as_str().to_owned(),
                value: value.as_str().to_owned(),
            }]),
            Command::Set(None) => self.refuse(&set_bare_refusal()),
            Command::Theme(None) => {
                if self.mode.run().is_none() {
                    self.open_menu(Kind::Theme {
                        saved: self.palette,
                    });
                } else {
                    let rows = theme_rows(self.cols, self.palette);
                    self.put_notice(rows);
                }
                Answered::Used(Vec::new())
            }
            Command::Theme(Some(word)) => match self.palette.apply_name(word.as_str()) {
                Some(next) => {
                    if next != self.palette {
                        self.palette = next;
                        self.theme_pulse = ThemePulse::start(self.now, self.motion);
                    }
                    let rows = theme_changed_rows(self.cols, self.palette);
                    self.put_notice(rows);
                    Answered::Used(Vec::new())
                }
                None => self.refuse(&unknown_theme_refusal(word.as_str())),
            },
            Command::Thinking => Answered::Used(vec![Effect::Set {
                key: Name::Thinking.word().to_owned(),
                value: self.show.thinking().next().word().to_owned(),
            }]),
            Command::Inspect => Answered::Used(self.open_inspect()),
            Command::Sessions => match self.sessions_ask() {
                Some(effect) => Answered::Used(vec![effect]),
                None => self.refuse(&busy_refusal(Name::Sessions)),
            },
            Command::Tree => Answered::Used(vec![Effect::OpenTree]),
            Command::New => {
                if self.is_running() {
                    self.refuse(&busy_refusal(Name::New))
                } else {
                    Answered::Used(vec![Effect::NewSession])
                }
            }
            Command::Compact => {
                if self.is_running() {
                    self.refuse(&busy_refusal(Name::Compact))
                } else {
                    Answered::Used(vec![Effect::Compact])
                }
            }
            Command::Edit => Answered::Used(vec![self.lend_empty()]),
            Command::Quit => Answered::Used(vec![Effect::Quit]),
        }
    }

    fn switch_engine(&mut self, name: &str) -> Answered {
        if !self.engines.iter().any(|engine| engine.name == name) {
            return self.refuse(&unknown_engine_refusal(name, &self.engines));
        }
        if self.chosen.as_deref() == Some(name)
            && let (Some(model), Some(engine)) = (&self.model, &self.engine)
        {
            let rows = engine_rows("already on", name, model, engine, self.cols, self.palette);
            self.put_notice(rows);
            return Answered::Used(Vec::new());
        }
        let (mode, started) = mem::take(&mut self.mode).switch(name.to_owned(), self.now);
        self.mode = mode;
        if started {
            Answered::Used(vec![Effect::SwitchEngine {
                name: name.to_owned(),
            }])
        } else {
            self.refuse(&busy_refusal(Name::Model))
        }
    }

    pub(super) fn choose(&mut self) -> Vec<Effect> {
        let Some(choice) = self.menu_choice() else {
            return Vec::new();
        };
        self.menu = None;
        match choice {
            Choice::Mode(mode) => vec![Effect::SetMode { mode }],
            Choice::Engine(name) => match self.switch_engine(&name) {
                Answered::Used(effects) => effects,
                Answered::Refused => Vec::new(),
            },
            Choice::Theme => {
                let rows = theme_changed_rows(self.cols, self.palette);
                self.put_notice(rows);
                Vec::new()
            }
        }
    }

    pub(super) fn sessions_ask(&self) -> Option<Effect> {
        match self.mode {
            Mode::Running(_) => None,
            Mode::Idle { .. } => Some(Effect::ListSessions),
        }
    }

    pub(super) fn open_tree(&mut self) -> Opened {
        self.tree.select_active();
        self.try_open(Overlay::Tree)
    }

    fn say_model(&mut self) -> Answered {
        if self.mode.run().is_none() && self.engines_to_choose() {
            self.open_menu(Kind::Engine);
            return Answered::Used(Vec::new());
        }
        let (rows, answered) = match (&self.model, &self.engine) {
            (Some(model), Some(engine)) => (
                model_rows(
                    model,
                    engine,
                    self.chosen.as_deref(),
                    &self.engines,
                    self.cols,
                    self.palette,
                ),
                Answered::Used(Vec::new()),
            ),
            (None, _) | (_, None) => (
                refusal_rows(
                    "no session is open yet",
                    "the header names the model once the session has opened",
                    self.cols,
                    self.palette,
                ),
                Answered::Refused,
            ),
        };
        self.put_notice(rows);
        answered
    }

    fn say_mode(&mut self) -> Answered {
        match self.shown_mode {
            ModeShown::Is(mode) => {
                if self.mode.run().is_none() {
                    self.open_menu(Kind::Mode);
                } else {
                    let rows = mode_rows(mode, &self.offered_modes(), self.cols, self.palette);
                    self.put_notice(rows);
                }
                Answered::Used(Vec::new())
            }
            ModeShown::Hidden => self.refuse(&no_modes_refusal()),
        }
    }

    fn refuse(&mut self, refusal: &(String, String)) -> Answered {
        self.say_refusal(refusal);
        Answered::Refused
    }

    pub(super) fn say_note(&mut self, (id, reason, next_step): &(Option<String>, String, String)) {
        let rows = note_rows(id.as_deref(), reason, next_step, self.cols, self.palette);
        self.put_notice(rows);
    }

    pub(super) fn say_refusal(&mut self, (reason, next_step): &(String, String)) {
        let rows = refusal_rows(reason, next_step, self.cols, self.palette);
        self.put_notice(rows);
    }

    fn echo(&mut self, typed: &str) {
        self.close_fold();
        self.settle_stream();
        let mut lines = Vec::new();
        if self.last == Last::Prose && self.ends_with_text() {
            lines.push(Line::new());
        }
        let mut row = Line::styled("› ", self.palette.style(Role::Faint));
        row.push_text(&clean(typed), self.palette.style(Role::Dim));
        lines.push(row.truncated(self.cols));
        let written = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        self.push_lines(lines);
        self.echoed = written;
        self.last = Last::Card;
    }

    // WHY: `echoed` counts the rows of the typed command's echo that are the last thing written, so a card that comes at
    // once under its echo does not name its command again, and one that comes after other rows does.
    pub(super) fn echo_above(&mut self) -> bool {
        self.close_fold();
        self.settle_stream();
        self.echoed > 0
    }

    pub(super) fn key_help(&mut self) -> Vec<Effect> {
        self.echo("?");
        let rows = key_rows(self.keys, self.cols, self.palette);
        self.put_notice(rows);
        Vec::new()
    }

    pub(super) fn put_notice(&mut self, rows: Vec<Line>) {
        self.close_fold();
        self.settle_stream();
        let echoed = mem::take(&mut self.echoed);
        let mut lines = Vec::with_capacity(rows.len() + 2);
        if self.last == Last::Prose && self.ends_with_text() {
            lines.push(Line::new());
        }
        lines.extend(rows);
        lines.push(Line::new());
        let written = u16::try_from(lines.len())
            .unwrap_or(u16::MAX)
            .saturating_add(echoed);
        self.above = 0;
        let room = self.rows.saturating_sub(needed(self).saturating_add(1));
        self.push_lines(lines);
        if self.last == Last::Card {
            self.last = Last::Spaced;
        }
        self.above = above_rows(written, room);
    }
}

fn bare_word(line: slash::Line) -> slash::Line {
    let slash::Line::Message(text) = &line else {
        return line;
    };
    match text.trim().to_ascii_lowercase().as_str() {
        "exit" | "quit" | ":q" => slash::Line::Command(Command::Quit),
        "help" => slash::Line::Command(Command::Help),
        _ => line,
    }
}

#[cfg(test)]
mod tests;
