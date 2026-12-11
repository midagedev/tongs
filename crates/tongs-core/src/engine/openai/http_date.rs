//! The HTTP-date of a `Retry-After` (RFC 9110, section 5.6.7), read by arithmetic: no clock and no calendar crate (R18,
//! R35). Only the preferred form is read, `Sun, 06 Nov 1994 08:49:37 GMT`. The two obsolete forms are no hint: RFC 850
//! writes the year in two digits, which can be placed only against the clock, and no server of today sends either.

use super::units::UnixMillis;

/// The month names an HTTP-date uses, in order.
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The day names an HTTP-date uses. The name is part of the form, not of the instant: it is checked to be one of these
/// and not against the date, which names the instant alone.
const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// Seconds in a day.
const DAY_SECONDS: u64 = 86_400;

/// The instant `text` names, or `None` when it is not an HTTP-date in the preferred form. An instant before the epoch is
/// the epoch: it is in the past, whichever year it names.
pub(super) fn instant(text: &str) -> Option<UnixMillis> {
    let mut words = text.split_ascii_whitespace();
    let day_name = words.next()?.strip_suffix(',')?;
    if !DAYS.contains(&day_name) {
        return None;
    }
    let day: u32 = digits(words.next()?, 2)?;
    let month = month_of(words.next()?)?;
    let year: i64 = digits(words.next()?, 4)?;
    let mut clock = words.next()?.split(':');
    let hour: u64 = digits(clock.next()?, 2)?;
    let minute: u64 = digits(clock.next()?, 2)?;
    let second: u64 = digits(clock.next()?, 2)?;
    if clock.next().is_some() || words.next()? != "GMT" || words.next().is_some() {
        return None;
    }
    // 60 is a leap second; the instant it names is the next minute's first.
    if hour > 23 || minute > 59 || second > 60 || day == 0 || day > days_in(month, year) {
        return None;
    }
    // A date before the epoch gives a negative day count: it is in the past, and the epoch stands for every such instant.
    let Ok(days) = u64::try_from(days_from_civil(year, month, day)) else {
        return Some(UnixMillis::new(0));
    };
    let seconds = days
        .checked_mul(DAY_SECONDS)?
        .checked_add(hour * 3_600 + minute * 60 + second)?;
    seconds.checked_mul(1_000).map(UnixMillis::new)
}

/// `text` as a number written with exactly `width` ASCII digits.
fn digits<T: std::str::FromStr>(text: &str, width: usize) -> Option<T> {
    if text.len() == width && text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

/// The month, 1 to 12, a three-letter name stands for.
fn month_of(name: &str) -> Option<u32> {
    let at = MONTHS.iter().position(|month| *month == name)?;
    u32::try_from(at + 1).ok()
}

/// Whether `year` has a 29th of February (the proleptic Gregorian rule).
const fn leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

/// The days `month` has in `year`.
const fn days_in(month: u32, year: i64) -> u32 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1970-01-01 to the civil date, by the proleptic Gregorian calendar's 400-year cycle (146,097 days; the year
/// starts in March, so the leap day ends the cycle's year).
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year.rem_euclid(400);
    let month_from_march = i64::from((month + 9) % 12);
    let day_of_year = (153 * month_from_march + 2) / 5 + i64::from(day) - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

#[cfg(test)]
mod tests;
