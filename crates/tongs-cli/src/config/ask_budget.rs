#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AskBudget {
    #[default]
    On,
    Off,
}

impl AskBudget {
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

    pub(crate) const fn may_ask(self) -> bool {
        matches!(self, Self::On)
    }
}

#[cfg(test)]
mod tests {
    use super::AskBudget;

    #[test]
    fn a_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = AskBudget::word(word).expect("a listed word names a setting");
            assert_eq!(
                setting.name(),
                word,
                "the name of {word:?}'s setting reads back as the word"
            );
        }
        assert_eq!(AskBudget::word("On"), None, "the words are lowercase");
        assert_eq!(
            AskBudget::word("true"),
            None,
            "true is not a word of the file"
        );
        assert_eq!(
            AskBudget::default(),
            AskBudget::On,
            "a start that nothing sets asks"
        );
    }

    #[test]
    fn only_on_may_ask() {
        assert!(AskBudget::On.may_ask(), "on lets a start ask");
        assert!(!AskBudget::Off.may_ask(), "off sends nothing to find out");
    }
}
