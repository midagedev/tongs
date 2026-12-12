//! The report from findings built by hand: the width of every line whatever a server wrote, what stops a terminal's
//! controls, the exit of each way a run can end, the JSON object's facts, and the closing line of each state of `--save`.

use std::path::Path;

use serde_json::Value;
use tongs_core::engine::openai::{Declaration, Millis, OpenAiError, ServerError};
use tongs_core::engine::{EngineId, ModelName};
use tongs_core::facts::ReuseModel;
use tongs_core::probe::PromptCounts;

use super::*;

fn tokens(count: u64) -> Tokens {
    Tokens::new(count)
}

fn counts(prompt: u64, cached: u64) -> PromptCounts {
    PromptCounts {
        prompt: tokens(prompt),
        cached: tokens(cached),
    }
}

fn model(text: &str) -> ReuseModel {
    text.parse().unwrap()
}

/// Every check passed.
fn passing() -> Findings {
    Findings {
        requests: 4,
        usage: Check::Passed(UsageSeen {
            prompt: tokens(256),
            completion: tokens(16),
        }),
        cached: Check::Passed(CachedSeen {
            counts: counts(256, 252),
            from: CountSource::Usage,
        }),
        speed: Check::Passed(SpeedSeen {
            rate: tokens(909),
            computed: tokens(256),
        }),
        reuse: Check::Passed(ReuseSeen {
            model: model("live-append:4"),
            first: counts(256, 0),
            repeat: counts(256, 252),
            extended: counts(289, 271),
        }),
        tools: Check::Passed(ToolsSeen {
            calls: 2,
            parallel: Parallel::Seen { calls: 2 },
        }),
    }
}

fn id() -> EngineId {
    EngineId {
        backend: "unknown".to_owned(),
        served_model: ModelName::new("small"),
        fingerprint: "unknown".to_owned(),
    }
}

fn seen<'a>(id: &'a EngineId, declared: Option<&'a Declaration>, found: &'a Findings) -> Seen<'a> {
    Seen {
        id,
        declared,
        found,
    }
}

fn refused(status: u16) -> OpenAiError {
    OpenAiError::Http {
        status,
        error: ServerError {
            kind: None,
            code: None,
            message: "no".to_owned(),
        },
        retry_after: None,
    }
}

const NOT_ASKED: Kept<'static> = Kept::NotAsked {
    reuse: None,
    rate: None,
};

#[test]
fn no_line_is_wider_than_the_width_whatever_the_server_wrote_and_nothing_in_it_moves_a_terminal() {
    let words = "a build that its makers wrote at great length ".repeat(8);
    let declared = Declaration {
        software: Some("llama-server".to_owned()),
        build: Some(words.clone()),
        window: Some(tokens(16_384)),
        slots: Some(4),
        thinking_off: Some("\u{1b}[31mred\u{1b}[0m\nnext line".to_owned()),
        ..Declaration::default()
    };
    let mut found = passing();
    found.usage = Check::Failed(Failure::Request(OpenAiError::Connect {
        url: "http://127.0.0.1:1".to_owned(),
        detail: words,
    }));
    let engine = id();
    let text = text(&seen(&engine, Some(&declared), &found), &NOT_ASKED);
    for line in text.lines() {
        assert!(
            line.chars().count() <= WIDTH,
            "a line of {} columns, over the {WIDTH} the report fits in: {line}",
            line.chars().count()
        );
    }
    assert!(
        !text.contains('\u{1b}') && !text.contains('\u{0}'),
        "a server's control character reached the terminal: {text:?}"
    );
    assert!(
        text.contains("\\u{1b}[31mred"),
        "the server's escape is written out, not dropped: {text}"
    );
}

#[test]
fn a_server_that_answered_no_props_says_so_and_names_no_software() {
    let found = passing();
    let engine = id();
    let text = text(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        text.starts_with(
            "server not named · model small · slots not declared · window not declared\n/props was not answered, so nothing is declared\n\n"
        ),
        "the header of an engine that declares nothing: {text}"
    );
}

#[test]
fn a_header_carries_the_software_the_build_the_slots_and_what_the_template_declares() {
    let declared = Declaration {
        software: Some("llama-server".to_owned()),
        build: Some("b13129".to_owned()),
        window: Some(tokens(16_384)),
        slots: Some(1),
        tools: Some(true),
        parallel_tools: Some(false),
        vision: Some(false),
        preserve_reasoning: Some(true),
        reasoning_effort_levels: Some(vec!["low".to_owned(), "high".to_owned()]),
        thinking_off: Some("enable_thinking=false".to_owned()),
        ..Declaration::default()
    };
    let found = passing();
    let engine = id();
    let text = text(&seen(&engine, Some(&declared), &found), &NOT_ASKED);
    assert!(
        text.starts_with(
            "llama-server b13129 · model small · 1 slot · window 16384\ndeclares tools yes · parallel calls no · images no · keeps reasoning yes ·\n  reasoning effort low, high · thinking off: enable_thinking=false\n"
        ),
        "the header: {text}"
    );
}

#[test]
fn the_exit_is_zero_for_an_engine_that_runs_tools_and_the_named_one_of_what_stopped_the_run() {
    let mut cases: Vec<(&str, Findings, Exit)> = vec![("everything passed", passing(), Exit::Ok)];
    let mut found = passing();
    found.tools = Check::Failed(Failure::CallAsText);
    cases.push(("the call came back as text", found, Exit::Unavailable));
    let mut found = passing();
    found.tools = Check::Failed(Failure::NoCall);
    cases.push(("no call came back", found, Exit::Unavailable));
    let mut found = passing();
    found.tools = Check::NotChecked(Skipped::Bound);
    cases.push(("the bound ran out", found, Exit::TryAgain));
    for (request, exit) in [
        (
            OpenAiError::Connect {
                url: "u".to_owned(),
                detail: "d".to_owned(),
            },
            Exit::Unavailable,
        ),
        (refused(401), Exit::NoPermission),
        (refused(503), Exit::TryAgain),
        (
            OpenAiError::FirstTokenTimeout {
                waited: Millis::new(20_000),
            },
            Exit::TryAgain,
        ),
    ] {
        let found = Findings {
            requests: 1,
            usage: Check::Failed(Failure::Request(request)),
            cached: Check::NotChecked(Skipped::PlainRequestFailed),
            speed: Check::NotChecked(Skipped::PlainRequestFailed),
            reuse: Check::NotChecked(Skipped::PlainRequestFailed),
            tools: Check::NotChecked(Skipped::PlainRequestFailed),
        };
        cases.push(("the first request failed", found, exit));
    }
    // Tools that work stand even when the other checks failed: a server that sends no usage can still run a session.
    let mut found = passing();
    found.usage = Check::Failed(Failure::NoUsage);
    found.cached = Check::NotDeclared;
    cases.push(("no usage but tools", found, Exit::Ok));
    for (what, found, expected) in cases {
        assert_eq!(exit(&found), expected, "{what}");
    }
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

#[test]
fn the_json_object_has_the_facts_of_the_rows_on_one_line() {
    let found = passing();
    let engine = id();
    let declared = Declaration {
        window: Some(tokens(8_192)),
        ..Declaration::default()
    };
    let kept = Kept::NotAsked {
        reuse: Some(model("live-append:4")),
        rate: Some(tokens(909)),
    };
    let text = json(&seen(&engine, Some(&declared), &found), &kept);
    assert_eq!(text.lines().count(), 1, "one object on one line: {text}");
    let object = parsed(&text);
    assert_eq!(object["connected"], true);
    assert_eq!(object["model"], "small");
    assert_eq!(object["declared"]["window"], 8_192);
    assert_eq!(
        object["declared"]["slots"],
        Value::Null,
        "what the server did not say is null, never a guess"
    );
    assert_eq!(object["requests"], 4);
    assert_eq!(object["checks"]["usage"]["status"], "passed");
    assert_eq!(object["checks"]["usage"]["seen"]["prompt"], 256);
    assert_eq!(object["checks"]["cached"]["seen"]["cached"], 252);
    assert_eq!(object["checks"]["cached"]["seen"]["from"], "usage");
    assert_eq!(object["checks"]["speed"]["seen"]["tokens_a_second"], 909);
    assert_eq!(object["checks"]["reuse"]["seen"]["rule"], "live-append:4");
    assert_eq!(object["checks"]["tools"]["seen"]["parallel"]["seen"], 2);
    assert_eq!(object["can_run_tools"], true);
    assert_eq!(object["kept"]["state"], "not_saved");
    assert_eq!(object["kept"]["prompt_rate"], 909);
    assert!(
        object["will"]
            .as_array()
            .is_some_and(|lines| !lines.is_empty()),
        "what tongs will do is in the object: {object}"
    );
}

#[test]
fn the_json_names_a_failed_check_a_check_not_made_and_one_the_server_declares_nothing_of() {
    let mut found = passing();
    found.tools = Check::Failed(Failure::CallAsText);
    found.cached = Check::NotDeclared;
    found.reuse = Check::NotChecked(Skipped::CountsNotReported);
    let engine = id();
    let object = parsed(&json(&seen(&engine, None, &found), &Kept::Nothing));
    assert_eq!(object["checks"]["tools"]["status"], "failed");
    assert_eq!(object["checks"]["tools"]["name"], "call_as_text");
    assert_eq!(object["checks"]["cached"]["status"], "not_declared");
    assert_eq!(object["checks"]["reuse"]["status"], "not_checked");
    assert_eq!(object["checks"]["reuse"]["why"], "counts_not_reported");
    assert_eq!(object["can_run_tools"], false);
    assert_eq!(object["declared"]["answered"], false);
    assert_eq!(object["kept"]["state"], "nothing_measured");
}

#[test]
fn the_closing_line_says_what_was_kept_or_how_to_keep_it() {
    let both = (Some(model("live-append:4")), Some(tokens(909)));
    assert_eq!(
        closing(&Kept::Nothing),
        "nothing saved: no check measured a fact to keep"
    );
    assert_eq!(
        closing(&Kept::NotAsked {
            reuse: both.0,
            rate: both.1
        }),
        "nothing saved: add --save to keep the reuse rule live-append:4 and the prompt rate 909 tokens a second as this engine's facts"
    );
    assert_eq!(
        closing(&Kept::NotAsked {
            reuse: None,
            rate: both.1
        }),
        "nothing saved: add --save to keep the prompt rate 909 tokens a second as this engine's facts"
    );
    assert_eq!(
        closing(&Kept::Written {
            reuse: both.0,
            rate: None,
            state: Path::new("state")
        }),
        "saved as this engine's facts, source probed: the reuse rule live-append:4, in state"
    );
}

#[test]
fn what_tongs_will_do_is_said_with_a_condition_until_save_has_kept_it() {
    let found = passing();
    let engine = id();
    let asked = seen(&engine, None, &found);
    let before = will(&asked, &NOT_ASKED).join("\n");
    assert!(
        before.contains("with --save, limit the wait for a first token")
            && before.contains("with --save, price a session"),
        "before --save the lines that need it say so: {before}"
    );
    let kept = Kept::Written {
        reuse: Some(model("live-append:4")),
        rate: Some(tokens(909)),
        state: Path::new("state"),
    };
    let after = will(&asked, &kept).join("\n");
    assert!(
        !after.contains("with --save"),
        "after --save nothing waits for it: {after}"
    );
    assert!(
        after.contains(
            "limit the wait for a first token at 30 s plus 4 times the prompt's size read at 909 tokens a second"
        ),
        "the rate the wait is limited by, with the margin a probed rate gets: {after}"
    );
}

#[test]
fn a_first_request_that_failed_ends_the_lines_with_the_one_that_says_nothing_is_known() {
    let found = Findings {
        requests: 1,
        usage: Check::Failed(Failure::Request(refused(503))),
        cached: Check::NotChecked(Skipped::PlainRequestFailed),
        speed: Check::NotChecked(Skipped::PlainRequestFailed),
        reuse: Check::NotChecked(Skipped::PlainRequestFailed),
        tools: Check::NotChecked(Skipped::PlainRequestFailed),
    };
    let engine = id();
    let lines = will(&seen(&engine, None, &found), &Kept::Nothing);
    assert_eq!(
        lines,
        [
            "ask nothing more of this server: its first request failed, so what it can do is not known"
        ]
    );
}
