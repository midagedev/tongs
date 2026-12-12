//! Speed: where each figure comes from, the 250 ms bound, and what totals weigh.

use super::*;

fn pace(tokens: u64, milli: u64) -> Pace {
    Pace {
        tokens: Tokens::new(tokens),
        rate: Rate::try_from(milli).expect("a rate"),
    }
}

fn observed(first_token: Option<u64>, span: Option<u64>, wall: u64) -> Observed {
    Observed {
        first_token: first_token.map(Millis::new),
        span: span.map(Millis::new),
        wall: Millis::new(wall),
    }
}

#[test]
fn the_servers_decode_figure_is_the_servers_and_the_clock_is_not_asked() {
    let told = Told {
        prefill: Some(Prefill(pace(14, 112_746))),
        decode: Some(pace(59, 47_232)),
    };
    let speed = Speed::of(
        told,
        observed(Some(412), Some(5_000), 6_000),
        Some(Tokens::new(59)),
    );
    assert_eq!(
        speed.decode,
        Some(Decode::Server(pace(59, 47_232))),
        "the engine said 47.232 tokens a second, and that is the figure whatever the clock saw"
    );
    assert_eq!(
        speed.prompt,
        Some(Prefill(pace(14, 112_746))),
        "the prompt figure is the server's"
    );
    assert_eq!(
        speed.first_token,
        Some(Millis::new(412)),
        "the wait is the clock's"
    );
    assert_eq!(speed.wall, Millis::new(6_000), "and so is the wall");
}

#[test]
fn a_server_that_gave_no_decode_figure_is_measured_on_the_clock_over_the_completion_tokens() {
    // 100 tokens over a span of 2,000 ms from the first delta to the last: 50 tokens a second.
    let speed = Speed::of(
        Told::default(),
        observed(Some(400), Some(2_000), 2_500),
        Some(Tokens::new(100)),
    );
    assert_eq!(
        speed.decode,
        Some(Decode::Clock(pace(100, 50_000))),
        "100 tokens over 2 s is 50 tokens a second, named as the clock's"
    );
    assert_eq!(
        speed.prompt, None,
        "prompt processing has no clock form: it is absent, not zero"
    );
}

#[test]
fn a_span_under_the_bound_gives_no_clock_rate_and_one_at_the_bound_does() {
    let under = Speed::of(
        Told::default(),
        observed(Some(10), Some(249), 300),
        Some(Tokens::new(100)),
    );
    assert_eq!(
        under.decode, None,
        "249 ms is under the 250 ms bound: a rate over a few milliseconds is noise"
    );
    let at = Speed::of(
        Told::default(),
        observed(Some(10), Some(250), 300),
        Some(Tokens::new(100)),
    );
    assert_eq!(
        at.decode,
        Some(Decode::Clock(pace(100, 400_000))),
        "250 ms is the bound itself: 100 tokens over a quarter of a second"
    );
    let burst = Speed::of(
        Told::default(),
        observed(Some(10), Some(0), 300),
        Some(Tokens::new(100)),
    );
    assert_eq!(
        burst.decode, None,
        "an answer that came in one burst has a span of zero"
    );
}

#[test]
fn a_clock_rate_needs_the_completion_tokens_and_a_server_figure_needs_nothing() {
    let none = Speed::of(
        Told::default(),
        observed(Some(10), Some(5_000), 6_000),
        None,
    );
    assert_eq!(
        none.decode, None,
        "no usage, so no token count to put over the span"
    );
    let zero = Speed::of(
        Told::default(),
        observed(Some(10), Some(5_000), 6_000),
        Some(Tokens::new(0)),
    );
    assert_eq!(zero.decode, None, "zero tokens over a span is no rate");
}

#[test]
fn an_answer_with_no_delta_keeps_its_wall_and_has_no_first_token() {
    let speed = Speed::of(Told::default(), observed(None, None, 90), None);
    assert_eq!(
        (speed.first_token, speed.decode, speed.prompt, speed.wall),
        (None, None, None, Millis::new(90)),
        "only the wall is known"
    );
}

#[test]
fn a_speed_is_written_with_its_sources_and_reads_back_and_a_bare_one_is_only_a_wall() {
    let speed = Speed {
        first_token: Some(Millis::new(412)),
        decode: Some(Decode::Clock(pace(100, 50_000))),
        prompt: Some(Prefill(pace(14, 112_746))),
        wall: Millis::new(2_500),
    };
    let text = serde_json::to_string(&speed).expect("serialises");
    assert_eq!(
        text,
        r#"{"first_token":412,"decode":{"clock":{"tokens":100,"milli_per_second":50000}},"prompt":{"tokens":14,"milli_per_second":112746},"wall":2500}"#,
        "the source is the key the pace sits under"
    );
    assert_eq!(
        serde_json::from_str::<Speed>(&text).expect("reads"),
        speed,
        "and it reads back"
    );
    let bare = Speed {
        first_token: None,
        decode: None,
        prompt: None,
        wall: Millis::new(5),
    };
    assert_eq!(
        serde_json::to_string(&bare).expect("serialises"),
        r#"{"wall":5}"#,
        "a figure that was not measured is a key that is not written, never a zero"
    );
    assert!(
        serde_json::from_str::<Speed>(r#"{"wall":5,"tps":3}"#).is_err(),
        "a key this format does not have is refused by name, as every entry's reader refuses one"
    );
}

#[test]
fn totals_weigh_each_request_by_its_tokens_and_keep_the_first_requests_wait() {
    // Decode: 100 tokens at 100 tokens a second take 1 s, and 300 at 50 take 6 s, so 400 tokens over 7 s is 57.143 tokens
    // a second: not the mean of the two rates (75), which would weigh a 1 s request as much as a 6 s one.
    // Prompt: 1,000 tokens at 2,000 a second and 500 at 1,000 take 0.5 s each: 1,500 tokens over 1 s.
    let one = Speed {
        first_token: Some(Millis::new(200)),
        decode: Some(Decode::Server(pace(100, 100_000))),
        prompt: Some(Prefill(pace(1_000, 2_000_000))),
        wall: Millis::new(1_500),
    };
    let two = Speed {
        first_token: Some(Millis::new(900)),
        decode: Some(Decode::Server(pace(300, 50_000))),
        prompt: Some(Prefill(pace(500, 1_000_000))),
        wall: Millis::new(7_000),
    };
    let alone = Totals::default().with(&one);
    assert_eq!(
        alone.decode(),
        one.decode,
        "a run of one request shows that request's own figure, not one made from it again"
    );
    let both = alone.with(&two);
    assert_eq!(
        both.decode(),
        Some(Decode::Server(pace(400, 57_143))),
        "400 tokens over 1 s + 6 s: 57.143 tokens a second, rounded to the nearest thousandth"
    );
    assert_eq!(
        both.prompt(),
        Some(Prefill(pace(1_500, 1_500_000))),
        "1,500 tokens over 0.5 s + 0.5 s: 1,500 tokens a second"
    );
    assert_eq!(
        both.first_token(),
        Some(Millis::new(200)),
        "the first request's wait, as the person waited for it: the later one never replaces it"
    );
    assert_eq!(both.wall(), Millis::new(8_500), "the walls add");
    assert_eq!(both.requests(), 2, "two requests");
}

#[test]
fn totals_cover_the_requests_that_have_the_figure_and_name_the_clock_when_any_part_was_the_clocks()
{
    let server = Speed {
        first_token: Some(Millis::new(100)),
        decode: Some(Decode::Server(pace(100, 100_000))),
        prompt: None,
        wall: Millis::new(1_100),
    };
    let clock = Speed {
        first_token: None,
        decode: Some(Decode::Clock(pace(300, 50_000))),
        prompt: None,
        wall: Millis::new(6_100),
    };
    let none = Speed {
        first_token: Some(Millis::new(5)),
        decode: None,
        prompt: None,
        wall: Millis::new(10),
    };
    let mixed = Totals::default().with(&server).with(&clock).with(&none);
    assert_eq!(
        mixed.decode(),
        Some(Decode::Clock(pace(400, 57_143))),
        "a total with a part the clock measured is the clock's, and the request with no figure is left out of it"
    );
    assert_eq!(
        mixed.prompt(),
        None,
        "no request had a prompt figure: absent, not zero"
    );
    assert_eq!(mixed.requests(), 3, "all three requests are counted");
    let first_without = Totals::default().with(&clock).with(&server);
    assert_eq!(
        first_without.first_token(),
        None,
        "the first request had no first token, and a later one does not stand in for it"
    );
}

#[test]
fn a_decode_rate_over_fewer_than_32_tokens_is_a_sample_and_a_prompt_rate_over_fewer_than_100_is() {
    // The floors, at each side of their edge, for both sources of a decode rate.
    for (tokens, sample) in [(26, true), (31, true), (32, false), (33, false)] {
        for decode in [
            Decode::Server(pace(tokens, 54_000)),
            Decode::Clock(pace(tokens, 54_000)),
        ] {
            assert_eq!(
                decode.is_sample(),
                sample,
                "{tokens} completion tokens: the floor is {DECODE_FLOOR}"
            );
        }
    }
    for (tokens, sample) in [(18, true), (99, true), (100, false), (101, false)] {
        assert_eq!(
            Prefill(pace(tokens, 150_000)).is_sample(),
            sample,
            "{tokens} computed prompt tokens: the floor is {PROMPT_FLOOR}"
        );
    }
}

#[test]
fn a_total_is_judged_on_its_sum_so_two_samples_can_make_a_rate() {
    let short = |tokens, computed| Speed {
        first_token: Some(Millis::new(100)),
        decode: Some(Decode::Server(pace(tokens, 50_000))),
        prompt: Some(Prefill(pace(computed, 100_000))),
        wall: Millis::new(1_000),
    };
    let (one, two) = (short(20, 60), short(20, 60));
    assert!(
        one.decode.is_some_and(Decode::is_sample) && one.prompt.is_some_and(Prefill::is_sample),
        "each request alone is a sample"
    );
    let total = Totals::default().with(&one).with(&two);
    assert_eq!(
        total.decode().map(Decode::is_sample),
        Some(false),
        "20 + 20 = 40 completion tokens pass the 32 floor"
    );
    assert_eq!(
        total.prompt().map(Prefill::is_sample),
        Some(false),
        "60 + 60 = 120 computed tokens pass the 100 floor"
    );
    let under = Totals::default().with(&short(10, 30)).with(&short(10, 30));
    assert_eq!(
        (
            under.decode().map(Decode::is_sample),
            under.prompt().map(Prefill::is_sample)
        ),
        (Some(true), Some(true)),
        "10 + 10 and 30 + 30 stay under both floors: the sum is the judge"
    );
}
