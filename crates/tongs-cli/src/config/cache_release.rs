#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum CacheRelease {
    #[default]
    Off,
    End,
}

impl CacheRelease {
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "off" => Some(Self::Off),
            "end" => Some(Self::End),
            _ => None,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::End => "end",
        }
    }

    pub(crate) const fn at_end(self) -> bool {
        matches!(self, Self::End)
    }
}

#[cfg(test)]
mod tests {
    use super::CacheRelease;

    #[test]
    fn a_word_names_its_setting_and_only_end_releases_and_off_is_the_default() {
        for word in ["off", "end"] {
            let setting = CacheRelease::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word, "{word:?} reads back as the word");
        }
        assert_eq!(CacheRelease::word("End"), None, "the words are lowercase");
        assert_eq!(CacheRelease::word("true"), None, "true is not a word of it");
        assert_eq!(
            CacheRelease::default(),
            CacheRelease::Off,
            "a chat that nothing sets keeps the cache"
        );
        assert!(CacheRelease::End.at_end());
        assert!(!CacheRelease::Off.at_end());
    }
}
