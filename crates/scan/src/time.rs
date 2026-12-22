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
}
