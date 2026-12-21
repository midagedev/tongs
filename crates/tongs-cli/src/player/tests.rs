use std::num::NonZeroU32;
use std::sync::Arc;

use tongs_core::engine::CancellationToken;
use tongs_core::events::{Event, TurnEnd};
use tongs_core::ids::EntryId;
use tongs_core::outcome::{CacheBreak, FieldDiff, PrefixDiff, Reused, Usage, Verdict};
use tongs_core::units::Tokens;

use super::{Lines, PlayError, Printer, Tally};
use crate::printed::Stdout;

mod events_escape;

fn text(piece: &str) -> Event {
    Event::TextDelta {
        text: Arc::from(piece),
    }
}

fn turn_ended() -> Event {
    Event::TurnEnded {
        turn: 1,
        speed: None,
        entry: EntryId::from_bytes([1; 16]),
        end: TurnEnd::Answered {
            finish: Some("stop".to_owned()),
        },
        usage: Usage {
            reused: Reused::Reported {
                prompt: Tokens::new(10),
                cached: Tokens::new(0),
            },
            completion: Some(Tokens::new(2)),
        },
        reread: Some(Tokens::new(10)),
        verdict: Verdict::NoFloor,
        cache_break: None,
        model: None,
    }
}

fn print(show: bool, events: bool, list: &[Event]) -> (Result<(), PlayError>, String, String) {
    print_lines(Lines::Stdout, show, events, list)
}

fn print_lines(
    lines: Lines,
    show: bool,
    events: bool,
    list: &[Event],
) -> (Result<(), PlayError>, String, String) {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let mut printer = Printer::new(&mut out, &mut err, show, events, lines, Stdout::Elsewhere);
    let cancel = CancellationToken::new();
    let mut tally = Tally {
        after: None,
        seen: 0,
        fired: false,
    };
    let mut result = Ok(());
    for event in list {
        result = printer.event(event, &mut tally, &cancel);
        if result.is_err() {
            break;
        }
    }
    (
        result,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

#[test]
fn the_token_fires_at_the_nth_delta_text_or_reasoning_and_only_once() {
    let cancel = CancellationToken::new();
    let mut tally = Tally {
        after: NonZeroU32::new(3),
        seen: 0,
        fired: false,
    };
    tally.delta(&cancel);
    tally.delta(&cancel);
    assert!(!cancel.is_cancelled(), "two deltas of three");
    tally.delta(&cancel);
    assert!(cancel.is_cancelled(), "the third fires it");
    assert!(tally.fired);
    tally.delta(&cancel);
    assert_eq!(
        tally.seen, 4,
        "later deltas are still counted, for the refusal's `seen`"
    );
}

#[test]
fn a_run_with_no_cancel_never_fires() {
    let cancel = CancellationToken::new();
    let mut tally = Tally {
        after: None,
        seen: 0,
        fired: false,
    };
    for _ in 0..100 {
        tally.delta(&cancel);
    }
    assert!(!cancel.is_cancelled());
    assert!(!tally.fired);
}

#[test]
fn a_turn_prints_its_outcome_line_numbered_in_the_order_the_session_sent_them() {
    let (result, out, err) = print(false, false, &[text("hi"), turn_ended(), turn_ended()]);
    assert!(result.is_ok());
    assert_eq!(
        out, "1 10 0 10 - no_floor stop\n2 10 0 10 - no_floor stop\n",
        "the run's own turn is 1 both times; the line's is not"
    );
    assert_eq!(err, "", "no events unless asked for");
}

#[test]
fn show_writes_the_text_and_puts_the_outcome_line_on_a_line_of_its_own() {
    let (_, out, _) = print(true, false, &[text("hel"), text("lo"), turn_ended()]);
    assert_eq!(
        out, "hello\n1 10 0 10 - no_floor stop\n",
        "a newline closes text that did not end in one"
    );
    let (_, out, _) = print(true, false, &[text("hello\n"), turn_ended()]);
    assert_eq!(
        out, "hello\n1 10 0 10 - no_floor stop\n",
        "and no blank line when it did"
    );
}

#[test]
fn events_are_written_to_stderr_one_json_line_each() {
    let (_, out, err) = print(false, true, &[text("hi"), turn_ended()]);
    assert_eq!(
        out, "1 10 0 10 - no_floor stop\n",
        "the log does not touch stdout"
    );
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines.len(), 2, "{err}");
    assert!(lines[0].starts_with("{\"event\":\"text_delta\""), "{err}");
    assert!(
        lines[1].starts_with("{\"end\":\"stop\",\"entry\":"),
        "{err}"
    );
}

#[test]
fn a_lagged_reader_ends_the_script_by_name_after_logging_what_it_read() {
    let (result, out, err) = print(false, true, &[Event::Lagged { dropped: 5 }, turn_ended()]);
    assert!(
        matches!(result, Err(PlayError::Lagged { dropped: 5 })),
        "{result:?}"
    );
    assert_eq!(
        out, "",
        "the turn after the gap is not printed as if nothing were lost"
    );
    assert!(
        err.contains("\"event\":\"lagged\""),
        "the gap itself is in the log: {err}"
    );
}

#[test]
fn a_closed_output_is_an_output_error_not_a_panic() {
    struct Closed;
    impl std::io::Write for Closed {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::ErrorKind::BrokenPipe.into())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let (mut out, mut err) = (Closed, Vec::new());
    let mut printer = Printer::new(
        &mut out,
        &mut err,
        false,
        false,
        Lines::Stdout,
        Stdout::Elsewhere,
    );
    let mut tally = Tally {
        after: None,
        seen: 0,
        fired: false,
    };
    let result = printer.event(&turn_ended(), &mut tally, &CancellationToken::new());
    assert!(matches!(result, Err(PlayError::Output(_))), "{result:?}");
}

#[test]
fn a_prompts_outcome_line_goes_to_stderr_and_stdout_holds_the_answer_alone() {
    let (result, out, err) = print_lines(
        Lines::Stderr,
        true,
        false,
        &[text("hel"), text("lo"), turn_ended()],
    );
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        out, "hello\n",
        "the answer, closed by a newline so that a shell prompt does not follow it on its line"
    );
    assert_eq!(err, "1 10 0 10 - no_floor stop\n", "the line is on stderr");
    let (_, out, err) = print_lines(Lines::Stderr, true, false, &[text("hi\n"), turn_ended()]);
    assert_eq!(
        (out.as_str(), err.as_str()),
        ("hi\n", "1 10 0 10 - no_floor stop\n"),
        "no blank line after an answer that ended in one"
    );
}

#[test]
fn the_events_and_a_prompts_outcome_line_share_stderr_in_the_order_they_came() {
    let (_, out, err) = print_lines(Lines::Stderr, true, true, &[text("hi"), turn_ended()]);
    assert_eq!(out, "hi\n");
    let lines: Vec<&str> = err.lines().collect();
    assert_eq!(lines.len(), 3, "{err}");
    assert!(lines[0].starts_with("{\"event\":\"text_delta\""), "{err}");
    assert!(lines[1].starts_with("{\"end\":\"stop\""), "{err}");
    assert_eq!(
        lines[2], "1 10 0 10 - no_floor stop",
        "the outcome line last"
    );
}

#[test]
fn a_cache_break_writes_one_line_to_stderr_without_touching_stdout() {
    let mut broken = turn_ended();
    if let Event::TurnEnded { cache_break, .. } = &mut broken {
        *cache_break = Some(Box::new(CacheBreak::ClientMoved {
            diff: PrefixDiff::TopFieldChanged {
                field: FieldDiff::ReasoningEffort,
            },
        }));
    }
    let (result, out, err) = print(false, false, &[broken.clone()]);
    assert!(result.is_ok(), "{result:?}");
    assert_eq!(
        out, "1 10 0 10 - no_floor stop\n",
        "stdout keeps only the outcome line"
    );
    assert_eq!(
        err, "prefix_break: request field reasoning_effort changed\n",
        "stderr gets the one concise break line"
    );
    let (_, _, err_events) = print(false, true, &[broken]);
    assert_eq!(
        err_events.lines().count(),
        1,
        "in --events mode stderr stays pure JSONL with cache_break inside turn_ended: {err_events}"
    );
}
