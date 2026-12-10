//! What Enter does with the composer's text: a message is sent as before, a command line is run here. The one place the
//! state reads [`slash::Line`], so a command can reach the model, the journal or the chat only by what this module
//! returns.
//!
//! A command answers in one of three ways, by its table row ([`slash::Name::asks`]): rows in the transcript that no one
//! else sees (`/help`, `/model`, and every refusal), an effect the chat carries out (`/sessions`, `/tree`'s overlay,
//! `/new`, `/quit`), or both. The rows are drawn beside whatever is running and never end the turn; they are not
//! events of the core's, so nothing about them is written to the journal or sent to the model.

use super::{Compose, Last, Mode, Opened, Overlay, State};
use crate::cards::refusal_rows;
use crate::msg::{Effect, Key};
use crate::slash::rows::{
    busy_refusal, held_refusal, help_rows, malformed_refusal, model_refusal, model_rows,
    unknown_refusal,
};
use crate::slash::{self, Command, Name, Offer};
use crate::text::Line;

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
            | Mode::Running(_) => slash::classify(text),
        }
    }

    /// Enter: the composer's text goes where its line says. Nothing happens on an empty composer.
    pub(super) fn submit(&mut self) -> Vec<Effect> {
        let Some(text) = self.composer.take_submit() else {
            return Vec::new();
        };
        match self.line_of(&text) {
            slash::Line::Message(text) => self.send(&text).into_iter().collect(),
            slash::Line::Command(command) => self.run(&command),
            slash::Line::Unknown { name, near } => {
                self.say_refusal(&unknown_refusal(&name, near));
                Vec::new()
            }
            slash::Line::Malformed { command, why } => {
                self.say_refusal(&malformed_refusal(command, why));
                Vec::new()
            }
        }
    }

    /// Whether `key`, if it came now, would run a command line or refuse one by name instead of sending a message: a
    /// plain Enter ([`State::sends`]) over a composer whose text is a command line. A host that holds what the person
    /// typed while the chat could not take keys asks it of each held Enter before it replays it: a command is run only
    /// from an Enter the person pressed on the screen they saw, never from one that waited.
    #[must_use]
    pub fn runs_command(&self, key: Key) -> bool {
        self.sends(key) && !matches!(self.line_of(self.composer.text()), slash::Line::Message(_))
    }

    /// What the composer's `/` and letters offer, while the composer has the keys and is not an edit's (an edit's text
    /// is what the branch will say): the hint row shows it and Tab writes out the one name it offers, so what is shown
    /// is what Tab does.
    pub(crate) fn offer(&self) -> Option<Offer> {
        let editing = matches!(
            &self.mode,
            Mode::Idle {
                compose: Compose::Branch(_),
                ..
            }
        );
        if editing || self.holds_keys() {
            None
        } else {
            slash::offer(self.composer.text())
        }
    }

    /// Tab: writes out the one command the composer's letters offer, and says whether it did. Anything else it leaves
    /// alone: several names are a choice the person makes by typing, and a near name is a suggestion, never an edit.
    pub(super) fn complete(&mut self) -> bool {
        let Some(Offer::Names(_)) = self.offer() else {
            return false;
        };
        let Some(written) = slash::completed(self.composer.text()) else {
            return false;
        };
        self.composer.clear();
        self.composer.insert(&written);
        true
    }

    /// Runs `command`. A match on every command: a new one does not compile until it has its arm.
    fn run(&mut self, command: &Command) -> Vec<Effect> {
        match command {
            Command::Help => {
                let rows = help_rows(self.cols, self.palette);
                self.put_notice(rows);
                Vec::new()
            }
            Command::Model(None) => {
                self.say_model();
                Vec::new()
            }
            Command::Model(Some(word)) => {
                self.say_refusal(&model_refusal(word.as_str()));
                Vec::new()
            }
            Command::Sessions => {
                if let Some(effect) = self.sessions_ask() {
                    vec![effect]
                } else {
                    self.say_refusal(&busy_refusal(Name::Sessions));
                    Vec::new()
                }
            }
            Command::Tree => match self.open_tree() {
                Opened::Open => Vec::new(),
                Opened::Refused => {
                    self.say_refusal(&held_refusal(Name::Tree));
                    Vec::new()
                }
            },
            Command::New => {
                if self.is_running() {
                    self.say_refusal(&busy_refusal(Name::New));
                    Vec::new()
                } else {
                    vec![Effect::NewSession]
                }
            }
            Command::Quit => vec![Effect::Quit],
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

    /// What Ctrl-T and `/tree` do: the tree opens at the node the conversation is at, unless a card waiting for the
    /// person keeps the keys.
    pub(super) fn open_tree(&mut self) -> Opened {
        self.tree.select_active();
        self.try_open(Overlay::Tree)
    }

    /// The `/model` answer: what serves this chat, from what the header said.
    fn say_model(&mut self) {
        let rows = match (&self.model, &self.engine) {
            (Some(model), Some(engine)) => {
                model_rows(model, engine, &self.engines, self.cols, self.palette)
            }
            (None, _) | (_, None) => refusal_rows(
                "no session is open yet",
                "the header names the model once the session has opened",
                self.cols,
                self.palette,
            ),
        };
        self.put_notice(rows);
    }

    /// A refusal in the refusal grammar, in the transcript beside whatever runs: it ends nothing (a refusal of the core's
    /// ends the turn it refuses; this one refuses a command the person typed, and the turn goes on).
    fn say_refusal(&mut self, (reason, next_step): &(String, String)) {
        let rows = refusal_rows(reason, next_step, self.cols, self.palette);
        self.put_notice(rows);
    }

    /// Rows the person asked for, in the transcript. They go in at once, even in the middle of an answer: the open
    /// block of the answer is not cut, it finishes below them, so the answer reads whole and the rows sit where they
    /// were asked. A blank row sets them off from prose above and from what comes after.
    fn put_notice(&mut self, rows: Vec<Line>) {
        let mut lines = Vec::with_capacity(rows.len() + 2);
        if self.last == Last::Prose && self.ends_with_text() {
            lines.push(Line::new());
        }
        lines.extend(rows);
        lines.push(Line::new());
        self.push_lines(lines);
        if self.last == Last::Card {
            self.last = Last::Spaced;
        }
    }
}
