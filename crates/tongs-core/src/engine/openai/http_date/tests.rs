use super::*;

fn at(text: &str) -> Option<u64> {
    instant(text).map(UnixMillis::get)
}

#[test]
fn the_rfc_example_is_the_instant_it_names() {
    assert_eq!(
        at("Sun, 06 Nov 1994 08:49:37 GMT"),
        Some(784_111_777_000),
        "RFC 9110's own example is 784111777 seconds after the epoch"
    );
}

#[test]
fn the_day_name_is_part_of_the_form_and_not_checked_against_the_date() {
    assert_eq!(
        at("Mon, 06 Nov 1994 08:49:37 GMT"),
        Some(784_111_777_000),
        "a name that is one of the seven and not this date's names the same instant: the date decides"
    );
}

#[test]
fn the_epoch_and_a_day_into_a_leap_year_are_exact() {
    assert_eq!(
        at("Thu, 01 Jan 1970 00:00:00 GMT"),
        Some(0),
        "the epoch is 0"
    );
    assert_eq!(
        at("Thu, 29 Feb 2024 12:00:00 GMT"),
        Some(1_709_208_000_000),
        "a leap day counts as a day"
    );
    assert_eq!(
        at("Wed, 09 Dec 2026 00:00:07 GMT"),
        Some(1_796_774_407_000),
        "2026-12-09T00:00:00Z is 1796774400 seconds after the epoch (clock.rs's design date)"
    );
}

#[test]
fn a_date_before_the_epoch_is_the_epoch() {
    assert_eq!(
        at("Wed, 31 Dec 1969 23:59:59 GMT"),
        Some(0),
        "past is past: the wait is none, whichever year it names"
    );
}

#[test]
fn a_leap_second_is_the_next_minute() {
    assert_eq!(
        at("Sat, 31 Dec 2016 23:59:60 GMT"),
        at("Sun, 01 Jan 2017 00:00:00 GMT"),
        "second 60 is the first second of the next minute"
    );
}

#[test]
fn what_is_not_the_preferred_form_is_no_instant() {
    for odd in [
        "",
        "30",
        "Sunday, 06-Nov-94 08:49:37 GMT",
        "Sun Nov  6 08:49:37 1994",
        "Sun, 06 Nov 1994 08:49:37 UTC",
        "Sun, 06 Nov 1994 08:49:37",
        "Sun, 06 Nov 1994 08:49:37 GMT extra",
        "Sun 06 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 1994 08:49:37 GMT.",
        "Xyz, 06 Nov 1994 08:49:37 GMT",
        "Sun, 6 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nov 94 08:49:37 GMT",
        "Sun, 06 Nov 1994 8:49:37 GMT",
        "Sun, 06 Nov 1994 08:49 GMT",
        "Sun, 06 Nov 1994 08:49:37:00 GMT",
        "Sun, 06 Nov 1994 24:00:00 GMT",
        "Sun, 06 Nov 1994 08:60:00 GMT",
        "Sun, 06 Nov 1994 08:49:61 GMT",
        "Sun, 31 Nov 1994 08:49:37 GMT",
        "Sun, 29 Feb 1995 08:49:37 GMT",
        "Sun, 00 Nov 1994 08:49:37 GMT",
        "Sun, 06 Nob 1994 08:49:37 GMT",
        "Sun, +6 Nov 1994 08:49:37 GMT",
    ] {
        assert_eq!(
            at(odd),
            None,
            "{odd:?} is no HTTP-date in the preferred form"
        );
    }
}

#[test]
fn february_29th_exists_only_in_a_leap_year() {
    assert!(
        at("Mon, 29 Feb 2000 00:00:00 GMT").is_some(),
        "2000 is divisible by 400: a leap year"
    );
    assert_eq!(
        at("Fri, 29 Feb 2100 00:00:00 GMT"),
        None,
        "2100 is divisible by 100 and not by 400: not a leap year"
    );
}
