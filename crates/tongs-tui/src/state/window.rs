use crate::msg::Notice;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Window {
    #[default]
    Seen,
    Away,
    Called,
}

impl Window {
    pub(crate) const fn focus(self, focused: bool) -> Window {
        match (focused, self) {
            (true, _) => Window::Seen,
            (false, Window::Seen) => Window::Away,
            (false, away @ (Window::Away | Window::Called)) => away,
        }
    }

    pub(crate) const fn seen(self) -> bool {
        match self {
            Window::Seen => true,
            Window::Away | Window::Called => false,
        }
    }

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
