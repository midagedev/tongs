//! The judgments on counts and answers, without a server: each closed case of each check.

use super::cases::Cases;
use super::judge;
use super::{Check, CountSource, Failure, Parallel, PromptCounts, RATE_FLOOR};
use crate::engine::ModelName;
use crate::engine::openai::{
    Answer, Call, Completion, Report, Reused, Timed, TimingsReport, Tokens as Wire,
};
use crate::units::Tokens;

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
    let Check::Passed(seen) = judge::tools(&answer("", vec![good.clone()]), false) else {
        panic!("one good call");
    };
    assert_eq!((seen.calls, seen.parallel), (1, Parallel::NotAsked));
    let Check::Passed(seen) = judge::tools(&answer("", vec![good.clone(), good.clone()]), true)
    else {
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
                judge::tools(&answer("", calls), false),
                Check::Failed(Failure::BadCall { .. })
            ),
            "{what}"
        );
    }
    assert_eq!(
        judge::tools(
            &answer("I will call get_weather for Paris.", Vec::new()),
            false
        ),
        Check::Failed(Failure::CallAsText)
    );
    assert_eq!(
        judge::tools(&answer("Sunny.", Vec::new()), false),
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
    let cases = Cases::new(ModelName::new("m"), 1);
    let (base, extension) = (cases.base(), cases.extension("A keeper."));
    let derive = |repeat: PromptCounts, extended: PromptCounts| {
        judge::reuse(&base, &extension, counts(250, 0), repeat, extended)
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

#[test]
fn every_request_is_built_and_the_tool_question_carries_its_tool() {
    let cases = Cases::new(ModelName::new("m"), 7);
    assert!(
        cases.tool(false).is_ok() && cases.tool(true).is_ok(),
        "the tool's JSON is an array"
    );
    let base = String::from_utf8(cases.base().body()).expect("a body is UTF-8");
    assert!(
        base.contains("Check 7.") && base.contains(r#""model":"m""#),
        "{base}"
    );
    let extension = String::from_utf8(cases.extension("  ").body()).expect("UTF-8");
    assert!(
        extension.contains(r#""content":"Ok.""#),
        "an empty answer is sent back as one word: {extension}"
    );
    let tool = cases.tool(true).expect("built");
    let body = String::from_utf8(tool.body()).expect("UTF-8");
    assert!(
        body.contains(r#""tools":[{"type":"function","function":{"name":"get_weather""#),
        "{body}"
    );
    assert!(body.contains("Paris and in Rome"), "{body}");
}
