#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Overview {
    #[default]
    On,
    Off,
}

impl Overview {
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
    use super::Overview;

    #[test]
    fn a_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = Overview::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word);
        }
        assert_eq!(Overview::word("On"), None, "the words are lowercase");
        assert_eq!(
            Overview::default(),
            Overview::On,
            "a file that says nothing keeps the overview on"
        );
    }
}
