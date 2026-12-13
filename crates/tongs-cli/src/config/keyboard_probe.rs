//! The `keyboard_probe` setting: whether `tongs chat` asks its terminal at start if it speaks the kitty keyboard protocol,
//! and how long it waits for the answer.

use std::time::Duration;

use tongs_core::units::Millis;

/// How long the start waits for the terminal's answer, in whole milliseconds from 1 to [`Bound::MAX`].
///
/// Only [`Bound::new`] and [`Bound::DEFAULT`] make one, so no code holds 0 (a wait that ends before it begins, which is
/// the word `off` and not a number) or a wait a typo made a minute long.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Bound(Millis);

impl Bound {
    /// The wait when nothing says: 1 000 ms. The answer ends it at once when the terminal sends the device answer that
    /// ends the question; the wait is long only for a terminal that says nothing.
    // PIN(2026-12-13): a choice, not a measurement. The start before the TUI merge waited up to 2 000 ms for the same
    // answer (crossterm 0.29's `supports_keyboard_enhancement`), and the merge's 150 ms ends the wait, and with it the
    // protocol's keys, for an answer that comes later. 1 000 ms keeps half of the earlier wait; `keyboard_probe` moves it.
    pub(crate) const DEFAULT: Self = Self(Millis::new(1_000));

    /// The longest wait the file may name, in milliseconds: a typo's guard (a count with an extra digit), not a claim about
    /// any link.
    // PIN(2026-12-13): design value, five times the wait the start had before the TUI merge.
    pub(crate) const MAX: u64 = 10_000;

    /// The wait of `milliseconds`, when it is from 1 to [`Bound::MAX`].
    pub(crate) fn new(milliseconds: u64) -> Option<Self> {
        (1..=Self::MAX)
            .contains(&milliseconds)
            .then(|| Self(Millis::new(milliseconds)))
    }

    /// The wait in milliseconds.
    pub(crate) const fn get(self) -> u64 {
        self.0.get()
    }

    /// The wait as a duration.
    pub(crate) const fn duration(self) -> Duration {
        Duration::from_millis(self.0.get())
    }
}

/// What the start does about the terminal's keyboard protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KeyboardProbe {
    /// Asks, and waits for the answer at most this long. A terminal that answers has its protocol's keys (Shift-Enter
    /// adds a line); one that does not answer in time is read as one without the protocol.
    Within(Bound),
    /// Does not ask: the keys are the legacy ones every terminal sends, and nothing is written to the terminal or read
    /// from it before the chat's first frame.
    Off,
}

impl Default for KeyboardProbe {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl KeyboardProbe {
    /// The setting when nothing says: ask, and wait [`Bound::DEFAULT`].
    pub(crate) const DEFAULT: Self = Self::Within(Bound::DEFAULT);

    /// The setting that `text` names (`off`, or a whole number of milliseconds), when it names one. A number is never
    /// signed, never has a fraction and never has a unit.
    pub(crate) fn word(text: &str) -> Option<Self> {
        if text == "off" {
            return Some(Self::Off);
        }
        if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        text.parse().ok().and_then(Bound::new).map(Self::Within)
    }

    /// The words the setting is printed and read as: the wait as a number of milliseconds, or `off`.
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
