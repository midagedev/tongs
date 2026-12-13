//! The `browser_gpu` setting: whether the page tool's browser is asked to draw on the machine's graphics card, with
//! software as the fallback (design §7.10, `What a look costs`).

use tongs_core::tools::Graphics;

/// What the setting is when nothing says: the one place the default is chosen.
// PIN(2026-12-13): off. Asking for the card widens the browser's confinement by the graphics device nodes (SECURITY.md,
// `docs/permissions.md`), which is the owner's decision to make; the measurement that decides it is in the changelog's
// entry on the graphics card (a look on the card cost 3 CPU-s where software with the hold cost 17 to 58). To turn it on
// by default, change this value.
pub(crate) const DEFAULT: BrowserGpu = BrowserGpu::Off;

/// Whether the browser is asked for the graphics card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrowserGpu {
    /// The first look of a run asks the browser for the card and opens the graphics device nodes to it; where it draws in
    /// software anyway, finds no node, or does not start with the request, the look is the software look, the report says
    /// so in a line, and the run does not ask again.
    On,
    /// The browser is never asked and is given no node: it draws as it does with no request, which is software on a
    /// machine with no card.
    Off,
}

impl Default for BrowserGpu {
    fn default() -> Self {
        DEFAULT
    }
}

impl BrowserGpu {
    /// The setting a word names, when it names one.
    pub(crate) fn word(word: &str) -> Option<Self> {
        match word {
            "on" => Some(Self::On),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    /// The word of this setting: the inverse of [`BrowserGpu::word`].
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
        }
    }

    /// What the page tool is told.
    pub(crate) const fn graphics(self) -> Graphics {
        match self {
            Self::On => Graphics::Card,
            Self::Off => Graphics::Software,
        }
    }
}

#[cfg(test)]
mod tests {
    use tongs_core::tools::Graphics;

    use super::BrowserGpu;

    #[test]
    fn a_word_names_its_setting_and_the_name_is_the_word() {
        for word in ["on", "off"] {
            let setting = BrowserGpu::word(word).expect("a listed word names a setting");
            assert_eq!(
                setting.name(),
                word,
                "the name of {word:?}'s setting reads back as the word"
            );
        }
        assert_eq!(BrowserGpu::word("On"), None, "the words are lowercase");
        assert_eq!(
            BrowserGpu::default(),
            BrowserGpu::Off,
            "a file that says nothing does not ask for the card"
        );
    }

    #[test]
    fn on_asks_the_page_tool_for_the_card_and_off_forces_software() {
        assert_eq!(BrowserGpu::On.graphics(), Graphics::Card);
        assert_eq!(BrowserGpu::Off.graphics(), Graphics::Software);
    }
}
