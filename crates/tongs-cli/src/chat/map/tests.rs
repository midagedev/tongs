use std::sync::Arc;

use tongs_core::engine::{CallId, ServerError};
use tongs_core::entry::{Ended, ErrorName, NoteKind, Reask};
use tongs_core::events::{CallOutcome, Event, Refusal, RetryCause, TurnEnd, Wait};
use tongs_core::ids::EntryId;
use tongs_core::mcp::{McpToolName, ServerName};
use tongs_core::outcome::{Reused, Usage, Verdict};
use tongs_core::run::Stop;
use tongs_core::speed::{Decode, Pace, Prefill, Rate, Speed};
use tongs_core::tools::{
    AllowAll, Allowance, ApprovalGate, ApprovalPolicy, Captured, Effect, Ended as ShellEnded,
    Judgment, Limit, OutputEnd, Plan, Said, Sandbox, ShellReport,
};
use tongs_core::units::{Millis, Tokens as CoreTokens, UnixMillis};
use tongs_tui::{
    Ask, Config, DecodeRate, Depth, Figures, KeptTurn, Keys, Mono, Motion, Msg, RateSource, Reason,
    RetryWhy, Stop as UiStop, Theme, Tokens, ToolOutcome, Ui, UiEvent, UiImage, UiVerdict,
    WaitKind,
};

use super::{IMAGE_REFUSALS, Mapper, Now, Reader, Running, failed_with_detail, retry_why};
use crate::chat::tests::fixtures::{
    asked, asked_file, finished, output, planned, planned_file, refusal, reported, tool, turn_ended,
};
use crate::chat::tests::screen::Screen;

const NOW: Now = Now {
    mono: Mono(10_000),
    unix: 1_000_000,
};

fn map(mapper: &mut Mapper, event: &Event) -> Vec<UiEvent> {
    map_in(mapper, Running::Turns, event)
}

fn map_in(mapper: &mut Mapper, running: Running, event: &Event) -> Vec<UiEvent> {
    let mut out = Vec::new();
    mapper.map(event, running, NOW, &mut out);
    out
}

fn failed(name: &str) -> ToolOutcome {
    failed_with_detail(name, "")
}

#[test]
fn a_call_the_rules_or_plan_mode_refused_has_its_own_end_and_every_other_failure_keeps_its_name() {
    assert_eq!(failed("denied_by_rule"), ToolOutcome::DeniedByRule);
    assert_eq!(failed("plan_mode"), ToolOutcome::PlanMode);
    assert_eq!(
        failed("frozen"),
        ToolOutcome::Frozen,
        "post-call frozen error maps to ToolOutcome::Frozen"
    );
    assert_eq!(
        super::reason_of_refusal(&Refusal::of(
            &"frozen: the command changed tests/spec.txt; it was put back — do not modify frozen paths"
        )),
        Reason::Said {
            line: "the command changed tests/spec.txt; it was put back".to_owned(),
        },
        "frozen post-call refusal keeps plain-English one-line words without repeating the prefix"
    );
    for name in [
        "outside_work_folder",
        "timeout",
        "denied",
        "plan_mode_x",
        "",
    ] {
        assert_eq!(
            failed(name),
            ToolOutcome::Failed { name: name.into() },
            "{name:?} is only a failure"
        );
    }
    let mut mapper = Mapper::new(None);
    for (call, name, wanted) in [
        ("c1", "denied_by_rule", ToolOutcome::DeniedByRule),
        ("c2", "plan_mode", ToolOutcome::PlanMode),
    ] {
        map(&mut mapper, &planned(call, "rm -rf x"));
        let ended = map(
            &mut mapper,
            &finished(
                call,
                CallOutcome::Failed {
                    error: ErrorName::new(name).unwrap(),
                    refusal: Refusal::of(&format!("{name}: refused — change the rule")),
                    took: None,
                },
            ),
        );
        assert!(
            ended.iter().any(|event| matches!(
                event,
                UiEvent::ToolFinished { outcome, took_ms: None, .. } if *outcome == wanted
            )),
            "{name}: {ended:?}"
        );
    }
}

#[test]
fn a_stream_asked_for_again_drops_the_text_it_had_sent_and_only_that() {
    let mut mapper = Mapper::new(None);
    let delta = |text: &str| Event::TextDelta {
        text: Arc::from(text),
    };
    let retry = |cause| Event::Waiting {
        wait: Wait::Retry {
            attempt: 1,
            of: 5,
            after: Millis::new(1_000),
            cause,
            why: Refusal::of(&"stream_cut: the stream ended"),
        },
        since: UnixMillis::new(0),
    };
    let dropped = |events: Vec<UiEvent>| {
        events.into_iter().find_map(|event| {
            if let UiEvent::TextDropped { bytes } = event {
                Some(bytes)
            } else {
                None
            }
        })
    };
    map(&mut mapper, &Event::TurnStarted { turn: 1 });
    assert_eq!(
        dropped(map(&mut mapper, &retry(RetryCause::Stream))),
        None,
        "nothing was shown"
    );
    map(&mut mapper, &delta("half "));
    map(&mut mapper, &delta("반"));
    assert_eq!(
        dropped(map(&mut mapper, &retry(RetryCause::Status(503)))),
        None,
        "a refused request streamed nothing"
    );
    assert_eq!(
        dropped(map(&mut mapper, &retry(RetryCause::Stream))),
        Some(8)
    );
    assert_eq!(
        dropped(map(&mut mapper, &retry(RetryCause::Stream))),
        None,
        "it is dropped once"
    );
}

#[test]
fn deltas_become_the_answer_and_the_thinking_and_the_first_token_ends_the_wait() {
    let mut mapper = Mapper::new(None);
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
        [UiEvent::WaitEnded],
        "the first token ends the wait"
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::ApprovalDecided {
                call: CallId::new("c1"),
                answer: tongs_core::events::ApprovalAnswer::Allowed(Allowance::Once),
            }
        ),
        [UiEvent::WaitEnded],
        "and so does a decision"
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
    let mut mapper = Mapper::new(None);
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
                attempt: 2,
                of: 5,
                after: Millis::new(4_000),
                cause: RetryCause::Status(429),
                why: Refusal::of(&"rate_limited: the server limits its clients — wait")
            })
        )[0],
        UiEvent::Wait {
            kind: WaitKind::Retry {
                attempt: 2,
                of: 5,
                after_ms: 4_000,
                why: RetryWhy::RateLimited
            },
            since: Mono(NOW.mono.0 - 250)
        },
        "the second retry of five, after 4 s, for a rate limit"
    );
    for (cause, why) in [
        (RetryCause::Status(429), RetryWhy::RateLimited),
        (RetryCause::Status(529), RetryWhy::RateLimited),
        (RetryCause::Status(503), RetryWhy::Unavailable),
        (RetryCause::Status(502), RetryWhy::Unavailable),
        (RetryCause::Status(504), RetryWhy::Unavailable),
        (RetryCause::Connect, RetryWhy::NoAnswer),
        (RetryCause::Stream, RetryWhy::StreamFailed),
    ] {
        assert_eq!(retry_why(cause), why, "{cause:?}");
    }
}

#[test]
fn a_call_is_asked_started_and_finished_on_one_row_named_by_its_command() {
    let mut mapper = Mapper::new(None);
    assert_eq!(
        map(&mut mapper, &planned("c1", "ls")),
        [],
        "a plan shows nothing yet"
    );
    let card = map(&mut mapper, &asked("c1", "ls"));
    assert!(
        matches!(
            card.as_slice(),
            [UiEvent::ApprovalRequested {
                id: 1,
                tool,
                ask: Ask::Command { command, folder: Some(folder) },
                always: Some(always),
                guard: None,
            }] if tool == "shell"
                && command == "ls"
                && folder.ends_with(std::env::temp_dir().file_name().and_then(|name| name.to_str()).unwrap_or("?"))
                && always == "this exact command"
        ),
        "the prompt shows the exact command, the folder it runs in whole, and what always covers in words: {card:?}"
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
        [],
        "the card is the wait: the UI times it from the card, in one form"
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
            outcome: ToolOutcome::Done { exit: Some(0) },
            took_ms: Some(12),
            images: Vec::new(),
            reason: Reason::Unsaid,
            change: None,
            read: None,
        }],
        "and closes with its exit and the time the core measured"
    );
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
fn a_read_that_returned_a_picture_closes_its_row_with_the_files_words_and_no_byte_of_it() {
    use tongs_core::image::{BlobHash, ImageMedia, ImageRef};
    use tongs_core::units::Bytes;

    let red = ImageRef {
        sha256: BlobHash::of(b"red"),
        media: ImageMedia::Png,
        bytes: Bytes::new(96_256),
        width: 1280,
        height: 800,
    };
    let jpeg = ImageRef {
        media: ImageMedia::Jpeg,
        bytes: Bytes::new(1_536),
        width: 16,
        height: 10,
        ..red
    };
    let mut mapper = Mapper::new(None);
    map(&mut mapper, &planned("c1", "shot.png"));
    let ended = map(
        &mut mapper,
        &finished(
            "c1",
            CallOutcome::Output {
                exit: None,
                bytes: Bytes::new(40),
                preview: Arc::from("shot.png: png image"),
                took: Millis::new(4),
                images: vec![red, jpeg],
                said: Said::Nothing,
            },
        ),
    );
    let [
        _,
        UiEvent::ToolFinished {
            images, outcome, ..
        },
    ] = ended.as_slice()
    else {
        panic!("the row opens and closes: {ended:?}");
    };
    assert_eq!(
        (outcome, images.as_slice()),
        (
            &ToolOutcome::Done { exit: None },
            [
                UiImage {
                    media: "png".into(),
                    width: 1280,
                    height: 800,
                    size: "94 KiB".into()
                },
                UiImage {
                    media: "jpeg".into(),
                    width: 16,
                    height: 10,
                    size: "1.5 KiB".into()
                }
            ]
            .as_slice()
        ),
        "each picture: its format, its pixels and its file's size in the core's words; the row is done, not failed"
    );
}

#[test]
fn each_refusal_that_is_about_an_image_is_a_failed_row_with_its_text_under_it() {
    let names = [
        "cannot_see",
        "unsupported_image_format",
        "image_too_large",
        "image_header_damaged",
        "image_not_whole",
        "no_blob_store",
        "too_many_images",
    ];
    // PIN(2026-12-11): seven, from five: `image_not_whole` (a png or jpeg cut short, or a png with bytes after its end
    // chunk) and `too_many_images` (a request with no room for another image) are the two refusals the image-input
    // review's findings added; the other five are as they were.
    assert_eq!(
        IMAGE_REFUSALS, names,
        "the refusals about an image are these seven, in this order"
    );
    for name in names {
        let text = format!(
            "{name}: shot.png is a png image, 8×6, 74 B; this engine takes no images — ask for another"
        );
        let mut mapper = Mapper::new(None);
        map(&mut mapper, &planned("c1", "shot.png"));
        let ended = map(
            &mut mapper,
            &finished(
                "c1",
                CallOutcome::Failed {
                    error: ErrorName::new(name).unwrap(),
                    refusal: Refusal::of(&text),
                    took: Some(Millis::new(2)),
                },
            ),
        );
        let [
            _,
            UiEvent::ToolFinished {
                outcome: ToolOutcome::Failed { name: row },
                images,
                ..
            },
            UiEvent::Note {
                id,
                reason,
                next_step,
            },
        ] = ended.as_slice()
        else {
            panic!("{name}: a failed row, then the note: {ended:?}");
        };
        assert_eq!(row, name, "the row names the failure");
        assert!(images.is_empty(), "a refusal shows no picture");
        // RE-PIN(2026-12-16): the reason led with the name (`{name}: shot.png is …`); the name is its own field now, so the
        // chat draws the words first and the name last. FAIL-first: red against the name inside the reason.
        assert_eq!(
            id.as_deref(),
            Some(name),
            "{name}: the name travels beside the words"
        );
        assert_eq!(
            (reason.as_str(), next_step.as_str()),
            (
                "shot.png is a png image, 8×6, 74 B; this engine takes no images",
                "ask for another"
            ),
            "{name}: the text says what the file is and what to do, in the refusal's own words"
        );
    }
}

#[test]
fn a_call_that_never_ran_gets_its_row_and_each_outcome_its_own_end() {
    let mut mapper = Mapper::new(None);
    let row = |id, command: &str| UiEvent::ToolStarted {
        id,
        name: "shell".into(),
        command: Some(command.into()),
    };
    let end_saying = |id, outcome, took_ms, reason| UiEvent::ToolFinished {
        id,
        outcome,
        took_ms,
        images: Vec::new(),
        reason,
        change: None,
        read: None,
    };
    let end = |id, outcome, took_ms| end_saying(id, outcome, took_ms, Reason::Unsaid);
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
        [row(1, "rm -rf x"), end(1, ToolOutcome::Rejected, None)],
        "a rejection opens its row and closes it rejected, with no time"
    );
    map(&mut mapper, &planned("c2", "ls"));
    assert_eq!(
        map(
            &mut mapper,
            &finished(
                "c2",
                CallOutcome::Failed {
                    error: ErrorName::new("not_found").unwrap(),
                    refusal: Refusal::of(
                        &"not_found: missing.txt does not exist — check the file name"
                    ),
                    took: Some(Millis::new(3))
                }
            )
        ),
        [
            row(2, "ls"),
            end_saying(
                2,
                ToolOutcome::Failed {
                    name: "not_found".into()
                },
                Some(3),
                Reason::Said {
                    line: "missing.txt does not exist (not_found)".into()
                }
            )
        ],
        "a failure is named by its error, and says its first sentence under the row"
    );
    map(&mut mapper, &planned("c3", "sleep 9"));
    map(
        &mut mapper,
        &Event::CallStarted {
            call: CallId::new("c3"),
            tool: tool("shell"),
            allowance: Allowance::Once,
        },
    );
    assert_eq!(
        map(
            &mut mapper,
            &finished(
                "c3",
                CallOutcome::Cancelled {
                    took: Some(Millis::new(800))
                }
            )
        ),
        [end(3, ToolOutcome::Cancelled, Some(800))],
        "a started call that was cancelled closes the row it opened"
    );
    assert_eq!(
        map(&mut mapper, &finished("c4", CallOutcome::NotRun)),
        [
            UiEvent::ToolStarted {
                id: 4,
                name: "shell".into(),
                command: None
            },
            end(4, ToolOutcome::NotRun, None)
        ],
        "a call no plan named still gets its one row"
    );
}

#[test]
fn each_request_is_counted_with_what_it_reported_and_never_an_invented_zero() {
    let mut mapper = Mapper::new(None);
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
                    finish: Some("tool_calls".into())
                }
            )
        ),
        [UiEvent::Usage {
            reused: Some(Tokens(110)),
            reread: Some(Tokens(10)),
            verdict: Some(UiVerdict::Met)
        }],
        "reused is the cached count, reread the rest of the prompt; a request's end is not the run's"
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
        [UiEvent::Usage {
            reused: None,
            reread: None,
            verdict: None
        }],
        "no counts: the request is counted, and nothing is invented"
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
                reused: Some(Tokens(0)),
                reread: Some(Tokens(50)),
                verdict: Some(UiVerdict::Displaced {
                    why: "another client".into()
                })
            },
            refusal(
                "the engine could not read the model's call: tool_call_parse (unreadable_call)",
                "tongs asks the model once more"
            )
        ],
        "a refused answer says so after its counts"
    );
    let mut broken = turn_ended(
        reported(120, 0),
        Verdict::Missed {
            floor: CoreTokens::new(100),
            cached: CoreTokens::new(0),
        },
        TurnEnd::Answered {
            finish: Some("stop".into()),
        },
    );
    if let Event::TurnEnded { cache_break, .. } = &mut broken {
        *cache_break = Some(Box::new(tongs_core::outcome::CacheBreak::ServerDropped {
            matched_items: 3,
            matched_bytes: tongs_core::units::Bytes::new(128),
            cause: tongs_core::outcome::ServerCause::Unexplained,
        }));
    }
    assert_eq!(
        map(&mut mapper, &broken),
        [
            UiEvent::Usage {
                reused: Some(Tokens(0)),
                reread: Some(Tokens(120)),
                verdict: Some(UiVerdict::Missed),
            },
            UiEvent::CacheBreak {
                line: "prefix_break: request prefix identical through 3 messages (128 B); reread happened on the server".to_owned(),
            },
        ],
        "a turn with a cache break emits one CacheBreak row after Usage"
    );
}

#[test]
fn an_answer_that_held_nothing_is_one_row_whose_words_say_what_the_run_does_next_and_ends_no_turn()
{
    let mut mapper = Mapper::new(None);
    let mut said = |reask| {
        map(
            &mut mapper,
            &turn_ended(
                reported(50, 0),
                Verdict::NoFloor,
                TurnEnd::Empty { reask, kept: false },
            ),
        )
    };
    let note = |reason: &str, next_step: &str| UiEvent::Note {
        id: Some("empty_answer".to_owned()),
        reason: reason.to_owned(),
        next_step: next_step.to_owned(),
    };
    let rows = [
        (
            Reask::Asked,
            note(
                "the model answered with no text and no call",
                "tongs asks it once more",
            ),
        ),
        (
            Reask::Twice,
            note(
                "the model was asked once more, and again answered with no text and no call",
                "say it another way, or try another model",
            ),
        ),
        (
            Reask::Barred,
            note(
                "the model answered with no text and no call",
                "this run does not ask again",
            ),
        ),
    ];
    for (reask, row) in rows {
        let out = said(reask);
        assert_eq!(out.len(), 2, "{reask:?}: its counts, then the row: {out:?}");
        assert!(matches!(out[0], UiEvent::Usage { .. }), "{reask:?}");
        assert_eq!(out[1], row, "{reask:?}");
        assert!(
            !out.iter()
                .any(|event| matches!(event, UiEvent::TurnEnded { .. } | UiEvent::Refusal { .. })),
            "{reask:?}: the row ends no turn: the run's end does"
        );
    }
}

#[test]
fn a_run_ends_once_done_stopped_or_cut_and_a_misbehaving_model_is_a_refusal() {
    let mut mapper = Mapper::new(None);
    let ended = |stop| Event::RunEnded { stop, turns: 3 };
    let turn_end = |stop| UiEvent::TurnEnded { stop };
    assert_eq!(
        map(&mut mapper, &ended(Stop::EndTurn)),
        [turn_end(UiStop::Done)],
        "an answer that ended is done"
    );
    assert_eq!(
        map(&mut mapper, &ended(Stop::Cancelled)),
        [turn_end(UiStop::Cancelled)],
        "a cancel is the person's act: the calm stop mark, not a refusal"
    );
    assert_eq!(
        map(&mut mapper, &ended(Stop::Length)),
        [turn_end(UiStop::Cut {
            why: "length limit".into()
        })],
        "the length limit cuts the answer short"
    );
    assert_eq!(
        map(&mut mapper, &ended(Stop::TurnLimit)),
        [turn_end(UiStop::Cut {
            why: "turn limit, 3 model turns".into()
        })],
        "and so does the turn limit, which says how many"
    );
    for stop in [Stop::SlipLimit, Stop::RepeatLimit] {
        let rows = map(&mut mapper, &ended(stop));
        assert!(
            matches!(&rows[..], [UiEvent::Refusal { reason, .. }] if reason.ends_with(&format!(" ({})", stop.name()))),
            "{stop:?} names itself last: {rows:?}"
        );
    }
}

#[test]
fn a_failed_run_and_lost_events_are_named_rows_with_the_next_step() {
    let mut mapper = Mapper::new(None);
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
            "cannot reach the engine at host:1 (connect)",
            "start it, or check --endpoint"
        )],
        "what happened, the error's own name last, and the next step"
    );
    let lagged = map(&mut mapper, &Event::Lagged { dropped: 4 });
    assert!(
        matches!(&lagged[..], [UiEvent::Refusal { reason, .. }] if reason.ends_with("not shown (lagged)")),
        "lost events are said: {lagged:?}"
    );
}

#[test]
fn a_note_is_one_row_of_what_it_says_without_the_lead_every_note_has() {
    let mut mapper = Mapper::new(None);
    let noted = |text: &str| Event::Noted {
        entry: EntryId::from_bytes([3; 16]),
        note: NoteKind::Unattended,
        text: Arc::from(text),
    };
    assert_eq!(
        map(
            &mut mapper,
            &noted("Context from tongs, not from the user: this run is unattended.")
        ),
        [UiEvent::Noted {
            text: "this run is unattended.".to_owned()
        }],
        "the opening words are the model's, the row says the rest"
    );
    assert_eq!(
        map(&mut mapper, &noted("a note another build wrote")),
        [UiEvent::Noted {
            text: "a note another build wrote".to_owned()
        }],
        "a text without the opening words is shown whole"
    );
}

#[test]
fn a_job_note_row_says_the_model_was_told_and_names_the_log_by_its_folder_and_file() {
    let mut mapper = Mapper::new(None);
    let noted = |text: &str| Event::Noted {
        entry: EntryId::from_bytes([3; 16]),
        note: NoteKind::Job,
        text: Arc::from(text),
    };
    assert_eq!(
        map(
            &mut mapper,
            &noted(
                "Context from tongs, not from the user: [1] exited 0 after 40s: ./ci (log: /home/me/state/sessions/01ab/logs/shell-1.log, 40 lines)\nci step 39/40 ok\nci step 40/40 ok\nci passed"
            )
        ),
        [UiEvent::Noted {
            text: "told the model [1] exited 0 after 40s: ./ci (log: logs/shell-1.log, 40 lines)"
                .to_owned()
        }],
        "one row: what the model was told, the log as the start row names it, and not the log's last lines"
    );
    assert_eq!(
        map(
            &mut mapper,
            &noted(
                "Context from tongs, not from the user: [2] exited 1 after 2m 3s: echo '(log: x, y)' (log: /home/me/s/logs/shell-2.log, 1 lines)"
            )
        ),
        [UiEvent::Noted {
            text: "told the model [2] exited 1 after 2m 3s: echo '(log: x, y)' (log: logs/shell-2.log, 1 lines)"
                .to_owned()
        }],
        "the log is the last `(log: ` of the line, so a command that holds the words keeps them"
    );
    assert_eq!(
        map(
            &mut mapper,
            &noted(
                "Context from tongs, not from the user: [1] exited 0 after 12s: ./ci (log: /home/me/s/logs/shell-1.log, 13 lines)\nci passed\n[2] exited 1 after 3s: make lint (log: /home/me/s/logs/shell-2.log, 20 lines)\n[9] a line the job printed\nlint: 2 errors"
            )
        ),
        [
            UiEvent::Noted {
                text: "told the model [1] exited 0 after 12s: ./ci (log: logs/shell-1.log, 13 lines)".to_owned()
            },
            UiEvent::Noted {
                text: "told the model [2] exited 1 after 3s: make lint (log: logs/shell-2.log, 20 lines)"
                    .to_owned()
            }
        ],
        "a note that names two jobs is a row each, and a line a job printed is none"
    );
    assert_eq!(
        map(&mut mapper, &noted("a note another build wrote")),
        [UiEvent::Noted {
            text: "told the model a note another build wrote".to_owned()
        }],
        "a line with no log is shown whole"
    );
}

#[test]
fn the_empty_note_is_not_drawn_because_the_answer_it_follows_has_the_row_that_says_so() {
    let mut mapper = Mapper::new(None);
    let noted = |note| Event::Noted {
        entry: EntryId::from_bytes([3; 16]),
        note,
        text: Arc::from(
            "Context from tongs, not from the user: your last answer held neither text nor a tool call. Call a tool, or answer in text.",
        ),
    };
    assert_eq!(
        map(&mut mapper, &noted(NoteKind::Empty)),
        [],
        "its words are the model's: the person reads the row of the empty answer instead"
    );
    assert_eq!(
        map(&mut mapper, &noted(NoteKind::Unattended)).len(),
        1,
        "every other note is still its row"
    );
    let mut drawn = map(
        &mut mapper,
        &turn_ended(
            reported(50, 0),
            Verdict::NoFloor,
            TurnEnd::Empty {
                reask: Reask::Asked,
                kept: false,
            },
        ),
    );
    drawn.extend(map(&mut mapper, &noted(NoteKind::Empty)));
    let rows = drawn
        .iter()
        .filter(|event| matches!(event, UiEvent::Note { .. } | UiEvent::Noted { .. }))
        .count();
    assert_eq!(rows, 1, "one row for an empty answer, not two: {drawn:?}");
}

#[test]
fn the_events_shown_by_others_show_nothing() {
    let mut mapper = Mapper::new(None);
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
fn a_folder_under_home_is_written_from_the_tilde_and_an_always_key_in_words() {
    use super::under_home;
    assert_eq!(under_home("/home/p/src", Some("/home/p")), "~/src");
    assert_eq!(under_home("/home/p", Some("/home/p")), "~");
    assert_eq!(under_home("/home/p/src", Some("/home/p/")), "~/src");
    assert_eq!(
        under_home("/home/peter/src", Some("/home/p")),
        "/home/peter/src",
        "a folder that only starts with the same letters is not under home"
    );
    assert_eq!(
        under_home("C:\\Users\\ada\\proj", Some("C:\\Users\\ada")),
        "~\\proj",
        "a Windows path under USERPROFILE is written from ~"
    );
    assert_eq!(
        under_home("C:\\Users\\ada", Some("C:\\Users\\ada\\")),
        "~",
        "a trailing backslash on USERPROFILE still matches the home folder itself"
    );
    assert_eq!(
        under_home("C:\\Users\\adam\\proj", Some("C:\\Users\\ada")),
        "C:\\Users\\adam\\proj",
        "a sibling Windows folder sharing a prefix is not under home"
    );
    assert_eq!(
        under_home("/", Some("/")),
        "~",
        "a bare root HOME matches itself as ~"
    );
    assert_eq!(
        under_home("/srv/x", Some("/")),
        "/srv/x",
        "a bare root HOME is not trimmed to an empty prefix that matches every absolute path"
    );
    assert_eq!(under_home("/srv/x", None), "/srv/x", "no home, no tilde");
}

fn folder_of(events: &[UiEvent]) -> Option<String> {
    events.iter().find_map(|event| {
        if let UiEvent::ApprovalRequested {
            ask: Ask::Command { folder, .. },
            ..
        } = event
        {
            folder.clone()
        } else {
            None
        }
    })
}

#[test]
fn a_command_s_folder_is_its_root_and_the_path_inside_it_whole() {
    let work = tongs_core::workfolder::WorkFolder::new([std::env::temp_dir()]).unwrap();
    let root = work.resolve(".").unwrap();
    let inside = work.resolve("tongs-folder-test/sub").unwrap();
    let (home, last) = root.root_path().rsplit_once('/').unwrap();
    assert_eq!(super::folder(&root, Some(home)), format!("~/{last}"));
    assert_eq!(
        super::folder(&inside, Some(home)),
        format!("~/{last}/tongs-folder-test/sub"),
        "a command run inside the folder names where, not only the root"
    );
    assert_eq!(
        super::folder(&inside, None),
        format!("{}/tongs-folder-test/sub", root.root_path()),
        "no home: the folder whole"
    );
}

#[test]
fn every_run_s_approval_card_writes_its_folder_under_home_from_the_tilde() {
    let whole = folder_of(&map(&mut Mapper::new(None), &asked("c0", "ls"))).unwrap();
    assert!(
        whole.starts_with('/'),
        "no home known: the folder whole: {whole}"
    );
    let (home, last) = whole.rsplit_once('/').unwrap();
    let mut mapper = Mapper::new(Some(home.to_owned()));
    for (run, call) in ["c1", "c2"].into_iter().enumerate() {
        map(&mut mapper, &planned(call, "ls"));
        assert_eq!(
            folder_of(&map(&mut mapper, &asked(call, "ls"))),
            Some(format!("~/{last}")),
            "run {run}: the home folder is never spelled out"
        );
        map(&mut mapper, &finished(call, output(Some(0))));
        map(
            &mut mapper,
            &Event::RunEnded {
                stop: Stop::EndTurn,
                turns: 1,
            },
        );
    }
}

#[test]
fn a_meter_with_no_floor_shows_the_measured_counts_and_no_word() {
    let mut mapper = Mapper::new(None);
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
        keys: Keys::Disambiguated,
    });
    let show = tongs_tui::Show::default()
        .set(tongs_tui::ShowKey::Meter, "true")
        .unwrap();
    drop(ui.apply(Msg::Event(UiEvent::ShowIs { show })));
    for event in events {
        drop(ui.apply(Msg::Event(event)));
    }
    let mut screen = Screen::new(80, 6);
    screen.feed(&ui.render());
    let text = screen.text();
    assert!(
        text.contains("20 reused · 100 reloaded"),
        "the counts:\n{text}"
    );
    assert!(!text.contains("floor"), "no verdict word:\n{text}");
}

const ONE_LINE: Reader = |_| Ok(Some("fn a() {}\n".to_owned()));

const NO_FILE: Reader = |_| Ok(None);

fn drawn(events: Vec<UiEvent>, cols: u16, rows: u16) -> String {
    let mut ui = Ui::new(Config {
        cols,
        rows,
        theme: Theme::Dark,
        depth: Depth::Ansi16,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    });
    drop(ui.apply(Msg::Event(UiEvent::TurnStarted)));
    for event in events {
        drop(ui.apply(Msg::Event(event)));
    }
    let mut screen = Screen::new(cols, rows);
    screen.feed(&ui.render());
    screen.text()
}

#[test]
fn a_retry_wait_is_the_status_row_the_person_reads_from_the_core_event_to_the_screen() {
    let mut mapper = Mapper::new(None);
    let mut wait = |cause, attempt, after| {
        map(
            &mut mapper,
            &Event::Waiting {
                wait: Wait::Retry {
                    attempt,
                    of: 5,
                    after: Millis::new(after),
                    cause,
                    why: Refusal::of(&"rate_limited: the server limits its clients — wait"),
                },
                since: UnixMillis::new(NOW.unix),
            },
        )
    };
    let text = drawn(wait(RetryCause::Status(429), 2, 4_000), 80, 8);
    assert!(
        text.contains("waiting: rate limited · retry 2 of 5 in 4s (0s)"),
        "the row for the second retry of five:\n{text}"
    );
    let text = drawn(wait(RetryCause::Status(503), 1, 1_100), 80, 8);
    assert!(
        text.contains("waiting: server unavailable · retry 1 of 5 in 1s (0s)"),
        "a busy server is not a rate limit, and 1.1 s is shown as 1s:\n{text}"
    );
    let text = drawn(wait(RetryCause::Connect, 3, 4_000), 80, 8);
    assert!(
        text.contains("waiting: no answer · retry 3 of 5 in 4s (0s)"),
        "a lost connection says so:\n{text}"
    );
}

#[test]
fn a_file_tool_s_card_is_the_diff_of_the_file_as_it_is_and_its_row_says_how_big() {
    const EDIT: &str =
        r#"{"path":"src/lib.rs","old_text":"fn a() {}\n","new_text":"fn a() {\n    b();\n}\n"}"#;
    let mut mapper = Mapper::reading(None, ONE_LINE);
    assert_eq!(
        map(&mut mapper, &planned_file("c1", "edit", "src/lib.rs")),
        []
    );
    let card = map(&mut mapper, &asked_file("c1", "edit", "src/lib.rs", EDIT));
    assert!(
        matches!(
            card.as_slice(),
            [UiEvent::ApprovalRequested {
                tool,
                ask: Ask::Diff { path, diff },
                always: Some(always),
                ..
            }] if tool == "edit"
                && path == "src/lib.rs"
                && diff == "@@ -1 +1,3 @@\n-fn a() {}\n+fn a() {\n+    b();\n+}\n"
                && always.starts_with("edit writing in ")
        ),
        "the card is the file as it is against what the call leaves: {card:?}"
    );
    let text = drawn(card, 80, 24);
    assert!(
        text.contains("╭─ Change this file?  src/lib.rs  +3 −1"),
        "the title asks, and names the file and the size:\n{text}"
    );
    assert!(
        text.contains("│      2 │ +    b();") && text.contains("│   1    │ -fn a() {}"),
        "and the diff's lines:\n{text}"
    );
    let started = map(
        &mut mapper,
        &Event::CallStarted {
            call: CallId::new("c1"),
            tool: tool("edit"),
            allowance: Allowance::Once,
        },
    );
    let applied = tongs_core::tools::AppliedChange::of("fn a() {}\n", "fn a() {\n    b();\n}\n")
        .expect("applied edit produces diff");
    let done = map(
        &mut mapper,
        &Event::CallFinished {
            call: CallId::new("c1"),
            tool: tool("edit"),
            entry: EntryId::from_bytes([7; 16]),
            outcome: output(None),
            change: Some(Box::new(applied)),
            todo: None,
        },
    );
    let text = drawn([started, done].concat(), 80, 12);
    assert!(
        text.contains("✓ edit src/lib.rs +3 −1  12 ms"),
        "the finished row names the same tool and says how big the change was:\n{text}"
    );
    assert!(
        text.contains("    2 │ +    b();") && text.contains("  1    │ -fn a() {}"),
        "and the applied diff follows under the finished row:\n{text}"
    );

    let mut mapper = Mapper::reading(None, ONE_LINE);
    map(&mut mapper, &planned_file("c2", "edit", "src/lib.rs"));
    let card = map(&mut mapper, &asked_file("c2", "edit", "src/lib.rs", EDIT));
    let rejected = map(
        &mut mapper,
        &finished(
            "c2",
            CallOutcome::Rejected {
                why: "no".into(),
                remembered: false,
            },
        ),
    );
    let text = drawn([card, rejected].concat(), 80, 6);
    assert!(
        text.contains("⊘ edit src/lib.rs  rejected") && !text.contains("write"),
        "one name for the tool and no size/diff when rejected:\n{text}"
    );
}

#[test]
fn a_new_file_is_all_added_and_a_call_the_core_would_refuse_says_why_there_is_no_diff() {
    let mut mapper = Mapper::reading(None, NO_FILE);
    let card = map(
        &mut mapper,
        &asked_file(
            "c1",
            "write",
            "new.rs",
            r#"{"path":"new.rs","content":"a\nb\n"}"#,
        ),
    );
    assert!(
        matches!(
            card.as_slice(),
            [UiEvent::ApprovalRequested { ask: Ask::Diff { diff, .. }, .. }] if diff == "@@ -0,0 +1,2 @@\n+a\n+b\n"
        ),
        "a new file is all added lines: {card:?}"
    );
    let mut mapper = Mapper::reading(None, ONE_LINE);
    let card = map(
        &mut mapper,
        &asked_file(
            "c1",
            "edit",
            "src/lib.rs",
            r#"{"path":"src/lib.rs","old_text":"nowhere","new_text":"x"}"#,
        ),
    );
    assert!(
        matches!(
            card.as_slice(),
            [UiEvent::ApprovalRequested { ask: Ask::Diff { path, diff }, guard: Some(guard), .. }]
                if path == "src/lib.rs" && diff.is_empty() && guard == "no diff: old_text is not in the file"
        ),
        "no diff of a guess, and why: {card:?}"
    );
}

#[test]
fn a_write_into_dot_git_has_a_card_that_says_why_it_asks_and_offers_no_always() {
    let mut mapper = Mapper::reading(None, ONE_LINE);
    let card = map(
        &mut mapper,
        &asked_file(
            "c1",
            "write",
            ".git/config",
            r#"{"path":".git/config","content":"[core]\n"}"#,
        ),
    );
    assert!(
        matches!(
            card.as_slice(),
            [UiEvent::ApprovalRequested {
                tool,
                ask: Ask::Diff { path, .. },
                always: None,
                guard: Some(guard),
                ..
            }] if tool == "write" && path == ".git/config" && guard == "protected: .git"
        ),
        "the card shows the change and says in words why it asks, and offers no always: {card:?}"
    );
    let mut mapper = Mapper::reading(None, ONE_LINE);
    let ordinary = map(
        &mut mapper,
        &asked_file(
            "c2",
            "write",
            "notes.txt",
            r#"{"path":"notes.txt","content":"x"}"#,
        ),
    );
    assert!(
        matches!(
            ordinary.as_slice(),
            [UiEvent::ApprovalRequested {
                always: Some(_),
                guard: None,
                ..
            }]
        ),
        "an ordinary write has its always and no reason: {ordinary:?}"
    );
}

fn asked_mcp(server: &str, tool: &str, arguments: &str) -> Event {
    let server = ServerName::new(server).unwrap();
    let own = McpToolName::new(&server, tool).unwrap();
    let registered = format!("mcp__{server}__{own}");
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let plan = Plan::new(
        tongs_core::tools::ToolName::new(&registered).unwrap(),
        arguments,
        vec![Effect::Mcp { server, tool: own }],
    );
    let Judgment::Ask(request) = gate.judge(&plan) else {
        panic!("the default policy asks for an MCP call");
    };
    Event::ApprovalRequested {
        call: CallId::new("c1"),
        request: Arc::new(request),
    }
}

#[test]
fn an_mcp_calls_card_shows_the_arguments_the_server_will_receive_and_the_server() {
    let mut mapper = Mapper::new(None);
    let card = map(
        &mut mapper,
        &asked_mcp(
            "docs",
            "search",
            "{\n  \"query\": \"a  b\",\n  \"note\": \"\u{202e}x\"\n}",
        ),
    );
    assert!(
        matches!(
            card.as_slice(),
            [UiEvent::ApprovalRequested {
                tool,
                ask: Ask::Mcp { server, arguments },
                always: Some(always),
                ..
            }] if tool == "mcp__docs__search"
                && arguments == "{\"query\":\"a  b\",\"note\":\"\\u{202e}x\"}"
                && server == "docs"
                && always == "any call of this tool"
        ),
        "the card shows the arguments as one compact line with the hidden character as a code point, the server they go \
         to, and what always covers: {card:?}"
    );
}

#[test]
fn an_mcp_calls_card_cuts_long_arguments_with_the_count_of_what_it_left_out() {
    let mut mapper = Mapper::new(None);
    let card = map(
        &mut mapper,
        &asked_mcp(
            "docs",
            "search",
            &format!("{{\"text\":\"{}\"}}", "x".repeat(10_000)),
        ),
    );
    let [
        UiEvent::ApprovalRequested {
            ask: Ask::Mcp { arguments, .. },
            ..
        },
    ] = card.as_slice()
    else {
        panic!("one card of an MCP call: {card:?}");
    };
    assert!(
        arguments.starts_with("{\"text\":\"xxx") && arguments.ends_with("… 7963 more bytes"),
        "ten thousand bytes of arguments are 2048 shown and the rest counted, never a silent cut: {}",
        &arguments[arguments.len() - 40..]
    );
}

fn streamed(call: &str, index: u32, registered: &str, pieces: &[&str]) -> Vec<Event> {
    let mut events = vec![Event::CallStart {
        index,
        id: CallId::new(call),
        name: tool(registered),
    }];
    events.extend(pieces.iter().map(|piece| Event::CallArgs {
        index,
        piece: Arc::from(*piece),
    }));
    events
}

fn run_mcp(call: &str, registered: &str) -> Vec<Event> {
    let server = ServerName::new("docs").unwrap();
    let own = McpToolName::new(&server, "search").unwrap();
    vec![
        Event::CallPlanned {
            call: CallId::new(call),
            tool: tool(registered),
            effects: vec![Effect::Mcp { server, tool: own }],
        },
        Event::CallStarted {
            call: CallId::new(call),
            tool: tool(registered),
            allowance: Allowance::Once,
        },
    ]
}

fn mapped(mapper: &mut Mapper, events: impl IntoIterator<Item = Event>) -> Vec<UiEvent> {
    mapped_in(mapper, Running::Turns, events)
}

fn mapped_in(
    mapper: &mut Mapper,
    running: Running,
    events: impl IntoIterator<Item = Event>,
) -> Vec<UiEvent> {
    events
        .into_iter()
        .flat_map(|event| map_in(mapper, running, &event))
        .collect()
}

fn details(rows: &[UiEvent]) -> Vec<Option<&str>> {
    rows.iter()
        .filter_map(|row| {
            let UiEvent::ToolStarted { command, .. } = row else {
                return None;
            };
            Some(command.as_deref())
        })
        .collect()
}

#[test]
fn an_mcp_calls_row_shows_the_arguments_the_model_streamed_bounded_as_the_card_bounds_them() {
    let mut mapper = Mapper::new(None);
    let started = mapped(
        &mut mapper,
        [
            streamed("c1", 0, "mcp__docs__search", &["{\"query\":", "\"a  b\"}"]),
            run_mcp("c1", "mcp__docs__search"),
        ]
        .concat(),
    );
    assert_eq!(
        details(&started),
        [Some("{\"query\":\"a  b\"}")],
        "the row's detail is the arguments as the card shows them, pieces joined"
    );
    let mut mapper = Mapper::new(None);
    let big = format!("{{\"text\":\"{}\"}}", "x".repeat(10_000));
    let started = mapped(
        &mut mapper,
        [
            streamed("c1", 0, "mcp__docs__search", &[&big]),
            run_mcp("c1", "mcp__docs__search"),
        ]
        .concat(),
    );
    let [Some(shown)] = details(&started)[..] else {
        panic!("one row with a detail: {started:?}");
    };
    assert!(
        shown.len() < 2_100 && shown.ends_with("… 7963 more bytes"),
        "ten thousand bytes of arguments are bounded, the rest counted: {} bytes",
        shown.len()
    );
}

#[test]
fn the_arguments_of_two_calls_of_one_answer_stay_with_their_own_calls_and_a_new_turn_forgets_them()
{
    let mut mapper = Mapper::new(None);
    let rows = mapped(
        &mut mapper,
        [
            streamed("c1", 0, "mcp__docs__search", &["{\"n\":", "1}"]),
            streamed("c2", 1, "mcp__docs__search", &["{\"n\":2}"]),
            run_mcp("c1", "mcp__docs__search"),
            run_mcp("c2", "mcp__docs__search"),
        ]
        .concat(),
    );
    assert_eq!(
        details(&rows),
        [Some("{\"n\":1}"), Some("{\"n\":2}")],
        "each row has its own arguments"
    );
    map(&mut mapper, &Event::TurnStarted { turn: 2 });
    let second = mapped(
        &mut mapper,
        [
            streamed("c1", 0, "mcp__docs__search", &[]),
            run_mcp("c1", "mcp__docs__search"),
        ]
        .concat(),
    );
    assert_eq!(
        details(&second),
        [None],
        "no arguments streamed, none shown"
    );
}

#[test]
fn a_built_in_tools_streamed_arguments_are_not_kept_and_its_row_shows_none() {
    let mut mapper = Mapper::new(None);
    let big = format!(
        "{{\"path\":\"a.txt\",\"content\":\"{}\"}}",
        "x".repeat(10_000)
    );
    let rows = mapped(&mut mapper, streamed("c1", 0, "write", &[&big]));
    assert_eq!(rows, [], "a call that is still streaming shows nothing");
    assert!(
        mapper.streaming.is_empty(),
        "the core holds the arguments of a `write`; the mapper keeps none of them"
    );
    let planned = mapped(
        &mut mapper,
        [Event::CallPlanned {
            call: CallId::new("c1"),
            tool: tool("write"),
            effects: Vec::new(),
        }],
    );
    assert_eq!(planned, [], "a plan is not shown by the mapper either");
}

#[test]
fn an_mcp_calls_arguments_are_held_as_the_row_shows_them_however_long_the_model_streams() {
    let mut mapper = Mapper::new(None);
    let piece = "x".repeat(64 * 1024);
    let mut pieces = vec!["{\"text\":\""];
    pieces.extend(std::iter::repeat_n(piece.as_str(), 64));
    pieces.push("\"}");
    mapped(&mut mapper, streamed("c1", 0, "mcp__docs__search", &pieces));
    let [held] = mapper.streaming.as_slice() else {
        panic!("one MCP call is streaming: {:?}", mapper.streaming);
    };
    let held = held.arguments.shown().to_string();
    assert!(
        held.len() < 2_100,
        "4 MiB of arguments streamed and the mapper holds {} bytes: what the row shows",
        held.len()
    );
    let started = mapped(&mut mapper, run_mcp("c1", "mcp__docs__search"));
    let [Some(shown)] = details(&started)[..] else {
        panic!("one row with a detail: {started:?}");
    };
    let compact = 9 + 64 * piece.len() + 2;
    assert!(
        shown.ends_with(&format!("… {} more bytes", compact - 2048)),
        "the count is whole though the arguments were never held: the row ends {:?}",
        &shown[shown.len() - 30..]
    );
}

#[test]
fn the_streamed_arguments_of_a_call_that_was_never_planned_go_when_the_run_ends_or_fails() {
    let ended = Event::RunEnded {
        stop: Stop::EndTurn,
        turns: 1,
    };
    let failed = Event::RunFailed {
        refusal: Refusal::of(&"connect: cannot reach the engine at host:1 — start it"),
    };
    for end in [ended, failed] {
        let mut mapper = Mapper::new(None);
        mapped(
            &mut mapper,
            streamed(
                "c1",
                0,
                "mcp__docs__search",
                &["{\"query\":\"never planned\"}"],
            ),
        );
        assert_eq!(mapper.streaming.len(), 1, "the call is streaming");
        map(&mut mapper, &end);
        assert!(
            mapper.streaming.is_empty(),
            "{end:?} forgets what the last turn streamed, so it is not held until the next turn starts"
        );
    }
}

fn compaction_run(entry_byte: u8, usage: Usage) -> Vec<Event> {
    vec![
        compaction_started(),
        Event::Waiting {
            wait: Wait::Summary,
            since: UnixMillis::new(999_000),
        },
        Event::Compacted {
            entry: tongs_core::ids::EntryId::from_bytes([entry_byte; 16]),
            summarized: 9,
            kept: tongs_core::compaction::Kept::Answered,
            usage,
        },
        Event::RunEnded {
            stop: Stop::Compacted,
            turns: 0,
        },
    ]
}

fn compaction_started() -> Event {
    Event::RunStarted {
        how: tongs_core::events::RunStart::Compaction,
        engine: tongs_core::engine::EngineId {
            backend: "llama.cpp".to_owned(),
            served_model: tongs_core::engine::ModelName::new("m"),
            fingerprint: "ab".repeat(32),
        },
    }
}

#[test]
fn a_compaction_run_is_a_wait_for_the_summary_one_row_and_an_ended_turn() {
    let mut mapper = Mapper::new(None);
    let usage = Usage {
        reused: Reused::Reported {
            prompt: CoreTokens::new(84_000),
            cached: CoreTokens::new(80_000),
        },
        completion: Some(CoreTokens::new(1_200)),
    };
    let rows = mapped_in(&mut mapper, Running::Compaction, compaction_run(1, usage));
    assert_eq!(
        rows,
        [
            UiEvent::Wait {
                kind: WaitKind::Summary,
                since: Mono(9_000),
            },
            UiEvent::Compacted {
                turns: 9,
                summary: Some(Tokens(1_200)),
                read: Some(Tokens(84_000)),
                kept: KeptTurn::Answered,
            },
            UiEvent::TurnEnded { stop: UiStop::Done },
        ],
        "the wait names the summary, the row carries the engine's counts (the answer's tokens and the prompt it read), and \
         the turn the UI showed ends as a turn's does"
    );
    let unreported = Usage {
        reused: Reused::NotReported,
        completion: None,
    };
    let rows = mapped_in(
        &mut Mapper::new(None),
        Running::Compaction,
        compaction_run(2, unreported),
    );
    assert!(
        rows.contains(&UiEvent::Compacted {
            turns: 9,
            summary: None,
            read: None,
            kept: KeptTurn::Answered,
        }),
        "counts the engine did not report are None, never a zero: {rows:?}"
    );
}

#[test]
fn a_compaction_the_person_stopped_says_nothing_was_changed_and_a_turn_stopped_still_ends_calm() {
    let mut mapper = Mapper::new(None);
    let stopped = map_in(
        &mut mapper,
        Running::Compaction,
        &Event::RunEnded {
            stop: Stop::Cancelled,
            turns: 0,
        },
    );
    assert_eq!(
        stopped,
        [refusal(
            "the summary request was stopped (compaction_stopped)",
            "nothing was changed; /compact asks again"
        )],
        "a stopped compaction is a row that says what became of it, not the calm stop mark of a stopped answer"
    );
    let calm = || {
        [UiEvent::TurnEnded {
            stop: UiStop::Cancelled,
        }]
    };
    let cancelled_turn = Event::RunEnded {
        stop: Stop::Cancelled,
        turns: 1,
    };
    assert_eq!(
        map_in(&mut mapper, Running::Turns, &cancelled_turn),
        calm(),
        "a stopped turn is the calm stop mark: what the run is comes with the event, and is no state of the mapper's"
    );
    let failed = map_in(
        &mut mapper,
        Running::Compaction,
        &Event::RunFailed {
            refusal: Refusal::of(
                &"summary_empty: the model answered the summary request with no text — nothing was changed; send /compact again, or try another model",
            ),
        },
    );
    assert_eq!(
        failed,
        [refusal(
            "the model answered the summary request with no text (summary_empty)",
            "nothing was changed; send /compact again, or try another model"
        )],
        "a failed summary is the core's own named refusal"
    );
    assert_eq!(
        map_in(&mut mapper, Running::Turns, &cancelled_turn),
        calm(),
        "and a turn stopped after the failure is not taken for a compaction"
    );
}

#[test]
fn a_compaction_stopped_after_its_start_event_was_lost_is_still_a_stopped_compaction() {
    let mut mapper = Mapper::new(None);
    let lagged = map_in(
        &mut mapper,
        Running::Compaction,
        &Event::Lagged { dropped: 1 },
    );
    assert_eq!(
        lagged.len(),
        1,
        "the lost events have their own row: {lagged:?}"
    );
    let stopped = map_in(
        &mut mapper,
        Running::Compaction,
        &Event::RunEnded {
            stop: Stop::Cancelled,
            turns: 0,
        },
    );
    assert_eq!(
        stopped,
        [refusal(
            "the summary request was stopped (compaction_stopped)",
            "nothing was changed; /compact asks again"
        )],
        "with no `RunStarted` ever mapped, the run's end is still the compaction's"
    );
}

#[test]
fn a_compaction_that_kept_an_unfinished_turn_says_so_in_its_event() {
    let usage = Usage {
        reused: Reused::NotReported,
        completion: None,
    };
    let rows = map_in(
        &mut Mapper::new(None),
        Running::Compaction,
        &Event::Compacted {
            entry: tongs_core::ids::EntryId::from_bytes([3; 16]),
            summarized: 3,
            kept: tongs_core::compaction::Kept::Unfinished,
            usage,
        },
    );
    assert_eq!(
        rows,
        [UiEvent::Compacted {
            turns: 3,
            summary: None,
            read: None,
            kept: KeptTurn::Unfinished,
        }],
        "the kept turn's state is the core's, passed on as the UI's own word"
    );
}

#[test]
fn a_summary_asked_again_is_one_dim_note_row_that_says_without_tools_when_the_ask_sent_none() {
    use tongs_core::compaction::Again;
    let usage = Usage {
        reused: Reused::NotReported,
        completion: None,
    };
    let row = |why| {
        map_in(
            &mut Mapper::new(None),
            Running::Compaction,
            &Event::SummaryAgain { why, usage },
        )
    };
    for (why, text) in [
        (
            Again::Called,
            "the summary was asked again without tools: the first answer was a tool call",
        ),
        (
            Again::Marked,
            "the summary was asked again without tools: the first answer was a tool call written as text",
        ),
        (
            Again::Short,
            "the summary was asked again without tools: the first answer was too short to be a summary",
        ),
        (
            Again::Cut,
            "the summary hit the length limit before it ended: asking once more for a shorter one",
        ),
    ] {
        assert_eq!(
            row(why),
            [UiEvent::Noted {
                text: text.to_owned()
            }],
            "{}: one note row in tongs's own words, and no word of the model's",
            why.name()
        );
    }
}

// RE-PIN(2026-12-11): the chat's words for a refusal as too long follow the refusal's typed [`Relief`], not its name.
// The report's session sent another message after `context_full` and was told `/compact` again, which then failed with
// `summary_too_long`: the old words were chosen by the name alone. FAIL-first: the `Alone` row below read `/compact
// summarizes the turns before this one; ...` before the fix.
#[test]
fn a_full_context_names_the_way_out_its_relief_allows_and_never_compact_when_it_has_nothing_to_summarize()
 {
    use tongs_core::compaction::Relief;
    use tongs_core::run::RunError;
    let refused = |relief| {
        let error = RunError::ContextFull {
            error: ServerError {
                kind: Some("exceed_context_size_error".to_owned()),
                code: None,
                message: "9000 > 8192".to_owned(),
            },
            relief,
        };
        let mut mapper = Mapper::new(None);
        map(
            &mut mapper,
            &Event::RunFailed {
                refusal: Refusal::of_run(&error),
            },
        )
    };
    let reason =
        "the engine refused the request as too long for its context: 9000 > 8192 (context_full)";
    assert_eq!(
        refused(Relief::Compact),
        [refusal(
            reason,
            "/compact summarizes what came before the last step; or branch earlier (/tree), or start /new"
        )],
        "a compaction has turns to summarize: `/compact` is named for what it does, with the others beside it"
    );
    assert_eq!(
        refused(Relief::Alone),
        [refusal(
            reason,
            "this turn does not fit with anything before it: branch earlier (/tree), start /new, or serve the model with a larger context"
        )],
        "nothing to summarize: `/compact` is not among the ways, as it would be refused by name"
    );
    let mut mapper = Mapper::new(None);
    let text_only = map(
        &mut mapper,
        &Event::RunFailed {
            refusal: Refusal::of(
                &"context_full: the engine refused the request as too long for its context: 9000 > 8192 — compact, or branch earlier",
            ),
        },
    );
    assert_eq!(
        text_only,
        [refusal(reason, "compact, or branch earlier")],
        "no relief, no guess from the name"
    );
}

#[test]
fn a_turn_the_journal_could_not_take_says_what_the_model_does_not_read() {
    use tongs_core::journal::{JournalError, Lost};
    use tongs_core::run::RunError;
    use tongs_core::store::{StoreError, StoreOp};

    for (lost, next) in [
        (
            Some(Lost::Message),
            "your message is not in the session, and the model does not read it: once the disk can be written, send it again",
        ),
        (
            Some(Lost::Answer),
            "the model's last answer may not be in the session, and then the model does not read it: say in your next message what matters of it",
        ),
        (
            Some(Lost::Result),
            "the last call's result may not be in the session, and then the model does not read it: see what the call did before you ask for it again",
        ),
        (
            None,
            "check the path's permissions and the disk's free space",
        ),
    ] {
        let full = RunError::Journal(JournalError::NotWritten {
            lost,
            error: Box::new(StoreError::Io {
                op: StoreOp::Append,
                path: std::path::PathBuf::from("journal.jsonl"),
                source: std::io::Error::other("the disk is full"),
            }),
        });
        let failed = Event::RunFailed {
            refusal: Refusal::of_run(&full),
        };
        assert_eq!(
            map(&mut Mapper::new(None), &failed),
            [refusal(
                "cannot append to journal.jsonl: the disk is full (io)",
                next
            )]
        );
    }
}

#[test]
fn a_request_that_did_not_finish_names_what_the_chat_has_to_ask_again_and_not_the_calls_it_lacks() {
    use tongs_core::engine::EngineError;
    let said = |error: &EngineError| {
        let mut mapper = Mapper::new(None);
        map(
            &mut mapper,
            &Event::RunFailed {
                refusal: Refusal::of(error),
            },
        )
    };
    let partial = || Box::<tongs_core::engine::Answer>::default();
    for error in [
        EngineError::StreamCut { partial: partial() },
        EngineError::FirstTokenTimeout {
            waited: Millis::new(30_000),
        },
        EngineError::Cancelled { partial: partial() },
        EngineError::StreamError {
            error: ServerError {
                kind: None,
                code: None,
                message: "boom".to_owned(),
            },
            partial: partial(),
        },
    ] {
        let rows = said(&error);
        let [UiEvent::Refusal { next_step, .. }] = rows.as_slice() else {
            panic!("one refusal row: {rows:?}");
        };
        assert_eq!(
            next_step,
            "send a message to ask again (the unanswered one goes with it), or start /new",
            "{error}: the chat has no `resume`; a message is how it asks again"
        );
    }
}

fn measured_request(decode: (u64, u64), prompt: (u64, u64), wait: u64) -> Event {
    let pace = |(tokens, per_second): (u64, u64)| Pace {
        tokens: CoreTokens::new(tokens),
        rate: Rate::try_from(per_second * 1_000).unwrap(),
    };
    let mut event = turn_ended(
        reported(100, 0),
        Verdict::NotReported,
        TurnEnd::Answered { finish: None },
    );
    if let Event::TurnEnded { speed, .. } = &mut event {
        *speed = Some(Speed {
            first_token: Some(Millis::new(wait)),
            decode: Some(Decode::Server(pace(decode))),
            prompt: Some(Prefill(pace(prompt))),
            wall: Millis::new(wait + 500),
        });
    }
    event
}

#[test]
fn a_run_says_its_requests_added_up_before_its_end_and_a_run_that_measured_none_says_nothing() {
    let mut mapper = Mapper::new(None);
    for event in [
        measured_request((35, 140), (1_837, 3_674), 400),
        measured_request((10, 40), (18, 36), 150),
    ] {
        let rows = map(&mut mapper, &event);
        assert!(
            rows.iter().all(|row| !matches!(row, UiEvent::Speed { .. })),
            "a request's speed is held for the run's end: {rows:?}"
        );
    }
    assert_eq!(
        map(
            &mut mapper,
            &Event::RunEnded {
                stop: Stop::EndTurn,
                turns: 2
            }
        ),
        [
            UiEvent::Speed {
                figures: Figures {
                    decode: Some(DecodeRate {
                        milli: 90_000,
                        source: RateSource::Server,
                        sample: false
                    }),
                    prompt_milli: Some(1_855_000),
                    prompt_sample: false,
                    first_token_ms: Some(400),
                }
            },
            UiEvent::TurnEnded { stop: UiStop::Done }
        ],
        "the run's totals come before the end that draws the line, with the first request's wait"
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::RunEnded {
                stop: Stop::EndTurn,
                turns: 1
            }
        ),
        [UiEvent::TurnEnded { stop: UiStop::Done }],
        "a run with no measured request sends the UI no speed"
    );
    map(
        &mut mapper,
        &measured_request((35, 140), (1_837, 3_674), 400),
    );
    map(
        &mut mapper,
        &Event::RunFailed {
            refusal: Refusal::of(&"connect: cannot reach the engine at host:1 — start it"),
        },
    );
    assert_eq!(
        map(
            &mut mapper,
            &Event::RunEnded {
                stop: Stop::EndTurn,
                turns: 1
            }
        ),
        [UiEvent::TurnEnded { stop: UiStop::Done }],
        "the failed run's requests are not in the next run's totals"
    );
}

fn row_events(outcome: CallOutcome) -> Vec<UiEvent> {
    let mut mapper = Mapper::new(None);
    map(&mut mapper, &planned("c1", "cp a ~/www/"));
    map(&mut mapper, &finished("c1", outcome))
}

fn reason_of(events: &[UiEvent]) -> &Reason {
    let [
        UiEvent::ToolStarted { .. },
        UiEvent::ToolFinished { reason, .. },
    ] = events
    else {
        panic!("the row opens and closes: {events:?}");
    };
    reason
}

fn shell_result(output: &str, denial_hint: Option<Sandbox>) -> (ShellReport, CallOutcome) {
    let report = ShellReport {
        stopped: None,
        ended: ShellEnded::Exited { code: 1 },
        output: Captured {
            head: output.to_owned(),
            tail: String::new(),
            total_bytes: u64::try_from(output.len()).expect("a short output"),
            dropped_bytes: 0,
            invalid_utf8: false,
        },
        output_end: OutputEnd::Closed,
        timeout: Millis::new(1_000),
        clamped_from: None,
        limit: Limit::Ceiling,
        denial_hint,
        left: tongs_core::tools::LeftBehind::Nothing,
        memory_kill: None,
        log: None,
        job: None,
    };
    let text = report.render();
    let outcome = CallOutcome::Output {
        exit: Some(1),
        bytes: tongs_core::units::Bytes::of_len(text.len()),
        preview: Arc::from("exit_code: 1"),
        took: Millis::new(1_000),
        images: Vec::new(),
        said: report.said(),
    };
    (report, outcome)
}

#[test]
fn a_shell_result_with_the_sandbox_hint_closes_its_row_with_the_hints_forms_for_a_screen() {
    let (report, outcome) = shell_result(
        "cp: cannot create regular file '/home/u/www/a': Permission denied\n",
        Some(Sandbox::WorkFolder),
    );
    assert!(
        report.render().contains(
            Sandbox::WorkFolder
                .hint()
                .expect("a confining level has a hint")
        ),
        "the model reads the long hint in the same result"
    );
    let events = row_events(outcome);
    let [short, shorter] = Sandbox::WorkFolder
        .hint_forms()
        .expect("a confining level has forms for a screen");
    assert_eq!(
        reason_of(&events),
        &Reason::Sandbox {
            short: short.to_owned(),
            shorter: shorter.to_owned(),
        },
        "a person reads the core's forms, in the core's words, not the last line"
    );
    let screen = drawn(events.clone(), 100, 12);
    assert!(
        screen.contains("✗ shell cp a ~/www/  exit 1")
            && screen.lines().any(|row| row.trim_start() == short),
        "the row and, under it, the short form whole:\n{screen}"
    );
    let narrow = drawn(events, 64, 12);
    assert!(
        narrow
            .lines()
            .any(|row| row.trim_start() == shorter && !row.contains("$TMPDIR")),
        "at 64 columns the row under it is the shorter form, whole:\n{narrow}"
    );
}

#[test]
fn a_shell_result_with_no_hint_closes_its_row_with_the_last_line_it_wrote() {
    let (_, outcome) = shell_result(
        "copying a\ncp: cannot stat 'a': No such file or directory\n",
        None,
    );
    let events = row_events(outcome);
    assert_eq!(
        reason_of(&events),
        &Reason::Said {
            line: "cp: cannot stat 'a': No such file or directory".into()
        },
        "the last line of what it wrote"
    );
    let (_, silent) = shell_result("", None);
    assert_eq!(
        reason_of(&row_events(silent)),
        &Reason::Unsaid,
        "a command that wrote nothing has no line to say"
    );
}

#[test]
fn a_tool_error_closes_its_row_with_its_first_sentence_and_without_its_next_step() {
    let failed_with = |name: &str, text: &str| {
        row_events(CallOutcome::Failed {
            error: ErrorName::new(name).unwrap(),
            refusal: Refusal::of(&text),
            took: None,
        })
    };
    let events = failed_with(
        "no_match",
        "no_match: the text to replace is not in src/a.rs — read the file again and copy the text exactly",
    );
    assert_eq!(
        reason_of(&events),
        &Reason::Said {
            line: "the text to replace is not in src/a.rs (no_match)".into()
        },
        "what happened and the name last; the next step is the model's"
    );
    let events = failed_with("odd", "something odd happened");
    assert_eq!(
        reason_of(&events),
        &Reason::Said {
            line: "something odd happened".into()
        },
        "a text with no name is said whole"
    );
    let events = failed_with("two_rows", "two_rows: first line\nsecond line — next");
    assert_eq!(
        reason_of(&events),
        &Reason::Said {
            line: "first line (two_rows)".into()
        },
        "one row, never two"
    );
}

#[test]
fn a_deny_rule_names_its_rule_and_plan_mode_and_every_non_failure_say_nothing_beyond_their_row() {
    use tongs_core::tools::{Bar, ToolError};
    let rule = ToolError::Barred(Bar::DeniedByRule {
        rule: "shell(rm *)".to_owned(),
    });
    let denied = row_events(CallOutcome::Failed {
        error: ErrorName::new(rule.name()).unwrap(),
        refusal: Refusal::of(&rule),
        took: None,
    });
    let Reason::Said { line } = reason_of(&denied) else {
        panic!("a deny rule says which rule: {denied:?}");
    };
    assert!(
        line.ends_with(" (denied_by_rule)")
            && line.contains("shell(rm *)")
            && !line.contains(" — "),
        "the rule, and not its next step: {line}"
    );
    let plan = ToolError::Barred(Bar::PlanMode);
    let held = row_events(CallOutcome::Failed {
        error: ErrorName::new(plan.name()).unwrap(),
        refusal: Refusal::of(&plan),
        took: None,
    });
    assert_eq!(
        reason_of(&held),
        &Reason::Unsaid,
        "the row says `plan mode`: there is nothing to add"
    );
    for outcome in [
        output(Some(0)),
        CallOutcome::Rejected {
            why: "no".into(),
            remembered: false,
        },
        CallOutcome::Cancelled { took: None },
        CallOutcome::NotRun,
    ] {
        let events = row_events(outcome);
        assert_eq!(
            reason_of(&events),
            &Reason::Unsaid,
            "a success, a rejection, a stop and a call never run say nothing under the row"
        );
    }
}

#[test]
fn a_stop_checks_lines_are_check_rows_one_a_line_and_not_notes() {
    use tongs_core::run::StopCheck;
    let mut mapper = Mapper::new(None);
    let check = |check: StopCheck| Event::Checked {
        entry: Some(EntryId::from_bytes([3; 16])),
        check: Arc::new(check),
    };
    let said = |line: &str| UiEvent::Checked {
        line: line.to_owned(),
    };
    assert_eq!(
        map(
            &mut mapper,
            &check(StopCheck::Clean {
                lines: vec![
                    "a.html opened in Chrome 160 headless: no errors, 240 frames in 4 s".to_owned(),
                    "b.html opened in Chrome 160 headless: no errors".to_owned(),
                ],
            })
        ),
        [
            said("checked: a.html opened in Chrome 160 headless: no errors, 240 frames in 4 s"),
            said("checked: b.html opened in Chrome 160 headless: no errors"),
        ],
        "a passing check: its own words, one row a page"
    );
    assert_eq!(
        map(
            &mut mapper,
            &check(StopCheck::Failing {
                lines: vec!["a.html opened in Chrome 160 headless: 1 console error".to_owned()],
            })
        ),
        [said(
            "failing: a.html opened in Chrome 160 headless: 1 console error"
        )],
        "a failing one"
    );
}

#[test]
fn a_todo_call_without_streamed_call_args_updates_the_live_checklist_from_call_finished() {
    use crate::chat::todo::TodoCalls;
    use tongs_tui::TodoChange;

    let mut mapper = Mapper::new(None).with_todo(TodoCalls::Listed);
    let list = tongs_core::todo::TodoList::parse(
        r#"{"items":[{"text":"read parser","state":"done"},{"text":"fix bug","state":"doing"}]}"#,
    )
    .expect("valid todo list");
    let expected = crate::chat::todo::ui_list(&list).expect("UI list");
    let rows = mapped(
        &mut mapper,
        [
            Event::CallPlanned {
                call: CallId::new("t1"),
                tool: tool("todo"),
                effects: Vec::new(),
            },
            Event::CallStarted {
                call: CallId::new("t1"),
                tool: tool("todo"),
                allowance: Allowance::Once,
            },
            Event::CallFinished {
                call: CallId::new("t1"),
                tool: tool("todo"),
                entry: EntryId::from_bytes([9; 16]),
                outcome: output(None),
                change: None,
                todo: Some(Arc::new(list)),
            },
        ],
    );
    assert_eq!(
        rows,
        [UiEvent::Todo {
            change: TodoChange::Written { list: expected },
        }],
        "live checklist is built from CallFinished.todo even with zero CallArgs events: {rows:?}"
    );
}

#[test]
fn todo_failure_reason_uses_plain_words_without_internal_identifier() {
    let refusal = Refusal::of(
        &"todo_text_too_long: item 1 is 150 characters and an item holds at most 120 — say it shorter",
    );
    assert_eq!(
        super::reason_of_refusal(&refusal),
        Reason::Said {
            line: "a todo item was too long, the model was told to shorten it".to_owned(),
        },
        "todo failure reason renders plain words with no todo_text_too_long identifier"
    );
}

#[test]
fn folder_refusals_emit_a_note_carrying_the_add_dir_and_add_dirs_next_step() {
    for (name, text) in [
        (
            "outside_work_folder",
            "outside_work_folder: /elsewhere/a.txt resolves to /elsewhere/a.txt, which is outside every granted folder (/work) — use a path inside one, or grant that folder with `--add-dir PATH` (`--add-dir PATH:ro` to read it only) or `add_dirs` in the config file",
        ),
        (
            "read_only_folder",
            "read_only_folder: /ro/a.txt is in /ro, which was granted read-only — write inside a read-write folder, or grant it without `:ro` (`--add-dir PATH` or `add_dirs` in the config file)",
        ),
    ] {
        let mut mapper = Mapper::new(None);
        map(&mut mapper, &planned("c1", "/elsewhere/a.txt"));
        let ended = map(
            &mut mapper,
            &finished(
                "c1",
                CallOutcome::Failed {
                    error: ErrorName::new(name).unwrap(),
                    refusal: Refusal::of(&text),
                    took: Some(Millis::new(1)),
                },
            ),
        );
        let [
            _,
            UiEvent::ToolFinished {
                outcome: ToolOutcome::Failed { name: row },
                ..
            },
            UiEvent::Note {
                id,
                reason: note_reason,
                next_step,
            },
        ] = ended.as_slice()
        else {
            panic!("{name}: expected failed row followed by Note: {ended:?}");
        };
        assert_eq!(row, name, "{name}: row names the failure");
        assert!(
            id.as_deref() == Some(name)
                && !note_reason.starts_with(name)
                && next_step.contains("--add-dir")
                && next_step.contains("add_dirs"),
            "{name}: note keeps the name beside its words ({id:?}, {note_reason}) and both --add-dir and add_dirs ({next_step})"
        );
    }
    let mut ro_mapper = Mapper::new(None);
    map(&mut ro_mapper, &planned("c2", "/ro/a.txt"));
    let ro_fallback = map(
        &mut ro_mapper,
        &finished(
            "c2",
            CallOutcome::Failed {
                error: ErrorName::new("read_only_folder").unwrap(),
                refusal: Refusal::of(&"read_only_folder: /ro/a.txt is read-only"),
                took: Some(Millis::new(1)),
            },
        ),
    );
    assert!(
        matches!(
            ro_fallback.as_slice(),
            [_, UiEvent::ToolFinished { .. }, UiEvent::Note { next_step, .. }]
                if next_step.contains(":ro")
                    && next_step.contains("--add-dir")
                    && next_step.contains("add_dirs")
        ),
        "live read_only_folder fallback uses READ_ONLY_REFUSAL_NEXT: {ro_fallback:?}"
    );
    let replayed = super::folder_note_replayed(
        "outside_work_folder",
        "outside_work_folder: /dir; name/a.txt is outside the work folder (/work); use a path inside it, or tell the user the folder must be granted with `--add-dir PATH`.",
    );
    let UiEvent::Note {
        id,
        reason,
        next_step,
    } = replayed
    else {
        panic!("replayed folder refusal must produce a Note: {replayed:?}");
    };
    assert_eq!(id.as_deref(), Some("outside_work_folder"));
    assert_eq!(
        reason, "/dir; name/a.txt is outside the work folder (/work)",
        "replayed reason splits at the last semicolon so a path containing `; ` is not truncated"
    );
    assert!(
        next_step.contains("--add-dir") && next_step.contains("add_dirs"),
        "replayed next_step names --add-dir and add_dirs: {next_step}"
    );
}

#[test]
fn a_start_row_is_a_note_with_its_name_beside_its_words_and_no_next_step_made_up() {
    let UiEvent::Note {
        id,
        reason,
        next_step,
    } = super::start_note("sandbox_off: commands run unconfined — pass --sandbox to confine them")
    else {
        panic!("a start row is a note, not a refusal");
    };
    assert_eq!(id.as_deref(), Some("sandbox_off"));
    assert_eq!(reason, "commands run unconfined");
    assert_eq!(next_step, "pass --sandbox to confine them");
    let UiEvent::Note {
        id,
        reason,
        next_step,
    } = super::start_note("a row with no name and no next step")
    else {
        panic!("a note");
    };
    assert_eq!(id, None);
    assert_eq!(reason, "a row with no name and no next step");
    assert_eq!(next_step, "", "an empty next step draws no dash");
}

fn no_hex(text: &str) -> bool {
    !text
        .as_bytes()
        .windows(32)
        .any(|run| run.iter().all(u8::is_ascii_hexdigit))
}

fn texts_of(error: &tongs_core::run::RunError) -> (String, String) {
    super::refusal_texts(&Refusal::of(error))
}

#[test]
fn a_session_with_nothing_to_compact_is_said_in_words_with_the_name_last_and_no_session_id() {
    use tongs_core::ids::SessionId;
    use tongs_core::run::RunError;
    let session = SessionId::from_bytes([0xa1; 16]);
    let (reason, next_step) = texts_of(&RunError::NothingToCompact { session });
    assert_eq!(
        reason,
        "nothing to compact yet: this chat has fewer than two turns, and a compaction keeps the last one whole (nothing_to_compact)",
        "words first, the name last, no 32-hex id"
    );
    assert_eq!(next_step, "keep talking, or compact later");
    let (reason, next_step) = texts_of(&RunError::LastTurnAlone { session });
    assert_eq!(
        reason,
        "nothing to compact: this chat has one turn, with no answer yet and no earlier step to summarize; if the engine refused it as too long, it does not fit alone (nothing_to_compact)",
        "the one turn with no answer yet reads the same way"
    );
    assert_eq!(
        next_step,
        "branch from an earlier turn, start /new, or serve the model with a larger context"
    );
    for error in [
        RunError::NothingToCompact { session },
        RunError::LastTurnAlone { session },
        RunError::Busy { session },
    ] {
        let (reason, _) = texts_of(&error);
        assert!(
            no_hex(&reason),
            "a chat row names no session by id: {reason}"
        );
    }
}

#[test]
fn a_named_refusal_leads_with_its_words_and_ends_with_its_name_and_one_with_no_name_is_as_it_was() {
    let texts = |text: &str| super::refusal_texts(&Refusal::of(&text));
    assert_eq!(
        texts(
            "summary_empty: the model answered the summary request with no text — nothing was changed; send /compact again"
        ),
        (
            "the model answered the summary request with no text (summary_empty)".to_owned(),
            "nothing was changed; send /compact again".to_owned()
        ),
        "the name moves from the head to the tail"
    );
    assert_eq!(
        texts("the engine said no"),
        (
            "the engine said no".to_owned(),
            "the journal holds what happened".to_owned()
        ),
        "text with no name has none to move"
    );
}

#[test]
fn a_mode_row_says_what_happened_in_words_and_names_itself_last() {
    use tongs_core::tools::{ApprovalMode, ModeError, Reopened};
    let UiEvent::ModeRefused { reason, next_step } = super::mode_refused(ModeError::AllWithheld)
    else {
        panic!("a mode that is withheld is a mode refusal");
    };
    assert_eq!(
        reason, "mode all is not allowed in this chat",
        "a plain sentence with no name: a mode that is refused is the one row that keeps `refused:`"
    );
    assert_eq!(next_step, "start the chat with --allow-all to choose it");
    let UiEvent::ModeRefused { reason, next_step } = super::mode_reopened(Reopened::Downgraded {
        from: ApprovalMode::All,
    })
    .expect("a mode that came back lower is said") else {
        panic!("a downgrade is a mode row");
    };
    assert_eq!(
        reason,
        "this session was left in mode all, which this chat does not allow, so it is in mode ask (mode_downgraded)"
    );
    assert_eq!(next_step, "start the chat with --allow-all to go on in it");
    // RE-PIN(2026-12-16): merging UX rounds 3 and 4; round 3 drew a kept mode as information (no `refused:`, no id),
    // round 4 as a row with its id last. Information wins: nothing was refused, and the id helps no one here.
    let UiEvent::Info { text } =
        super::mode_reopened(Reopened::Kept(ApprovalMode::Plan)).expect("a kept mode is said")
    else {
        panic!("a kept mode is an information row");
    };
    assert_eq!(
        text,
        "this session was left in mode plan and is in it again — Shift-Tab or /mode changes it"
    );
    let UiEvent::ModeRefused { reason, .. } =
        super::mode_not_recorded(ApprovalMode::Edits, &"disk full", super::Chat::GoesOn)
    else {
        panic!("a switch that was not recorded is a mode row");
    };
    assert_eq!(
        reason,
        "the switch to mode edits could not be written to this session's journal: disk full (mode_not_recorded)"
    );
}

#[test]
fn a_misbehaving_model_a_lost_run_and_an_unreadable_call_are_words_with_the_name_last() {
    let mut mapper = Mapper::new(None);
    for (stop, wanted) in [
        (
            Stop::SlipLimit,
            "twice in a row the model's calls could not be used (slip_limit)",
        ),
        (
            Stop::RepeatLimit,
            "the model repeated a call whose result it already had (repeat_limit)",
        ),
    ] {
        let rows = map(&mut mapper, &Event::RunEnded { stop, turns: 3 });
        assert!(
            matches!(&rows[..], [UiEvent::Refusal { reason, .. }] if reason == wanted),
            "{stop:?}: {rows:?}"
        );
    }
    let lagged = map(&mut mapper, &Event::Lagged { dropped: 4 });
    assert!(
        matches!(&lagged[..], [UiEvent::Refusal { reason, .. }]
            if reason == "4 events came faster than the screen and were not shown (lagged)"),
        "{lagged:?}"
    );
    let stopped = map_in(
        &mut mapper,
        Running::Compaction,
        &Event::RunEnded {
            stop: Stop::Cancelled,
            turns: 0,
        },
    );
    assert!(
        matches!(&stopped[..], [UiEvent::Refusal { reason, .. }]
            if reason == "the summary request was stopped (compaction_stopped)"),
        "{stopped:?}"
    );
    let unreadable = |kind: Option<&str>| {
        super::unreadable(
            &ServerError {
                kind: kind.map(str::to_owned),
                code: None,
                message: "bad".into(),
            },
            "tongs asks the model once more",
        )
    };
    assert_eq!(
        unreadable(Some("tool_call_parse")),
        refusal(
            "the engine could not read the model's call: tool_call_parse (unreadable_call)",
            "tongs asks the model once more"
        )
    );
    assert_eq!(
        unreadable(None),
        refusal(
            "the engine could not read the model's call (unreadable_call)",
            "tongs asks the model once more"
        ),
        "an error with no type says no type"
    );
}

#[test]
fn the_line_under_a_failed_call_says_what_failed_and_ends_with_its_name() {
    for (text, wanted) in [
        (
            "no_match: the text to replace is not in src/a.rs — read the file again",
            "the text to replace is not in src/a.rs (no_match)",
        ),
        (
            "denied_by_rule: rule \"shell(rm *)\" denies this call — ask for a different command",
            "rule \"shell(rm *)\" denies this call (denied_by_rule)",
        ),
        ("it just broke", "it just broke"),
    ] {
        assert_eq!(
            super::reason_of_refusal(&Refusal::of(&text)),
            Reason::Said {
                line: wanted.to_owned(),
            },
            "{text}"
        );
    }
}

#[test]
fn a_cards_always_says_whether_it_covers_the_command_as_a_job_or_kept() {
    use tongs_core::tools::Runs;

    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let always_of = |runs: Runs| {
        let mut effects = crate::chat::tests::fixtures::shell_effects("npm run dev");
        if let Some(tongs_core::tools::Effect::Process { runs: how, .. }) = effects.first_mut() {
            *how = runs;
        }
        let plan = Plan::new(
            tongs_core::tools::ToolName::new("shell").unwrap(),
            r#"{"command":"npm run dev"}"#,
            effects,
        );
        let Judgment::Ask(request) = gate.judge(&plan) else {
            panic!("the default policy asks for a process");
        };
        let event = Event::ApprovalRequested {
            call: CallId::new("c1"),
            request: Arc::new(request),
        };
        map(&mut Mapper::new(None), &event)
            .into_iter()
            .find_map(|event| {
                if let UiEvent::ApprovalRequested { always, .. } = event {
                    always
                } else {
                    None
                }
            })
    };
    assert_eq!(
        always_of(Runs::Foreground).as_deref(),
        Some("this exact command")
    );
    assert_eq!(
        always_of(Runs::Background).as_deref(),
        Some("this exact command as a background job")
    );
    assert_eq!(
        always_of(Runs::Kept).as_deref(),
        Some("this exact command as a job kept after tongs ends")
    );
}

#[test]
fn a_shell_cards_guard_says_plainly_that_the_call_runs_on_as_a_job_and_whether_it_stays() {
    let gate = ApprovalGate::new(Arc::new(AllowAll), ApprovalPolicy::default());
    let guard_of = |arguments: &str| {
        let plan = Plan::new(
            tongs_core::tools::ToolName::new("shell").unwrap(),
            arguments,
            crate::chat::tests::fixtures::shell_effects("npm run dev"),
        );
        let Judgment::Ask(request) = gate.judge(&plan) else {
            panic!("the default policy asks for a process");
        };
        let event = Event::ApprovalRequested {
            call: CallId::new("c1"),
            request: Arc::new(request),
        };
        map(&mut Mapper::new(None), &event)
            .into_iter()
            .find_map(|event| {
                if let UiEvent::ApprovalRequested { guard, .. } = event {
                    Some(guard)
                } else {
                    None
                }
            })
            .flatten()
    };
    assert_eq!(
        guard_of(r#"{"command":"npm run dev"}"#),
        None,
        "a foreground call says nothing"
    );
    assert_eq!(
        guard_of(r#"{"command":"npm run dev","run_in_background":true}"#).as_deref(),
        Some("runs on as a job past this call, stopped when the session ends"),
        "a job says it outlives the call"
    );
    assert_eq!(
        guard_of(r#"{"command":"npm run dev","run_in_background":true,"keep":true}"#).as_deref(),
        Some("runs on as a job that keeps running after the chat ends"),
        "and a kept one that it outlives the chat"
    );
    assert_eq!(
        guard_of(r#"{"command":"npm run dev","stop":"3"}"#).as_deref(),
        Some("stops job 3 first, if it runs"),
        "a stop that rides with a command is on the card: it is in no effect of the plan"
    );
    assert_eq!(
        guard_of(r#"{"command":"npm run dev","stop":"%3"}"#).as_deref(),
        Some("stops job 3 first, if it runs"),
        "the job's number is said as the rows say it"
    );
    assert_eq!(
        guard_of(r#"{"command":"npm run dev","stop":"all","run_in_background":true}"#).as_deref(),
        Some(
            "stops the model's jobs first, except kept ones · runs on as a job past this call, stopped when the session ends"
        ),
        "all is said in words, and each part of the guard is there"
    );
    let mcp = asked_mcp("docs", "search", r#"{"run_in_background":true}"#);
    assert!(
        map(&mut Mapper::new(None), &mcp)
            .iter()
            .all(|event| !matches!(
                event,
                UiEvent::ApprovalRequested { guard: Some(guard), .. } if guard.contains("job")
            )),
        "another tool's argument of the same name says nothing of a job"
    );
}
