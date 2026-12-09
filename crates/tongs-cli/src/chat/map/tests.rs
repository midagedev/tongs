use std::sync::Arc;

use tongs_core::engine::{CallId, ServerError};
use tongs_core::entry::{Ended, ErrorName};
use tongs_core::events::{CallOutcome, Event, Refusal, TurnEnd, Wait};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::Stop;
use tongs_core::tools::Allowance;
use tongs_core::units::{Millis, Tokens as CoreTokens, UnixMillis};
use tongs_tui::{
    Config, Depth, Mono, Motion, Msg, Theme, Tokens, Ui, UiEvent, UiVerdict, WaitKind,
};

use super::{Mapper, Now, partial_end};
use crate::chat::tests::fixtures::{
    asked, finished, output, planned, refusal, reported, tool, turn_ended,
};
use crate::chat::tests::screen::Screen;

/// The instant every test maps at: the UI's clock at 10 s, the wall clock at 1 000 000 ms.
const NOW: Now = Now {
    mono: Mono(10_000),
    unix: 1_000_000,
};

fn map(mapper: &mut Mapper, event: &Event) -> Vec<UiEvent> {
    let mut out = Vec::new();
    mapper.map(event, NOW, &mut out);
    out
}

#[test]
fn deltas_become_the_answer_and_the_thinking_and_the_first_token_ends_the_wait() {
    let mut mapper = Mapper::new();
    assert_eq!(
        map(&mut mapper, &Event::TurnStarted { turn: 1 }),
        [UiEvent::TurnStarted],
        "a turn begins"
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::FirstToken {
                waited: Millis::new(40)
            }
        ),
        [UiEvent::TextDelta {
            text: String::new()
        }],
        "the first token ends the wait without text"
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::ThoughtDelta {
                text: Arc::from("hm")
            }
        ),
        [UiEvent::ReasoningDelta { text: "hm".into() }],
        "thinking is the reasoning"
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::TextDelta {
                text: Arc::from("Hi")
            }
        ),
        [UiEvent::TextDelta { text: "Hi".into() }],
        "text is the answer"
    );
}

#[test]
fn a_wait_starts_where_the_core_stamped_it_and_names_what_it_waits_for() {
    let mut mapper = Mapper::new();
    let wait = |wait| Event::Waiting {
        wait,
        since: UnixMillis::new(NOW.unix - 250),
    };
    assert_eq!(
        map(
            &mut mapper,
            &wait(Wait::RequestSent {
                reread_estimate: None,
                first_token_limit: None
            })
        ),
        [UiEvent::Wait {
            kind: WaitKind::FirstToken,
            since: Mono(NOW.mono.0 - 250)
        }],
        "a request without an estimate waits for its first token, from 250 ms ago"
    );
    assert_eq!(
        map(
            &mut mapper,
            &wait(Wait::RequestSent {
                reread_estimate: Some(CoreTokens::new(900)),
                first_token_limit: None
            })
        )[0],
        UiEvent::Wait {
            kind: WaitKind::Engine {
                reread: Tokens(900)
            },
            since: Mono(NOW.mono.0 - 250)
        },
        "with an estimate, the engine is re-reading that many tokens"
    );
    assert_eq!(
        map(
            &mut mapper,
            &wait(Wait::Retry {
                attempt: 1,
                after: Millis::new(500),
                why: Refusal::of(&"busy: the server is busy — wait")
            })
        )[0],
        UiEvent::Wait {
            kind: WaitKind::Retry { attempt: 2 },
            since: Mono(NOW.mono.0 - 250)
        },
        "the first retry is the second attempt"
    );
}

#[test]
fn a_call_is_asked_started_and_finished_on_one_row_named_by_its_command() {
    let mut mapper = Mapper::new();
    assert_eq!(
        map(&mut mapper, &planned("c1", "ls")),
        [],
        "a plan shows nothing yet"
    );
    assert_eq!(
        map(&mut mapper, &asked("c1", "ls")),
        [UiEvent::ApprovalRequested {
            id: 1,
            tool: "shell".into(),
            summary: "ls".into()
        }],
        "the prompt shows the exact command"
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::Waiting {
                wait: Wait::Approval {
                    call: CallId::new("c1")
                },
                since: UnixMillis::new(NOW.unix)
            }
        ),
        [UiEvent::Wait {
            kind: WaitKind::Approval {
                what: "shell ls".into()
            },
            since: NOW.mono
        }],
        "the wait names the call"
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::CallStarted {
                call: CallId::new("c1"),
                tool: tool("shell"),
                allowance: Allowance::Once
            }
        ),
        [UiEvent::ToolStarted {
            id: 1,
            name: "shell".into(),
            command: Some("ls".into())
        }],
        "the row opens with its command"
    );
    assert_eq!(
        map(&mut mapper, &finished("c1", output(Some(0)))),
        [UiEvent::ToolFinished {
            id: 1,
            exit: Some(0)
        }],
        "and closes with its exit"
    );
    // Servers number calls per answer: the same id in the next answer is a new row.
    assert_eq!(map(&mut mapper, &planned("c1", "pwd")), [], "planned again");
    assert_eq!(
        map(
            &mut mapper,
            &Event::CallStarted {
                call: CallId::new("c1"),
                tool: tool("shell"),
                allowance: Allowance::Once
            }
        ),
        [UiEvent::ToolStarted {
            id: 2,
            name: "shell".into(),
            command: Some("pwd".into())
        }],
        "a reused server id gets a new row"
    );
}

#[test]
fn a_call_without_an_output_is_a_named_row_and_a_cancelled_one_is_left_to_the_runs_end() {
    let mut mapper = Mapper::new();
    map(&mut mapper, &planned("c1", "rm -rf x"));
    assert_eq!(
        map(
            &mut mapper,
            &finished(
                "c1",
                CallOutcome::Rejected {
                    why: "the person at the terminal rejected it".into(),
                    remembered: false
                }
            )
        ),
        [refusal(
            "rejected: shell rm -rf x",
            "the model is told: the person at the terminal rejected it"
        )],
        "a rejection names the call"
    );
    map(&mut mapper, &planned("c2", "ls"));
    assert_eq!(
        map(
            &mut mapper,
            &finished(
                "c2",
                CallOutcome::Failed {
                    error: ErrorName::new("outside_work_folder").unwrap(),
                    refusal: Refusal::of(
                        &"outside_work_folder: /etc is outside the work folder — use a path inside it"
                    ),
                    took: None
                }
            )
        ),
        [refusal(
            "outside_work_folder: /etc is outside the work folder",
            "use a path inside it"
        )],
        "a failure is its own refusal"
    );
    map(&mut mapper, &planned("c3", "sleep 9"));
    assert_eq!(
        map(
            &mut mapper,
            &finished("c3", CallOutcome::Cancelled { took: None })
        ),
        [],
        "a cancelled call ends with its run"
    );
    assert_eq!(
        map(&mut mapper, &finished("c4", CallOutcome::NotRun)),
        [],
        "a call that never ran shows nothing"
    );
}

#[test]
fn a_turns_meter_is_the_reported_counts_and_never_an_invented_zero() {
    let mut mapper = Mapper::new();
    let met = Verdict::Met {
        floor: CoreTokens::new(100),
        cached: CoreTokens::new(110),
    };
    assert_eq!(
        map(
            &mut mapper,
            &turn_ended(
                reported(120, 110),
                met,
                TurnEnd::Answered {
                    finish: Some("stop".into())
                }
            )
        ),
        [
            UiEvent::Usage {
                reused: Tokens(110),
                reread: Tokens(10),
                verdict: UiVerdict::Met
            },
            UiEvent::TurnEnded
        ],
        "reused is the cached count, reread the rest of the prompt"
    );
    assert_eq!(
        map(
            &mut mapper,
            &turn_ended(
                Usage {
                    reused: Reused::NotReported,
                    completion: None
                },
                Verdict::NotReported,
                TurnEnd::Partial {
                    ended: Ended::Cancelled
                }
            )
        ),
        [UiEvent::TurnEnded],
        "no counts, no meter"
    );
    assert_eq!(
        map(
            &mut mapper,
            &turn_ended(
                reported(50, 0),
                Verdict::Displaced {
                    floor: CoreTokens::new(40),
                    cached: CoreTokens::new(0),
                    why: "another client".into()
                },
                TurnEnd::Refused {
                    error: ServerError {
                        kind: Some("tool_call_parse".into()),
                        code: None,
                        message: "bad".into()
                    }
                }
            )
        ),
        [
            UiEvent::Usage {
                reused: Tokens(0),
                reread: Tokens(50),
                verdict: UiVerdict::Displaced {
                    why: "another client".into()
                }
            },
            UiEvent::TurnEnded,
            refusal(
                "unreadable_call: the engine could not read the model's call (tool_call_parse)",
                "tongs asks the model once more"
            )
        ],
        "a refused turn says so after its meter"
    );
}

#[test]
fn a_run_that_stopped_by_a_rule_or_the_token_says_which_and_what_next() {
    let mut mapper = Mapper::new();
    let ended = |stop| Event::RunEnded { stop, turns: 3 };
    assert_eq!(
        map(&mut mapper, &ended(Stop::EndTurn)),
        [UiEvent::TurnEnded],
        "an answer that ended is just the end"
    );
    assert_eq!(
        map(&mut mapper, &ended(Stop::Cancelled)),
        [refusal(
            "cancelled: the answer so far is kept as it was",
            "send a message to go on"
        )],
        "a cancel marks the partial answer"
    );
    assert_eq!(
        map(&mut mapper, &ended(Stop::TurnLimit)),
        [refusal(
            "turn_limit: the run took 3 model turns, its limit",
            "send a message to let it go on"
        )],
        "a limit names itself"
    );
    for stop in [Stop::Length, Stop::SlipLimit, Stop::RepeatLimit] {
        let rows = map(&mut mapper, &ended(stop));
        assert!(
            matches!(&rows[..], [UiEvent::Refusal { reason, .. }] if reason.starts_with(stop.name())),
            "{stop:?} names itself: {rows:?}"
        );
    }
}

#[test]
fn a_failed_run_and_lost_events_are_named_rows_with_the_next_step() {
    let mut mapper = Mapper::new();
    assert_eq!(
        map(
            &mut mapper,
            &Event::RunFailed {
                refusal: Refusal::of(
                    &"connect: cannot reach the engine at host:1 — start it, or check --endpoint"
                )
            }
        ),
        [refusal(
            "connect: cannot reach the engine at host:1",
            "start it, or check --endpoint"
        )],
        "the error's own name, what and next step"
    );
    let lagged = map(&mut mapper, &Event::Lagged { dropped: 4 });
    assert!(
        matches!(&lagged[..], [UiEvent::Refusal { reason, .. }] if reason.starts_with("lagged: 4 events")),
        "lost events are said: {lagged:?}"
    );
}

#[test]
fn the_events_shown_by_others_show_nothing() {
    let mut mapper = Mapper::new();
    for event in [
        Event::CallStart {
            index: 0,
            id: CallId::new("c1"),
            name: tool("shell"),
        },
        Event::CallArgs {
            index: 0,
            piece: Arc::from("{"),
        },
        Event::RepeatBlocked {
            call: CallId::new("c1"),
            tool: tool("shell"),
        },
    ] {
        assert_eq!(map(&mut mapper, &event), [], "{event:?} shows nothing");
    }
}

#[test]
fn an_unfinished_answer_in_a_journal_names_how_it_ended() {
    assert_eq!(
        partial_end(&Ended::Cut),
        refusal(
            "cut: the answer stopped before its end",
            "send a message to go on"
        ),
        "a cut stream"
    );
    assert_eq!(
        partial_end(&Ended::Cancelled),
        refusal(
            "cancelled: the answer so far is kept as it was",
            "send a message to go on"
        ),
        "a cancel reads as it did live"
    );
}

#[test]
fn a_meter_with_no_floor_shows_the_measured_counts_and_no_word() {
    let mut mapper = Mapper::new();
    let events = map(
        &mut mapper,
        &turn_ended(
            reported(120, 20),
            Verdict::NoFloor,
            TurnEnd::Answered {
                finish: Some("stop".into()),
            },
        ),
    );
    let mut ui = Ui::new(Config {
        cols: 80,
        rows: 6,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion: Motion::Reduced,
    });
    for event in events {
        drop(ui.apply(Msg::Event(event)));
    }
    let mut screen = Screen::new(80, 6);
    screen.feed(&ui.render());
    let text = screen.text();
    assert!(
        text.contains("20 reused · 100 re-read"),
        "the counts:\n{text}"
    );
    assert!(!text.contains("floor"), "no verdict word:\n{text}");
}
