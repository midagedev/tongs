//! What the environment says of the terminal, and what the chat decides from it: how many colours to draw with, and
//! whether the terminal can be drawn on at all. The environment is read once into [`Facts`]; both decisions are
//! functions of it, so one table tests every combination.

use tongs_tui::Depth;

use crate::app::Env;

/// The variables that say what the terminal is.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    /// `NO_COLOR` is set and not empty: its value does not matter (<https://no-color.org>).
    pub(crate) no_color: bool,
    /// `COLORTERM`, as text.
    pub(crate) colorterm: Option<String>,
    /// `TERM`, as text.
    pub(crate) term: Option<String>,
}

impl Facts {
    /// The facts `env` holds. A value that is not text is read as the text its valid parts make: `TERM` that is set
    /// to something is a terminal of some name, never "unset".
    pub(crate) fn read(env: Env<'_>) -> Self {
        let text = |name: &str| env(name).map(|value| value.to_string_lossy().into_owned());
        Self {
            no_color: env("NO_COLOR").is_some_and(|value| !value.is_empty()),
            colorterm: text("COLORTERM"),
            term: text("TERM"),
        }
    }

    /// Whether a full-screen region cannot be drawn here: `TERM` is not set, is empty, or says `dumb`. Those are the
    /// values that name no terminal or name one with no cursor movement (terminfo's `dumb`), which an inline region
    /// that redraws itself in place needs. Any other name is drawn on, as before: a terminal of a name we do not know
    /// may still be one that works.
    pub(crate) fn dumb(&self) -> bool {
        matches!(self.term.as_deref(), None | Some("" | "dumb"))
    }

    /// The colours to draw with. `NO_COLOR` (set and not empty) is the person's word and wins over everything the
    /// terminal says of itself; a terminal that cannot be drawn on has no colour either; otherwise 24-bit when
    /// `COLORTERM` says so, 256 colours when `TERM` says so, else 16.
    pub(crate) fn depth(&self) -> Depth {
        let says = |value: &Option<String>, words: &[&str]| {
            value
                .as_deref()
                .is_some_and(|value| words.iter().any(|word| value.contains(word)))
        };
        if self.no_color || self.dumb() {
            Depth::NoColor
        } else if says(&self.colorterm, &["truecolor", "24bit"]) {
            Depth::TrueColor
        } else if says(&self.term, &["256color"]) {
            Depth::Ansi256
        } else {
            Depth::Ansi16
        }
    }
}

#[cfg(test)]
mod tests;
