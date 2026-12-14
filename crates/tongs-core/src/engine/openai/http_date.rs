use super::units::UnixMillis;

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

const DAY_SECONDS: u64 = 86_400;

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
    if hour > 23 || minute > 59 || second > 60 || day == 0 || day > days_in(month, year) {
        return None;
    }
    let Ok(days) = u64::try_from(days_from_civil(year, month, day)) else {
        return Some(UnixMillis::new(0));
    };
    let seconds = days
        .checked_mul(DAY_SECONDS)?
        .checked_add(hour * 3_600 + minute * 60 + second)?;
    seconds.checked_mul(1_000).map(UnixMillis::new)
}

fn digits<T: std::str::FromStr>(text: &str, width: usize) -> Option<T> {
    if text.len() == width && text.bytes().all(|byte| byte.is_ascii_digit()) {
        text.parse().ok()
    } else {
        None
    }
}

fn month_of(name: &str) -> Option<u32> {
    let at = MONTHS.iter().position(|month| *month == name)?;
    u32::try_from(at + 1).ok()
}

const fn leap(year: i64) -> bool {
    year % 4 == 0 && (year % 100 != 0 || year % 400 == 0)
}

const fn days_in(month: u32, year: i64) -> u32 {
    match month {
        2 if leap(year) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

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
