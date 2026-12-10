//! Finished runs, kept in memory for this session (no local store for runs is built yet, so the
//! history is empty after a restart).

use std::time::Duration;

use fennecpace_core::session::{LapTrigger, RunRecord, Sample, UnixMillis};

use super::chart::Chart;
use super::fields;
use super::view::{self, HistoryView, Lap, RunDetail, RunSummary, int};
use super::zones::HrZones;

/// A saved run and what the list shows about it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedRun {
    /// The recording.
    pub record: RunRecord,
    /// "Free run" or the workout name.
    pub name: String,
    /// Energy from the machine, kcal, if it reported any.
    pub kcal: u32,
    /// Climb from the machine, metres.
    pub climb_m: u32,
    /// Time without a link during the run.
    pub link_lost: Duration,
}

/// The runs of this session, newest first.
#[derive(Debug, Clone, Default)]
pub struct History {
    runs: Vec<SavedRun>,
    selected: usize,
}

impl History {
    /// Adds a run at the top and selects it.
    pub fn add(&mut self, run: SavedRun) {
        self.runs.insert(0, run);
        self.selected = 0;
    }

    /// Every run, newest first.
    #[must_use]
    pub fn runs(&self) -> &[SavedRun] {
        &self.runs
    }

    /// Selects a run; an index outside the list is ignored.
    pub fn select(&mut self, index: i32) {
        if let Ok(index) = usize::try_from(index)
            && index < self.runs.len()
        {
            self.selected = index;
        }
    }

    /// The `History` global. `zones`: the heart-rate zones while the feature is on, for the
    /// time in zones of the selected run.
    #[must_use]
    pub fn view(&self, zones: Option<&HrZones>) -> HistoryView {
        HistoryView {
            runs: self.runs.iter().map(summary).collect(),
            selected_index: int(self.selected),
            detail: self
                .runs
                .get(self.selected)
                .map(|run| detail(run, zones))
                .unwrap_or_default(),
        }
    }
}

fn summary(run: &SavedRun) -> RunSummary {
    RunSummary {
        id: format!("{:032x}", run.record.id.as_u128()),
        date: date(run.record.updated_at),
        name: run.name.clone(),
        distance_m: int(run.record.summary.distance.metres()),
        duration_s: view::secs(run.record.summary.active_time),
        avg_hr: average_hr(&run.record.samples),
        note: if run.link_lost.is_zero() {
            String::new()
        } else {
            format!("link lost {}", fields::time_text(run.link_lost))
        },
    }
}

fn detail(run: &SavedRun, zones: Option<&HrZones>) -> RunDetail {
    let samples = &run.record.samples;
    let mut chart = Chart::default();
    for sample in samples {
        chart.sample(
            sample.time,
            int(sample.speed.centi_kmh()),
            sample.incline.map_or(0, |i| int(i.deci_percent())),
            sample.heart_rate,
        );
    }
    for lap in &run.record.laps {
        chart.lap(
            lap.start.saturating_add(lap.time),
            int(lap.index).saturating_add(1),
        );
    }
    let has_hr = samples.iter().any(|s| s.heart_rate.is_some_and(|b| b > 0));
    RunDetail {
        title: format!("{} · {}", date(run.record.updated_at), run.name),
        distance_m: int(run.record.summary.distance.metres()),
        duration_s: view::secs(run.record.summary.active_time),
        avg_hr: average_hr(samples),
        max_hr: samples
            .iter()
            .filter_map(|s| s.heart_rate)
            .max()
            .map_or(0, i32::from),
        kcal: int(run.kcal),
        climb_m: int(run.climb_m),
        laps: run.record.laps.iter().map(|l| lap(l, samples)).collect(),
        chart: chart.points().to_vec(),
        markers: chart.markers(),
        max_speed: samples
            .iter()
            .map(|s| int(s.speed.centi_kmh()))
            .max()
            .unwrap_or(0),
        max_incline: samples
            .iter()
            .filter_map(|s| s.incline)
            .map(|i| int(i.deci_percent()))
            .max()
            .unwrap_or(0)
            .max(0),
        zone_times: match zones {
            Some(zones) if has_hr => {
                zones.time_in_zones(samples.iter().map(|s| (s.time, s.heart_rate)))
            }
            _ => Vec::new(),
        },
    }
}

/// The view of a recorded lap, with its average heart rate from the run's `samples`.
#[must_use]
pub fn lap(lap: &fennecpace_core::session::Lap, samples: &[Sample]) -> Lap {
    let end = lap.start.saturating_add(lap.time);
    // Samples are in time order: the lap's are those after its start up to its end.
    let first = samples.partition_point(|s| s.time <= lap.start);
    let last = samples.partition_point(|s| s.time <= end);
    Lap {
        number: int(lap.index).saturating_add(1),
        auto: lap.trigger == LapTrigger::Auto,
        distance_m: int(lap.distance.metres()),
        time_ms: view::millis(lap.time),
        avg_hr: average_hr(samples.get(first..last).unwrap_or_default()),
    }
}

/// Mean heart rate of the samples with a reading, rounded; 0 when none has one.
#[must_use]
pub fn average_hr(samples: &[Sample]) -> i32 {
    let (sum, count) = samples
        .iter()
        .filter_map(|s| s.heart_rate.filter(|&b| b > 0))
        .fold((0u64, 0u64), |(sum, n), b| (sum + u64::from(b), n + 1));
    if count == 0 {
        return 0;
    }
    int((sum + count / 2) / count)
}

/// "Wed 9 Dec" for a wall-clock time, in UTC: the app has no time zone data yet.
#[must_use]
pub fn date(at: UnixMillis) -> String {
    const DAY_MS: u64 = 86_400_000;
    const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = at.0 / DAY_MS;
    // 1970-01-01 was a Thursday.
    let weekday = WEEKDAYS
        .get(usize::try_from((days + 4) % 7).unwrap_or(0))
        .copied()
        .unwrap_or("");
    let (_, month, day) = civil_from_days(days);
    let month = MONTHS
        .get(usize::try_from(month.saturating_sub(1)).unwrap_or(0))
        .copied()
        .unwrap_or("");
    format!("{weekday} {day} {month}")
}

/// Year, month (1-12) and day (1-31) of a day count since 1970-01-01, proleptic Gregorian.
/// The days-from-civil inverse in its well-known form, for non-negative day counts.
fn civil_from_days(days: u64) -> (u64, u64, u64) {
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

    #[test]
    fn dates_format_in_utc() {
        assert_eq!(date(UnixMillis(0)), "Thu 1 Jan");
        // 2026-12-09 00:00 UTC.
        assert_eq!(date(UnixMillis(1_796_774_400_000)), "Wed 9 Dec");
        // 2024-02-29, a leap day.
        assert_eq!(date(UnixMillis(1_709_164_800_000)), "Thu 29 Feb");
    }

    fn sample(secs: u64, heart_rate: Option<u16>) -> Sample {
        Sample {
            time: Duration::from_secs(secs),
            speed: fennecpace_core::units::Speed::ZERO,
            incline: None,
            distance: fennecpace_core::units::Distance::from_metres(0),
            heart_rate,
        }
    }

    #[test]
    fn average_heart_rate_skips_missing_readings_and_rounds() {
        assert_eq!(average_hr(&[]), 0, "empty");
        assert_eq!(
            average_hr(&[sample(1, None), sample(2, Some(0))]),
            0,
            "no reading"
        );
        let samples = [sample(1, Some(100)), sample(2, None), sample(3, Some(101))];
        assert_eq!(average_hr(&samples), 101, "100.5 rounds up");
        assert_eq!(
            average_hr(&[sample(1, Some(255)), sample(2, Some(255))]),
            255
        );
    }

    #[test]
    fn a_lap_averages_only_its_own_samples() {
        let samples: Vec<Sample> = (1..=6u16)
            .map(|t| sample(u64::from(t), Some(100 + 10 * t)))
            .collect();
        let second = fennecpace_core::session::Lap {
            index: 1,
            trigger: LapTrigger::Manual,
            start: Duration::from_secs(3),
            time: Duration::from_secs(3),
            distance: fennecpace_core::units::Distance::from_metres(0),
        };
        // Seconds 4, 5 and 6: 140, 150, 160 bpm; the sample at the lap start belongs to lap 1.
        assert_eq!(lap(&second, &samples).avg_hr, 150);
        assert_eq!(lap(&second, &[]).avg_hr, 0);
    }

    #[test]
    fn date_of_the_largest_time_does_not_panic() {
        assert!(!date(UnixMillis(u64::MAX)).is_empty());
    }
}
