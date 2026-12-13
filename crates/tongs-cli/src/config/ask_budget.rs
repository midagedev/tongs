//! The `ask_budget` setting: whether a start may ask its server once whether it takes a thinking budget (design §4.2, `effort`).

/// Whether the one request that asks a server whether it refuses `reasoning_budget` may be made.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum AskBudget {
    /// A start whose entry declares no `effort_field`, whose server declares no budget and for whose engine no fact is kept
    /// makes the one request, before its first turn, and keeps what it came to.
    #[default]
    On,
    /// No such request is made: nothing is sent to find out, and a start sends a budget only where something already says the
    /// server takes one.
    Off,
}

impl AskBudget {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`AskBudget::word`].
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    /// Whether the request may be made.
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
