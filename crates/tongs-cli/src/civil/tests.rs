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
