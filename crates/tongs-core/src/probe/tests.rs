//! The judgments on counts and answers, without a server: each closed case of each check.

use super::cases::{Cases, PLAIN_ANSWER, TOOL_ANSWER, TOOL_PROMPT_RESERVE, ToolBudget};
use super::judge;
use super::{
    Check, CountSource, Failure, Parallel, PromptCounts, RATE_FLOOR, STARTUP_FACTOR, Skipped,
};
use crate::engine::openai::{
    Answer, Call, Completion, Report, Reused, Timed, TimingsReport, Tokens as Wire,
};
use crate::engine::{Answer as Replayed, ModelName};
use crate::units::Tokens;
use crate::wire::{ReasoningRule, WireMessage};

fn wire(count: u64) -> Wire {
    Wire::new(count)
}

fn timings(read: Option<u64>, rate: Option<u64>) -> Report {
    Report {
        timings: Some(TimingsReport {
            prompt_read: read.map(wire),
            cache: Some(wire(0)),
            prompt_rate: rate.map(wire),
        }),
        ..Report::default()
    }
}

#[test]
fn a_rate_counts_only_over_a_prompt_the_server_read_and_only_when_it_gave_one() {
    assert_eq!(
        judge::speed(&Report::default()),
        Check::NotDeclared,
        "no timings at all"
    );
    assert_eq!(
        judge::speed(&timings(Some(300), None)),
        Check::Failed(Failure::NoRate)
    );
    assert_eq!(
        judge::speed(&timings(Some(99), Some(900))),
        Check::Failed(Failure::TooFewTokens {
            computed: Tokens::new(99)
        }),
        "one under the floor is startup, not a rate"
    );
    assert_eq!(
        judge::speed(&timings(None, Some(900))),
        Check::Failed(Failure::TooFewTokens {
            computed: Tokens::new(0)
        }),
        "a rate with no count of what it read is not shown to be over a long prompt"
    );
    let Check::Passed(seen) = judge::speed(&timings(Some(RATE_FLOOR.get()), Some(900))) else {
        panic!("a prompt of exactly the floor counts");
    };
    assert_eq!((seen.rate, seen.computed), (Tokens::new(900), RATE_FLOOR));
}

#[test]
fn a_first_read_far_under_a_later_one_is_the_start_up_and_is_left_out_of_the_rate() {
    let read = |tokens: u64, rate: u64| judge::speed(&timings(Some(tokens), Some(rate)));
    // The server that had just started: 251 tokens at 78 a second, then the tool question's 209 at 2613.
    let Check::Passed(seen) = judge::speed_after(&read(251, 78), &timings(Some(209), Some(2613)))
    else {
        panic!("two reads over the floor");
    };
    assert_eq!(
        (seen.rate, seen.computed, seen.startup),
        (Tokens::new(2613), Tokens::new(209), Some(Tokens::new(78))),
        "the later read is the rate, and the first is kept beside it"
    );
    // Two reads of one warm server are within the factor: the first stays, nothing is left out.
    let warm = read(251, 3018);
    assert_eq!(
        judge::speed_after(&warm, &timings(Some(209), Some(2613))),
        warm,
        "a later read that is slower changes nothing"
    );
    let first = 900;
    assert_eq!(
        judge::speed_after(
            &read(251, first),
            &timings(Some(209), Some(first * STARTUP_FACTOR))
        ),
        read(251, first),
        "exactly the factor is not under it"
    );
    assert!(
        matches!(
            judge::speed_after(
                &read(251, first),
                &timings(Some(209), Some(first * STARTUP_FACTOR + 1))
            ),
            Check::Passed(seen) if seen.startup == Some(Tokens::new(first))
        ),
        "one tick over the factor is a start-up"
    );
    // A later request that is no rate (under the floor, no timings), or a first that is none, leaves the first alone.
    for (what, later) in [
        ("under the floor", timings(Some(99), Some(9000))),
        ("no prompt rate", timings(Some(209), None)),
        ("no timings", Report::default()),
    ] {
        assert_eq!(
            judge::speed_after(&read(251, 78), &later),
            read(251, 78),
            "{what}"
        );
    }
    let none = judge::speed(&Report::default());
    assert_eq!(
        judge::speed_after(&none, &timings(Some(209), Some(2613))),
        none,
        "a first read that was no rate is not made one here"
    );
}

#[test]
fn usage_is_whole_partial_or_absent_and_a_cached_count_alone_is_not_usage() {
    let whole = Report {
        usage_prompt: Some(wire(70)),
        usage_completion: Some(wire(5)),
        ..Report::default()
    };
    assert!(matches!(judge::usage(&whole), Check::Passed(_)));
    let partial = Report {
        usage_prompt: Some(wire(70)),
        ..Report::default()
    };
    assert_eq!(
        judge::usage(&partial),
        Check::Failed(Failure::UsageIncomplete)
    );
    assert_eq!(
        judge::usage(&Report::default()),
        Check::Failed(Failure::NoUsage)
    );
    let cached_only = Report {
        usage_cached: Some(wire(3)),
        ..Report::default()
    };
    assert_eq!(
        judge::usage(&cached_only),
        Check::Failed(Failure::UsageIncomplete)
    );
}

fn done(reused: Reused, report: Report) -> Completion {
    Completion {
        answer: Answer::default(),
        reused,
        completion: None,
        cache_refused: None,
        timed: Timed::default(),
        report,
        model: None,
    }
}

#[test]
fn a_cached_count_names_where_it_was_read_and_none_is_not_declared() {
    let counts = Reused::Reported {
        prompt: wire(70),
        cached: wire(66),
    };
    let from_usage = Report {
        usage_cached: Some(wire(66)),
        ..Report::default()
    };
    let Check::Passed(seen) = judge::cached(&done(counts, from_usage)) else {
        panic!("usage with a cached count");
    };
    assert_eq!(seen.from, CountSource::Usage);
    let Check::Passed(seen) = judge::cached(&done(counts, timings(Some(4), None))) else {
        panic!("timings with cache_n");
    };
    assert_eq!(seen.from, CountSource::Timings);
    assert_eq!(
        judge::cached(&done(Reused::NotReported, Report::default())),
        Check::NotDeclared
    );
}

fn call(name: &str, arguments: &str) -> Call {
    Call {
        id: "c".to_owned(),
        name: name.to_owned(),
        arguments: arguments.to_owned(),
    }
}

fn answer(text: &str, calls: Vec<Call>) -> Answer {
    Answer {
        text: text.to_owned(),
        calls,
        ..Answer::default()
    }
}

#[test]
fn a_call_passes_only_as_the_offered_tool_with_arguments_that_parse_and_hold_a_city() {
    let good = call("get_weather", r#"{"city":"Paris"}"#);
    let Check::Passed(seen) =
        judge::tools(&answer("", vec![good.clone()]), false, ToolBudget::Full)
    else {
        panic!("one good call");
    };
    assert_eq!(
        (seen.calls, seen.parallel, seen.clamped),
        (1, Parallel::NotAsked, None)
    );
    let Check::Passed(seen) = judge::tools(
        &answer("", vec![good.clone(), good.clone()]),
        true,
        ToolBudget::Full,
    ) else {
        panic!("two good calls");
    };
    assert_eq!(seen.parallel, Parallel::Seen { calls: 2 });
    for (what, calls) in [
        ("another tool", vec![call("search", r#"{"city":"Paris"}"#)]),
        (
            "arguments that are not JSON",
            vec![call("get_weather", "{city")],
        ),
        (
            "a city that is not a string",
            vec![call("get_weather", r#"{"city":3}"#)],
        ),
        ("no city", vec![call("get_weather", "{}")]),
        (
            "a good call and a bad one",
            vec![good, call("get_weather", "[]")],
        ),
    ] {
        assert!(
            matches!(
                judge::tools(&answer("", calls), false, ToolBudget::Full),
                Check::Failed(Failure::BadCall { .. })
            ),
            "{what}"
        );
    }
    assert_eq!(
        judge::tools(
            &answer("I will call get_weather for Paris.", Vec::new()),
            false,
            ToolBudget::Full
        ),
        Check::Failed(Failure::CallAsText)
    );
    assert_eq!(
        judge::tools(&answer("Sunny.", Vec::new()), false, ToolBudget::Full),
        Check::Failed(Failure::NoCall)
    );
}

fn counts(prompt: u64, cached: u64) -> PromptCounts {
    PromptCounts {
        prompt: Tokens::new(prompt),
        cached: Tokens::new(cached),
    }
}

#[test]
fn the_reuse_rule_is_the_slack_the_repeat_re_read_and_only_when_the_extension_kept_up() {
    let cases = Cases::new(ModelName::new("m"), 1, ReasoningRule::Send);
    let (base, extension) = (cases.base(), cases.extension(&replayed("A keeper.", "")));
    let derive = |repeat: PromptCounts, extended: PromptCounts| {
        judge::reuse(&base, &extension, counts(250, 0), repeat, extended, None)
    };
    // The repeat re-read 4 of 250; the extension of 270 kept the whole 250-token base: live-append:4 holds.
    let Check::Passed(seen) = derive(counts(250, 246), counts(270, 250)) else {
        panic!("a repeat that re-reads 4 and an extension that keeps the base");
    };
    assert_eq!(seen.model.to_string(), "live-append:4");
    // An extension that kept only half of the base fits no rule a three-request run can show.
    assert!(matches!(
        derive(counts(250, 246), counts(270, 125)),
        Check::Failed(Failure::NoRule { .. })
    ));
    // An exact repeat that re-read nothing is not live-append (its slack is at least one).
    assert!(matches!(
        derive(counts(250, 250), counts(270, 250)),
        Check::Failed(Failure::NoRule { .. })
    ));
    assert_eq!(
        derive(counts(250, 0), counts(270, 0)),
        Check::Failed(Failure::NoReuse {
            prompt: Tokens::new(250)
        })
    );
    assert_eq!(
        derive(counts(250, 260), counts(270, 250)),
        Check::Failed(Failure::CachedAbovePrompt)
    );
}

/// The answer a session's journal would hold for these words.
fn replayed(text: &str, reasoning: &str) -> Replayed {
    Replayed {
        text: text.to_owned(),
        reasoning: reasoning.to_owned(),
        ..Replayed::default()
    }
}

#[test]
fn counts_after_answers_the_limit_cut_show_a_rule_with_the_cut_said_and_are_never_a_failure_without_one()
 {
    let cases = Cases::new(ModelName::new("m"), 1, ReasoningRule::Send);
    let (base, extension) = (
        cases.base(),
        cases.extension(&replayed("", "Thinking about")),
    );
    let cut = Some(PLAIN_ANSWER);
    let derive = |repeat: PromptCounts, extended: PromptCounts, cut: Option<Tokens>| {
        judge::reuse(&base, &extension, counts(250, 0), repeat, extended, cut)
    };
    // The extension kept the whole base and the reasoning the server held: the rule shows, and the row can say what the
    // answers were.
    let Check::Passed(seen) = derive(counts(250, 246), counts(270, 270), cut) else {
        panic!("a repeat that re-reads 4 and an extension that kept it all");
    };
    assert_eq!(
        (seen.model.to_string(), seen.cut),
        ("live-append:4".to_owned(), cut)
    );
    // Counts that fit no rule: not the server's failure when the answers were reasoning alone, and the numbers stay.
    assert_eq!(
        derive(counts(250, 246), counts(270, 125), cut),
        Check::NotChecked(Skipped::CutNoRule {
            allowed: PLAIN_ANSWER,
            repeat: counts(250, 246),
            extended: counts(270, 125),
        })
    );
    assert!(
        matches!(
            derive(counts(250, 246), counts(270, 125), None),
            Check::Failed(Failure::NoRule { .. })
        ),
        "the same counts after answers that had text are a failure"
    );
    // What the cut cannot explain stays a failure: it never touches the repeat.
    assert_eq!(
        derive(counts(250, 0), counts(270, 0), cut),
        Check::Failed(Failure::NoReuse {
            prompt: Tokens::new(250)
        })
    );
    assert!(matches!(
        derive(counts(250, 250), counts(270, 250), cut),
        Check::Failed(Failure::NoRule { .. })
    ));
}

#[test]
fn every_request_is_built_and_the_tool_question_carries_its_tool() {
    let cases = Cases::new(ModelName::new("m"), 7, ReasoningRule::Send);
    assert!(
        cases.tool(false, ToolBudget::Full).is_ok() && cases.tool(true, ToolBudget::Full).is_ok(),
        "the tool's JSON is an array"
    );
    let base = String::from_utf8(cases.base().body()).expect("a body is UTF-8");
    assert!(
        base.contains("Check 7.") && base.contains(r#""model":"m""#),
        "{base}"
    );
    assert!(
        base.contains(&format!(r#""max_tokens":{}"#, PLAIN_ANSWER.get())),
        "the plain question's limit is the one the judgment names: {base}"
    );
    let tool = cases.tool(true, ToolBudget::Full).expect("built");
    let body = String::from_utf8(tool.body()).expect("UTF-8");
    assert!(
        body.contains(r#""tools":[{"type":"function","function":{"name":"get_weather""#),
        "{body}"
    );
    assert!(body.contains("Paris and in Rome"), "{body}");
    assert!(
        body.contains(&format!(r#""max_tokens":{}"#, TOOL_ANSWER.get())),
        "the tool question's limit is the one the judgment names: {body}"
    );
}

// RE-PIN(2026-12-12): this test pinned `"content":"Ok."` for an answer with no text, a word the probe made up to send in
// place of it. A session sends such an answer back as it is (`WireMessage::assistant` of the journaled answer, under the
// header's reasoning rule: `run/requests.rs` reads the same call), and a server that kept the answer's tokens holds a
// sequence the made-up word does not match, so the three counts read as no rule on a server whose sessions all met.
// FAIL-first: with the word back in `Cases::extension` this test and the doctor tests of a reasoning answer are red.
#[test]
fn the_extension_sends_the_answer_back_as_a_session_would_and_adds_nothing() {
    let reasoning = "The user wants one sentence about the lighthouse.";
    let thought = replayed("", reasoning);
    for (rule, kept) in [(ReasoningRule::Send, true), (ReasoningRule::Drop, false)] {
        let cases = Cases::new(ModelName::new("m"), 7, rule);
        let request = cases.extension(&thought);
        let body = String::from_utf8(request.body()).expect("UTF-8");
        let session = String::from_utf8(WireMessage::assistant(&thought, rule).as_bytes().to_vec())
            .expect("UTF-8");
        assert!(
            body.contains(&session),
            "the message is the bytes a session's request carries under {rule:?}: {session} in {body}"
        );
        assert_eq!(
            body.contains(r#""reasoning_content""#),
            kept,
            "reasoning goes back under send only: {body}"
        );
        assert!(
            body.contains(r#"{"role":"assistant","content":""#) && !body.contains("Ok."),
            "an answer with no text goes back with none: {body}"
        );
        assert_eq!(
            request.messages().len(),
            4,
            "system, question, answer, follow-up"
        );
    }
    let said = replayed("A keeper tends a lighthouse.", "Reading it first.");
    let cases = Cases::new(ModelName::new("m"), 7, ReasoningRule::Send);
    let body = String::from_utf8(cases.extension(&said).body()).expect("UTF-8");
    assert!(
        body.contains(
            r#""content":"A keeper tends a lighthouse.","reasoning_content":"Reading it first.""#
        ),
        "text then reasoning, as the wire writes an assistant message: {body}"
    );
}

fn cut(mut answer: Answer) -> Answer {
    answer.finish = Some("length".to_owned());
    answer
}

#[test]
fn an_answer_the_limit_cut_is_not_judged_and_never_read_as_the_models_failure() {
    let allowed = TOOL_ANSWER;
    let unjudged = Check::NotChecked(Skipped::CutByLimit { allowed });
    let weather = |arguments: &str| call("get_weather", arguments);
    let mut thinking = answer("", Vec::new());
    thinking.reasoning = "The user asks for the weather in Paris, so".to_owned();
    for (what, cut_answer) in [
        ("reasoning and no call", thinking),
        ("no call, no text", answer("", Vec::new())),
        (
            "text that names the tool, cut",
            answer("I will call get_weather for", Vec::new()),
        ),
        (
            "the call named, its arguments not begun",
            answer("", vec![weather("")]),
        ),
        (
            "the arguments cut half way",
            answer("", vec![weather(r#"{"city":"Pa"#)]),
        ),
    ] {
        assert_eq!(
            judge::tools(&cut(cut_answer.clone()), false, ToolBudget::Full),
            unjudged,
            "{what}"
        );
        assert!(
            matches!(
                judge::tools(&cut_answer, false, ToolBudget::Full),
                Check::Failed(Failure::NoCall | Failure::CallAsText | Failure::BadCall { .. })
            ),
            "{what}: the same words from a model that stopped by itself are its failure"
        );
    }
    // What the cut did not touch still counts.
    let whole = weather(r#"{"city":"Paris"}"#);
    assert!(
        matches!(
            judge::tools(&cut(answer("", vec![whole.clone()])), false, ToolBudget::Full),
            Check::Passed(seen) if seen.calls == 1
        ),
        "a whole call under the limit is a call"
    );
    assert_eq!(
        judge::tools(
            &cut(answer("", vec![whole.clone()])),
            true,
            ToolBudget::Full
        ),
        unjudged,
        "two were asked for and one came before the cut: whether a second would have is not known"
    );
    assert!(
        matches!(
            judge::tools(
                &cut(answer("", vec![whole.clone(), whole])),
                true,
                ToolBudget::Full
            ),
            Check::Passed(seen) if seen.parallel == Parallel::Seen { calls: 2 }
        ),
        "two whole calls are two"
    );
    assert!(
        matches!(
            judge::tools(
                &cut(answer("", vec![weather("[]"), weather("")])),
                true,
                ToolBudget::Full
            ),
            Check::Failed(Failure::BadCall { .. })
        ),
        "a call that is bad before the last is the model's, cut or not"
    );
    let Check::NotChecked(skipped) = unjudged else {
        panic!("built as not checked");
    };
    assert_eq!(skipped.name(), "cut_by_limit");
    assert!(
        skipped.to_string().contains(&allowed.to_string()),
        "the reason says how many tokens were allowed: {skipped}"
    );
}

#[test]
fn a_plain_answer_counts_as_cut_before_text_only_when_the_limit_ended_it_with_none() {
    let mut reasoning_only = answer("", Vec::new());
    reasoning_only.reasoning = "Thinking about the lighthouse".to_owned();
    assert!(judge::cut_before_text(&cut(reasoning_only.clone())));
    assert!(judge::cut_before_text(&cut(answer("  \n", Vec::new()))));
    assert!(
        !judge::cut_before_text(&cut(answer("A keeper tends a", Vec::new()))),
        "a sentence cut short is still an answer a session sends back as it is"
    );
    assert!(
        !judge::cut_before_text(&reasoning_only),
        "an answer with no finish reason was not cut: a session sends it back as it is"
    );
}

/// The answer the repeat was given, as the engine's answer a session would journal.
fn finished(text: &str, reasoning: &str, calls: Vec<Call>, finish: Option<&str>) -> Replayed {
    let mut said = answer(text, calls);
    said.reasoning = reasoning.to_owned();
    said.finish = finish.map(str::to_owned);
    super::convert::answer(said)
}

#[test]
fn only_an_answer_the_model_ended_with_nothing_is_one_a_session_keeps_off_its_path() {
    let whole = call("get_weather", r#"{"city":"Paris"}"#);
    // (what it is, the answer, whether a session keeps it off its path and the probe sends no extension)
    let cases = [
        (
            "stop, no text, no call",
            finished("", "", vec![], Some("stop")),
            true,
        ),
        (
            "stop, blank text",
            finished(" \n", "", vec![], Some("stop")),
            true,
        ),
        (
            "stop, reasoning only: reasoning is no answer",
            finished("", "Reading it first.", vec![], Some("stop")),
            true,
        ),
        (
            "cut by the limit, reasoning only: a session replays it",
            finished("", "Reading it", vec![], Some("length")),
            false,
        ),
        (
            "no finish reason, no text: a session replays it",
            finished("", "", vec![], None),
            false,
        ),
        (
            "stop with text",
            finished("A keeper tends a lighthouse.", "", vec![], Some("stop")),
            false,
        ),
        (
            "a call, whatever its finish",
            finished("", "", vec![whole], Some("stop")),
            false,
        ),
    ];
    for (what, replay, held) in cases {
        assert_eq!(replay.held_nothing(), held, "{what}");
    }
}

#[test]
fn a_skipped_extension_names_itself_and_says_why() {
    let skipped = Skipped::HeldNothing;
    assert_eq!(skipped.name(), "held_nothing");
    let said = skipped.to_string();
    assert!(
        said.contains("held nothing") && said.contains("asks again"),
        "the reason says what the model did and what a session does instead: {said}"
    );
}

// 2026-12-13 (issue #23): a server that holds the whole sequence (prompt + answer) re-reads the exact repeat because
// the repeat lacks the answer, then reuses the whole held sequence on the extension. That is `whole`, not `no_reuse`.
#[test]
fn an_extension_that_reuses_the_held_sequence_shows_whole_even_when_the_repeat_re_read_all() {
    let cases = Cases::new(ModelName::new("m"), 1, ReasoningRule::Send);
    let (base, extension) = (cases.base(), cases.extension(&replayed("A keeper.", "")));
    let Check::Passed(seen) = judge::reuse(
        &base,
        &extension,
        counts(239, 0),
        counts(239, 0),
        counts(285, 270),
        None,
    ) else {
        panic!("a repeat of 0 cached and an extension keeping 270 of 285 fits whole");
    };
    assert_eq!(
        seen.model.to_string(),
        "whole",
        "the rule read from a repeat of 0 and an extension that kept the prior prompt is whole"
    );
    // Partial reuse on the extension (below whole's floor) is no_rule_fits, never no_reuse.
    assert!(
        matches!(
            judge::reuse(
                &base,
                &extension,
                counts(239, 0),
                counts(239, 0),
                counts(285, 128),
                None,
            ),
            Check::Failed(Failure::NoRule { .. })
        ),
        "non-zero extension reuse below whole's floor is no_rule_fits, not no_reuse"
    );
    assert!(
        matches!(
            judge::reuse(
                &base,
                &extension,
                counts(239, 0),
                counts(239, 0),
                counts(285, 128),
                Some(PLAIN_ANSWER),
            ),
            Check::NotChecked(Skipped::CutNoRule { .. })
        ),
        "the same after cut answers is cut_by_limit, not no_reuse"
    );
}

// 2026-12-13 (issue #23): the tool question leaves room for thinking models (2048 tokens) and a cut answer names the
// length limit and what to retry with, never blaming the server for failing tool calls.
#[test]
fn the_tool_question_leaves_room_to_reason_and_a_cut_answer_says_how_to_retry() {
    assert!(
        TOOL_ANSWER >= Tokens::new(2048),
        "the tool question allows at least 2048 tokens for thinking models, not {TOOL_ANSWER}"
    );
    let skipped = Skipped::CutByLimit {
        allowed: TOOL_ANSWER,
    };
    let said = skipped.to_string();
    assert!(
        said.contains("cut at the length limit") && said.contains("retry with "),
        "a cut answer names the length limit and what to retry with: {said}"
    );
}

// 2026-12-13 (issue #27): a small declared window clamps the tool question's max_tokens below TOOL_ANSWER so a strict
// server does not reject the probe with HTTP 400; a 4k or larger window (or no declared window) leaves TOOL_ANSWER intact.
#[test]
fn a_small_declared_window_clamps_the_tool_answer_ceiling_and_records_the_limit() {
    assert_eq!(
        ToolBudget::for_window(None),
        ToolBudget::Full,
        "an undeclared window leaves the default tool answer ceiling unchanged"
    );
    assert_eq!(
        ToolBudget::for_window(Some(Tokens::new(4096))),
        ToolBudget::Full,
        "a 4096-token window fits TOOL_ANSWER plus prompt reserve without clamping"
    );
    let exact_fit = Tokens::new(TOOL_ANSWER.get() + TOOL_PROMPT_RESERVE.get());
    assert_eq!(
        ToolBudget::for_window(Some(exact_fit)),
        ToolBudget::Full,
        "a window equal to TOOL_ANSWER + TOOL_PROMPT_RESERVE needs no clamp"
    );

    let clamped_2k = ToolBudget::for_window(Some(Tokens::new(2048)));
    let expected_2k = Tokens::new(2048 - TOOL_PROMPT_RESERVE.get());
    assert_eq!(
        clamped_2k,
        ToolBudget::Clamped(expected_2k),
        "a 2048-token window clamps max_tokens to leave room for the prompt"
    );
    assert_eq!(
        clamped_2k.allowed(),
        expected_2k,
        "allowed() reports the clamped token ceiling"
    );
    assert_eq!(
        clamped_2k.clamped(),
        Some(expected_2k),
        "clamped() records the clamped ceiling for reporting"
    );

    // A window at or below the prompt reserve still asks for at least 1 answer token, never 0.
    for tiny in [0, 128, TOOL_PROMPT_RESERVE.get()] {
        assert_eq!(
            ToolBudget::for_window(Some(Tokens::new(tiny))),
            ToolBudget::Clamped(Tokens::new(1)),
            "tiny window {tiny} floors at 1 token"
        );
    }

    let cases = Cases::new(ModelName::new("m"), 7, ReasoningRule::Send);
    let body =
        String::from_utf8(cases.tool(false, clamped_2k).expect("built").body()).expect("UTF-8");
    assert!(
        body.contains(&format!(r#""max_tokens":{}"#, expected_2k.get())),
        "the clamped ceiling goes on the wire: {body}"
    );

    let good = call("get_weather", r#"{"city":"Paris"}"#);
    let Check::Passed(seen) = judge::tools(&answer("", vec![good]), false, clamped_2k) else {
        panic!("good call under clamped budget passes");
    };
    assert_eq!(
        seen.clamped,
        Some(expected_2k),
        "a passing tool probe keeps the clamped ceiling in ToolsSeen"
    );

    assert_eq!(
        judge::tools(&cut(answer("", Vec::new())), false, clamped_2k),
        Check::NotChecked(Skipped::CutByLimit {
            allowed: expected_2k
        }),
        "a cut under a clamped ceiling reports the clamped limit, not 2048"
    );
}
