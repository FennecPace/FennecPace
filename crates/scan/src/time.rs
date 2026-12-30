//! UTC timestamps from `SystemTime`, without a date library.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// A UTC time in the two forms the tool uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UtcTime {
    /// `YYYY-MM-DDTHH:MM:SSZ`.
    pub iso: String,
    /// `YYYYMMDD-HHMMSS`, for file names.
    pub compact: String,
}

/// Whole milliseconds of a duration, saturating at `u64::MAX`.
#[must_use]
pub fn millis(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Formats a system time as UTC. Times before 1970 are shown as 1970-01-01T00:00:00Z.
#[must_use]
pub fn utc(time: SystemTime) -> UtcTime {
    utc_secs(time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()))
}

/// Formats whole seconds since the Unix epoch as UTC. Never panics; years past 9999 get more
/// digits.
#[must_use]
pub fn utc_secs(secs: u64) -> UtcTime {
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    UtcTime {
        iso: format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z"),
        compact: format!("{y:04}{mo:02}{d:02}-{h:02}{m:02}{s:02}"),
    }
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian calendar. Uses the
/// era-based method published by Howard Hinnant ("chrono-Compatible Low-Level Date
/// Algorithms"), restricted to non-negative day counts.
#[must_use]
pub fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + u64::from(m <= 2);
    (y, m, d)
}

/// Seconds since the Unix epoch of a UTC time written `YYYYMMDD-HHMMSS` ([`UtcTime::compact`]).
/// `None` for another text, a time before 1970 or a date that does not exist.
#[must_use]
pub fn secs_of_compact(stamp: &str) -> Option<u64> {
    let stamp = stamp.as_bytes();
    if stamp.len() != 15 || stamp.get(8) != Some(&b'-') {
        return None;
    }
    let number = |from: usize, to: usize| -> Option<u64> {
        let digits = stamp.get(from..to)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(digits).ok()?.parse().ok()
    };
    let (year, month, day) = (number(0, 4)?, number(4, 6)?, number(6, 8)?);
    let (hour, minute, second) = (number(9, 11)?, number(11, 13)?, number(13, 15)?);
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    if year < 1970 {
        return None;
    }
    // Days since 1970-01-01 of a civil date (proleptic Gregorian), years counted from March.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y / 400;
    let year_of_era = y - era * 400;
    let month_from_march = (month + 9) % 12;
    let day_of_year = (153 * month_from_march + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = (era * 146_097 + day_of_era).checked_sub(719_468)?;
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?;
    // A day that the month does not have (31 April) reads back as another date.
    (utc_secs(secs).compact.as_bytes() == stamp).then_some(secs)
}

/// Milliseconds since the Unix epoch of an ISO 8601 time as files write them:
/// `2026-01-31T18:05:09`, a fraction of a second or none, then `Z`, an offset (`+01:00`) or
/// nothing (taken as UTC). `None` for another text or a time before 1970.
#[must_use]
pub fn iso_millis(text: &str) -> Option<i64> {
    let (date, rest) = text.trim().split_at_checked(10)?;
    let rest = rest.strip_prefix(['T', 't', ' '])?;
    let (clock, rest) = rest.split_at_checked(8)?;
    if date.split('-').map(str::len).ne([4, 2, 2]) || clock.split(':').map(str::len).ne([2, 2, 2]) {
        return None;
    }
    let compact = format!("{}-{}", date.replace('-', ""), clock.replace(':', ""));
    let secs = i64::try_from(secs_of_compact(&compact)?).ok()?;

    let digits = |t: &str| t.bytes().take_while(u8::is_ascii_digit).count();
    let (fraction, zone) = match rest.strip_prefix(['.', ',']) {
        Some(rest) => rest.split_at(digits(rest)),
        None => ("0", rest),
    };
    let millis: i64 = format!("{fraction:0<3}").get(..3)?.parse().ok()?;
    let offset_min = match zone {
        "" | "Z" | "z" => 0,
        zone => {
            let sign = if zone.starts_with('-') { -1 } else { 1 };
            let zone = zone.strip_prefix(['+', '-'])?.replace(':', "");
            if digits(&zone) != zone.len() || !matches!(zone.len(), 2 | 4) {
                return None;
            }
            let part = |range| {
                zone.get(range)
                    .map_or(Some(0), |t: &str| t.parse::<i64>().ok())
            };
            sign * (part(0..2)? * 60 + part(2..4)?)
        }
    };
    secs.checked_sub(offset_min * 60)?
        .checked_mul(1000)?
        .checked_add(millis)
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn at(secs: u64) -> UtcTime {
        utc(UNIX_EPOCH + Duration::from_secs(secs))
    }

    #[test]
    fn epoch_and_before() {
        assert_eq!(at(0).iso, "1970-01-01T00:00:00Z");
        assert_eq!(
            utc(UNIX_EPOCH - Duration::from_secs(1)).iso,
            "1970-01-01T00:00:00Z"
        );
    }

    #[test]
    fn known_dates() {
        assert_eq!(at(1_700_000_000).iso, "2023-11-14T22:13:20Z");
        assert_eq!(at(1_709_164_800).iso, "2024-02-29T00:00:00Z");
        assert_eq!(at(1_709_164_799).compact, "20240228-235959");
        assert_eq!(at(4_102_444_800).iso, "2100-01-01T00:00:00Z");
    }

    #[test]
    fn iso_times_are_read_with_their_offset_and_fraction() {
        let at = 1_709_164_799_000;
        assert_eq!(iso_millis("2024-02-28T23:59:59Z"), Some(at));
        assert_eq!(iso_millis(" 2024-02-28T23:59:59 "), Some(at));
        assert_eq!(iso_millis("2024-02-28T23:59:59.5Z"), Some(at + 500));
        assert_eq!(iso_millis("2024-02-28T23:59:59.123456Z"), Some(at + 123));
        assert_eq!(iso_millis("2024-02-29T00:59:59+01:00"), Some(at));
        assert_eq!(iso_millis("2024-02-28T18:29:59.000-0530"), Some(at));
        assert_eq!(iso_millis("1970-01-01T00:00:00Z"), Some(0));
    }

    #[test]
    fn other_texts_are_no_iso_time() {
        for text in [
            "",
            "2024-02-28",
            "2024-02-30T00:00:00Z",
            "2024-02-28T24:00:00Z",
            "2024-02-28T10:00Z",
            "1969-12-31T23:59:59Z",
            "2024-02-28T23:59:59+1",
            "2024-02-28T23:59:59 UTC",
            "2024-02-28T23:59:59.Zz",
            "2024-02-2é8T23:59:59Z",
        ] {
            assert_eq!(iso_millis(text), None, "{text}");
        }
    }
}
