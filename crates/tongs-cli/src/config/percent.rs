#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Percent(u8);

impl Percent {
    // PIN(2026-12-11): derived in `chat::context`: the 25 percent it leaves holds the summary's cap (`Line::limit`: an
    // eighth of the window, raised only where a sixteenth of it is still left past the line), the summary request's own
    // instruction, and one answer's growth with room to spare.
    pub(crate) const DEFAULT: Self = Self(75);

    pub(crate) const fn new(percent: u8) -> Option<Self> {
        match percent {
            1..=99 => Some(Self(percent)),
            0 | 100..=u8::MAX => None,
        }
    }

    pub(crate) const fn get(self) -> u8 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_share_is_a_whole_percent_from_1_to_99_and_nothing_else_is_one() {
        assert_eq!(Percent::new(0), None, "0 would be due at every turn's end");
        assert_eq!(Percent::new(1).map(Percent::get), Some(1));
        assert_eq!(Percent::new(99).map(Percent::get), Some(99));
        for out in [100, 101, 255] {
            assert_eq!(Percent::new(out), None, "{out} is not a share of a window");
        }
        assert_eq!(
            Percent::new(75),
            Some(Percent::DEFAULT),
            "the default is a share the check lets through"
        );
    }
}
