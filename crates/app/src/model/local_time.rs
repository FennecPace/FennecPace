//! Local time for what the user reads: the dates of runs and devices, and the names of the
//! files the app writes (stored runs, FIT and TCX exports, data files).
//!
//! Instants stay unambiguous everywhere ([`UnixMillis`], UTC). Only the text turns them into
//! local time, with the offset of local time from UTC *at that instant* ([`UtcOffset`]). The
//! model holds no time zone and asks nobody: the offset comes from the platform at the edge
//! (`crate::local_time`, the driver) as a value, so that the offset of a run is the one in
//! force at its start, daylight saving included, not the one in force now.
//!
//! An unknown offset (the platform could not tell) falls back to UTC, and the text says so:
//! "Wed 9 Dec (UTC)" for a date, a trailing `Z` (`20261209-223000Z`) in a file name.

use fennecpace_core::session::UnixMillis;

/// The largest offset accepted, either way: 18 h. Real ones lie between -12:00 and +14:00.
pub const MAX_OFFSET_S: i32 = 18 * 3600;

/// Seconds a day has in UTC.
const DAY_S: i64 = 86_400;

/// The offset of local time from UTC at some instant, in seconds east of Greenwich
/// (+3600 for UTC+01:00). Within ±[`MAX_OFFSET_S`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct UtcOffset(i32);

impl UtcOffset {
    /// UTC itself.
    pub const UTC: Self = Self(0);

    /// The offset of `seconds` east of UTC; `None` beyond ±[`MAX_OFFSET_S`].
    #[must_use]
    pub const fn from_seconds(seconds: i32) -> Option<Self> {
        if seconds >= -MAX_OFFSET_S && seconds <= MAX_OFFSET_S {
            Some(Self(seconds))
        } else {
            None
        }
    }

    /// Seconds east of UTC.
    #[must_use]
    pub const fn seconds(self) -> i32 {
        self.0
    }
}

/// A wall-clock time broken into its fields, proleptic Gregorian.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Civil {
    /// Year, e.g. 2026.
    pub year: u64,
    /// Month, 1 to 12.
    pub month: u64,
    /// Day of the month, 1 to 31.
    pub day: u64,
    /// Day of the week, 0 (Sunday) to 6 (Saturday).
    pub weekday: u64,
    /// 0 to 23.
    pub hour: u64,
    /// 0 to 59.
    pub minute: u64,
    /// 0 to 59.
    pub second: u64,
}

/// Seconds since 1970-01-01 00:00 on the local wall clock at `at`: UTC plus the offset (none:
/// UTC). Times before the epoch on the local clock count as the epoch.
fn local_seconds(at: UnixMillis, offset: Option<UtcOffset>) -> u64 {
    let utc = i64::try_from(at.0 / 1000).unwrap_or(i64::MAX);
    let shift = i64::from(offset.map_or(0, UtcOffset::seconds));
    u64::try_from(utc.saturating_add(shift)).unwrap_or(0)
}

/// The local day number of `at` (days since 1970-01-01 on the local wall clock): two instants
/// with the same number are on the same local calendar day.
#[must_use]
pub fn day_number(at: UnixMillis, offset: Option<UtcOffset>) -> u64 {
    local_seconds(at, offset) / DAY_S.unsigned_abs()
}

/// `at` on the local wall clock (none: UTC).
#[must_use]
pub fn civil(at: UnixMillis, offset: Option<UtcOffset>) -> Civil {
    let secs = local_seconds(at, offset);
    let day_s = DAY_S.unsigned_abs();
    let days = secs / day_s;
    let rest = secs % day_s;
    let (year, month, day) = civil_from_days(days);
    Civil {
        year,
        month,
        day,
        // 1970-01-01 was a Thursday.
        weekday: (days + 4) % 7,
        hour: rest / 3600,
        minute: rest % 3600 / 60,
        second: rest % 60,
    }
}

/// "Wed 9 Dec" for `at` in local time; "Wed 9 Dec (UTC)" when the offset is unknown.
#[must_use]
pub fn date(at: UnixMillis, offset: Option<UtcOffset>) -> String {
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let c = civil(at, offset);
    let weekday = WEEKDAYS
        .get(usize::try_from(c.weekday).unwrap_or(0))
        .copied()
        .unwrap_or("");
    let month = MONTHS
        .get(usize::try_from(c.month.saturating_sub(1)).unwrap_or(0))
        .copied()
        .unwrap_or("");
    let text = format!("{weekday} {} {month}", c.day);
    if offset.is_some() {
        text
    } else {
        format!("{text} (UTC)")
    }
}

/// `YYYYMMDD-HHMMSS` for `at` in local time, for file names; `YYYYMMDD-HHMMSSZ` (UTC) when the
/// offset is unknown.
#[must_use]
pub fn stamp(at: UnixMillis, offset: Option<UtcOffset>) -> String {
    let c = civil(at, offset);
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}{}",
        c.year,
        c.month,
        c.day,
        c.hour,
        c.minute,
        c.second,
        if offset.is_some() { "" } else { "Z" }
    )
}

/// Year, month (1-12) and day (1-31) of a day count since 1970-01-01, proleptic Gregorian.
/// The days-from-civil inverse in its well-known form, for non-negative day counts.
#[must_use]
pub fn civil_from_days(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i32 = 3600;
    /// 2026-12-12 00:00 UTC, a Saturday.
    const SAT_MIDNIGHT_UTC: u64 = 1_797_033_600_000;

    fn off(seconds: i32) -> Option<UtcOffset> {
        UtcOffset::from_seconds(seconds)
    }

    fn at_utc(ms_after_sat: i64) -> UnixMillis {
        UnixMillis(SAT_MIDNIGHT_UTC.saturating_add_signed(ms_after_sat))
    }

    #[test]
    fn offsets_beyond_eighteen_hours_are_refused() {
        assert_eq!(off(18 * HOUR).map(UtcOffset::seconds), Some(18 * HOUR));
        assert_eq!(off(-18 * HOUR).map(UtcOffset::seconds), Some(-18 * HOUR));
        assert_eq!(off(18 * HOUR + 1), None);
        assert_eq!(off(-18 * HOUR - 1), None);
    }

    #[test]
    fn a_run_late_on_saturday_stays_on_saturday_east_of_greenwich() {
        // 22:30 UTC on Saturday is 23:30 in UTC+01:00: still Saturday.
        let run = at_utc(22 * 3_600_000 + 30 * 60_000);
        assert_eq!(date(run, off(HOUR)), "Sat 12 Dec");
        assert_eq!(stamp(run, off(HOUR)), "20261212-233000");
        // 23:30 UTC is 00:30 on Sunday there.
        let later = at_utc(23 * 3_600_000 + 30 * 60_000);
        assert_eq!(date(later, off(HOUR)), "Sun 13 Dec");
        assert_eq!(stamp(later, off(HOUR)), "20261213-003000");
    }

    #[test]
    fn just_before_and_just_after_local_midnight() {
        // Local midnight in UTC+01:00 is 23:00 UTC on Saturday.
        let midnight = at_utc(23 * 3_600_000);
        let before = UnixMillis(midnight.0 - 1000);
        assert_eq!(date(before, off(HOUR)), "Sat 12 Dec");
        assert_eq!(stamp(before, off(HOUR)), "20261212-235959");
        assert_eq!(date(midnight, off(HOUR)), "Sun 13 Dec");
        assert_eq!(stamp(midnight, off(HOUR)), "20261213-000000");
        assert_eq!(
            day_number(before, off(HOUR)) + 1,
            day_number(midnight, off(HOUR))
        );
    }

    #[test]
    fn the_extreme_offsets_of_real_zones() {
        // 12:00 UTC on Saturday: +14:00 is already 02:00 on Sunday, -12:00 still 00:00 on
        // Saturday.
        let noon = at_utc(12 * 3_600_000);
        assert_eq!(stamp(noon, off(14 * HOUR)), "20261213-020000");
        assert_eq!(date(noon, off(14 * HOUR)), "Sun 13 Dec");
        assert_eq!(stamp(noon, off(-12 * HOUR)), "20261212-000000");
        assert_eq!(date(noon, off(-12 * HOUR)), "Sat 12 Dec");
        // One second earlier, -12:00 is still on Friday.
        let before = UnixMillis(noon.0 - 1000);
        assert_eq!(stamp(before, off(-12 * HOUR)), "20261211-235959");
        assert_eq!(date(before, off(-12 * HOUR)), "Fri 11 Dec");
    }

    #[test]
    fn half_and_quarter_hour_offsets() {
        // 18:15 UTC in UTC+05:30 is 23:45; in UTC+05:45 it is 00:00 the next day.
        let run = at_utc(18 * 3_600_000 + 15 * 60_000);
        assert_eq!(stamp(run, off(5 * HOUR + 30 * 60)), "20261212-234500");
        assert_eq!(date(run, off(5 * HOUR + 30 * 60)), "Sat 12 Dec");
        assert_eq!(stamp(run, off(5 * HOUR + 45 * 60)), "20261213-000000");
        // UTC-03:30: 03:15 UTC on Saturday is 23:45 on Friday.
        let early = at_utc(3 * 3_600_000 + 15 * 60_000);
        assert_eq!(stamp(early, off(-(3 * HOUR + 30 * 60))), "20261211-234500");
        assert_eq!(date(early, off(-(3 * HOUR + 30 * 60))), "Fri 11 Dec");
    }

    #[test]
    fn each_run_keeps_the_offset_of_its_own_start_across_a_daylight_saving_change() {
        // Central Europe, 2026-10-25: clocks go back from 03:00 (+02:00) to 02:00 (+01:00) at
        // 01:00 UTC. A run at 00:30 UTC started at 02:30 summer time; one at 01:30 UTC at
        // 02:30 winter time. The platform hands each its own offset; the names differ only by
        // that and both read as the same local wall clock.
        let summer = UnixMillis(1_792_888_200_000); // 2026-10-25 00:30 UTC
        let winter = UnixMillis(1_792_891_800_000); // 2026-10-25 01:30 UTC
        assert_eq!(stamp(summer, off(2 * HOUR)), "20261025-023000");
        assert_eq!(stamp(winter, off(HOUR)), "20261025-023000");
        assert_eq!(date(summer, off(2 * HOUR)), "Sun 25 Oct");
        // The summer run read with today's winter offset would be an hour early: the offset
        // goes with the instant, not with now.
        assert_eq!(stamp(summer, off(HOUR)), "20261025-013000");
    }

    #[test]
    fn an_unknown_offset_falls_back_to_utc_and_says_so() {
        let run = at_utc(23 * 3_600_000 + 30 * 60_000);
        assert_eq!(date(run, None), "Sat 12 Dec (UTC)");
        assert_eq!(stamp(run, None), "20261212-233000Z");
        // UTC known as the local zone is not marked.
        assert_eq!(date(run, Some(UtcOffset::UTC)), "Sat 12 Dec");
        assert_eq!(stamp(run, Some(UtcOffset::UTC)), "20261212-233000");
    }

    #[test]
    fn dates_in_utc() {
        let utc = Some(UtcOffset::UTC);
        assert_eq!(date(UnixMillis(0), utc), "Thu 1 Jan");
        // 2026-12-09 00:00 UTC.
        assert_eq!(date(UnixMillis(1_796_774_400_000), utc), "Wed 9 Dec");
        // 2024-02-29, a leap day.
        assert_eq!(date(UnixMillis(1_709_164_800_000), utc), "Thu 29 Feb");
    }

    #[test]
    fn the_edges_of_the_clock_do_not_panic() {
        // Before the epoch on the local clock: the epoch.
        assert_eq!(stamp(UnixMillis(0), off(-HOUR)), "19700101-000000");
        assert!(!date(UnixMillis(u64::MAX), off(14 * HOUR)).is_empty());
        assert!(!stamp(UnixMillis(u64::MAX), None).is_empty());
    }
}
