//! The `history` setting: whether the chat keeps the prompts sent in a project's history file and reads the earlier ones
//! back, so that Up and Ctrl-R reach past this chat.

/// Whether the prompts sent are kept on the disk, in plain text, and read back by the next chat of the project.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum History {
    /// Each prompt sent is appended to the project's history file, and the file is read when the chat starts.
    #[default]
    On,
    /// Nothing is read and nothing is written: the history is this chat's alone and goes with it.
    Off,
}

impl History {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`History::word`].
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::History;

    #[test]
    fn a_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = History::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word);
        }
        assert_eq!(History::word("On"), None, "the words are lowercase");
        assert_eq!(History::word("true"), None);
        assert_eq!(
            History::default(),
            History::On,
            "a file that says nothing keeps the history"
        );
    }
}
