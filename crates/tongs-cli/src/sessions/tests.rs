use tongs_core::entry::HeadName;
use tongs_core::ids::SessionId;
use tongs_core::journal::JournalError;
use tongs_core::tree::{Listed, SessionCard};
use tongs_core::units::{Bytes, UnixMillis};

use super::{latest, utc};
use crate::exit::Exit;
use crate::failure::Failure;

#[test]
fn an_instant_is_its_utc_date_and_minute() {
    assert_eq!(utc(0), "1970-01-01 00:00Z", "the epoch");
    // 2026-12-09 13:45:30.500 UTC.
    assert_eq!(utc(1_796_823_930_500), "2026-12-09 13:45Z");
    // A leap day: 2024-02-29 23:59 UTC.
    assert_eq!(utc(1_709_251_140_000), "2024-02-29 23:59Z");
    // The first minute of a year: 2000-01-01 00:00 UTC.
    assert_eq!(utc(946_684_800_000), "2000-01-01 00:00Z");
}

fn id(n: u8) -> SessionId {
    let mut bytes = [0; 16];
    bytes[15] = n;
    SessionId::from_bytes(bytes)
}

/// The session number `n`, last used at `at` ms, with `turns` turns.
fn used(n: u8, at: u64, turns: u32) -> Listed {
    Listed {
        session: id(n),
        card: Ok(SessionCard {
            session: id(n),
            title: String::new(),
            last_activity: UnixMillis::new(at),
            entries: 1,
            heads: 1,
            active: HeadName::main(),
            turns,
            last_verdict: None,
            last_engine: None,
            left_started: false,
            pending: Bytes::default(),
        }),
    }
}

/// The session number `n`, whose journal cannot be read.
fn damaged(n: u8) -> Listed {
    Listed {
        session: id(n),
        card: Err(JournalError::Empty { session: id(n) }),
    }
}

/// The session `latest` picks, or the number of unreadable journals its refusal counts.
fn picked(listed: &[Listed]) -> Result<SessionId, usize> {
    latest(listed).map_err(|failure| {
        let Failure::NoSessionToContinue { unreadable } = &failure else {
            panic!("another failure: {failure}")
        };
        *unreadable
    })
}

#[test]
fn the_session_continued_is_the_one_whose_journal_was_written_last_whatever_the_listing_order() {
    let listed = [used(1, 5_000, 1), used(2, 9_000, 1), used(3, 7_000, 1)];
    assert_eq!(picked(&listed), Ok(id(2)));
    let reversed = [used(3, 7_000, 1), used(2, 9_000, 1), used(1, 5_000, 1)];
    assert_eq!(
        picked(&reversed),
        Ok(id(2)),
        "the order of the store is not the order of use"
    );
}

#[test]
fn of_two_sessions_with_the_same_time_the_smaller_id_is_continued_in_whatever_order_they_come() {
    let sessions = [used(7, 4_000, 1), used(3, 9_000, 1), used(5, 9_000, 2)];
    // Every order the three can be given in: the rule is on the data, so the answer is one.
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let listed: Vec<Listed> = order
            .iter()
            .map(|&place| {
                let n = [7, 3, 5][place];
                let (at, turns) = [(4_000, 1), (9_000, 1), (9_000, 2)][place];
                used(n, at, turns)
            })
            .collect();
        assert_eq!(
            picked(&listed),
            Ok(id(3)),
            "{order:?}: the tie goes to the smaller id"
        );
    }
    assert_eq!(picked(&sessions), Ok(id(3)));
}

#[test]
fn a_session_that_asked_nothing_is_never_continued_even_when_it_is_the_newest() {
    let listed = [used(1, 5_000, 1), used(2, 99_000, 0)];
    assert_eq!(
        picked(&listed),
        Ok(id(1)),
        "the empty one has nothing to go back to"
    );
}

#[test]
fn a_journal_that_cannot_be_read_is_passed_over_even_when_it_is_listed_first() {
    let listed = [damaged(9), used(1, 5_000, 1)];
    assert_eq!(picked(&listed), Ok(id(1)));
}

#[test]
fn with_nothing_to_continue_the_refusal_counts_the_journals_that_could_not_be_read() {
    assert_eq!(picked(&[]), Err(0));
    assert_eq!(
        picked(&[used(1, 5_000, 0)]),
        Err(0),
        "a session of no turns is not a session to continue"
    );
    assert_eq!(picked(&[damaged(1), used(2, 1, 0), damaged(3)]), Err(2));
    let refusal = latest(&[]).err().map(|failure| failure.exit());
    assert_eq!(refusal, Some(Exit::Usage));
}
