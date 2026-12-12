use super::*;

/// The date of these parts.
const fn ymd(year: i64, month: u8, day: u8) -> Date {
    Date { year, month, day }
}

#[test]
fn days_since_the_epoch_are_civil_dates() {
    for (days, want) in [
        (0, ymd(1970, 1, 1)),
        (-1, ymd(1969, 12, 31)),
        (11_016, ymd(2000, 2, 29)),
        (11_017, ymd(2000, 3, 1)),
        (19_782, ymd(2024, 2, 29)),
        (47_540, ymd(2100, 2, 28)),
        (47_541, ymd(2100, 3, 1)),
        (-25_508, ymd(1900, 3, 1)),
        (20_799, ymd(2026, 12, 12)),
    ] {
        assert_eq!(Date::of_unix_days(days), want, "day {days} since the epoch");
    }
}

#[test]
fn the_date_changes_at_midnight_utc_and_not_before() {
    let last = 20_799 * DAY_MS + (DAY_MS - 1);
    assert_eq!(Date::of_unix_millis(last).to_string(), "2026-12-12");
    assert_eq!(Date::of_unix_millis(last + 1).to_string(), "2026-12-13");
    assert_eq!(Date::of_unix_millis(0).to_string(), "1970-01-01");
}

#[test]
fn a_stamp_is_the_utc_instant_to_the_second() {
    use tongs_core::units::UnixMillis;
    for (millis, want) in [
        (0, "1970-01-01T00:00:00Z"),
        (999, "1970-01-01T00:00:00Z"),
        (1_000, "1970-01-01T00:00:01Z"),
        (20_799 * DAY_MS + (DAY_MS - 1), "2026-12-12T23:59:59Z"),
        (20_800 * DAY_MS, "2026-12-13T00:00:00Z"),
        (
            951_782_400_000 + 12 * 3_600_000 + 34 * 60_000 + 56_789,
            "2000-02-29T12:34:56Z",
        ),
    ] {
        assert_eq!(utc_stamp(UnixMillis::new(millis)), want, "{millis} ms");
    }
}
