//! The `overview` setting: whether a new session's first context note shows the work folder's top level.

/// Whether the place note carries the work folder's overview: its top-level entries, as `list` shows them, once when a
/// session's first run starts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Overview {
    /// The place note of a session with tools shows the top level.
    #[default]
    On,
    /// It does not; the model lists the folder itself.
    Off,
}

impl Overview {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`Overview::word`].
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
