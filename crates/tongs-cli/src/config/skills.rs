#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Skills {
    #[default]
    On,
    Off,
}

impl Skills {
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
    use super::Skills;

    #[test]
    fn a_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = Skills::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word, "round-trip word");
        }
        assert_eq!(Skills::word("On"), None, "the words are lowercase");
        assert_eq!(Skills::word("true"), None, "booleans are not words");
        assert_eq!(
            Skills::default(),
            Skills::On,
            "a file that says nothing keeps skills on"
        );
    }
}
