use std::time::Duration;

use tongs_core::units::Millis;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bound(Millis);

impl Bound {
    // PIN(2026-12-13): a choice, not a measurement. The start before the TUI merge waited up to 2 000 ms for the same
    // answer (crossterm 0.29's `supports_keyboard_enhancement`), and the merge's 150 ms ends the wait, and with it the
    // protocol's keys, for an answer that comes later. 1 000 ms keeps half of the earlier wait; `keyboard_probe` moves it.
    pub(crate) const DEFAULT: Self = Self(Millis::new(1_000));

    // PIN(2026-12-13): design value, five times the wait the start had before the TUI merge.
    pub(crate) const MAX: u64 = 10_000;

    pub(crate) fn new(milliseconds: u64) -> Option<Self> {
        (1..=Self::MAX)
            .contains(&milliseconds)
            .then(|| Self(Millis::new(milliseconds)))
    }

    pub(crate) const fn get(self) -> u64 {
        self.0.get()
    }

    pub(crate) const fn duration(self) -> Duration {
        Duration::from_millis(self.0.get())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyboardProbe {
    Within(Bound),
    Off,
}

impl Default for KeyboardProbe {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl KeyboardProbe {
    pub(crate) const DEFAULT: Self = Self::Within(Bound::DEFAULT);

    pub(crate) fn word(text: &str) -> Option<Self> {
        if text == "off" {
            return Some(Self::Off);
        }
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        text.parse().ok().and_then(Bound::new).map(Self::Within)
    }

    pub(crate) fn words(self) -> String {
        match self {
            Self::Within(bound) => bound.get().to_string(),
            Self::Off => "off".to_owned(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bound_is_from_1_to_the_most_and_nothing_else_is_one() {
        assert_eq!(Bound::new(0), None, "0 is the word off, not a wait");
        assert_eq!(Bound::new(1).map(Bound::get), Some(1));
        assert_eq!(Bound::new(Bound::MAX).map(Bound::get), Some(Bound::MAX));
        for out in [Bound::MAX + 1, 60_000, u64::MAX] {
            assert_eq!(Bound::new(out), None, "{out} ms is a typo, not a wait");
        }
        assert_eq!(
            Bound::new(1_000),
            Some(Bound::DEFAULT),
            "the default is a wait the check lets through"
        );
        assert_eq!(Bound::DEFAULT.duration(), Duration::from_millis(1_000));
    }

    #[test]
    fn a_word_names_its_setting_and_the_words_are_the_word() {
        for word in ["off", "1", "150", "1000", "10000"] {
            let setting = KeyboardProbe::word(word).expect("a listed word names a setting");
            assert_eq!(setting.words(), word, "{word:?} reads back as itself");
        }
        for refused in [
            "",
            "Off",
            "on",
            "0",
            "00",
            "-5",
            "+5",
            "1.5",
            "150ms",
            " 150",
            "10001",
            "99999999999999999999999",
        ] {
            assert_eq!(
                KeyboardProbe::word(refused),
                None,
                "{refused:?} is no word of the setting"
            );
        }
        assert_eq!(
            KeyboardProbe::default(),
            KeyboardProbe::Within(Bound::DEFAULT),
            "a file that says nothing asks, and waits the default"
        );
    }
}
