//! Civil dates from the clock's count of milliseconds, by arithmetic: the proleptic Gregorian calendar in UTC. There is no
//! timezone source in the standard library, and a date with a local offset would need a dependency, so every date `tongs`
//! writes is UTC and says so: the place note's (`crate::situation`) and the session list's (`tongs sessions`).

use std::fmt;

use tongs_core::units::UnixMillis;

/// A civil date in UTC.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Date {
    /// The year, proleptic Gregorian (year 0 exists).
    pub(crate) year: i64,
    /// The month, 1 to 12.
    pub(crate) month: u8,
    /// The day of the month, 1 to 31.
    pub(crate) day: u8,
}

/// Milliseconds in a day.
const DAY_MS: u64 = 86_400_000;

impl Date {
    /// The UTC date of the instant `millis` milliseconds after 1970-01-01T00:00:00Z.
    ///
    /// Days since the epoch to year, month and day by the proleptic Gregorian calendar's 400-year cycle (146,097 days; the
    /// year starts in March, so the leap day is the last day of the cycle's year).
    pub(crate) fn of_unix_millis(millis: u64) -> Self {
        let days = i64::try_from(millis / DAY_MS).unwrap_or(i64::MAX);
        Self::of_unix_days(days)
    }

    /// The date `days` days after 1970-01-01 (before it, for a negative count).
    pub(crate) fn of_unix_days(days: i64) -> Self {
        // Days since 0000-03-01.
        let shifted = days.saturating_add(719_468);
        let era = shifted.div_euclid(146_097);
        let day_of_era = shifted.rem_euclid(146_097);
        let year_of_era =
            (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
        let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
        let month_from_march = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
        let month = if month_from_march < 10 {
            month_from_march + 3
        } else {
            month_from_march - 9
        };
        let year = year_of_era + era * 400 + i64::from(month <= 2);
        Self {
            year,
            month: u8::try_from(month).unwrap_or(1),
            day: u8::try_from(day).unwrap_or(1),
        }
    }
}

impl fmt::Display for Date {
    /// `YYYY-MM-DD`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

/// The instant `at` as `YYYY-MM-DDTHH:MM:SSZ` in UTC, to the second (the fraction is cut, not rounded): the stamp of a line
/// the outbox holds, which a program in another language reads with its own ISO 8601 parser.
pub(crate) fn utc_stamp(at: UnixMillis) -> String {
    let millis = at.get();
    let date = Date::of_unix_millis(millis);
    let seconds = (millis % DAY_MS) / 1_000;
    format!(
        "{date}T{:02}:{:02}:{:02}Z",
        seconds / 3_600,
        seconds % 3_600 / 60,
        seconds % 60
    )
}

#[cfg(test)]
mod tests;
