//! The `memory` setting: whether a session reads the notes earlier sessions saved and may add to them (design §7.7).

/// Whether memory is on: the notes files are read when a session is created, and the `remember` and `forget` tools are
/// listed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Memory {
    /// The two notes files are read when a session is created, and the model may save and forget notes.
    #[default]
    On,
    /// No note is written into the session, no tool is listed, and no notes file is read or written.
    Off,
}

impl Memory {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`Memory::word`].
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
