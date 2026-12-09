use super::utc;

#[test]
fn an_instant_is_its_utc_date_and_minute() {
    assert_eq!(utc(0), "1970-01-01 00:00Z", "the epoch");
    // 2026-12-09 13:45:30.500 UTC.
    assert_eq!(utc(1_796_823_930_500), "2026-12-09 13:45Z");
    // A leap day: 2024-02-29 23:59 UTC.
    assert_eq!(utc(1_709_251_140_000), "2024-02-29 23:59Z");
    // The first minute of a year: 2000-01-01 00:00 UTC.
    assert_eq!(utc(946_684_800_000), "2000-01-01 00:00Z");
}
