use std::num::NonZeroU64;

use tongs_core::events::{Event, Refusal};

use super::{Limits, Millis, STREAM_IDLE, Sink, deadline_of, limits_of};
use crate::args::{JsonDeltas, Output};
use crate::config::{Given, Origin, Resolved};
use crate::printed::Stdout;

#[test]
fn the_idle_limit_of_a_run_is_the_default_until_a_flag_or_the_file_names_another() {
    assert_eq!(limits_of(&Resolved::default()).idle, Some(STREAM_IDLE));
    let given = |seconds, origin| Given {
        value: NonZeroU64::new(seconds).unwrap(),
        origin,
    };
    let settings = Resolved {
        idle_timeout: Some(given(45, Origin::Flag)),
        ..Resolved::default()
    };
    assert_eq!(limits_of(&settings).idle, Some(Millis::new(45_000)));
    assert_eq!(
        limits_of(&settings).turns,
        Limits::default().turns,
        "nothing else of the limits moved"
    );
}

#[test]
fn the_compaction_stopped_row_is_one_line_and_inert_whatever_the_server_said() {
    let mut out = Vec::new();
    let mut err = Vec::new();
    {
        let mut sink = Sink::new(
            &mut out,
            &mut err,
            (Output::Human, JsonDeltas::On),
            "model",
            Stdout::Elsewhere,
        );
        let refusal = Refusal::of(&"summary_failed: \u{1b}[2Jgone\nsecond line — the run goes on");
        sink.mail_row(&Event::CompactionStopped { refusal })
            .expect("the row is written");
    }
    let said = String::from_utf8(err).expect("a row is text");
    assert_eq!(
        said, "summary_failed: \\u{1b}[2Jgone\\nsecond line — the run goes on\n",
        "the escape and the line feed are written out, and it is one line"
    );
    assert!(out.is_empty(), "nothing on standard output");
}

fn limit_of(seconds: u64) -> super::Timed {
    let given = Given {
        value: NonZeroU64::new(seconds).unwrap(),
        origin: Origin::Flag,
    };
    deadline_of(&Resolved {
        timeout: Some(given),
        ..Resolved::default()
    })
    .expect("a limit")
}

#[test]
fn the_stop_of_a_timed_run_is_one_monotonic_instant_counted_at_the_start() {
    let five = std::time::Duration::from_secs(5);
    assert!(
        deadline_of(&Resolved::default()).is_none(),
        "no limit, no stop"
    );
    let before = tokio::time::Instant::now();
    let timed = limit_of(5);
    let after = tokio::time::Instant::now();
    assert!(
        timed.stop_at >= before + five && timed.stop_at <= after + five,
        "the stop is the limit past the moment it was counted"
    );
    assert_eq!(
        timed.deadline.total(),
        Millis::new(5_000),
        "the notes count the same limit"
    );
    let far = limit_of(u64::MAX / 1000);
    assert!(
        far.stop_at > timed.stop_at,
        "a limit too long to count is put at the far end, not wrapped to the start"
    );
}
