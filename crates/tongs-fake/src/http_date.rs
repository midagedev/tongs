const DAY_SECONDS: u64 = 86_400;

pub(crate) fn preferred(seconds: u64) -> String {
    let days = seconds / DAY_SECONDS;
    let into_day = seconds % DAY_SECONDS;
    let (year, month, day) = civil_of(days);
    let weekday = day_name(days.wrapping_add(4) % 7);
    format!(
        "{weekday}, {day:02} {} {year:04} {:02}:{:02}:{:02} GMT",
        month_name(month),
        into_day / 3_600,
        into_day % 3_600 / 60,
        into_day % 60
    )
}

fn civil_of(days: u64) -> (u64, u64, u64) {
    let shifted = days.saturating_add(719_468);
    let era = shifted / 146_097;
    let day_of_era = shifted % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let (month, carried) = if month_from_march < 10 {
        (month_from_march + 3, 0)
    } else {
        (month_from_march - 9, 1)
    };
    (year_of_era + era * 400 + carried, month, day)
}

const fn day_name(index: u64) -> &'static str {
    match index {
        0 => "Sun",
        1 => "Mon",
        2 => "Tue",
        3 => "Wed",
        4 => "Thu",
        5 => "Fri",
        _ => "Sat",
    }
}

const fn month_name(month: u64) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        _ => "Dec",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rfc_example_instant_is_written_as_the_rfc_writes_it() {
        assert_eq!(
            preferred(784_111_777),
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "RFC 9110's own example date"
        );
    }

    #[test]
    fn the_epoch_a_leap_day_and_the_design_date_are_written_exactly() {
        assert_eq!(
            preferred(0),
            "Thu, 01 Jan 1970 00:00:00 GMT",
            "the epoch is a Thursday"
        );
        assert_eq!(
            preferred(1_709_208_000),
            "Thu, 29 Feb 2024 12:00:00 GMT",
            "a leap day"
        );
        assert_eq!(
            preferred(1_796_774_407),
            "Wed, 09 Dec 2026 00:00:07 GMT",
            "the design date, seven seconds in"
        );
    }
}
