use tongs_tui::Depth;

use crate::app::Env;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Facts {
    pub(crate) no_color: bool,
    pub(crate) colorterm: Option<String>,
    pub(crate) term: Option<String>,
}

impl Facts {
    pub(crate) fn read(env: Env<'_>) -> Self {
        let text = |name: &str| env(name).map(|value| value.to_string_lossy().into_owned());
        Self {
            no_color: env("NO_COLOR").is_some_and(|value| !value.is_empty()),
            colorterm: text("COLORTERM"),
            term: text("TERM"),
        }
    }

    pub(crate) fn dumb(&self) -> bool {
        matches!(self.term.as_deref(), None | Some("" | "dumb"))
    }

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
