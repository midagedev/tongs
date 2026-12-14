#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum PageCheck {
    #[default]
    On,
    Off,
}

impl PageCheck {
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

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
