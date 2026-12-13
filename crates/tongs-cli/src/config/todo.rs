//! The `todo` and `todo_nudge` settings: whether sessions list the `todo` tool, and whether a run the model ends with
//! items left asks it once more.

use tongs_core::todo::Nudge;

/// Whether a new session lists the `todo` tool. Off, the tool is not in the request at all (its definition costs
/// nothing), and the chat draws no part of the list.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TodoListing {
    /// A new session with tools lists it.
    #[default]
    On,
    /// No session lists it.
    Off,
}

impl TodoListing {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`TodoListing::word`].
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

/// Whether a run the model ends with todo items left asks it once more. Off by default: what it does to a run has not
/// been measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TodoNudge {
    /// The run ends when the model ends it.
    #[default]
    Off,
    /// Once a run, the model is shown the list and asked to go on or say why the task stops.
    Once,
}

impl TodoNudge {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "off" => Some(Self::Off),
            "once" => Some(Self::Once),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`TodoNudge::word`].
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Once => "once",
        }
    }

    /// The core's setting of a session.
    pub(crate) const fn nudge(self) -> Nudge {
        match self {
            Self::Off => Nudge::Off,
            Self::Once => Nudge::Once,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TodoListing, TodoNudge};

    #[test]
    fn each_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = TodoListing::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word, "the name of `{word}` is `{word}`");
        }
        for word in ["off", "once"] {
            let setting = TodoNudge::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word, "the name of `{word}` is `{word}`");
        }
        assert_eq!(
            TodoNudge::word("on"),
            None,
            "the nudge is off or once, never on"
        );
        assert_eq!(
            TodoListing::default(),
            TodoListing::On,
            "a file that says nothing lists the tool"
        );
        assert_eq!(
            TodoNudge::default(),
            TodoNudge::Off,
            "a file that says nothing does not nudge"
        );
    }
}
