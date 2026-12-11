//! The four modes: their words, the cycle, what each asks, and the one gate on `all`.

use super::*;
use crate::tools::ApprovalMode::{All, Ask, Edits, Plan};

const MODES: [ApprovalMode; 4] = [Ask, Edits, Plan, All];

#[test]
fn the_words_round_trip_and_nothing_else_parses() {
    for mode in MODES {
        assert_eq!(
            ApprovalMode::parse(mode.word()),
            Some(mode),
            "{mode:?}'s word parses back to it"
        );
    }
    assert_eq!(MODES.map(ApprovalMode::word), ApprovalMode::WORDS);
    for bad in ["", "Ask", "ASK", "edit", "plan ", "yolo", "all\n"] {
        assert_eq!(ApprovalMode::parse(bad), None, "{bad:?} is not a mode");
    }
}

#[test]
fn the_cycle_is_ask_edits_plan_and_never_enters_all() {
    assert_eq!(Ask.cycled(), Edits);
    assert_eq!(Edits.cycled(), Plan);
    assert_eq!(Plan.cycled(), Ask);
    assert_eq!(All.cycled(), Ask, "leaving all by the cycle lands in ask");
    for mode in MODES {
        assert_ne!(mode.cycled(), All, "{mode:?} does not cycle into all");
    }
}

#[test]
fn the_seat_refuses_all_unless_the_host_permitted_it_and_changes_nothing_when_it_refuses() {
    let withheld = ModeSeat::new(AllPermit::Withheld);
    withheld.set(Plan).expect("plan needs no permit");
    assert_eq!(withheld.set(All), Err(ModeError::AllWithheld));
    assert_eq!(
        withheld.get(),
        Plan,
        "a refused switch leaves the mode as it was"
    );
    for _ in 0..6 {
        assert_ne!(
            withheld.cycle(),
            All,
            "no number of key presses reaches all"
        );
    }
    let granted = ModeSeat::new(AllPermit::Granted);
    granted.set(All).expect("permitted");
    assert_eq!(granted.get(), All);
    assert_eq!(granted.cycle(), Ask, "the cycle leaves all for ask");
}

#[test]
fn reopening_keeps_every_mode_but_all_without_a_permit_which_becomes_ask_and_says_so() {
    let withheld = ModeSeat::new(AllPermit::Withheld);
    for mode in [Ask, Edits, Plan] {
        assert_eq!(withheld.reopen(mode), Reopened::Kept(mode));
        assert_eq!(withheld.get(), mode);
    }
    withheld.set(Plan).expect("plan");
    assert_eq!(withheld.reopen(All), Reopened::Downgraded { from: All });
    assert_eq!(
        withheld.get(),
        Ask,
        "a downgraded session is in ask, not in what the chat was in"
    );
    let granted = ModeSeat::new(AllPermit::Granted);
    assert_eq!(granted.reopen(All), Reopened::Kept(All));
    assert_eq!(granted.get(), All);
}
