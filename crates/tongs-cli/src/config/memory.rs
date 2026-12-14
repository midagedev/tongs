#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Memory {
    #[default]
    On,
    Off,
}

impl Memory {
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
    use super::Memory;

    #[test]
    fn a_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = Memory::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word);
        }
        assert_eq!(Memory::word("On"), None, "the words are lowercase");
        assert_eq!(Memory::word("true"), None);
        assert_eq!(
            Memory::default(),
            Memory::On,
            "a file that says nothing keeps memory on"
        );
    }
}
