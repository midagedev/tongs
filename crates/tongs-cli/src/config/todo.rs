use tongs_core::todo::Nudge;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TodoListing {
    #[default]
    On,
    Off,
}

impl TodoListing {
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum TodoNudge {
    #[default]
    Off,
    Once,
}

impl TodoNudge {
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "off" => Some(Self::Off),
            "once" => Some(Self::Once),
            _ => None,
        }
    }

    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Once => "once",
        }
    }

    pub(crate) const fn nudge(self) -> Nudge {
        match self {
            Self::Off => Nudge::Off,
            Self::Once => Nudge::Once,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{TodoListing, TodoNudge};

    #[test]
    fn each_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = TodoListing::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word, "the name of `{word}` is `{word}`");
        }
        for word in ["off", "once"] {
            let setting = TodoNudge::word(word).expect("a listed word names a setting");
            assert_eq!(setting.name(), word, "the name of `{word}` is `{word}`");
        }
        assert_eq!(
            TodoNudge::word("on"),
            None,
            "the nudge is off or once, never on"
        );
        assert_eq!(
            TodoListing::default(),
            TodoListing::On,
            "a file that says nothing lists the tool"
        );
        assert_eq!(
            TodoNudge::default(),
            TodoNudge::Off,
            "a file that says nothing does not nudge"
        );
    }
}
