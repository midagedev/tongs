//! What Enter does with the composer's text: a message is sent as before, a command line is run here. The one place the
//! state reads [`slash::Line`], so a command can reach the model, the journal or the chat only by what this module
//! returns.
//!
//! A command answers in one of three ways, by its table row ([`slash::Name::asks`]): rows in the transcript that no one
//! else sees (`/help`, `/model`, and every refusal), an effect the chat carries out (`/sessions`, `/tree`, `/new`,
//! `/quit`), or both. The rows are drawn beside whatever is running and never end the turn; they are not events of the
//! core's, so nothing about them is written to the journal or sent to the model. `/mode`, and `/model` when the config
//! file names more than one engine, are the answers that are not rows at once: while the chat is idle they open a menu
//! over the status rule ([`State::open_menu`]) to choose from, which goes into the transcript when anything else is
//! written or Esc is pressed.
//!
//! What becomes of the composer's line is one decision, [`Answered`]: a line that was used leaves the composer (and
//! enters the history), a line that was refused stays in it exactly as typed. Every function that answers a line returns
//! one, so a refusal that forgets to give the line back does not compile.

use std::mem;

use super::{Compose, Last, Mode, Opened, Overlay, Queued, State, ThemePulse};
use crate::cards::refusal_rows;
use crate::composer::{HISTORY_LIMIT, Pushed};
use crate::layout::above_rows;
use crate::menu::{Choice, Kind};
use crate::msg::{Effect, Key, KeyCode};
use crate::permission::{
    ApprovalMode, ModeShown, mode_rows, no_modes_refusal, unknown_mode_refusal,
};
use crate::slash::rows::{
    busy_refusal, engine_rows, help_rows, malformed_refusal, model_rows, set_bare_refusal,
    shell_refusal, theme_changed_rows, theme_rows, unknown_engine_refusal, unknown_refusal,
    unknown_theme_refusal,
};
use crate::slash::{self, Command, Name, Offer, Word};
use crate::text::Line;
use crate::view::needed;

/// What became of the composer's line.
enum Answered {
    /// The line was used: a message sent or queued, or a command run. It leaves the composer and enters the history,
    /// and these are the effects the chat carries out.
    Used(Vec<Effect>),
    /// The line was refused and the refusal is in the transcript: the line stays in the composer exactly as typed, so
    /// the person edits it or sends it as a message by its escape, and loses nothing.
    Refused,
}

impl State {
    /// What `text` is as Enter takes it. An edit of an earlier message is always a message: its text is what the
    /// branch will say.
    fn line_of(&self, text: &str) -> slash::Line {
        match &self.mode {
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            } => slash::Line::Message(text.to_owned()),
            Mode::Idle {
                compose: Compose::Message { .. },
                ..
            }
            | Mode::Running(_) => slash::classify_with(text, &self.skills),
        }
    }

    /// Enter: the composer's text goes where its line says. Nothing happens on an empty composer. A line that is used
    /// leaves the composer; one that is refused stays in it as typed, the caret at its end ([`Answered`]).
    pub(super) fn submit(&mut self) -> Vec<Effect> {
        let Some(text) = self.composer.submission() else {
            return Vec::new();
        };
        // What the history remembers is a line: a branch edit's text is sent as it is, so its line is the escaped one.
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
        let answered = match self.line_of(text) {
            slash::Line::Message(text) => Answered::Used(self.send(&text).into_iter().collect()),
            slash::Line::Command(command) => self.run(&command),
            slash::Line::Skill { name, text } => {
                let prompt = match text {
                    Some(rest) => format!("Use the skill {name}. {rest}"),
                    None => format!("Use the skill {name}."),
                };
                Answered::Used(self.send(&prompt).into_iter().collect())
            }
            slash::Line::Unknown { name, near } => self.refuse(&unknown_refusal(&name, near)),
            slash::Line::Malformed { command, why } => {
                self.refuse(&malformed_refusal(command, why))
            }
            // A shell line goes where a message goes, by the same rule: queued behind a running turn, else run now. What
            // it is not is a prompt: nothing of it is sent to the model by this line.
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
                        // A host that keeps no history never takes these: they stay bounded like the history itself.
                        if self.remembered.len() >= HISTORY_LIMIT {
                            self.remembered.remove(0);
                        }
                        self.remembered.push(kept);
                    }
                    Pushed::Repeat => {}
                }
                effects
            }
            Answered::Refused => {
                self.composer.kept();
                Vec::new()
            }
        }
    }

    /// Whether `key`, if it came now, would run a command line or refuse one by name instead of sending a message: a
    /// plain Enter ([`State::sends`]) over a composer whose text is a command line, or one that chooses from an open menu
    /// (`chooses`: the same command, typed by its name). A host that holds what the person
    /// typed while the chat could not take keys asks it of each held Enter before it replays it: a command is run only
    /// from an Enter the person pressed on the screen they saw, never from one that waited.
    #[must_use]
    pub fn runs_command(&self, key: Key) -> bool {
        (self.sends(key) && !matches!(self.line_of(self.composer.text()), slash::Line::Message(_)))
            || self.chooses(key)
    }

    /// What the composer's `/` and letters offer, while the composer has the keys and is not an edit's (an edit's text
    /// is what the branch will say): the hint row shows it and Tab writes out the one name it offers, so what is shown
    /// is what Tab does.
    pub(crate) fn offer(&self) -> Option<Offer> {
        if self.is_editing() || self.holds_keys() {
            None
        } else {
            slash::offer(self.composer.text())
        }
    }

    /// Tab: writes out the picked command from the `/` popup or the one command the composer's letters offer, and says
    /// whether it did. Bare `/` with no row picked leaves the composer alone so several names remain a choice.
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
        self.composer.clear();
        self.composer.insert(&written);
        self.slash_pick.reset();
        true
    }

    /// Navigation keys while the `/` command popup lists multiple commands.
    pub(super) fn slash_popup_key(&mut self, key: Key) -> Option<Vec<Effect>> {
        if self.menu.is_some() {
            return None;
        }
        let Some(Offer::Names(names)) = self.offer() else {
            return None;
        };
        if names.len() <= 1 {
            return None;
        }
        let plain = !key.mods.ctrl && !key.mods.alt && !key.mods.shift;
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
        } else if plain
            && key.code == KeyCode::Esc
            && matches!(self.mode, Mode::Idle { .. })
            && picked
        {
            self.slash_pick.reset();
            Some(Vec::new())
        } else {
            None
        }
    }

    /// Runs `command`. A match on every command: a new one does not compile until it has its arm, and each arm says
    /// whether the line was used or refused.
    fn run(&mut self, command: &Command) -> Answered {
        match command {
            Command::Help => {
                let rows = help_rows(self.cols, self.palette);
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
                    (ModeShown::Is(_), None) => self.refuse(&unknown_mode_refusal(word.as_str())),
                }
            }
            // How the servers stand is the host's to read now: the command asks, and the answer is drawn when it comes.
            Command::Mcp => Answered::Used(vec![Effect::ListMcp]),
            // The notes files are the host's to read, off the loop's thread: the command asks, and the answer is drawn when
            // it comes.
            Command::Memory => Answered::Used(vec![Effect::ListMemory]),
            // The list is the screen's to draw; a change is the host's to record, between runs.
            Command::Todo(words) => match self.todo_command(words.as_ref().map(Word::as_str)) {
                Ok(effects) => Answered::Used(effects),
                Err(refusal) => self.refuse(&refusal),
            },
            // The Agent Skills catalog is the host's to report: the command asks, and the answer is drawn when it comes.
            Command::Skills => Answered::Used(vec![Effect::ListSkills]),
            // The lifecycle hooks listing is the host's to report; `trust [hash]` / `untrust` manage repository hooks.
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
                            "unknown_hooks_action: `/hooks {}` is not a hooks command",
                            word.as_str()
                        ),
                        "use `/hooks`, `/hooks trust`, `/hooks trust <hash>`, or `/hooks untrust`"
                            .to_owned(),
                    )),
                }
            }
            // The speed of the requests is the host's to read, from what it kept and the journal: the command asks.
            Command::Stats => Answered::Used(vec![Effect::ListStats]),
            // The settings in force are the host's to read: the command asks, and the answer is drawn when it comes.
            Command::Config => Answered::Used(vec![Effect::ListConfig]),
            // The host knows every setting and the UI only what it shows: the command asks, and the answer is the new
            // choice or a refusal by name.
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
            // The next way of showing the reasoning, for this chat: the host keeps the choice as it keeps a `/set`, so
            // `/config` lists it and the row that says it is the host's.
            Command::Thinking => Answered::Used(vec![Effect::Set {
                key: Name::Thinking.word().to_owned(),
                value: self.show.thinking().next().word().to_owned(),
            }]),
            Command::Inspect => Answered::Used(self.open_inspect()),
            Command::Sessions => match self.sessions_ask() {
                Some(effect) => Answered::Used(vec![effect]),
                None => self.refuse(&busy_refusal(Name::Sessions)),
            },
            // The host decides whether a tree can open, as it does for Ctrl-T: the command asks, and the UI opens
            // nothing by itself.
            Command::Tree => Answered::Used(vec![Effect::OpenTree]),
            Command::New => {
                if self.is_running() {
                    self.refuse(&busy_refusal(Name::New))
                } else {
                    Answered::Used(vec![Effect::NewSession])
                }
            }
            // The host asks the engine for the summary, as it starts a turn: refused while one runs, by the rule `/new`
            // has, so the line stays in the composer and is run when the turn has ended.
            Command::Compact => {
                if self.is_running() {
                    self.refuse(&busy_refusal(Name::Compact))
                } else {
                    Answered::Used(vec![Effect::Compact])
                }
            }
            // The editor opens on an empty file: the line that ran the command leaves the composer, and the composer is lent
            // as it will be then, empty. Whether there is an editor, and how it ended, is the host's to say.
            Command::Edit => Answered::Used(vec![self.lend_empty()]),
            Command::Quit => Answered::Used(vec![Effect::Quit]),
        }
    }

    /// `/model NAME`: a switch to engine `name` of the config file. A word that names none is refused with the names there
    /// are; with a turn, a shell line or another switch running it is refused by name, because the session cannot move
    /// under a run (the line stays in the composer); on the engine already in use it says so and asks nothing; else the
    /// chat enters the phase of the switch and asks the host to connect and move the session.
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
        // A turn, a shell line or another switch running is the mode's to refuse: it is left as it was.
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

    /// Enter on the open menu's option: what typing the command with the option's name asks for, so the menu and the line
    /// cannot differ. The menu is answered, so it goes nowhere (the line typed whole would not have written it either);
    /// what the choice says in the transcript is the host's answer.
    pub(super) fn choose(&mut self) -> Vec<Effect> {
        let Some(choice) = self.menu_choice() else {
            return Vec::new();
        };
        self.menu = None;
        match choice {
            Choice::Mode(mode) => vec![Effect::SetMode { mode }],
            Choice::Engine(name) => match self.switch_engine(&name) {
                Answered::Used(effects) => effects,
                // The refusal is in the transcript; the menu had no line to give back.
                Answered::Refused => Vec::new(),
            },
            Choice::Theme => {
                let rows = theme_changed_rows(self.cols, self.palette);
                self.put_notice(rows);
                Vec::new()
            }
        }
    }

    /// What Ctrl-O and `/sessions` ask: the saved sessions, unless a turn runs (the list's Enter would take the session
    /// from under it). The one rule, so the key and the command cannot differ.
    pub(super) fn sessions_ask(&self) -> Option<Effect> {
        match self.mode {
            Mode::Running(_) => None,
            Mode::Idle { .. } => Some(Effect::ListSessions),
        }
    }

    /// What Ctrl-T does: the tree opens at the node the conversation is at, unless a card waiting for the person keeps
    /// the keys. `/tree` asks the host for the same key ([`Effect::OpenTree`]), so one decision serves both.
    pub(super) fn open_tree(&mut self) -> Opened {
        self.tree.select_active();
        self.try_open(Overlay::Tree)
    }

    /// The `/model` answer: what serves this chat, from what the header said. With no header yet it is a refusal, and
    /// the line stays in the composer like every refused line ([`Answered::Refused`]).
    fn say_model(&mut self) -> Answered {
        // Idle, with an engine to choose another from, the answer is a menu over the status rule; with a turn running, or
        // with nothing to choose, it is the rows in the transcript.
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

    /// The `/mode` answer: the mode in force and what each mode means. A chat the host gave no modes (`--no-tools`) is a
    /// refusal, and the line stays in the composer like every refused line.
    fn say_mode(&mut self) -> Answered {
        match self.shown_mode {
            ModeShown::Is(mode) => {
                // Idle, the menu stays over the status rule, windowed to the rows the terminal has; while a turn runs the
                // answer goes into the transcript at once, beside the answer that is being written.
                if self.mode.run().is_none() {
                    self.open_menu(Kind::Mode);
                } else {
                    let rows = mode_rows(mode, self.cols, self.palette);
                    self.put_notice(rows);
                }
                Answered::Used(Vec::new())
            }
            ModeShown::Hidden => self.refuse(&no_modes_refusal()),
        }
    }

    /// A refusal in the refusal grammar, in the transcript beside whatever runs: it ends nothing (a refusal of the core's
    /// ends the turn it refuses; this one refuses a command the person typed, and the turn goes on). The line it
    /// refuses is [`Answered::Refused`]: it stays in the composer.
    fn refuse(&mut self, refusal: &(String, String)) -> Answered {
        self.say_refusal(refusal);
        Answered::Refused
    }

    /// The rows of a refusal, in the transcript: what the line typed or the host's answer could not do, and the next step.
    pub(super) fn say_refusal(&mut self, (reason, next_step): &(String, String)) {
        let rows = refusal_rows(reason, next_step, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// Rows the person asked for, in the transcript. They go in at once, even in the middle of an answer: the open
    /// block of the answer is not cut, it finishes below them, so the answer reads whole and the rows sit where they
    /// were asked. A blank row sets them off from prose above and from what comes after.
    pub(super) fn put_notice(&mut self, rows: Vec<Line>) {
        self.close_fold();
        self.settle_stream();
        let mut lines = Vec::with_capacity(rows.len() + 2);
        if self.last == Last::Prose && self.ends_with_text() {
            lines.push(Line::new());
        }
        lines.extend(rows);
        lines.push(Line::new());
        // What of it the screen cannot hold above the live region (one row more, for the line that says so).
        let written = u16::try_from(lines.len()).unwrap_or(u16::MAX);
        self.above = 0;
        let room = self.rows.saturating_sub(needed(self).saturating_add(1));
        self.push_lines(lines);
        if self.last == Last::Card {
            self.last = Last::Spaced;
        }
        self.above = above_rows(written, room);
    }
}

#[cfg(test)]
mod tests;
