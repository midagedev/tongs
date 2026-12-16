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
fn a_quarter_or_less_is_short_and_more_than_a_quarter_is_not() {
    let total = Millis::new(600_000);
    for (left, want) in [
        (600_000, Stand::Ample),
        (300_000, Stand::Ample),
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
        (Nothing, Short, ToldShort, Some(Say::StartShort)),
        (Start, Ample, Start, None),
        (Start, Short, ToldShort, Some(Say::Short)),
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
    let (next, note) = timing.owes(at(0));
    assert_eq!(
        text_of(note),
        "Context from tongs, not from the user: this run has 10 minutes, and ends at 05:56:40 UTC. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Have a usable result in place before the end."
    );
    timing = next;
    for now in [1_000, 60_000, 300_000, 449_999] {
        let (same, note) = timing.owes(at(now));
        assert_eq!(
            (same, note),
            (timing, None),
            "nothing at {now} ms: half used is not a note"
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
            "nothing at {now} ms: the two were said"
        );
    }
}

#[test]
fn a_run_that_starts_with_more_than_a_quarter_left_is_told_the_start_as_it_always_is() {
    let (after_start, first) = Timing::of(Some(limit(600))).owes(at(350_000));
    assert!(
        text_of(first).contains(
            "this run has 10 minutes, and ends at 05:56:40 UTC. After each turn's tool calls"
        ),
        "the start states the whole limit and its end: the result's line says what is left"
    );
    assert_eq!(after_start.owes(at(400_000)), (after_start, None));
    assert!(
        text_of(after_start.owes(at(450_000)).1).contains("a quarter of this run's time is left"),
        "the short note comes in its time"
    );
}

#[test]
fn a_run_that_starts_short_is_told_what_is_left_and_the_rule_in_one_note_and_nothing_after() {
    let timing = Timing::of(Some(limit(600)));
    let (after_start, first) = timing.owes(at(500_000));
    assert_eq!(
        text_of(first),
        "Context from tongs, not from the user: this run has 100 seconds left of its 10 minutes, and ends at 05:56:40 UTC: a quarter of its time or less. After each turn's tool calls, the last result ends with the time left; go by that, not by a guess. Start nothing that cannot finish in that time; make sure what is in place is usable before the end, then say what is done and what is not."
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
        start_note(late).contains("this run has 10 minutes, and ends at 00:05:00 UTC. "),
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

#[test]
fn a_stamp_is_one_last_line_of_an_output_or_an_error_and_no_limit_stamps_nothing() {
    let limited = Timing::of(Some(limit(3600)));
    let stamp = "[tongs: 51 minutes left of this run's 60 minutes]";
    for (text, want) in [
        ("hello", format!("hello\n{stamp}")),
        ("hello\n", format!("hello\n{stamp}")),
        ("", stamp.to_owned()),
    ] {
        assert_eq!(
            limited.stamped(ToolResult::output(text), at(540_000)),
            ToolResult::output(want),
            "{text:?}"
        );
    }
    assert_eq!(
        limited.stamped(ToolResult::output("x"), at(3_510_000)),
        ToolResult::output("x\n[tongs: 90 seconds left of this run's 60 minutes]"),
        "seconds under two minutes, as the notes say a span"
    );
    assert_eq!(
        limited.stamped(ToolResult::output("x"), at(9_000_000)),
        ToolResult::output("x\n[tongs: 0 seconds left of this run's 60 minutes]"),
        "and none after the end"
    );
    let name = crate::entry::ErrorName::new("not_found").expect("a name");
    assert_eq!(
        limited.stamped(
            ToolResult::Error {
                name: name.clone(),
                message: "no file a.txt".to_owned()
            },
            at(540_000)
        ),
        ToolResult::Error {
            name,
            message: format!("no file a.txt\n{stamp}")
        },
        "a refusal is read as a result is"
    );
    assert_eq!(
        limited.stamped(
            ToolResult::Rejected {
                why: Some("no".to_owned())
            },
            at(540_000)
        ),
        ToolResult::Rejected {
            why: Some(format!("no\n{stamp}"))
        },
        "a rejection has text, and the run goes on after it"
    );
    for result in [
        ToolResult::Cancelled,
        ToolResult::NotRun,
        ToolResult::Interrupted,
    ] {
        assert_eq!(
            limited.stamped(result.clone(), at(540_000)),
            result,
            "a result with no text of its own is left as it is"
        );
    }
    assert_eq!(
        Timing::Open.stamped(ToolResult::output("hello"), at(540_000)),
        ToolResult::output("hello"),
        "no limit, no stamp"
    );
}

#[test]
fn a_result_that_shows_an_image_is_stamped_in_its_text_and_keeps_the_image() {
    use crate::image::{BlobHash, ImageMedia, ImageRef, ToolImage};
    use crate::units::Bytes;
    let images = vec![ToolImage::new(
        "a.png",
        ImageRef {
            sha256: BlobHash::from_bytes([7; 32]),
            media: ImageMedia::Png,
            bytes: Bytes::new(74),
            width: 8,
            height: 6,
        },
    )];
    let shown = |text: &str| ToolResult::Output {
        text: text.to_owned(),
        exit: None,
        images: images.clone(),
        check: None,
    };
    assert_eq!(
        Timing::of(Some(limit(3600))).stamped(shown("a.png (8x6)"), at(540_000)),
        shown("a.png (8x6)\n[tongs: 51 minutes left of this run's 60 minutes]"),
        "the line ends the tool message, and the image follows it as it did"
    );
}

#[test]
fn the_stamp_falls_on_the_last_call_or_on_a_rejection_before_it_and_once_a_turn() {
    let output = ToolResult::output("x");
    let rejected = ToolResult::Rejected {
        why: Some("no".to_owned()),
    };
    assert!(Stamp::of_turn(true).falls_on(&output), "one call");
    assert!(!Stamp::of_turn(false).falls_on(&output), "a call follows");
    assert!(
        Stamp::of_turn(false).falls_on(&rejected),
        "the calls after a rejection are not run"
    );
    assert!(Stamp::of_turn(false).at_call(true).falls_on(&output));
    assert!(
        !Stamp::Settled.at_call(true).falls_on(&ToolResult::NotRun),
        "a turn the rejection stamped is not stamped again"
    );
}

#[test]
fn only_the_line_this_code_writes_is_taken_off_and_the_rest_is_the_result_as_the_tool_gave_it() {
    let limited = Timing::of(Some(limit(3600)));
    let name = crate::entry::ErrorName::new("not_found").expect("a name");
    for result in [
        ToolResult::output("hello"),
        ToolResult::output(""),
        ToolResult::output("a\nb"),
        ToolResult::Error {
            name,
            message: "no file a.txt — look again".to_owned(),
        },
        ToolResult::Rejected {
            why: Some("no".to_owned()),
        },
    ] {
        for now in [540_000, 3_510_000, 3_599_000, 9_000_000] {
            let stamped = limited.stamped(result.clone(), at(now));
            assert_ne!(stamped, result);
            assert_eq!(*without_time_left(&stamped), result, "{stamped:?}");
        }
        assert!(
            matches!(without_time_left(&result), Cow::Borrowed(_)),
            "a result with no stamp is read where it is"
        );
    }
    for text in [
        "[tongs: 51 minutes left of this run's 60 minutes]\nmore",
        "x\n[tongs: soon left of this run's 60 minutes]",
        "x\n[tongs: 51 hours left of this run's 60 minutes]",
        "x\n[tongs: 51 minutes left of this run's 60 minutes] ",
        "x\n[tongs: 51 minutes left]",
    ] {
        let result = ToolResult::output(text);
        assert_eq!(*without_time_left(&result), result, "{text:?}");
    }
}
