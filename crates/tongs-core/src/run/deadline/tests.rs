use super::*;

const START: u64 = 1_765_000_000_000;

fn at(offset_ms: u64) -> UnixMillis {
    UnixMillis::new(START + offset_ms)
}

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
fn half_or_less_is_half_used_a_quarter_or_less_is_short_and_more_than_half_is_ample() {
    let total = Millis::new(600_000);
    for (left, want) in [
        (600_000, Stand::Ample),
        (300_001, Stand::Ample),
        (300_000, Stand::HalfUsed),
        (150_001, Stand::HalfUsed),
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
    use Stand::{Ample, HalfUsed, Short};
    use Told::{Half, Nothing, Short as ToldShort, Start};
    let table = [
        (Nothing, Ample, Start, Some(Say::Start)),
        (Nothing, HalfUsed, Half, Some(Say::StartPastHalf)),
        (Nothing, Short, ToldShort, Some(Say::StartShort)),
        (Start, Ample, Start, None),
        (Start, HalfUsed, Half, Some(Say::Half)),
        (Start, Short, ToldShort, Some(Say::Short)),
        (Half, Ample, Half, None),
        (Half, HalfUsed, Half, None),
        (Half, Short, ToldShort, Some(Say::Short)),
        (ToldShort, Ample, ToldShort, None),
        (ToldShort, HalfUsed, ToldShort, None),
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
fn a_limit_tells_the_start_the_half_and_the_short_once_each_and_nothing_else() {
    let mut timing = Timing::of(Some(limit(600)));
    let (next, note) = timing.owes(at(0));
    assert_eq!(
        text_of(note),
        "Context from tongs, not from the user: this run has 10 minutes, and ends at 05:56:40 UTC (`date -u`, where you can run it, shows the time now). You will be told when half of the time is used and when a quarter is left; until you are told, more than half is left. Have a usable result in place before the end."
    );
    timing = next;
    for now in [1_000, 60_000, 299_999] {
        let (same, note) = timing.owes(at(now));
        assert_eq!((same, note), (timing, None), "nothing at {now} ms");
    }
    let (next, note) = timing.owes(at(300_000));
    assert_eq!(
        text_of(note),
        "Context from tongs, not from the user: half of this run's time is used: 5 minutes left of its 10 minutes."
    );
    timing = next;
    for now in [300_001, 400_000, 449_999] {
        let (same, note) = timing.owes(at(now));
        assert_eq!(
            (same, note),
            (timing, None),
            "nothing at {now} ms: the half was said"
        );
    }
    let (next, note) = timing.owes(at(450_000));
    assert_eq!(
        text_of(note),
        "Context from tongs, not from the user: a quarter of this run's time is left: 2 minutes of its 10 minutes. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not."
    );
    timing = next;
    for now in [450_001, 500_000, 600_000, 900_000] {
        let (same, note) = timing.owes(at(now));
        assert_eq!(
            (same, note),
            (timing, None),
            "nothing at {now} ms: the three were said"
        );
    }
}

#[test]
fn a_first_later_reading_already_short_skips_the_half_note_for_good() {
    let (after_start, _) = Timing::of(Some(limit(600))).owes(at(0));
    let (after_short, note) = after_start.owes(at(460_000));
    assert!(
        text_of(note)
            .contains("a quarter of this run's time is left: 2 minutes of its 10 minutes."),
        "the short note, and no half note before it or with it"
    );
    for now in [460_000, 470_000, 900_000] {
        assert_eq!(
            after_short.owes(at(now)),
            (after_short, None),
            "nothing at {now} ms: a half note never follows the short one"
        );
    }
}

#[test]
fn a_run_that_starts_past_half_is_told_what_is_left_in_one_note_and_then_only_the_short_note() {
    let timing = Timing::of(Some(limit(600)));
    let (after_start, first) = timing.owes(at(350_000));
    assert_eq!(
        text_of(first),
        "Context from tongs, not from the user: this run has 4 minutes left of its 10 minutes, and ends at 05:56:40 UTC (`date -u`, where you can run it, shows the time now). You will be told when a quarter of the time is left; until you are told, more than a quarter is left. Have a usable result in place before the end."
    );
    for now in [350_000, 400_000, 449_999] {
        assert_eq!(
            after_start.owes(at(now)),
            (after_start, None),
            "nothing at {now} ms: the start said that half is used"
        );
    }
    let (after_short, second) = after_start.owes(at(450_000));
    assert!(
        text_of(second).starts_with(
            "Context from tongs, not from the user: a quarter of this run's time is left: 2 minutes of its 10 minutes."
        ),
        "the short note comes in its time"
    );
    assert_eq!(after_short.owes(at(500_000)), (after_short, None));
}

#[test]
fn a_run_that_starts_short_is_told_what_is_left_and_the_rule_in_one_note_and_nothing_after() {
    let timing = Timing::of(Some(limit(600)));
    let (after_start, first) = timing.owes(at(500_000));
    assert_eq!(
        text_of(first),
        "Context from tongs, not from the user: this run has 100 seconds left of its 10 minutes, and ends at 05:56:40 UTC (`date -u`, where you can run it, shows the time now). That is a quarter of its time or less, and you will not be told again. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not."
    );
    for now in [500_000, 550_000, 900_000] {
        assert_eq!(
            after_start.owes(at(now)),
            (after_start, None),
            "nothing at {now} ms: the one note said it all"
        );
    }
}

#[test]
fn the_end_is_the_utc_time_of_day_of_the_deadline_s_instant_on_whichever_day_it_falls() {
    const DAY: u64 = 86_400_000;
    for (now, total, want) in [
        (0, 0, "00:00:00"),
        (0, 3_661_000, "01:01:01"),
        (20_453 * DAY + 86_399_999, 0, "23:59:59"),
        (20_453 * DAY + 86_100_000, 600_000, "00:05:00"),
        (20_453 * DAY + 43_200_000, 2 * DAY + 5_000, "12:00:05"),
    ] {
        let deadline = Deadline::counted_from(UnixMillis::new(now), Millis::new(total));
        assert_eq!(deadline.ends_at_utc(), want, "{total} ms from {now}");
    }
    let late = Deadline::counted_from(
        UnixMillis::new(20_453 * DAY + 86_100_000),
        Millis::new(600_000),
    );
    assert!(
        start_note(late).contains(
            "this run has 10 minutes, and ends at 00:05:00 UTC (`date -u`, where you can run it, shows the time now)."
        ),
        "a run that crosses midnight ends at a time of the next day"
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
