//! What the UI knows of the person's window, and the one rule that decides when the chat calls them back to it.
//!
//! The window is one value, [`Window`]: in focus, out of focus with no approval card having called the person since,
//! or out of focus with one having called them. A notice ([`Notice`]) is decided by that value and the event, and the
//! value moves in the same step, so the rule is a function from the window and the event to the window and whether
//! it rings. The events that move the window are the terminal's focus reports; a terminal that reports none leaves
//! the window as it began, in focus, and nothing rings for it.
//!
//! | window now | a turn ends | an approval card shows | focus is gained | focus is lost |
//! |---|---|---|---|---|
//! | [`Window::Seen`] | quiet | quiet | stays | [`Window::Away`] |
//! | [`Window::Away`] | rings, stays | rings, becomes [`Window::Called`] | [`Window::Seen`] | stays |
//! | [`Window::Called`] | rings, becomes [`Window::Away`] | quiet | [`Window::Seen`] | stays |
//!
//! A card rings once while the person is away: the next card of the same turn is quiet, and a turn's end calls them
//! again and lets the first card of the next turn ring.

use crate::msg::Notice;

/// What the UI knows of whether the person sees the window, and whether a card has called them since they looked away.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Window {
    /// In focus, or on a terminal that reports no focus: nothing rings. A terminal that never says it lost focus is
    /// read as one the person is looking at, never as one they are away from.
    #[default]
    Seen,
    /// Out of focus, and no approval card has rung since focus was lost.
    Away,
    /// Out of focus, and an approval card has rung since: the next card, until a turn ends or focus returns, is quiet.
    Called,
}

impl Window {
    /// The window after the terminal reported that focus is `focused`.
    pub(crate) const fn focus(self, focused: bool) -> Window {
        match (focused, self) {
            (true, _) => Window::Seen,
            (false, Window::Seen) => Window::Away,
            (false, away @ (Window::Away | Window::Called)) => away,
        }
    }

    /// Whether the person sees the window as far as the UI knows: what the clock's pace reads.
    pub(crate) const fn seen(self) -> bool {
        match self {
            Window::Seen => true,
            Window::Away | Window::Called => false,
        }
    }

    /// The window after `notice` happened, and whether it rings: the table of the module.
    pub(crate) const fn notice(self, notice: Notice) -> (Window, bool) {
        match (self, notice) {
            (Window::Seen, Notice::TurnEnded | Notice::ApprovalNeeded) => (Window::Seen, false),
            (Window::Away | Window::Called, Notice::TurnEnded) => (Window::Away, true),
            (Window::Away, Notice::ApprovalNeeded) => (Window::Called, true),
            (Window::Called, Notice::ApprovalNeeded) => (Window::Called, false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_of_the_module_is_the_rule_cell_by_cell() {
        use Notice::{ApprovalNeeded, TurnEnded};
        use Window::{Away, Called, Seen};
        let cells = [
            (Seen, TurnEnded, Seen, false),
            (Seen, ApprovalNeeded, Seen, false),
            (Away, TurnEnded, Away, true),
            (Away, ApprovalNeeded, Called, true),
            (Called, TurnEnded, Away, true),
            (Called, ApprovalNeeded, Called, false),
        ];
        for (window, notice, after, rings) in cells {
            assert_eq!(
                window.notice(notice),
                (after, rings),
                "{window:?} then {notice:?}"
            );
        }
    }

    #[test]
    fn focus_moves_the_window_and_gaining_it_forgets_what_rang() {
        assert_eq!(Window::Seen.focus(false), Window::Away);
        assert_eq!(
            Window::Away.focus(false),
            Window::Away,
            "lost twice is lost"
        );
        assert_eq!(
            Window::Called.focus(false),
            Window::Called,
            "a second loss report forgets nothing"
        );
        for window in [Window::Seen, Window::Away, Window::Called] {
            assert_eq!(window.focus(true), Window::Seen, "{window:?}: gained");
        }
        assert_eq!(Window::default(), Window::Seen, "no report is in focus");
        assert!(Window::Seen.seen() && !Window::Away.seen() && !Window::Called.seen());
    }
}
