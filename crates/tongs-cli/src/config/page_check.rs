//! The `page_check` setting: whether the harness opens the pages a session changed before it accepts the end of a turn
//! (design §6.2, the stop check).

/// Whether the page check is on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PageCheck {
    /// The pages a session wrote or edited are opened in a headless browser before a turn ends.
    #[default]
    On,
    /// None is opened by the harness; the model's own `page` tool still works.
    Off,
}

impl PageCheck {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`PageCheck::word`].
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::PageCheck;

    #[test]
    fn a_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = PageCheck::word(word).expect("a listed word names a setting");
            assert_eq!(
                setting.name(),
                word,
                "the name of {word:?}'s setting reads back as the word"
            );
        }
        assert_eq!(PageCheck::word("On"), None, "the words are lowercase");
        assert_eq!(
            PageCheck::default(),
            PageCheck::On,
            "a file that says nothing keeps the page check on"
        );
    }
}
