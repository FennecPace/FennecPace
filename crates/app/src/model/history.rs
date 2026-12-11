//! Finished runs: the list the History page shows, the detail of the selected run, and delete
//! with one step of undo.
//!
//! The runs are stored by the driver (`crate::persist::runs`), one file per run. This module
//! holds no I/O: at start the driver hands in the light part of every stored run ([`RunInfo`]:
//! totals and laps, [`History::loaded`]); the sample series of a run is asked for when the run
//! is selected ([`History::want_series`], answered with [`History::series_loaded`]) and only
//! the selected run's series is kept, besides those of the runs recorded in this session.
//!
//! At most [`MAX_RUNS`] runs are kept: when a new run would be one more, the oldest one is
//! dropped (the store deletes its file after saving the new run).

use std::time::Duration;

use fennecpace_core::session::{
    Correction, Lap as RecordedLap, LapTrigger, RunId, RunRecord, Sample, UnixMillis,
};
use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_core::workout::model::WorkoutId;

use super::chart::Chart;
use super::fields;
use super::view::{self, HistoryView, Lap, RunDetail, RunSummary, int};
use super::zones::HrZones;

/// The most runs kept; a new run beyond it drops the oldest.
///
/// 500 runs are more than a year of daily runs. A 2 h run at 1 Hz is 7200 samples, about
/// 220 kB on disk; the list loads only totals and laps, so 500 long runs are read in well under
/// a second on the driver thread while the window is already up, and memory holds one series.
pub const MAX_RUNS: usize = 500;

/// Everything about a stored run except its sample series: what the list and the detail's
/// figures show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunInfo {
    /// Stable identifier.
    pub id: RunId,
    /// Wall clock when the run was opened.
    pub start: UnixMillis,
    /// Wall clock when it was saved.
    pub end: UnixMillis,
    /// "Free run" or the workout name.
    pub name: String,
    /// The workout that was run, if any.
    pub workout: Option<WorkoutId>,
    /// Recorded on the simulated treadmill.
    pub simulated: bool,
    /// Running time, pauses excluded.
    pub moving_time: Duration,
    /// Time spent paused.
    pub paused_time: Duration,
    /// Corrected distance.
    pub distance: Distance,
    /// The correction factor the distances were recorded with.
    pub correction: Correction,
    /// Climb from the machine, metres, if it reported any.
    pub ascent_m: Option<u32>,
    /// Energy from the machine, kcal, if it reported any.
    pub kcal: Option<u32>,
    /// Time without a link during the run.
    pub link_lost: Duration,
    /// Highest measured belt speed.
    pub max_speed: Speed,
    /// Highest measured incline, if any was reported.
    pub max_incline: Option<Incline>,
    /// Mean heart rate of the samples with a reading.
    pub avg_hr: Option<u16>,
    /// Highest heart rate.
    pub max_hr: Option<u16>,
    /// Laps in order.
    pub laps: Vec<RecordedLap>,
    /// The pauses in order; `None` for a run saved before pauses were kept (then only
    /// `paused_time` is known, not when).
    pub pauses: Option<Vec<Pause>>,
}

/// A time the run's timers stood still (paused by the user, the belt standing, the link down,
/// waiting for the start): it began when the moving time was `at` and lasted `length` on the
/// wall clock. The pauses of a run add up to its `paused_time`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Pause {
    /// Moving time when the pause began.
    pub at: Duration,
    /// How long it lasted.
    pub length: Duration,
}

impl RunInfo {
    /// Wall-clock time from opening to saving the run, pauses and link losses included.
    #[must_use]
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.end.0.saturating_sub(self.start.0))
    }

    /// Mean belt speed over the moving time; zero without moving time.
    #[must_use]
    pub fn avg_speed(&self) -> Speed {
        let millis = self.moving_time.as_millis();
        if millis == 0 {
            return Speed::ZERO;
        }
        // m/ms × 3 600 000 = km/h × 1000; in 0.01 km/h: m × 360 000 / ms.
        let centi = u128::from(self.distance.metres()) * 360_000 / millis;
        Speed::from_centi_kmh(u16::try_from(centi).unwrap_or(u16::MAX))
    }
}

/// A run with its full sample series: what is saved and what a later export reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRun {
    /// Totals and laps.
    pub info: RunInfo,
    /// 1 Hz samples in time order.
    pub samples: Vec<Sample>,
}

/// What the app knows about a run besides the recorder's record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunFacts {
    /// Wall clock when the run was opened.
    pub start: UnixMillis,
    /// "Free run" or the workout name.
    pub name: String,
    /// Recorded on the simulated treadmill.
    pub simulated: bool,
    /// Climb from the machine, metres.
    pub ascent_m: Option<u32>,
    /// Energy from the machine, kcal.
    pub kcal: Option<u32>,
    /// Time without a link during the run.
    pub link_lost: Duration,
    /// The pauses in order.
    pub pauses: Vec<Pause>,
}

impl StoredRun {
    /// A finished recording and the facts around it. The end is the record's `updated_at`.
    #[must_use]
    pub fn new(record: RunRecord, facts: RunFacts) -> Self {
        let samples = record.samples;
        let avg = average_hr(&samples);
        let info = RunInfo {
            id: record.id,
            start: UnixMillis(facts.start.0.min(record.updated_at.0)),
            end: record.updated_at,
            name: facts.name,
            workout: record.workout,
            simulated: facts.simulated,
            moving_time: record.summary.active_time,
            paused_time: record.summary.paused_time,
            distance: record.summary.distance,
            correction: record.correction,
            ascent_m: facts.ascent_m,
            kcal: facts.kcal,
            link_lost: facts.link_lost,
            max_speed: samples.iter().map(|s| s.speed).max().unwrap_or(Speed::ZERO),
            max_incline: samples.iter().filter_map(|s| s.incline).max(),
            avg_hr: u16::try_from(avg).ok().filter(|&b| b > 0),
            max_hr: samples
                .iter()
                .filter_map(|s| s.heart_rate)
                .filter(|&b| b > 0)
                .max(),
            laps: record.laps,
            pauses: Some(facts.pauses),
        };
        Self { info, samples }
    }
}

/// Where the sample series of a listed run is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Series {
    /// Not asked for yet.
    NotLoaded,
    /// Asked for; the answer is pending.
    Loading,
    /// In memory.
    Loaded(Vec<Sample>),
    /// The file could not be read: the detail shows the totals without a chart.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    info: RunInfo,
    series: Series,
    /// Recorded in this session: its series stays in memory.
    keep: bool,
}

/// Where the export of the selected run stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
enum Export {
    /// Nothing asked for, or its result was let go.
    #[default]
    Idle,
    /// The driver is writing the file.
    Busy,
    /// Where the file went, or why there is none.
    Done(Result<String, String>),
}

/// The runs, newest first, the selection and the last delete.
#[derive(Debug, Clone, Default)]
pub struct History {
    runs: Vec<Entry>,
    selected: usize,
    /// The last deleted run and its index, for one undo.
    deleted: Option<(usize, Entry)>,
    /// The export of the selected run.
    export: Export,
}

impl History {
    /// Adds a run just recorded at the top and selects it. Returns the run dropped to stay
    /// within [`MAX_RUNS`], if any.
    pub fn add(&mut self, run: StoredRun) -> Option<RunId> {
        self.runs.insert(
            0,
            Entry {
                info: run.info,
                series: Series::Loaded(run.samples),
                keep: true,
            },
        );
        self.selected = 0;
        self.trim()
    }

    /// The stored runs, loaded at start. Runs already listed (recorded before the list came)
    /// stay; the list is sorted newest first and bound to [`MAX_RUNS`]. The selection stays on
    /// its run, or goes to the newest.
    pub fn loaded(&mut self, list: Vec<RunInfo>) {
        let selected = self.runs.get(self.selected).map(|e| e.info.id);
        for info in list {
            if self.runs.iter().all(|e| e.info.id != info.id) {
                self.runs.push(Entry {
                    info,
                    series: Series::NotLoaded,
                    keep: false,
                });
            }
        }
        self.sort();
        let _ = self.trim();
        self.selected = selected.and_then(|id| self.position(id)).unwrap_or(0);
    }

    fn sort(&mut self) {
        self.runs
            .sort_by_key(|e| std::cmp::Reverse((e.info.start, e.info.id)));
    }

    /// Drops the oldest runs beyond [`MAX_RUNS`]; returns the last one dropped.
    fn trim(&mut self) -> Option<RunId> {
        let mut dropped = None;
        while self.runs.len() > MAX_RUNS {
            dropped = self.runs.pop().map(|e| e.info.id);
        }
        if self.selected >= self.runs.len() {
            self.selected = self.runs.len().saturating_sub(1);
        }
        dropped
    }

    fn position(&self, id: RunId) -> Option<usize> {
        self.runs.iter().position(|e| e.info.id == id)
    }

    /// The listed runs, newest first.
    #[must_use]
    pub fn runs(&self) -> Vec<&RunInfo> {
        self.runs.iter().map(|e| &e.info).collect()
    }

    /// How many runs are listed.
    #[must_use]
    pub fn len(&self) -> usize {
        self.runs.len()
    }

    /// Whether no run is listed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.runs.is_empty()
    }

    /// The selected run's samples, if they are in memory.
    #[must_use]
    pub fn selected_samples(&self) -> Option<&[Sample]> {
        match &self.runs.get(self.selected)?.series {
            Series::Loaded(samples) => Some(samples),
            Series::NotLoaded | Series::Loading | Series::Missing => None,
        }
    }

    /// The selected run's id.
    #[must_use]
    pub fn selected(&self) -> Option<RunId> {
        self.runs.get(self.selected).map(|e| e.info.id)
    }

    /// The selected run with its series if that is in memory, for an export, which is then
    /// under way. `None` without a selected run or while an export is under way.
    pub fn start_export(&mut self) -> Option<(RunInfo, Option<Vec<Sample>>)> {
        if self.export == Export::Busy {
            return None;
        }
        let entry = self.runs.get(self.selected)?;
        let samples = match &entry.series {
            Series::Loaded(samples) => Some(samples.clone()),
            Series::NotLoaded | Series::Loading | Series::Missing => None,
        };
        self.export = Export::Busy;
        Some((entry.info.clone(), samples))
    }

    /// The export finished: where the file went, or why there is none.
    pub fn exported(&mut self, result: Result<String, String>) {
        if self.export == Export::Busy {
            self.export = Export::Done(result);
        }
    }

    /// The export's result is let go (its sheet was closed). An export under way goes on.
    pub fn dismiss_export(&mut self) {
        if self.export != Export::Busy {
            self.export = Export::Idle;
        }
    }

    /// Where this run is in the list.
    #[must_use]
    pub fn index_of(&self, id: RunId) -> Option<usize> {
        self.position(id)
    }

    /// The detail of this run, as [`Self::view`] gives it for the selected one. `None` if it
    /// is not listed.
    #[must_use]
    pub fn detail_of(&self, id: RunId, zones: Option<&HrZones>) -> Option<RunDetail> {
        self.position(id)
            .and_then(|i| self.runs.get(i))
            .map(|e| detail(e, zones))
    }

    /// Selects a run; an index outside the list is ignored. The series of other runs that were
    /// loaded from the store are let go.
    pub fn select(&mut self, index: i32) {
        if let Ok(index) = usize::try_from(index)
            && index < self.runs.len()
        {
            if index != self.selected {
                self.dismiss_export();
            }
            self.selected = index;
            for (i, entry) in self.runs.iter_mut().enumerate() {
                if i != index && !entry.keep && matches!(entry.series, Series::Loaded(_)) {
                    entry.series = Series::NotLoaded;
                }
            }
        }
    }

    /// The run whose series should be read now: the selected one, if its series was not asked
    /// for yet. It is then marked as loading, so it is asked for once.
    pub fn want_series(&mut self) -> Option<RunId> {
        let entry = self.runs.get_mut(self.selected)?;
        if entry.series != Series::NotLoaded {
            return None;
        }
        entry.series = Series::Loading;
        Some(entry.info.id)
    }

    /// The series of a run arrived (`None`: it could not be read). An answer for a run that
    /// is no longer listed or no longer waiting is dropped.
    pub fn series_loaded(&mut self, id: RunId, samples: Option<Vec<Sample>>) {
        if let Some(entry) = self.runs.iter_mut().find(|e| e.info.id == id)
            && entry.series == Series::Loading
        {
            entry.series = samples.map_or(Series::Missing, Series::Loaded);
        }
    }

    /// Deletes the run at `index` and keeps it for one undo (an earlier delete can no longer
    /// be undone). The selection, if it was this run, passes to the run now at its index, else
    /// to the previous one; another selection stays on its run. Returns the deleted run's id.
    pub fn delete(&mut self, index: i32) -> Option<RunId> {
        let index = usize::try_from(index)
            .ok()
            .filter(|&i| i < self.runs.len())?;
        let entry = self.runs.remove(index);
        let id = entry.info.id;
        self.deleted = Some((index, entry));
        if self.selected == index {
            self.selected = index.min(self.runs.len().saturating_sub(1));
        } else if self.selected > index {
            self.selected -= 1;
        }
        Some(id)
    }

    /// Puts the last deleted run back at its place and selects it. Returns its id.
    pub fn undo_delete(&mut self) -> Option<RunId> {
        let (index, entry) = self.deleted.take()?;
        let id = entry.info.id;
        let index = index.min(self.runs.len());
        self.runs.insert(index, entry);
        self.selected = index;
        Some(id)
    }

    /// Hides the undo notice; the delete stays. Whether there was one.
    pub fn dismiss_undo(&mut self) -> bool {
        self.deleted.take().is_some()
    }

    /// Deletes every run, without undo. Whether there was anything to delete.
    pub fn delete_all(&mut self) -> bool {
        let any = !self.runs.is_empty() || self.deleted.is_some();
        self.runs.clear();
        self.deleted = None;
        self.selected = 0;
        any
    }

    /// The undo notice, "" when none.
    #[must_use]
    pub fn undo_text(&self) -> String {
        self.deleted
            .as_ref()
            .map_or_else(String::new, |(_, e)| format!("Deleted “{}”", e.info.name))
    }

    /// The `History` global. `zones`: the heart-rate zones while the feature is on, for the
    /// time in zones of the selected run.
    #[must_use]
    pub fn view(&self, zones: Option<&HrZones>) -> HistoryView {
        HistoryView {
            runs: self.runs.iter().map(|e| summary(&e.info)).collect(),
            selected_index: int(self.selected),
            detail: self
                .runs
                .get(self.selected)
                .map(|e| detail(e, zones))
                .unwrap_or_default(),
            undo_text: self.undo_text(),
            export_busy: self.export == Export::Busy,
            export_ok: matches!(self.export, Export::Done(Ok(_))),
            export_message: match &self.export {
                Export::Done(Ok(text) | Err(text)) => text.clone(),
                Export::Idle | Export::Busy => String::new(),
            },
        }
    }
}

fn summary(run: &RunInfo) -> RunSummary {
    RunSummary {
        id: format!("{:032x}", run.id.as_u128()),
        date: date(run.start),
        name: run.name.clone(),
        distance_m: int(run.distance.metres()),
        duration_s: view::secs(run.moving_time),
        avg_hr: run.avg_hr.map_or(0, i32::from),
        note: if run.link_lost.is_zero() {
            String::new()
        } else {
            format!("link lost {}", fields::time_text(run.link_lost))
        },
        simulated: run.simulated,
    }
}

fn detail(entry: &Entry, zones: Option<&HrZones>) -> RunDetail {
    let run = &entry.info;
    let samples: &[Sample] = match &entry.series {
        Series::Loaded(samples) => samples,
        Series::NotLoaded | Series::Loading | Series::Missing => &[],
    };
    let mut chart = Chart::default();
    for sample in samples {
        chart.sample(
            sample.time,
            int(sample.speed.centi_kmh()),
            sample.incline.map_or(0, |i| int(i.deci_percent())),
            sample.heart_rate,
        );
    }
    for lap in &run.laps {
        chart.lap(
            lap.start.saturating_add(lap.time),
            int(lap.index).saturating_add(1),
        );
    }
    let has_hr = samples.iter().any(|s| s.heart_rate.is_some_and(|b| b > 0));
    RunDetail {
        title: format!("{} · {}", date(run.start), run.name),
        distance_m: int(run.distance.metres()),
        duration_s: view::secs(run.moving_time),
        elapsed_s: view::secs(run.elapsed()),
        avg_hr: run.avg_hr.map_or(0, i32::from),
        max_hr: run.max_hr.map_or(0, i32::from),
        kcal: int(run.kcal.unwrap_or(0)),
        climb_m: int(run.ascent_m.unwrap_or(0)),
        laps: run.laps.iter().map(|l| lap(l, samples)).collect(),
        chart: chart.points().to_vec(),
        markers: chart.markers(),
        max_speed: int(run.max_speed.centi_kmh()),
        max_incline: run.max_incline.map_or(0, |i| int(i.deci_percent())).max(0),
        zone_times: match zones {
            Some(zones) if has_hr => {
                zones.time_in_zones(samples.iter().map(|s| (s.time, s.heart_rate)))
            }
            _ => Vec::new(),
        },
        loading: matches!(entry.series, Series::NotLoaded | Series::Loading),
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

#[cfg(test)]
mod store_tests {
    use super::*;

    fn info(n: u64) -> RunInfo {
        RunInfo {
            id: RunId::from_u128(u128::from(n)),
            start: UnixMillis(n * 1000),
            end: UnixMillis(n * 1000 + 500),
            name: format!("Run {n}"),
            workout: None,
            simulated: false,
            moving_time: Duration::ZERO,
            paused_time: Duration::ZERO,
            distance: Distance::ZERO,
            correction: Correction::NONE,
            ascent_m: None,
            kcal: None,
            link_lost: Duration::ZERO,
            max_speed: Speed::ZERO,
            max_incline: None,
            avg_hr: None,
            max_hr: None,
            laps: Vec::new(),
            pauses: Some(Vec::new()),
        }
    }

    fn stored(n: u64) -> StoredRun {
        StoredRun {
            info: info(n),
            samples: Vec::new(),
        }
    }

    #[test]
    fn the_limit_holds_and_one_more_drops_the_oldest() {
        let mut history = History::default();
        history.loaded((0..MAX_RUNS as u64).map(info).collect());
        assert_eq!(history.len(), MAX_RUNS);
        let dropped = history.add(stored(100_000));
        assert_eq!(dropped, Some(RunId::from_u128(0)), "the oldest");
        assert_eq!(history.len(), MAX_RUNS);
        assert_eq!(history.selected(), Some(RunId::from_u128(100_000)));
        // A list longer than the limit keeps the newest.
        let mut history = History::default();
        history.loaded((0..=MAX_RUNS as u64).map(info).collect());
        assert_eq!(history.len(), MAX_RUNS);
        assert!(history.runs().iter().all(|r| r.id != RunId::from_u128(0)));
    }

    #[test]
    fn an_empty_history_has_an_empty_view() {
        let mut history = History::default();
        history.loaded(Vec::new());
        assert!(history.is_empty());
        assert_eq!(history.want_series(), None);
        assert_eq!(history.delete(0), None);
        assert_eq!(history.undo_delete(), None);
        assert!(!history.delete_all());
        let view = history.view(None);
        assert!(view.runs.is_empty());
        assert_eq!(view.detail, RunDetail::default());
    }

    #[test]
    fn a_stored_run_without_heart_rate_has_none() {
        let record = RunRecord {
            id: RunId::from_u128(1),
            updated_at: UnixMillis(10_000),
            deleted: false,
            workout: None,
            correction: Correction::NONE,
            samples: Vec::new(),
            laps: Vec::new(),
            summary: fennecpace_core::session::Summary {
                active_time: Duration::ZERO,
                paused_time: Duration::ZERO,
                distance: Distance::ZERO,
                average_pace: None,
                laps: 0,
            },
        };
        let run = StoredRun::new(
            record,
            RunFacts {
                // After the end (a clock step): the start is clamped to the end.
                start: UnixMillis(20_000),
                name: "Free run".to_owned(),
                simulated: false,
                ascent_m: None,
                kcal: None,
                link_lost: Duration::ZERO,
                pauses: Vec::new(),
            },
        );
        assert_eq!(run.info.avg_hr, None);
        assert_eq!(run.info.max_hr, None);
        assert_eq!(run.info.max_speed, Speed::ZERO);
        assert_eq!(run.info.start, UnixMillis(10_000));
        assert_eq!(run.info.elapsed(), Duration::ZERO);
        assert_eq!(run.info.avg_speed(), Speed::ZERO);
    }

    #[test]
    fn a_late_series_answer_is_dropped() {
        let mut history = History::default();
        history.loaded(vec![info(1), info(2)]);
        assert_eq!(history.want_series(), Some(RunId::from_u128(2)));
        // Not waiting for run 1: its answer is ignored.
        history.series_loaded(RunId::from_u128(1), Some(Vec::new()));
        history.select(1);
        assert_eq!(history.selected_samples(), None);
        assert_eq!(history.want_series(), Some(RunId::from_u128(1)));
    }
}
