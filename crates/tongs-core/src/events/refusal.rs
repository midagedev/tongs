//! A refusal as a person reads it (design §12): every error of tongs-core writes `<name>: <what> — <next step>` (R3),
//! and a [`Refusal`] keeps that text and reads its three parts back.

use std::fmt;
use std::sync::Arc;

/// An error's text, `<name>: <what> — <next step>`, kept as written: the CLI prints it as is and ACP sends it as the
/// error's message. It is plain text, so an event that carries it can be cloned, stored and replayed.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Refusal {
    /// The error's `Display`.
    text: Arc<str>,
}

/// The separator before a refusal's next step.
const NEXT: &str = " — ";

impl Refusal {
    /// The refusal `error` writes.
    #[must_use]
    pub fn of(error: &dyn fmt::Display) -> Self {
        Self {
            text: Arc::from(error.to_string()),
        }
    }

    /// The whole text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The name before the first `: ` (`busy`, `http`, `locked`, …), when the text starts with a snake-case name.
    #[must_use]
    pub fn name(&self) -> Option<&str> {
        let (name, _) = self.text.split_once(": ")?;
        let snake = !name.is_empty()
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
        snake.then_some(name)
    }

    /// What happened: the text between the name and the next step.
    #[must_use]
    pub fn what(&self) -> &str {
        let after_name = match self.name() {
            Some(name) => self.text.get(name.len() + 2..).unwrap_or_default(),
            None => &self.text,
        };
        after_name
            .rsplit_once(NEXT)
            .map_or(after_name, |(what, _)| what)
    }

    /// The next step, after the last ` — `, when the text names one.
    #[must_use]
    pub fn next_step(&self) -> Option<&str> {
        self.text.rsplit_once(NEXT).map(|(_, next)| next)
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

impl fmt::Debug for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Refusal").field(&&*self.text).finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_reads_back_its_name_what_and_next_step() {
        let refusal =
            Refusal::of(&"busy: a run is on in session 1 — wait for run_ended, or cancel");
        assert_eq!(
            refusal.name(),
            Some("busy"),
            "the name is before the first `: `"
        );
        assert_eq!(
            refusal.what(),
            "a run is on in session 1",
            "what happened is between the name and the next step"
        );
        assert_eq!(
            refusal.next_step(),
            Some("wait for run_ended, or cancel"),
            "the next step follows the last dash"
        );

        let bare = Refusal::of(&"Something odd happened");
        assert_eq!(bare.name(), None, "text without a snake-case name has none");
        assert_eq!(bare.next_step(), None, "nor a next step");
        assert_eq!(bare.what(), "Something odd happened", "it is all `what`");
    }
}
