const SECONDS_PER_DAY: u64 = 86_400;
const WINTER_OFFSET: u32 = 3_600;
const SUMMER_OFFSET: u32 = 7_200;
// Both DST changes happen at 01:00 UTC.
const CHANGE_TIME_OF_DAY: u64 = 3_600;

/// Reads the whole seconds of the `ts=` line of a Cloudflare trace.
pub fn trace_ts(body: &[u8]) -> Option<u64> {
    body.split(|&byte| byte == b'\n')
        .find_map(|line| line.strip_prefix(b"ts="))
        .and_then(whole_seconds)
}

fn whole_seconds(value: &[u8]) -> Option<u64> {
    let integer = value.split(|&byte| byte == b'.').next()?;
    if integer.is_empty() {
        return None;
    }
    integer.iter().try_fold(0u64, |seconds, &byte| {
        let digit = byte.checked_sub(b'0').filter(|&digit| digit <= 9)?;
        seconds.checked_mul(10)?.checked_add(u64::from(digit))
    })
}

/// UTC offset of Paris at the given Unix time: +2 during summer time, +1 otherwise.
pub fn paris_offset(unix: u64) -> u32 {
    let year = year_from_days((unix / SECONDS_PER_DAY) as i64);
    let summer_start = change_unix(last_sunday(year, 3));
    let winter_start = change_unix(last_sunday(year, 10));
    if (summer_start..winter_start).contains(&unix) {
        SUMMER_OFFSET
    } else {
        WINTER_OFFSET
    }
}

/// Paris wall-clock time as `HH:MM:SS` ASCII digits.
pub fn paris_hms(unix: u64) -> [u8; 8] {
    let seconds_of_day = (unix % SECONDS_PER_DAY + u64::from(paris_offset(unix))) % SECONDS_PER_DAY;
    let hours = seconds_of_day / 3_600;
    let minutes = seconds_of_day / 60 % 60;
    let seconds = seconds_of_day % 60;
    [
        ascii_digit(hours / 10),
        ascii_digit(hours),
        b':',
        ascii_digit(minutes / 10),
        ascii_digit(minutes),
        b':',
        ascii_digit(seconds / 10),
        ascii_digit(seconds),
    ]
}

fn ascii_digit(value: u64) -> u8 {
    b'0' + (value % 10) as u8
}

fn change_unix(sunday_days: i64) -> u64 {
    (sunday_days as u64)
        .saturating_mul(SECONDS_PER_DAY)
        .saturating_add(CHANGE_TIME_OF_DAY)
}

/// Day count since 1970-01-01 of the last Sunday of `month`.
/// March and October both have 31 days, so the last Sunday is on or before the 31st.
fn last_sunday(year: i64, month: i64) -> i64 {
    let last_day = days_from_civil(year, month, 31);
    // 1970-01-01 was a Thursday, so (days + 4) % 7 is 0 for a Sunday.
    let weekday = (last_day + 4).rem_euclid(7);
    last_day - weekday
}

// Howard Hinnant's civil-day algorithms, https://howardhinnant.github.io/date_algorithms.html

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

fn year_from_days(days: i64) -> i64 {
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let year = year_of_era + era * 400;
    // January and February belong to the next civil year in the March-based count.
    if month_from_march >= 10 {
        year + 1
    } else {
        year
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trace_parses_ts() {
        assert_eq!(
            trace_ts(b"fl=1\nts=1766170000.123\nip=x\n"),
            Some(1766170000)
        );
    }

    #[test]
    fn trace_without_ts() {
        assert_eq!(trace_ts(b"fl=1\nip=x\n"), None);
        assert_eq!(trace_ts(b"ts=\n"), None);
        assert_eq!(trace_ts(b"xts=5\n"), None);
    }

    #[test]
    fn dst_boundaries() {
        // 29 March 2026 at 01:00 UTC: switch to summer time.
        assert_eq!(paris_offset(1774746000 - 1), 3600);
        assert_eq!(paris_offset(1774746000), 7200);
        // 25 October 2026 at 01:00 UTC: back to winter time.
        assert_eq!(paris_offset(1792890000 - 1), 7200);
        assert_eq!(paris_offset(1792890000), 3600);
    }

    #[test]
    fn hms_format() {
        assert_eq!(&paris_hms(1766170000), b"19:46:40");
        // Midnight UTC on 1 January 2026, which is 01:00 in Paris.
        assert_eq!(&paris_hms(1767225600), b"01:00:00");
    }
}
