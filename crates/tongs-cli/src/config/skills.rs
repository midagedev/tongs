//! The `skills` setting: whether a new session loads Agent Skills from project and user folders.

/// Whether skills are loaded: when on, tongs scans the project and user skills directories,
/// appends `# Skills` to a new session's system text when at least one skill is found, and lists
/// the `skill` tool.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Skills {
    /// Load skills from project and user directories (the default).
    #[default]
    On,
    /// Load no skills, add nothing to the system text, and list no `skill` tool.
    Off,
}

impl Skills {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`Skills::word`].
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
