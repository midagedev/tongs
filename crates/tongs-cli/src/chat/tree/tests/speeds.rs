//! The speed ledger of a path: which answered requests it holds, in which run, and what an old journal gives it.

use tongs_core::speed::{Decode, Pace, Rate, Speed};
use tongs_core::units::{Millis, Tokens};

use super::images::Path;
use crate::speed::{card, ledger_of};

/// A speed whose decode is the engine's own, `n` tokens at 50 a second.
fn told(n: u64, wait: u64) -> Speed {
    let pace = Pace {
        tokens: Tokens::new(n),
        rate: Rate::try_from(50_000).unwrap(),
    };
    Speed {
        first_token: Some(Millis::new(wait)),
        decode: Some(Decode::Server(pace)),
        prompt: None,
        wall: Millis::new(wait + 1_000),
    }
}

#[test]
fn a_run_is_the_answers_between_one_message_and_the_next_and_an_old_entry_is_left_out() {
    let mut path = Path::new();
    path.user();
    path.answer_speed(Some(told(100, 200)));
    path.answer_speed(Some(told(60, 150)));
    path.user();
    path.answer_speed(Some(told(40, 300)));
    // An entry from before speed was kept: no speed, so no row and no made-up number.
    path.user();
    path.answer_speed(None);
    let ledger = ledger_of(path.entries());
    let runs: Vec<u32> = ledger
        .requests()
        .iter()
        .map(|request| request.run)
        .collect();
    assert_eq!(
        runs,
        [1, 1, 2],
        "two requests of the first message, one of the second"
    );
    let card = card(&ledger);
    assert_eq!(
        card.last_run.len(),
        1,
        "the newest run that has a measured request"
    );
    assert_eq!(
        card.session.requests, 3,
        "the old entry is not a request of the card"
    );
}

#[test]
fn a_path_written_before_speed_was_kept_has_an_empty_ledger_and_an_empty_card() {
    let mut path = Path::new();
    path.user();
    path.answer_speed(None);
    path.user();
    path.answer_speed(None);
    let ledger = ledger_of(path.entries());
    assert!(
        ledger.requests().is_empty(),
        "nothing measured, nothing listed"
    );
    let card = card(&ledger);
    assert!(
        card.last_run.is_empty() && card.session.requests == 0,
        "{card:?}"
    );
}
