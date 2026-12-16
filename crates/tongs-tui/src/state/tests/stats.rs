use super::super::*;
use super::{at, committed, delta, enter, event, screen, type_text};
use crate::esc::Keys;
use crate::event::{DecodeRate, Figures, RateSource, StatsCard, StatsRequest, StatsSession};
use crate::style::{Depth, Theme};

fn settled(cols: u16) -> State {
    State::new(Config {
        cols,
        rows: 12,
        theme: Theme::Dark,
        depth: Depth::TrueColor,
        motion: Motion::Reduced,
        keys: Keys::Disambiguated,
    })
}

fn measured() -> Figures {
    Figures {
        decode: Some(DecodeRate {
            milli: 142_300,
            source: RateSource::Clock,
            sample: false,
        }),
        prompt_milli: Some(2_113_000),
        prompt_sample: false,
        first_token_ms: Some(412),
    }
}

fn rule_after(cols: u16, figures: Option<Figures>, took_ms: u64) -> Option<String> {
    let mut s = settled(cols);
    type_text(&mut s, "q");
    enter(&mut s);
    event(&mut s, delta("Hi."));
    if let Some(figures) = figures {
        event(&mut s, UiEvent::Speed { figures });
    }
    at(&mut s, took_ms);
    event(&mut s, UiEvent::TurnEnded { stop: Stop::Done });
    let (rows, _) = screen(&s);
    rows.into_iter().find(|row| row.starts_with("done in"))
}

fn done_row(cols: u16, figures: Option<Figures>) -> String {
    rule_after(cols, figures, 17_000)
        .unwrap_or_else(|| panic!("no `done in` row at {cols} columns"))
}

#[test]
fn the_end_of_turn_line_carries_the_rates_and_gives_them_up_before_the_time() {
    let cases = [
        (
            100,
            "done in 17s · ~142 tok/s · pp 2.1k tok/s · first token 0.4s",
        ),
        (
            80,
            "done in 17s · ~142 tok/s · pp 2.1k tok/s · first token 0.4s",
        ),
        (60, "done in 17s · ~142 tok/s · pp 2.1k tok/s"),
    ];
    for (cols, wanted) in cases {
        let row = done_row(cols, Some(measured()));
        assert!(
            row.starts_with(wanted) && row[wanted.len()..].chars().all(|c| c == ' ' || c == '─'),
            "{cols} columns: {row:?}"
        );
    }
    let narrow = done_row(40, Some(measured()));
    assert!(
        narrow.starts_with("done in 17s") && !narrow.contains("tok/s"),
        "40 columns is under the 60 where any rate is said: the words stay, the rates go: {narrow:?}"
    );
}

#[test]
fn a_part_that_was_not_measured_is_not_on_the_line_and_a_run_with_none_says_only_the_time() {
    let server_only = Figures {
        decode: Some(DecodeRate {
            milli: 47_232,
            source: RateSource::Server,
            sample: false,
        }),
        prompt_milli: None,
        prompt_sample: false,
        first_token_ms: None,
    };
    let row = done_row(100, Some(server_only));
    assert!(
        row.starts_with("done in 17s · 47.2 tok/s ") && !row.contains('~') && !row.contains("pp "),
        "the engine's own rate is bare; no prompt rate and no wait, nothing said of them: {row:?}"
    );
    let bare = done_row(100, None);
    assert!(
        bare.starts_with("done in 17s ") && !bare.contains("tok/s") && !bare.contains("first"),
        "a run the host sent no figures for says only how long it took: {bare:?}"
    );
}

fn request(reused: u64, computed: u64, wrote: u64, figures: Figures, wall_ms: u64) -> StatsRequest {
    StatsRequest {
        reused: Some(Tokens(reused)),
        computed: Some(Tokens(computed)),
        completion: Some(Tokens(wrote)),
        figures,
        wall_ms,
    }
}

fn answered(cols: u16, card: StatsCard) -> Vec<String> {
    let mut s = super::state(cols, 24);
    type_text(&mut s, "/stats");
    let effects = enter(&mut s);
    assert_eq!(
        effects,
        [Effect::ListStats],
        "the figures are the host's to read, now: the command only asks"
    );
    assert!(
        s.composer.is_empty(),
        "an answered command leaves the composer"
    );
    event(&mut s, UiEvent::StatsListed { card });
    let mut rows = committed(&mut s);
    assert_eq!(
        rows.first().map(String::as_str),
        Some("› /stats"),
        "the command is echoed as typed above its card"
    );
    rows.remove(0);
    rows
}

fn trimmed(rows: &[String]) -> Vec<&str> {
    let mut shown: Vec<&str> = rows.iter().map(|row| row.trim_end()).collect();
    while shown.last() == Some(&"") {
        shown.pop();
    }
    shown
}

fn card() -> StatsCard {
    let first = Figures {
        decode: Some(DecodeRate {
            milli: 80_000,
            source: RateSource::Server,
            sample: false,
        }),
        prompt_milli: Some(2_000_000),
        prompt_sample: false,
        first_token_ms: Some(200),
    };
    let second = Figures {
        decode: Some(DecodeRate {
            milli: 30_500,
            source: RateSource::Clock,
            sample: true,
        }),
        prompt_milli: None,
        prompt_sample: false,
        first_token_ms: Some(150),
    };
    StatsCard {
        last_run: vec![
            request(1_200, 840, 40, first, 300),
            StatsRequest {
                reused: None,
                computed: None,
                completion: Some(Tokens(60)),
                figures: second,
                wall_ms: 2_150,
            },
        ],
        session: StatsSession {
            requests: 9,
            reused: Some(Tokens(41_000)),
            computed: Some(Tokens(8_800)),
            completion: Some(Tokens(900)),
            figures: Figures {
                decode: Some(DecodeRate {
                    milli: 40_000,
                    source: RateSource::Clock,
                    sample: false,
                }),
                prompt_milli: Some(1_500_000),
                prompt_sample: false,
                first_token_ms: Some(300),
            },
            wall_ms: 61_000,
        },
    }
}

#[test]
fn the_card_is_a_row_a_request_of_the_last_run_and_the_sessions_totals_with_no_zero_for_what_was_not_measured()
 {
    let rows = answered(120, card());
    // RE-PIN(2026-12-16): the head read `/stats · speed of the last run and of this session` under the echo `› /stats`,
    // which said the command twice; under its echo the head is the words alone.
    let expected = [
        "speed of the last run and of this session",
        "  last run 2 requests",
        "    request 1: took 0.3s · read 840 new, 1.2k reused · wrote 40 tokens · 80.0 tok/s · pp 2.0k tok/s · first token 0.2s",
        "    request 2: took 2.2s · wrote 60 tokens · ~30.5 tok/s (sample) · first token 0.2s",
        "  session 9 requests",
        "    total 1m01s · read 8.8k new, 41k reused · wrote 900 tokens · ~40.0 tok/s · pp 1.5k tok/s · first token median 0.3s",
    ];
    let shown = trimmed(&rows);
    assert_eq!(shown, expected, "the card as a person reads it");
}

#[test]
fn a_session_with_no_answered_request_says_so_and_totals_what_it_has() {
    let empty = StatsCard {
        last_run: Vec::new(),
        session: StatsSession {
            requests: 0,
            reused: None,
            computed: None,
            completion: None,
            figures: Figures::NONE,
            wall_ms: 0,
        },
    };
    let rows = answered(100, empty);
    let shown = trimmed(&rows);
    assert_eq!(
        shown,
        [
            "speed of the last run and of this session",
            "  no model request has been answered in this session yet",
            "  session 0 requests",
            "    total 0ms",
        ],
        "nothing measured: no rate and no count is made up, and the wall is the honest zero of no requests"
    );
}

#[test]
fn the_card_wraps_at_forty_columns_and_cuts_no_figure() {
    let rows = answered(40, card());
    for row in &rows {
        assert!(row.chars().count() <= 40, "{row:?} is over 40 columns");
    }
    let text = rows.join(" ");
    for figure in [
        "80.0 tok/s",
        "~30.5 tok/s",
        "pp 2.0k tok/s",
        "1m01s",
        "median",
    ] {
        assert!(
            text.split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .contains(figure),
            "{figure} is on the card whole at 40 columns: {rows:?}"
        );
    }
}

#[test]
fn a_sample_is_not_on_the_end_of_turn_line_and_the_wait_stays() {
    let sampled = Figures {
        decode: Some(DecodeRate {
            milli: 54_000,
            source: RateSource::Server,
            sample: true,
        }),
        prompt_milli: Some(2_113_000),
        prompt_sample: false,
        first_token_ms: Some(412),
    };
    let row = done_row(100, Some(sampled));
    assert!(
        row.starts_with("done in 17s · pp 2.1k tok/s · first token 0.4s ") && !row.contains("54"),
        "the decode rate is a sample and is left out; the prompt rate passes its floor: {row:?}"
    );
}

fn quick() -> Figures {
    Figures {
        decode: Some(DecodeRate {
            milli: 224_000,
            source: RateSource::Server,
            sample: false,
        }),
        prompt_milli: Some(3_676_000),
        prompt_sample: false,
        first_token_ms: Some(2),
    }
}

#[test]
fn a_turn_under_a_second_says_its_line_when_it_measured_a_rate_that_is_no_sample() {
    let row = rule_after(100, Some(quick()), 400).expect("a quick turn with rates says its line");
    assert!(
        row.starts_with("done in 0.4s · 224 tok/s · pp 3.7k tok/s · first token 2ms")
            && row["done in 0.4s · 224 tok/s · pp 3.7k tok/s · first token 2ms".len()..]
                .chars()
                .all(|c| c == ' ' || c == '─'),
        "{row:?}"
    );
    let decode_only = Figures {
        prompt_milli: None,
        first_token_ms: None,
        ..quick()
    };
    let row = rule_after(100, Some(decode_only), 85).expect("one rate that is no sample is enough");
    assert!(row.starts_with("done in 85ms · 224 tok/s "), "{row:?}");
    let prompt_only = Figures {
        decode: Some(DecodeRate {
            milli: 224_000,
            source: RateSource::Server,
            sample: true,
        }),
        ..quick()
    };
    let row =
        rule_after(100, Some(prompt_only), 400).expect("a prompt rate that is no sample speaks");
    assert!(
        row.starts_with("done in 0.4s · pp 3.7k tok/s · first token 2ms"),
        "the sample is left out of the line, the prompt rate is not: {row:?}"
    );
    let narrow = rule_after(40, Some(quick()), 400).expect("the time is said");
    assert!(
        narrow.starts_with("done in 0.4s") && !narrow.contains("tok/s"),
        "{narrow:?}"
    );
}

#[test]
fn a_turn_under_a_second_with_only_samples_or_no_rate_stays_silent_as_before() {
    let samples = Figures {
        decode: Some(DecodeRate {
            milli: 224_000,
            source: RateSource::Server,
            sample: true,
        }),
        prompt_milli: Some(36_000),
        prompt_sample: true,
        first_token_ms: Some(2),
    };
    assert_eq!(
        rule_after(100, Some(samples), 400),
        None,
        "a decode rate over 26 tokens and a prompt rate over 18 are samples: the quick turn says nothing"
    );
    let wait_only = Figures {
        decode: None,
        prompt_milli: None,
        first_token_ms: Some(2),
        ..Figures::NONE
    };
    assert_eq!(
        rule_after(100, Some(wait_only), 400),
        None,
        "the wait alone is no rate: a quick turn with nothing else measured says nothing"
    );
    assert_eq!(
        rule_after(100, None, 400),
        None,
        "a quick turn the host sent no figures for says nothing, as it always did"
    );
    let said =
        rule_after(100, Some(samples), 1_000).expect("a second is said whatever it measured");
    assert!(said.starts_with("done in 1s "), "{said:?}");
    let before = rule_after(100, Some(quick()), 999).expect("999 ms with rates speaks");
    assert!(before.starts_with("done in 1.0s · 224 tok/s"), "{before:?}");
}
