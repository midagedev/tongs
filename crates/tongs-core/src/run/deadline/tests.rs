use super::*;

const START: u64 = 1_765_000_000_000;

fn at(offset_ms: u64) -> UnixMillis {
    UnixMillis::new(START + offset_ms)
}

/// A limit of `seconds`, counted from [`START`].
fn limit(seconds: u64) -> Deadline {
    Deadline::counted_from(at(0), Millis::new(seconds * 1000))
}

fn text_of(note: Option<NoteEntry>) -> String {
    let note = note.expect("a note was owed");
    assert_eq!(note.note, NoteKind::Deadline, "the one kind of this limit");
    note.text
}

#[test]
fn the_deadline_is_counted_from_a_reading_and_read_against_later_ones() {
    let deadline = limit(600);
    assert_eq!(deadline.total(), Millis::new(600_000));
    assert_eq!(
        deadline.left(at(0)),
        Millis::new(600_000),
        "all of it at the start"
    );
    assert_eq!(
        deadline.left(at(450_000)),
        Millis::new(150_000),
        "less later"
    );
    assert_eq!(
        deadline.left(at(600_000)),
        Millis::new(0),
        "none at the instant"
    );
    assert_eq!(
        deadline.left(at(9_000_000)),
        Millis::new(0),
        "and none after it, never a wrapped number"
    );
    assert_eq!(
        Deadline::counted_from(UnixMillis::new(u64::MAX), Millis::new(5)).left(UnixMillis::new(0)),
        Millis::new(u64::MAX),
        "an end past the largest instant saturates"
    );
}

#[test]
fn a_quarter_or_less_is_short_and_more_than_a_quarter_is_not() {
    let total = Millis::new(600_000);
    for (left, want) in [
        (600_000, Stand::Ample),
        (150_001, Stand::Ample),
        (150_000, Stand::Short),
        (1, Stand::Short),
        (0, Stand::Short),
    ] {
        assert_eq!(
            Stand::of(Millis::new(left), total),
            want,
            "{left} ms of {total}"
        );
    }
    assert_eq!(
        Stand::of(Millis::new(0), Millis::new(0)),
        Stand::Short,
        "a limit of nothing is short from the start"
    );
}

#[test]
fn what_was_told_moves_forward_by_the_table_and_never_back() {
    use Stand::{Ample, Short};
    use Told::{Nothing, Short as ToldShort, Start};
    let table = [
        (Nothing, Ample, Start, Some(Say::Start)),
        (Nothing, Short, Start, Some(Say::Start)),
        (Start, Short, ToldShort, Some(Say::Short)),
        (Start, Ample, Start, None),
        (ToldShort, Ample, ToldShort, None),
        (ToldShort, Short, ToldShort, None),
    ];
    for (told, stand, after, say) in table {
        assert_eq!(
            told.owed(stand),
            (after, say),
            "{told:?} with the time {stand:?}"
        );
    }
}

#[test]
fn a_session_without_a_limit_is_owed_nothing_at_any_time() {
    let open = Timing::of(None);
    assert_eq!(open, Timing::Open);
    for now in [0, 1_000, u64::MAX / 2] {
        assert_eq!(
            open.owes(at(now)),
            (Timing::Open, None),
            "no limit, no note, whatever the clock reads"
        );
    }
}

#[test]
fn a_limit_tells_the_start_once_the_short_once_and_nothing_else() {
    let mut timing = Timing::of(Some(limit(600)));
    // The start, at the run's first request.
    let (next, note) = timing.owes(at(0));
    assert_eq!(
        text_of(note),
        "Context from tongs, not from the user: this run has 10 minutes. When time is short you will be told once; have a usable result in place before then."
    );
    timing = next;
    // Plenty of time: the model is not told again, however often it is asked.
    for now in [1_000, 60_000, 449_999] {
        let (same, note) = timing.owes(at(now));
        assert_eq!((same, note), (timing, None), "nothing at {now} ms");
    }
    // A quarter left.
    let (next, note) = timing.owes(at(450_000));
    assert_eq!(
        text_of(note),
        "Context from tongs, not from the user: the time of this run is short, with 2 minutes left of its 10 minutes. Finish with what works now: make sure what is in place is usable, then say what is done and what is not."
    );
    timing = next;
    // Never more than those two.
    for now in [450_001, 500_000, 600_000, 900_000] {
        let (same, note) = timing.owes(at(now));
        assert_eq!(
            (same, note),
            (timing, None),
            "nothing at {now} ms: the two were said"
        );
    }
}

#[test]
fn a_run_that_starts_short_is_told_the_start_first_and_the_short_note_at_the_next_boundary() {
    let timing = Timing::of(Some(limit(600)));
    let (after_start, first) = timing.owes(at(500_000));
    assert!(
        text_of(first).contains("this run has 10 minutes"),
        "the start is always the first note, and never the two in one"
    );
    let (after_short, second) = after_start.owes(at(500_000));
    assert_eq!(
        text_of(second),
        "Context from tongs, not from the user: the time of this run is short, with 100 seconds left of its 10 minutes. Finish with what works now: make sure what is in place is usable, then say what is done and what is not.",
        "the short note follows at the next boundary, with the time left then"
    );
    assert_eq!(
        after_short.owes(at(500_000)).1,
        None,
        "and nothing after the two"
    );
}

#[test]
fn a_new_limit_is_told_again_from_the_start() {
    let told = Timing::of(Some(limit(600))).owes(at(0)).0;
    let renewed = Timing::of(Some(limit(60)));
    assert_ne!(told, renewed, "a limit set again has been told nothing");
    assert!(
        renewed.owes(at(0)).1.is_some(),
        "so its start is owed again"
    );
}

#[test]
fn spans_are_read_in_seconds_under_two_minutes_and_in_whole_minutes_rounded_down() {
    for (millis, want) in [
        (0, "0 seconds"),
        (999, "0 seconds"),
        (1_000, "1 second"),
        (90_000, "90 seconds"),
        (119_999, "119 seconds"),
        (120_000, "2 minutes"),
        (179_999, "2 minutes"),
        (600_000, "10 minutes"),
        (7_200_000, "120 minutes"),
    ] {
        assert_eq!(span(Millis::new(millis)), want, "{millis} ms");
    }
}
