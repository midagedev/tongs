//! The report from findings built by hand: the width of every line whatever a server wrote, what stops a terminal's
//! controls, the exit of each way a run can end, the JSON object's facts, and the closing line of each state of `--save`.

use std::path::Path;

use serde_json::Value;
use tongs_core::engine::openai::{Declaration, Millis, OpenAiError, ServerError};
use tongs_core::engine::{EngineId, ModelName};
use tongs_core::facts::{ReuseModel, ThinkingBudget};
use tongs_core::probe::{GranularResult, GranularSample, GranularSeen, PromptCounts};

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

/// One exact-repeat sample of the hosted granular probe.
fn sample(prompt: u64, cached: u64) -> GranularSample {
    GranularSample {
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
            startup: None,
        }),
        reuse: Check::Passed(ReuseSeen {
            model: model("live-append:4"),
            first: counts(256, 0),
            repeat: counts(256, 252),
            extended: counts(289, 271),
            cut: None,
        }),
        tools: Check::Passed(ToolsSeen {
            calls: 2,
            parallel: Parallel::Seen { calls: 2 },
            clamped: None,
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
        configured_window: None,
        found,
        budget: None,
        budget_field: "reasoning_budget",
        budget_tokens: ReasoningBudget::Tokens(4096),
        entry_budget: EntryBudget::Allowed,
        hosted_cache: None,
    }
}

/// `asked` with the engine's entry declaring an `effort_field` that is no thinking budget, as `"effort_field":
/// "reasoning_effort"` in the config file does.
fn other_effort_field(mut asked: Seen<'_>) -> Seen<'_> {
    asked.entry_budget = EntryBudget::OtherEffortField;
    asked
}

/// The closing line where the budget, if one is kept, was declared by the server, which is what these tests keep.
fn closing(kept: &Kept<'_>) -> String {
    closing_of(kept, true, "reasoning_budget")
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
    budget: None,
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
fn a_budget_word_of_any_length_is_wrapped_to_the_width_and_its_escapes_are_written_out() {
    let declared = Declaration {
        reasoning_budget: Some("a long word of the server's own \u{1b}[31m".repeat(6)),
        ..Declaration::default()
    };
    let engine = id();
    let found = passing();
    let text = text(&seen(&engine, Some(&declared), &found), &NOT_ASKED);
    assert!(
        text.lines().all(|line| line.chars().count() <= WIDTH),
        "no line is over the {WIDTH} columns: {text}"
    );
    assert!(
        !text.contains('\u{1b}'),
        "a control character of the server's reached the terminal: {text:?}"
    );
    assert!(
        joined(&text).contains(
            r#"/props says reasoning_budget "a long word of the server's own \\u{1b}[31m"#
        ),
        "an unread budget word is shown as the server wrote it, wrapped, its escape written out with the backslash doubled: {text}"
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
    let mut found = passing();
    found.tools = Check::NotChecked(Skipped::CutByLimit {
        allowed: tokens(512),
    });
    cases.push((
        "the answer was cut by its limit: not a model that never calls a tool",
        found,
        Exit::Incomplete,
    ));
    // The reuse check cut before any text does not stop a session that runs tools.
    let mut found = passing();
    found.reuse = Check::NotChecked(Skipped::CutNoRule {
        allowed: tokens(32),
        repeat: counts(256, 252),
        extended: counts(289, 100),
    });
    cases.push(("only the reuse check was cut", found, Exit::Ok));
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
        budget: None,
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

// 2026-12-12: the `budget` row asks nothing and says `not declared` for a server whose `/props` names no budget, whatever the
// checks found.
#[test]
fn the_budget_row_says_not_declared_whatever_was_found_and_is_no_check() {
    let row = "– budget not declared: set \"effort_field\": \"reasoning_budget\" (or \"budget_field\") in the entry";
    let engine = id();
    let found = passing();
    let text = text(&seen(&engine, None, &found), &Kept::Nothing);
    assert!(
        flat(&text).contains(row),
        "the row of a passing engine: {text}"
    );
    let rows: Vec<&str> = text
        .lines()
        .filter(|line| line.starts_with(['✓', '✗', '–']))
        .collect();
    assert!(
        rows.last()
            .is_some_and(|line| line.starts_with("– budget  not declared:")),
        "it is the row after the five checks: {rows:?}"
    );
    let failed = Findings {
        requests: 1,
        usage: Check::Failed(Failure::NoUsage),
        cached: Check::NotChecked(Skipped::PlainRequestFailed),
        speed: Check::NotChecked(Skipped::PlainRequestFailed),
        reuse: Check::NotChecked(Skipped::PlainRequestFailed),
        tools: Check::NotChecked(Skipped::PlainRequestFailed),
    };
    let text = text_of(&engine, &failed);
    assert!(
        flat(&text).contains(row),
        "and of an engine whose first request failed: {text}"
    );
    // It asks nothing: the object's count of requests and its checks are the findings', the row adds neither.
    let object = parsed(&json(&seen(&engine, None, &found), &Kept::Nothing));
    assert_eq!(object["requests"], 4);
    assert_eq!(
        object["checks"].as_object().map(serde_json::Map::len),
        Some(5),
        "five checks, and no sixth for the budget"
    );
}

// 2026-12-12: `reasoning_budget: "request"` is the one declaration read: the row passes and says what the server takes, the
// `will` lines say what tongs sends and when, `--json` carries the word, and the closing line names the fact to keep.
#[test]
fn a_server_that_declares_a_budget_per_request_has_a_passing_row_and_a_line_of_what_tongs_will_send()
 {
    let engine = id();
    let found = passing();
    let declared = Declaration {
        reasoning_budget: Some("request".to_owned()),
        ..Declaration::default()
    };
    let asked = seen(&engine, Some(&declared), &found);
    let printed = text(&asked, &NOT_ASKED);
    assert!(
        flat(&printed).contains(
            "✓ budget declared: a thinking budget in each request via reasoning_budget, -1 for no cap"
        ),
        "the row passes: {printed}"
    );
    assert!(
        !printed.contains("set \"effort_field\""),
        "no entry line to write: {printed}"
    );
    let will = will(&asked, &NOT_ASKED).join("\n");
    // RE-PIN(2026-12-13): was "with --save, ask for a thinking budget of tokens by level …": the line waited for `--save`.
    // A start now reads the server's own declaration, so the line holds before --save, and says so.
    assert!(
        will.contains("ask for a thinking budget via reasoning_budget by level (low 1024, medium 4096, high 16384, xhigh 32768, max -1)")
            && will.contains("medium (4096 tokens) when no effort is set")
            && will.contains("the server's /props declares it, so no --save is needed")
            && !will.contains("with --save, ask for a thinking budget"),
        "the line says what a start does with the declaration, with the table and the default, and that --save is not what turns it on: {will}"
    );
    let kept = Kept::Written {
        reuse: None,
        rate: None,
        budget: Some(ThinkingBudget::PerRequest),
        state: Path::new("state"),
    };
    assert!(
        !super::will(&asked, &kept)
            .join("\n")
            .contains("with --save, ask for a thinking budget"),
        "once kept, it waits for nothing"
    );
    let object = parsed(&json(&asked, &kept));
    assert_eq!(object["declared"]["reasoning_budget"], "request");
    assert_eq!(object["kept"]["thinking_budget"], "request");
    assert_eq!(object["kept"]["state"], "saved");
    // A server that says nothing: null, and no `will` line about a budget.
    let silent = parsed(&json(&seen(&engine, None, &found), &NOT_ASKED));
    assert!(silent["declared"]["reasoning_budget"].is_null());
    assert!(silent["kept"]["thinking_budget"].is_null());
    assert!(
        !silent["will"].to_string().contains("thinking budget"),
        "nothing to say of a budget the server never declared: {silent}"
    );
}

#[test]
fn a_budget_in_another_word_is_shown_as_the_server_wrote_it_and_declared_to_nothing() {
    let engine = id();
    let found = passing();
    let declared = Declaration {
        reasoning_budget: Some("server\u{1b}[31m side".to_owned()),
        ..Declaration::default()
    };
    let asked = seen(&engine, Some(&declared), &found);
    let printed = text(&asked, &NOT_ASKED);
    assert!(
        printed.contains("– budget  not declared: /props says reasoning_budget"),
        "the row is open: {printed}"
    );
    assert!(
        printed.contains("server") && !printed.contains('\u{1b}'),
        "the word is shown, with what moves a terminal made inert: {printed}"
    );
    assert!(
        !will(&asked, &NOT_ASKED)
            .join("\n")
            .contains("thinking budget"),
        "no line says tongs sends a budget"
    );
    let object = parsed(&json(&asked, &NOT_ASKED));
    assert_eq!(
        object["declared"]["reasoning_budget"], "server\u{1b}[31m side",
        "the JSON carries the word as it came"
    );
    assert!(object["kept"]["thinking_budget"].is_null());
}

// 2026-12-13: an entry whose `effort_field` is `reasoning_effort` (a hosted glm-5.4's, say) makes tongs send that and no
// thinking budget, whatever `/props` says of `reasoning_budget`. The `budget` row then asked for `"effort_field":
// "reasoning_budget"` over the entry's own choice, or passed on a declaration nothing sends for, and `tongs will:` said
// a budget would be asked for. The row says the budget is not used, and no line offers one.
#[test]
fn an_entry_that_sets_another_effort_field_is_asked_for_no_budget_whatever_the_server_declares() {
    let engine = id();
    let found = passing();
    let per_request = Declaration {
        reasoning_budget: Some("request".to_owned()),
        ..Declaration::default()
    };
    let other_word = Declaration {
        reasoning_budget: Some("server side".to_owned()),
        ..Declaration::default()
    };
    let cases = [
        ("/props declares a budget per request", Some(&per_request)),
        ("/props names a word tongs does not read", Some(&other_word)),
        ("/props is not answered", None),
    ];
    for (what, declared) in cases {
        let asked = other_effort_field(seen(&engine, declared, &found));
        let printed = text(&asked, &NOT_ASKED);
        let shown = flat(&printed);
        assert!(
            shown.contains("– budget not used: the engine's entry sets a non-budget effort_field, so tongs sends no thinking budget")
                && !shown.contains("✓ budget"),
            "{what}: the row is open and says the budget is not used: {shown}"
        );
        assert!(
            !shown.contains("set \"effort_field\"") && !shown.contains("reasoning_budget"),
            "{what}: nobody is asked to write over the entry's field, and no line names a budget field: {shown}"
        );
        let lines = will(&asked, &NOT_ASKED);
        assert!(
            !lines.iter().any(|line| line.contains("thinking budget")),
            "{what}: `tongs will:` says nothing of a budget: {lines:?}"
        );
        for line in printed.lines() {
            assert!(
                line.chars().count() <= WIDTH,
                "{what}: a line of {} columns, over the {WIDTH} the report fits in: {line}",
                line.chars().count()
            );
        }
        let object = parsed(&json(&asked, &NOT_ASKED));
        assert!(
            object["budget_ask"].is_null()
                && !object["will"].to_string().contains("thinking budget"),
            "{what}: the object asks nothing and says nothing of a budget either: {object}"
        );
    }
}

#[test]
fn the_closing_line_names_a_declared_budget_beside_the_measured_facts_with_its_source() {
    let budget = Some(ThinkingBudget::PerRequest);
    assert_eq!(
        closing(&Kept::NotAsked {
            reuse: None,
            rate: None,
            budget
        }),
        "nothing saved: add --save to keep the thinking budget declared for each request as this engine's facts"
    );
    assert_eq!(
        closing(&Kept::NotAsked {
            reuse: Some(model("live-append:4")),
            rate: Some(tokens(909)),
            budget
        }),
        "nothing saved: add --save to keep the reuse rule live-append:4 and the prompt rate 909 tokens a second and the thinking budget declared for each request as this engine's facts"
    );
    assert_eq!(
        closing(&Kept::Written {
            reuse: None,
            rate: None,
            budget,
            state: Path::new("state")
        }),
        "saved as this engine's facts, source declared: the thinking budget declared for each request, in state"
    );
    assert_eq!(
        closing(&Kept::Written {
            reuse: Some(model("live-append:4")),
            rate: None,
            budget,
            state: Path::new("state")
        }),
        "saved as this engine's facts, source probed: the reuse rule live-append:4; source declared: the thinking budget declared for each request, in state"
    );
    assert_eq!(
        closing_of(
            &Kept::NotAsked {
                reuse: None,
                rate: None,
                budget,
            },
            false,
            "reasoning_budget_tokens",
        ),
        "nothing saved: add --save to keep that a budget probe via reasoning_budget_tokens got 2xx (unconfirmed) as this engine's facts"
    );
}

/// `text`'s words with single spaces: lines wrapped at the width, as one.
fn joined(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn text_of(engine: &EngineId, found: &Findings) -> String {
    text(&seen(engine, None, found), &Kept::Nothing)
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
            rate: both.1,
            budget: None
        }),
        "nothing saved: add --save to keep the reuse rule live-append:4 and the prompt rate 909 tokens a second as this engine's facts"
    );
    assert_eq!(
        closing(&Kept::NotAsked {
            reuse: None,
            rate: both.1,
            budget: None
        }),
        "nothing saved: add --save to keep the prompt rate 909 tokens a second as this engine's facts"
    );
    assert_eq!(
        closing(&Kept::Written {
            reuse: both.0,
            rate: None,
            budget: None,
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
        budget: None,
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

#[test]
fn a_cut_answer_is_not_called_a_failure_and_the_lines_claim_no_trouble_with_tools() {
    // RE-PIN(2026-12-13, issue #23): the tool question now allows 2048 tokens (was 512) and reports a cut answer as
    // "cut at the length limit (...), retry with ...".
    let mut found = passing();
    found.tools = Check::NotChecked(Skipped::CutByLimit {
        allowed: tokens(2048),
    });
    let engine = id();
    let shown = text(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        flat(&shown).contains(
            "– tools not checked: cut at the length limit (2048 tokens), retry with thinking capped or off on the server, or run `tongs doctor` again"
        ),
        "not a ✗ row, and the reason names the length limit and how to retry: {shown}"
    );
    let lines = will(&seen(&engine, None, &found), &NOT_ASKED);
    let first = lines.first().expect("a line about tools comes first");
    assert!(
        first.starts_with(
            "not know whether the model calls tools: its answer was cut at the length limit (2048 tokens)"
        ),
        "{first}"
    );
    for word in [
        "unknown_tool",
        "bad_arguments",
        "does not fit",
        "write a call as text",
    ] {
        assert!(
            !lines.iter().any(|line| line.contains(word)),
            "no line speaks of a call that was not judged ({word}): {lines:?}"
        );
    }
    let object = parsed(&json(&seen(&engine, None, &found), &Kept::Nothing));
    assert_eq!(object["checks"]["tools"]["status"], "not_checked");
    assert_eq!(object["checks"]["tools"]["why"], "cut_by_limit");
    assert_eq!(object["can_run_tools"], false);
    // The reuse check after answers the limit cut: its row shows the counts, its line says why no rule was read, and it
    // still offers `--reuse`.
    let mut found = passing();
    found.reuse = Check::NotChecked(Skipped::CutNoRule {
        allowed: tokens(32),
        repeat: counts(256, 252),
        extended: counts(289, 100),
    });
    let shown = flat(&text(&seen(&engine, None, &found), &NOT_ASKED));
    assert!(
        shown.contains("– reuse not checked: the answers were cut at 32 tokens, before any text, and the counts fit no rule (the repeat reused 252 of 256 tokens and the extension 100 of 289 tokens)"),
        "{shown}"
    );
    assert_eq!(
        parsed(&json(&seen(&engine, None, &found), &Kept::Nothing))["checks"]["reuse"]["why"],
        "cut_by_limit"
    );
    let lines = will(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        lines.iter().any(|line| line
            .contains("the plain questions' answers were cut at 32 tokens before any text")
            && line.contains("pass --reuse SPEC")),
        "{lines:?}"
    );
    // A plain answer the model ended with nothing: a session asks again and sends none back, so no extension was asked and
    // the reuse check says that, with the repeat's own counts still on the cached row.
    let mut found = passing();
    found.reuse = Check::NotChecked(Skipped::HeldNothing);
    let shown = flat(&text(&seen(&engine, None, &found), &NOT_ASKED));
    assert!(
        shown.contains("– reuse not checked: the plain question's answer held nothing (the model ended its turn with no text and no call), which a session asks again instead of sending back, so there was no answer for an extension to carry"),
        "{shown}"
    );
    assert_eq!(
        parsed(&json(&seen(&engine, None, &found), &Kept::Nothing))["checks"]["reuse"]["why"],
        "held_nothing"
    );
    let lines = will(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("answered with nothing")
                && line.contains("run doctor again")
                && line.contains("pass --reuse SPEC")),
        "{lines:?}"
    );
    assert_eq!(
        exit(&found),
        Exit::Ok,
        "the tool check passed, so the exit says so: a reuse rule left unread is no failure"
    );
}

/// The report's text with its line breaks and the indents after them read as single spaces.
fn flat(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[test]
fn a_rule_read_after_answers_the_limit_cut_says_so_and_the_object_keeps_the_limit() {
    let mut found = passing();
    let Check::Passed(mut seen_reuse) = found.reuse.clone() else {
        panic!("the fixture passes");
    };
    seen_reuse.cut = Some(tokens(32));
    found.reuse = Check::Passed(seen_reuse);
    let engine = id();
    let shown = flat(&text(&seen(&engine, None, &found), &NOT_ASKED));
    assert!(
        shown.contains("✓ reuse live-append:4 · the repeat kept 252 of 256, the extension 271 of 289 · the answers were cut at 32 tokens, before any text"),
        "{shown}"
    );
    let object = parsed(&json(&seen(&engine, None, &found), &Kept::Nothing));
    assert_eq!(object["checks"]["reuse"]["seen"]["answers_cut_at"], 32);
    let plain = parsed(&json(&seen(&engine, None, &passing()), &Kept::Nothing));
    assert!(plain["checks"]["reuse"]["seen"]["answers_cut_at"].is_null());
}

#[test]
fn a_prompt_rate_that_left_out_a_start_up_read_says_so_and_the_object_keeps_it() {
    let mut found = passing();
    found.speed = Check::Passed(SpeedSeen {
        rate: tokens(2613),
        computed: tokens(209),
        startup: Some(tokens(78)),
    });
    let engine = id();
    let shown = text(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        shown.contains("✓ speed   2613 tokens a second, reading 209 tokens of prompt (the first request\n          read 78 a second"),
        "the row names the read it left out: {shown}"
    );
    for line in shown.lines() {
        assert!(line.chars().count() <= WIDTH, "{line}");
    }
    let object = parsed(&json(&seen(&engine, None, &found), &Kept::Nothing));
    assert_eq!(object["checks"]["speed"]["seen"]["tokens_a_second"], 2613);
    assert_eq!(
        object["checks"]["speed"]["seen"]["first_request_rate_left_out"],
        78
    );
    let plain = parsed(&json(&seen(&engine, None, &passing()), &Kept::Nothing));
    assert!(
        plain["checks"]["speed"]["seen"]["first_request_rate_left_out"].is_null(),
        "a rate that left nothing out says null: {plain}"
    );
}

#[test]
fn the_header_breaks_between_its_parts_never_inside_one_and_does_not_say_the_name_twice() {
    // bloomery-serve names itself in its build: the software and the build are one part.
    let declared = Declaration {
        software: Some("bloomery".to_owned()),
        build: Some("bloomery-serve 0.4.6 (abc85f3b6ee7)".to_owned()),
        window: Some(tokens(262_144)),
        slots: Some(4),
        ..Declaration::default()
    };
    let found = passing();
    let mut engine = id();
    engine.served_model = ModelName::new("qwen4");
    let shown = text(&seen(&engine, Some(&declared), &found), &NOT_ASKED);
    let first = shown.lines().next().expect("a header");
    assert_eq!(
        first,
        "bloomery-serve 0.4.6 (abc85f3b6ee7) · model qwen4 · 4 slots · window 262144"
    );
    assert!(first.chars().count() <= WIDTH, "{first}");
    // The build does not begin with the software's name here, so the line is the 84 columns the first run showed: the
    // window and its number move to the next line together.
    let spelled = Declaration {
        software: Some("Bloomery".to_owned()),
        ..declared.clone()
    };
    let shown = text(&seen(&engine, Some(&spelled), &found), &NOT_ASKED);
    let lines: Vec<&str> = shown.lines().take(2).collect();
    assert_eq!(
        lines,
        [
            "Bloomery bloomery-serve 0.4.6 (abc85f3b6ee7) · model qwen4 · 4 slots",
            "  window 262144"
        ],
        "{shown}"
    );
    // A model name that fills the line moves the window to the next line, whole, and keeps every line inside the width.
    engine.served_model =
        ModelName::new("Qwen4-35B-A3B-UD-Q4_K_XL-00001-of-00002.gguf-with-a-long-name");
    let shown = text(&seen(&engine, Some(&declared), &found), &NOT_ASKED);
    let header: Vec<&str> = shown.lines().take_while(|line| !line.is_empty()).collect();
    for line in &header {
        assert!(line.chars().count() <= WIDTH, "{line}");
    }
    assert!(
        header
            .iter()
            .any(|line| line.trim_start() == "window 262144" || line.ends_with(" · window 262144")),
        "the window and its number are one piece: {header:?}"
    );
    assert!(
        !header.iter().any(|line| line.ends_with(" window")),
        "no line ends between `window` and its number: {header:?}"
    );
}

// 2026-12-13 (#22): a 2xx to the budget probe does not confirm the server read the field; the row is open (`–`), not a
// pass (`✓`), names the field and budget asked for, and says plainly the answer gave no sign it was read.
#[test]
fn an_unconfirmed_2xx_budget_probe_is_marked_open_and_names_the_field_without_claiming_it_applied()
{
    let engine = id();
    let found = passing();
    let mut asked = seen(&engine, None, &found);
    asked.budget = Some(BudgetAsked::Taken);
    let shown = flat(&text(&asked, &NOT_ASKED));
    assert!(
        shown.contains("– budget unconfirmed: asked for a budget of 4096 via reasoning_budget")
            && shown.contains("gives no sign it was read")
            && !shown.contains("✓ budget"),
        "{shown}"
    );
    let object = parsed(&json(&asked, &NOT_ASKED));
    assert_eq!(object["budget_ask"]["status"], "unconfirmed");
    assert_eq!(object["budget_ask"]["field"], "reasoning_budget");
}

// 2026-12-13 (issue #27): when a small declared window clamped the tool question's max_tokens, the tools row says so
// and the JSON carries the clamped ceiling.
#[test]
fn a_clamped_tool_answer_ceiling_is_named_in_the_tools_row_and_json() {
    let mut found = passing();
    found.tools = Check::Passed(ToolsSeen {
        calls: 1,
        parallel: Parallel::NotAsked,
        clamped: Some(tokens(1648)),
    });
    let engine = id();
    let declared = Declaration {
        window: Some(tokens(2048)),
        ..Declaration::default()
    };
    let shown = text(&seen(&engine, Some(&declared), &found), &NOT_ASKED);
    for line in shown.lines() {
        assert!(line.chars().count() <= WIDTH, "fits width: {line}");
    }
    assert!(
        flat(&shown).contains("answer capped at 1648 tokens for the declared window"),
        "the tools row names the clamped cap: {shown}"
    );
    let object = parsed(&json(
        &seen(&engine, Some(&declared), &found),
        &Kept::Nothing,
    ));
    assert_eq!(
        object["checks"]["tools"]["seen"]["answer_limit_clamped"], 1648,
        "JSON report includes the clamped answer ceiling for a small declared window"
    );

    let unclamped = parsed(&json(&seen(&engine, None, &passing()), &Kept::Nothing));
    assert!(
        unclamped["checks"]["tools"]["seen"]["answer_limit_clamped"].is_null(),
        "JSON report omits answer_limit_clamped when no clamp was applied"
    );
}

// 2026-12-13: the engine's entry may name its window (`context`), and a session uses that one. The report says so, and never
// asks for what the entry already holds, whether the server declares none or another.
#[test]
fn a_window_the_entry_names_is_said_to_be_the_one_used_where_the_server_declares_none() {
    let engine = id();
    let found = passing();
    let mut asked = seen(&engine, None, &found);
    asked.configured_window = Some(tokens(1_000_000));
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown).contains(
            "- use the configured window of 1000000 from the engine's entry for the context meter and compaction"
        ),
        "the entry's window is the one a session uses, so it is the one said: {shown}"
    );
    assert!(
        !shown.contains("write `context`") && !shown.contains("name no window"),
        "the entry already names one, so nobody is asked to write it: {shown}"
    );
    let object = parsed(&json(&asked, &NOT_ASKED));
    assert!(
        object["will"]
            .to_string()
            .contains("use the configured window of 1000000"),
        "the object carries the same line: {object}"
    );
}

#[test]
fn a_window_the_entry_names_overrides_the_one_the_server_declares_and_both_are_named() {
    let engine = id();
    let found = passing();
    let declared = Declaration {
        window: Some(tokens(16_384)),
        slots: Some(4),
        ..Declaration::default()
    };
    let mut asked = seen(&engine, Some(&declared), &found);
    asked.configured_window = Some(tokens(1_000_000));
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown).contains(
            "- use the configured window of 1000000 from the engine's entry for the context meter and compaction (overriding 16384 declared by the server)"
        ),
        "the entry's window is the one used, and the server's is named as overridden: {shown}"
    );
    assert!(
        !shown.contains("unless `context` in the engine's entry names another"),
        "no other window is offered where the entry already names one: {shown}"
    );
    assert!(
        flat(&shown).contains("with 4 slots, 16384 is one slot's window or the whole server's"),
        "what the server's number may mean is still said of its slots: {shown}"
    );
    for line in shown.lines() {
        assert!(
            line.chars().count() <= WIDTH,
            "a line of {} columns, over the {WIDTH} the report fits in: {line}",
            line.chars().count()
        );
    }
    // The same number in both places is no difference: the server's window is said as it was, with no override.
    let same = Declaration {
        window: Some(tokens(1_000_000)),
        ..declared.clone()
    };
    let mut asked = seen(&engine, Some(&same), &found);
    asked.configured_window = Some(tokens(1_000_000));
    let shown = flat(&text(&asked, &NOT_ASKED));
    assert!(
        shown.contains(
            "- use the window of 1000000 the server declares for the context meter and compaction, unless `context` in the engine's entry names another"
        ),
        "the same number twice is the server's window, said as it was: {shown}"
    );
    assert!(
        !shown.contains("overriding") && !shown.contains("configured window"),
        "nothing is said to be overridden where the two agree: {shown}"
    );
}

// 2026-12-13: a hosted API's cache holds nothing of a prompt under a thousand-odd tokens, and a probe's prompts are a few
// hundred: a repeat that reused nothing of one is said with that, after the sentence that was always there, and every line
// still fits the width.
#[test]
fn a_repeat_that_reused_nothing_of_a_short_prompt_is_said_with_what_a_hosted_cache_needs() {
    let engine = id();
    let mut found = passing();
    found.reuse = Check::Failed(Failure::NoReuse {
        prompt: tokens(256),
    });
    // RE-PIN(2026-12-14): the note ends with the next step, `tongs doctor --hosted-cache`, whose longer pairs measure the
    // rule the short questions cannot reach.
    let expected = "judge no request against a floor, so verdicts stay no_floor; pass --reuse SPEC if the server's documentation names a rule (hosted APIs often require at least 1024 prompt tokens before caching engages; run `tongs doctor --hosted-cache` to measure the rule from longer prompts)";
    let lines = will(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        lines.iter().any(|line| line.as_str() == expected),
        "the sentence stands whole, with the hosted minimum said after it: {lines:?}"
    );
    let shown = text(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        flat(&shown).contains(format!("- {expected}").as_str()),
        "printed as one bullet, however it wraps: {shown}"
    );
    for line in shown.lines() {
        assert!(
            line.chars().count() <= WIDTH,
            "a line of {} columns, over the {WIDTH} the report fits in: {line}",
            line.chars().count()
        );
    }
    // A prompt of the size a session's are says nothing of a minimum: the sentence stands alone.
    found.reuse = Check::Failed(Failure::NoReuse {
        prompt: tokens(1024),
    });
    let lines = will(&seen(&engine, None, &found), &NOT_ASKED);
    assert!(
        lines
            .iter()
            .any(|line| line.as_str() == format!("{NO_FLOOR}; {PASS_REUSE_SPEC}"))
            && lines.iter().all(|line| !line.contains("hosted APIs")),
        "at the minimum itself the hint is not said: {lines:?}"
    );
}

/// Every line of `text` fits the width.
fn fits(text: &str) {
    for line in text.lines() {
        assert!(
            line.chars().count() <= WIDTH,
            "a line of {} columns, over the {WIDTH} the report fits in: {line}",
            line.chars().count()
        );
    }
}

// 2026-12-14: `--hosted-cache` measured `granular:1024:128` over the plain questions' `no_reuse`: the row passes with the
// rule and the probe's evidence, every line fits the width, `tongs will:` judges each request against that rule's floor
// (as any measured rule, never no_floor), the object carries the rule, and the closing line names the fact --save keeps.
#[test]
fn a_measured_hosted_cache_rule_passes_the_reuse_row_names_its_floor_and_is_the_fact_kept() {
    let engine = id();
    let mut found = passing();
    found.reuse = Check::Failed(Failure::NoReuse {
        prompt: tokens(256),
    });
    let granular = GranularResult::Measured(GranularSeen {
        model: model("granular:1024:128"),
        samples: vec![
            sample(2_210, 2_176),
            sample(2_385, 2_304),
            sample(1_088, 1_024),
            sample(960, 0),
        ],
        requests: 8,
    });
    let mut asked = seen(&engine, None, &found);
    asked.hosted_cache = Some(&granular);
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown)
            .contains("✓ reuse granular:1024:128 (hosted granular probe: 4 samples, 8 requests)"),
        "the row passes with the rule and what proved it: {shown}"
    );
    assert!(
        !shown.contains("no_reuse") && !shown.contains("✗ reuse"),
        "the plain questions' failure is not the row any more: {shown}"
    );
    fits(&shown);
    let lines = will(&asked, &NOT_ASKED);
    assert_eq!(
        lines
            .iter()
            .find(|line| line.contains("granular:1024:128"))
            .map(String::as_str),
        Some(
            "with --save, price a session and its tree by granular:1024:128, and judge each request against its granular:1024:128 floor"
        ),
        "the line is that of any measured rule, with the floor named, and waits for --save: {lines:?}"
    );
    assert!(
        !lines.iter().any(|line| line.contains("no_floor")),
        "a measured rule is a floor: no line says verdicts stay no_floor: {lines:?}"
    );
    let kept = Kept::Written {
        reuse: Some(model("granular:1024:128")),
        rate: None,
        budget: None,
        state: Path::new("state"),
    };
    let lines = will(&asked, &kept);
    assert!(
        lines.iter().any(|line| line.as_str()
            == "price a session and its tree by granular:1024:128, and judge each request against its granular:1024:128 floor"),
        "once kept, the line waits for nothing: {lines:?}"
    );
    assert_eq!(
        closing(&kept),
        "saved as this engine's facts, source probed: the reuse rule granular:1024:128, in state",
        "the closing line names the fact the probe measured"
    );
    let object = parsed(&json(&asked, &kept));
    assert_eq!(
        object["checks"]["reuse"],
        serde_json::json!({
            "status": "passed",
            "probe": "hosted_granular",
            "model": "granular:1024:128",
            "samples": 4,
            "requests": 8,
        }),
        "the object's reuse check is the probe's: {object}"
    );
    assert_eq!(
        object["kept"]["reuse"], "granular:1024:128",
        "the JSON kept reuse field records the measured granular rule: {object}"
    );
    assert_eq!(
        object["requests"], 4,
        "the plain questions' count is the findings'"
    );
    assert_eq!(
        exit(&found),
        Exit::Ok,
        "the tools passed, so the exit is 0 though the plain reuse row failed"
    );
}

// 2026-12-14: the hosted granular probe found even its long prompt cached nothing: the row fails with the prompt's length
// and the requests it cost, the line says no floor with that why, and the object names it. Nothing falls back to the plain
// questions' row unsaid.
#[test]
fn a_hosted_probe_that_cached_nothing_even_of_its_long_prompt_fails_the_row_with_its_length() {
    let engine = id();
    let mut found = passing();
    found.reuse = Check::Failed(Failure::NoReuse {
        prompt: tokens(256),
    });
    let granular = GranularResult::NoReuse {
        prompt: tokens(2_200),
        requests: 2,
    };
    let mut asked = seen(&engine, None, &found);
    asked.hosted_cache = Some(&granular);
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown).contains(
            "✗ reuse hosted granular probe: even the hosted-length prompt of 2200 tokens cached 0 tokens on its exact repeat (2 requests), so no rule can be read"
        ),
        "the row fails and says even the hosted length cached nothing: {shown}"
    );
    fits(&shown);
    let lines = will(&asked, &NOT_ASKED);
    assert!(
        lines.iter().any(|line| line.as_str()
            == format!(
                "{NO_FLOOR}: even the hosted granular probe's prompt of 2200 tokens cached 0 tokens on its exact repeat; {PASS_REUSE_SPEC}"
            )),
        "no floor, said with why and the way out: {lines:?}"
    );
    let object = parsed(&json(&asked, &NOT_ASKED));
    assert_eq!(
        object["checks"]["reuse"],
        serde_json::json!({
            "status": "failed",
            "probe": "hosted_granular",
            "name": "no_reuse",
            "prompt": 2_200,
            "requests": 2,
        }),
        "the object names the outcome: {object}"
    );
    assert_eq!(
        object["kept"]["state"], "not_saved",
        "no rule was measured, so there is no reuse fact"
    );
}

// 2026-12-14: a probe that stopped at its bound is open (–, not_checked), one whose counts fit no granular rule fails (✗,
// no_rule_fits), a request that failed is named, and one that saw no counts is not reported: each named, never silent.
#[test]
fn a_hosted_probe_that_stopped_at_its_bound_or_saw_counts_no_granular_rule_fits_is_named() {
    let engine = id();
    let mut found = passing();
    found.reuse = Check::Failed(Failure::NoRule {
        repeat: counts(256, 252),
        extended: counts(289, 271),
    });
    let samples = vec![sample(2_210, 2_176), sample(2_385, 2_380)];
    let bound = GranularResult::Bound {
        samples: samples.clone(),
        requests: 28,
    };
    let mut asked = seen(&engine, None, &found);
    asked.hosted_cache = Some(&bound);
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown).contains(
            "– reuse not measured: the hosted granular probe stopped at its bound after 2 samples and 28 requests, with the minimum and the step not both pinned"
        ),
        "the bound is open, and named: {shown}"
    );
    fits(&shown);
    assert!(
        will(&asked, &NOT_ASKED)
            .iter()
            .any(|line| line.contains("stopped at its bound") && line.contains("no_floor")),
        "no rule was pinned, so the line says no floor with why"
    );
    let object = parsed(&json(&asked, &NOT_ASKED));
    assert_eq!(
        object["checks"]["reuse"],
        serde_json::json!({
            "status": "not_checked",
            "probe": "hosted_granular",
            "why": "bound",
            "samples": 2,
            "requests": 28,
        }),
        "the bound outcome is encoded as not_checked/bound with sample and request counts: {object}"
    );

    let no_rule = GranularResult::NoRule {
        samples,
        requests: 4,
    };
    let mut asked = seen(&engine, None, &found);
    asked.hosted_cache = Some(&no_rule);
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown).contains(
            "✗ reuse hosted granular probe: the counts of 2 samples fit no granular rule (4 requests): a live-append slot, a whole-sequence cache, or a count above its prompt"
        ),
        "counts that fit no granular rule are failed by name: {shown}"
    );
    fits(&shown);
    let object = parsed(&json(&asked, &NOT_ASKED));
    assert_eq!(
        object["checks"]["reuse"]["name"], "no_rule_fits",
        "counts fitting no granular rule are named no_rule_fits in JSON: {object}"
    );
    assert_eq!(
        exit(&found),
        Exit::Ok,
        "the tools passed; a rule left unread is no failure of the engine"
    );

    let failed = GranularResult::RequestFailed {
        error: Box::new(refused(503)),
        requests: 6,
    };
    let mut asked = seen(&engine, None, &found);
    asked.hosted_cache = Some(&failed);
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown).contains("✗ reuse hosted granular probe, after 6 requests: http_503:"),
        "a request that failed is named as the probe's, with the status: {shown}"
    );
    fits(&shown);

    let unreported = GranularResult::CountsNotReported { requests: 4 };
    let mut asked = seen(&engine, None, &found);
    asked.hosted_cache = Some(&unreported);
    let shown = text(&asked, &NOT_ASKED);
    assert!(
        flat(&shown).contains(
            "– reuse not reported: the server reports no cached tokens on the hosted granular probe's repeats (4 requests), so its granularity could not be measured"
        ),
        "no counts is not reported, never a failed cache: {shown}"
    );
    fits(&shown);
    assert_eq!(
        parsed(&json(&asked, &NOT_ASKED))["checks"]["reuse"]["why"],
        "counts_not_reported",
        "missing cached counts on hosted probe repeats report counts_not_reported in JSON"
    );
}
