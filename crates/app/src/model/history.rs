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

use std::cell::RefCell;
use std::time::Duration;

use fennecpace_core::session::{
    Correction, Lap as RecordedLap, LapTrigger, RunId, RunRecord, Sample, UnixMillis,
};
use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_core::workout::model::{Block, Workout, WorkoutId};

use super::chart::Chart;
use super::fields;
use super::local_time::{self, UtcOffset};
use super::run_steps;
use super::toasts::UNDO_LIFETIME;
use super::view::{self, HistoryView, Lap, ReplayView, RunDetail, RunSummary, int};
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
    /// Offset of local time from UTC at `start`, where the run was recorded: its dates and
    /// file names are in that local time. `None`: not known (UTC is shown, marked as such).
    pub utc_offset: Option<UtcOffset>,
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
    /// The workout as it was started; `None` for a free run and for a run saved before plans
    /// were kept.
    pub plan: Option<RunPlan>,
    /// Read from a run file ([`crate::run_file`]), not recorded here.
    pub imported: bool,
}

/// The plan of a run: the workout as it was started (pace zones already turned into the
/// speeds of that day) and how far the run got in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPlan {
    /// The workout's blocks.
    pub blocks: Vec<Block>,
    /// Steps that ended; the step a Stop cut short counts as ended.
    pub steps_done: u64,
    /// Steps of the whole plan, repeats written out.
    pub steps: u64,
    /// The run reached the end of the plan.
    pub completed: bool,
}

impl RunPlan {
    /// How far the run got, for the plan's panel: "all 12 steps done".
    #[must_use]
    pub fn note(&self) -> String {
        if self.completed {
            format!("all {} steps done", self.steps)
        } else {
            // The step a Stop cut short counts as ended in the engine.
            format!(
                "stopped in step {} of {}",
                self.steps_done.max(1),
                self.steps
            )
        }
    }

    /// The plan's chart, as the workout editor draws it.
    #[must_use]
    pub fn bars(&self, name: &str) -> Vec<view::ProfileBar> {
        super::workouts::profile(&self.workout(name), super::EXACT_SPEED)
    }

    /// The plan as a workout of its own, not one of the library's.
    fn workout(&self, name: &str) -> Workout {
        Workout {
            id: WorkoutId::from_u128(0),
            name: name.to_owned(),
            blocks: self.blocks.clone(),
        }
    }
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
    /// Offset of local time from UTC when it was opened, if the platform told one.
    pub utc_offset: Option<UtcOffset>,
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
    /// The workout as it was started, after a workout.
    pub plan: Option<RunPlan>,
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
            utc_offset: facts.utc_offset,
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
            plan: facts.plan,
            imported: false,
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
    /// The driver is writing the file of this run.
    Busy(RunId),
    /// Where this run's file went, or why there is none. Shown with that run only: another may
    /// have been selected meanwhile.
    Done(RunId, Result<String, String>),
}

/// Replay speed in hundredths: 100 is real time.
pub const REPLAY_RATE_NORMAL: u32 = 100;
/// Slowest replay, 0.25x.
pub const REPLAY_RATE_MIN: u32 = 25;
/// Fastest replay, 3.00x.
pub const REPLAY_RATE_MAX: u32 = 300;

/// This close after the start of a lap, the replay's jump back goes to the lap before.
const REPLAY_JUMP_GRACE: Duration = Duration::from_secs(2);

/// The plan's step the run was in at `at`, of a recording that ends at `end`. How long a step
/// lasted is what was recorded (a skipped step was short), not what was planned. The default
/// (no step) without a plan.
fn replay_step(run: &RunInfo, at: Duration, end: Duration) -> view::ReplayStep {
    let Some(plan) = run.plan.as_ref() else {
        return view::ReplayStep::default();
    };
    let bars = plan.bars(&run.name);
    let ends: Vec<Duration> = run
        .laps
        .iter()
        .filter(|l| l.trigger == LapTrigger::Step)
        .map(|l| l.start.saturating_add(l.time))
        .collect();
    // A round added on the way is not in the kept plan, and a step skipped before it began left
    // no lap: then nobody knows which step a lap was, and no step is better than a wrong one.
    let firsts: Vec<usize> = (0..bars.len()).filter(|&i| bars[i].piece == 0).collect();
    if u64::try_from(firsts.len()) != Ok(plan.steps)
        || u64::try_from(ends.len()) != Ok(plan.steps_done)
    {
        return view::ReplayStep::default();
    }
    let last = usize::try_from(plan.steps)
        .unwrap_or(usize::MAX)
        .saturating_sub(1);
    let index = ends.partition_point(|e| *e <= at).min(last);
    let from = index
        .checked_sub(1)
        .and_then(|i| ends.get(i))
        .copied()
        .unwrap_or(Duration::ZERO);
    let to = ends.get(index).copied().unwrap_or(end).max(from);
    let first = firsts.get(index).copied().unwrap_or(0);
    let bar = bars.get(first);
    let length = to.saturating_sub(from).as_millis();
    let into = at.saturating_sub(from).as_millis().min(length);
    // Where in the step's bars: they are equally wide.
    let pieces = firsts.get(index + 1).copied().unwrap_or(bars.len()) - first;
    let share = (into * 1000).checked_div(length).unwrap_or(1000) * pieces as u128;
    let piece = usize::try_from(share / 1000)
        .unwrap_or(0)
        .min(pieces.saturating_sub(1));
    view::ReplayStep {
        bar: int(first + piece),
        bar_done: int((share - piece as u128 * 1000).min(1000)),
        number: int(index).saturating_add(1),
        count: int(plan.steps),
        kind: bar.map(|b| b.kind).unwrap_or_default(),
        speed: bar.map_or(0, |b| b.speed),
        left_s: view::secs(to.saturating_sub(at)),
        done: int((into * 1000).checked_div(length).unwrap_or(1000)),
    }
}

/// The whole second at or after `at`. The replay is sought by whole seconds: a jump to a lap
/// that starts within one has to land in that lap, not before it.
fn up_to_second(at: Duration) -> i32 {
    view::secs(at.saturating_add(Duration::from_millis(999)))
}

/// Why a run file's run did not go into the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportRefused {
    /// The same run is listed.
    Listed,
    /// The list holds [`MAX_RUNS`]: another run would push out the oldest.
    Full,
}

/// The replay of one run: a recorded run played back on its chart. It only reads the
/// recording; nothing of it reaches a treadmill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Replay {
    run: RunId,
    /// The moment shown, in the run's active time.
    at: Duration,
    playing: bool,
    /// Speed in hundredths, [`REPLAY_RATE_MIN`] to [`REPLAY_RATE_MAX`].
    rate: u32,
}

/// The runs, newest first, the selection and the last delete.
#[derive(Debug, Clone, Default)]
pub struct History {
    runs: Vec<Entry>,
    selected: usize,
    /// The last deleted run, for one undo.
    deleted: Option<Entry>,
    /// How long ago that was; the undo ends at [`UNDO_LIFETIME`].
    deleted_age: Duration,
    /// The export of the selected run.
    export: Export,
    /// The replay of a run, if one is open.
    replay: Option<Replay>,
    /// The detail last built. The view is made several times a second, the detail walks the
    /// whole recording.
    shown: RefCell<Option<Shown>>,
    /// More than [`MAX_RUNS`] are kept, see [`History::keep_all`].
    keep_all: bool,
}

/// A built detail with everything it was made from.
#[derive(Debug, Clone)]
struct Shown {
    info: RunInfo,
    /// `None` while the series is not there.
    samples: Option<usize>,
    loading: bool,
    zones: Option<HrZones>,
    detail: RunDetail,
}

impl History {
    /// Whether every run is kept, as while the device is in sync with a server, or only the
    /// newest [`MAX_RUNS`].
    pub const fn keep_all(&mut self, on: bool) {
        self.keep_all = on;
    }

    const fn limit(&self) -> usize {
        if self.keep_all { usize::MAX } else { MAX_RUNS }
    }

    /// Takes a run out of the list because it was deleted on another device: no undo, and the
    /// selection stays on its run, or goes to the one now at its place.
    pub fn remove(&mut self, id: RunId) {
        let Some(at) = self.position(id) else {
            return;
        };
        self.runs.remove(at);
        if at < self.selected || self.selected >= self.runs.len() {
            self.selected = self.selected.saturating_sub(1);
        }
        self.dismiss_export();
    }

    /// The detail of `entry`, built again only when something it shows has changed.
    fn detail(&self, entry: &Entry, zones: Option<&HrZones>) -> RunDetail {
        let samples = match &entry.series {
            Series::Loaded(samples) => Some(samples.len()),
            Series::NotLoaded | Series::Loading | Series::Missing => None,
        };
        let loading = matches!(entry.series, Series::NotLoaded | Series::Loading);
        let mut shown = self.shown.borrow_mut();
        if let Some(shown) = shown.as_ref()
            && shown.samples == samples
            && shown.loading == loading
            && shown.zones.as_ref() == zones
            && shown.info == entry.info
        {
            return shown.detail.clone();
        }
        let detail = detail(entry, zones);
        *shown = Some(Shown {
            info: entry.info.clone(),
            samples,
            loading,
            zones: zones.copied(),
            detail: detail.clone(),
        });
        detail
    }

    /// Adds a run just recorded at the top and selects it. Returns the run dropped to stay
    /// within [`MAX_RUNS`], if any.
    pub fn add(&mut self, run: StoredRun) -> Option<RunId> {
        // An export's result on screen is of the run selected until now.
        self.dismiss_export();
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

    /// Adds a run read from a run file at its place by start time and selects it. An undo of
    /// the same run's delete is let go: the run is back already.
    ///
    /// # Errors
    ///
    /// The run is listed already, or the list is full; nothing changes.
    pub fn import(&mut self, run: StoredRun) -> Result<(), ImportRefused> {
        let id = run.info.id;
        if self.position(id).is_some() {
            return Err(ImportRefused::Listed);
        }
        if self.runs.len() >= self.limit() {
            return Err(ImportRefused::Full);
        }
        if self.deleted.as_ref().is_some_and(|e| e.info.id == id) {
            self.deleted = None;
        }
        self.dismiss_export();
        self.runs.push(Entry {
            info: run.info,
            series: Series::Loaded(run.samples),
            keep: true,
        });
        self.sort();
        if let Some(at) = self.position(id) {
            self.selected = at;
        }
        Ok(())
    }

    /// The stored runs, loaded at start. Runs already listed (recorded before the list came)
    /// stay; the list is sorted newest first and bound to [`MAX_RUNS`]. The selection stays on
    /// its run, or goes to the newest.
    pub fn loaded(&mut self, list: Vec<RunInfo>) {
        let selected = self.runs.get(self.selected).map(|e| e.info.id);
        for info in list {
            if self.deleted.as_ref().is_some_and(|e| e.info.id == info.id) {
                // Back already: nothing to undo.
                self.deleted = None;
            }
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
        while self.runs.len() > self.limit() {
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

    /// Where the selected run's recording ends, with its series in memory.
    fn replay_end(&self) -> Option<Duration> {
        self.selected_samples()?.last().map(|s| s.time)
    }

    /// The replay, if it is the selected run's.
    fn replay_mut(&mut self) -> Option<&mut Replay> {
        let selected = self.selected();
        self.replay.as_mut().filter(|r| Some(r.run) == selected)
    }

    /// Starts the replay of the selected run from its beginning, playing. Nothing without a
    /// recording in memory.
    pub fn replay_open(&mut self) {
        let (Some(run), Some(end)) = (self.selected(), self.replay_end()) else {
            return;
        };
        if !end.is_zero() {
            self.replay = Some(Replay {
                run,
                at: Duration::ZERO,
                playing: true,
                rate: REPLAY_RATE_NORMAL,
            });
        }
    }

    /// Ends the replay.
    pub const fn replay_close(&mut self) {
        self.replay = None;
    }

    /// Play or pause. Play at the end starts over.
    pub fn replay_play(&mut self, on: bool) {
        let Some(end) = self.replay_end() else {
            return;
        };
        if let Some(replay) = self.replay_mut() {
            if on && replay.at >= end {
                replay.at = Duration::ZERO;
            }
            replay.playing = on;
        }
    }

    /// Sets the speed (hundredths), held to its range.
    pub fn replay_rate(&mut self, rate: i32) {
        if let Some(replay) = self.replay_mut() {
            replay.rate = u32::try_from(rate)
                .unwrap_or(0)
                .clamp(REPLAY_RATE_MIN, REPLAY_RATE_MAX);
        }
    }

    /// Changes the speed to the next multiple of `step` (hundredths) up or down, held to its
    /// range.
    pub fn replay_rate_step(&mut self, step: i32) {
        let Some(replay) = self.replay_mut() else {
            return;
        };
        let size = step.unsigned_abs().max(1);
        let rate = match step.signum() {
            1 => (replay.rate / size).saturating_add(1).saturating_mul(size),
            -1 => replay.rate.saturating_sub(1) / size * size,
            _ => replay.rate,
        };
        replay.rate = rate.clamp(REPLAY_RATE_MIN, REPLAY_RATE_MAX);
    }

    /// Jumps to `second` of the run, held to its start and end; playing or paused as before,
    /// paused at the end.
    pub fn replay_seek(&mut self, second: i32) {
        let Some(end) = self.replay_end() else {
            return;
        };
        if let Some(replay) = self.replay_mut() {
            replay.at = Duration::from_secs(u64::try_from(second).unwrap_or(0)).min(end);
            if replay.at >= end {
                replay.playing = false;
            }
        }
    }

    /// Time passed: a playing replay moves on by `elapsed` times its speed and pauses at the
    /// end. A replay of a run that is no longer selected ends.
    pub fn replay_tick(&mut self, elapsed: Duration) {
        let Some(replay) = self.replay else {
            return;
        };
        if Some(replay.run) != self.selected() {
            self.replay = None;
            return;
        }
        let Some(end) = self.replay_end() else {
            return;
        };
        if let Some(replay) = self.replay.as_mut().filter(|r| r.playing) {
            replay.at = replay
                .at
                .saturating_add(elapsed.saturating_mul(replay.rate) / REPLAY_RATE_NORMAL)
                .min(end);
            replay.playing = replay.at < end;
        }
    }

    /// The replay as the History shows it: the recorded values at its moment.
    fn replay_view(&self) -> ReplayView {
        let Some(replay) = self.replay.filter(|r| Some(r.run) == self.selected()) else {
            return ReplayView::default();
        };
        let (Some(entry), Some(samples)) = (self.runs.get(self.selected), self.selected_samples())
        else {
            return ReplayView::default();
        };
        // Samples are in time order: the last one at or before the moment.
        let index = samples
            .partition_point(|s| s.time <= replay.at)
            .saturating_sub(1);
        let Some(sample) = samples.get(index) else {
            return ReplayView::default();
        };
        let end = samples.last().map_or(Duration::ZERO, |s| s.time);
        let laps = &entry.info.laps;
        // Where laps (a workout's steps are laps too) begin, for the jumps. A jump back within
        // the first seconds of a lap goes to the lap before it.
        let previous = laps
            .iter()
            .map(|l| l.start)
            .filter(|start| start.saturating_add(REPLAY_JUMP_GRACE) < replay.at)
            .max()
            .unwrap_or(Duration::ZERO);
        let next = laps
            .iter()
            .map(|l| l.start)
            .filter(|start| *start > replay.at)
            .min()
            .unwrap_or(end);
        ReplayView {
            step: replay_step(&entry.info, replay.at, end),
            previous_s: up_to_second(previous),
            next_s: up_to_second(next),
            open: true,
            playing: replay.playing,
            rate: int(replay.rate),
            at_ms: view::millis(replay.at),
            end_s: view::secs(end),
            distance_m: int(sample.distance.metres()),
            speed: int(sample.speed.centi_kmh()),
            incline: sample.incline.map_or(0, |i| int(i.deci_percent())),
            hr: sample.heart_rate.map_or(0, i32::from),
        }
    }

    /// The selected run's id.
    #[must_use]
    pub fn selected(&self) -> Option<RunId> {
        self.runs.get(self.selected).map(|e| e.info.id)
    }

    /// Whether [`Self::selected_as_workout`] has something to give.
    #[must_use]
    pub fn selected_moved(&self) -> bool {
        self.selected_samples().is_some_and(run_steps::moved)
    }

    /// The selected run as a workout that repeats it as it was done ([`run_steps`]); `None`
    /// while its series is not in memory, and for a run in which the belt never moved.
    #[must_use]
    pub fn selected_as_workout(&self) -> Option<Workout> {
        let blocks = run_steps::steps(self.selected_samples()?, crate::workout_file::MAX_STEPS);
        let info = &self.runs.get(self.selected)?.info;
        (!blocks.is_empty()).then(|| Workout {
            id: WorkoutId::from_u128(0),
            name: info.name.clone(),
            blocks,
        })
    }

    /// The selected run with its series if that is in memory, for an export, which is then
    /// under way. `None` without a selected run or while an export is under way.
    pub fn start_export(&mut self) -> Option<(RunInfo, Option<Vec<Sample>>)> {
        if self.exporting() {
            return None;
        }
        let entry = self.runs.get(self.selected)?;
        let samples = match &entry.series {
            Series::Loaded(samples) => Some(samples.clone()),
            Series::NotLoaded | Series::Loading | Series::Missing => None,
        };
        self.export = Export::Busy(entry.info.id);
        Some((entry.info.clone(), samples))
    }

    /// The export finished: where the file went, or why there is none.
    pub fn exported(&mut self, result: Result<String, String>) {
        if let Export::Busy(id) = self.export {
            self.export = Export::Done(id, result);
        }
    }

    /// Whether a file is being written.
    const fn exporting(&self) -> bool {
        matches!(self.export, Export::Busy(_))
    }

    /// The user cancelled the "Save as" dialog: nothing was written, nothing to show.
    pub fn export_cancelled(&mut self) {
        if self.exporting() {
            self.export = Export::Idle;
        }
    }

    /// The export's result is let go (its sheet was closed). An export under way goes on.
    pub fn dismiss_export(&mut self) {
        if !self.exporting() {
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
            .map(|e| self.detail(e, zones))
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
        let mut entry = self.runs.remove(index);
        let id = entry.info.id;
        if entry.series == Series::Loading {
            // The answer finds no such run and is dropped: after an undo it is asked for again.
            entry.series = Series::NotLoaded;
        }
        self.deleted = Some(entry);
        self.deleted_age = Duration::ZERO;
        if self.selected == index {
            self.dismiss_export();
            self.selected = index.min(self.runs.len().saturating_sub(1));
        } else if self.selected > index {
            self.selected -= 1;
        }
        Some(id)
    }

    /// Puts the last deleted run back at its place by start time (a run may have been added
    /// since) and selects it; the list stays bound to [`MAX_RUNS`]. Returns its id.
    pub fn undo_delete(&mut self) -> Option<RunId> {
        let entry = self.deleted.take()?;
        let id = entry.info.id;
        self.dismiss_export();
        self.runs.push(entry);
        self.sort();
        let _ = self.trim();
        self.selected = self.position(id).unwrap_or(0);
        Some(id)
    }

    /// Whether a deleted run can still be brought back.
    #[must_use]
    pub const fn can_undo(&self) -> bool {
        self.deleted.is_some()
    }

    /// Hides the undo notice; the delete stays. Whether there was one.
    pub fn dismiss_undo(&mut self) -> bool {
        self.deleted.take().is_some()
    }

    /// Time passes. Whether the undo notice went because it is [`UNDO_LIFETIME`] old.
    pub fn undo_tick(&mut self, elapsed: Duration) -> bool {
        self.deleted_age = self.deleted_age.saturating_add(elapsed);
        self.deleted_age >= UNDO_LIFETIME && self.dismiss_undo()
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
            .map_or_else(String::new, |e| format!("Deleted “{}”", e.info.name))
    }

    /// The `History` global. `zones`: the heart-rate zones while the feature is on, for the
    /// time in zones of the selected run.
    #[must_use]
    pub fn view(&self, zones: Option<&HrZones>) -> HistoryView {
        let detail = self
            .runs
            .get(self.selected)
            .map(|e| self.detail(e, zones))
            .unwrap_or_default();
        let exported = match &self.export {
            Export::Done(id, result) if self.selected() == Some(*id) => Some(result),
            _ => None,
        };
        HistoryView {
            replay: self.replay_view(),
            runs: self.runs.iter().map(|e| summary(&e.info)).collect(),
            selected_index: int(self.selected),
            detail,
            undo_text: self.undo_text(),
            export_busy: self.exporting(),
            export_ok: matches!(exported, Some(Ok(_))),
            export_message: match exported {
                Some(Ok(text) | Err(text)) => text.clone(),
                None => String::new(),
            },
            can_export_zwo: false,
        }
    }
}

fn summary(run: &RunInfo) -> RunSummary {
    RunSummary {
        id: format!("{:032x}", run.id.as_u128()),
        date: local_time::date(run.start, run.utc_offset),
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
        imported: run.imported,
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
    let plan = run
        .plan
        .as_ref()
        .map(|p| p.bars(&run.name))
        .unwrap_or_default();
    RunDetail {
        plan_peak: plan.iter().map(|b| b.speed).max().unwrap_or(0),
        plan_note: run.plan.as_ref().map_or_else(String::new, RunPlan::note),
        plan,
        title: format!(
            "{} · {}",
            local_time::date(run.start, run.utc_offset),
            run.name
        ),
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

#[cfg(test)]
mod tests {
    use super::*;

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
}

#[cfg(test)]
mod store_tests {
    use super::*;

    fn info(n: u64) -> RunInfo {
        RunInfo {
            plan: None,
            imported: false,
            id: RunId::from_u128(u128::from(n)),
            start: UnixMillis(n * 1000),
            utc_offset: None,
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
    fn the_kept_detail_follows_the_run_its_series_and_the_zones() {
        let mut history = History::default();
        history.loaded(vec![info(1), info(2)]);
        let first = history.view(None).detail;
        assert!(first.loading);
        assert_eq!(history.view(None).detail, first, "asked again");

        history.select(1);
        let second = history.view(None).detail;
        assert_ne!(second.title, first.title);

        let id = RunId::from_u128(if first.title.contains("Run 1") { 2 } else { 1 });
        assert_eq!(history.want_series(), Some(id), "not loaded yet");
        let samples = (1..=60u16)
            .map(|n| Sample {
                time: Duration::from_secs(u64::from(n)),
                distance: Distance::ZERO,
                speed: Speed::ZERO,
                incline: None,
                heart_rate: Some(150),
            })
            .collect();
        history.series_loaded(id, Some(samples));
        let loaded = history.view(None).detail;
        assert!(!loaded.loading);
        assert!(!loaded.chart.is_empty());
        assert!(loaded.zone_times.is_empty());

        let zones = HrZones::default();
        assert!(!history.view(Some(&zones)).detail.zone_times.is_empty());
        assert!(history.view(None).detail.zone_times.is_empty());
    }

    #[test]
    fn an_undo_puts_the_run_at_its_place_among_runs_added_since() {
        let mut history = History::default();
        history.loaded(vec![info(1), info(2), info(3)]);
        assert_eq!(history.delete(0), Some(RunId::from_u128(3)));
        assert_eq!(history.add(stored(4)), None);
        assert_eq!(history.undo_delete(), Some(RunId::from_u128(3)));
        let ids: Vec<_> = history.runs().iter().map(|r| r.id.as_u128()).collect();
        assert_eq!(ids, [4, 3, 2, 1]);
        assert_eq!(history.selected(), Some(RunId::from_u128(3)));
    }

    #[test]
    fn an_undo_never_lists_more_than_the_limit() {
        let mut history = History::default();
        history.loaded((0..MAX_RUNS as u64).map(info).collect());
        assert!(history.delete(0).is_some());
        assert_eq!(history.add(stored(100_000)), None);
        assert!(history.undo_delete().is_some());
        assert_eq!(history.len(), MAX_RUNS);
    }

    #[test]
    fn a_run_deleted_while_its_series_was_read_asks_again_after_the_undo() {
        let mut history = History::default();
        history.loaded(vec![info(1)]);
        let id = RunId::from_u128(1);
        assert_eq!(history.want_series(), Some(id));
        assert_eq!(history.delete(0), Some(id));
        history.series_loaded(id, Some(Vec::new()));
        assert_eq!(history.undo_delete(), Some(id));
        assert_eq!(history.want_series(), Some(id));
    }

    #[test]
    fn a_new_run_lets_the_export_result_of_another_go() {
        let mut history = History::default();
        history.loaded(vec![info(1)]);
        assert!(history.start_export().is_some());
        history.exported(Ok("Saved".to_owned()));
        assert!(history.view(None).export_ok);
        let _ = history.add(stored(2));
        assert_eq!(history.view(None).export_message, "");
    }

    #[test]
    fn an_export_that_ends_after_another_run_was_selected_shows_with_its_own_run_only() {
        let mut history = History::default();
        history.loaded(vec![info(2), info(1)]);
        assert!(history.start_export().is_some());
        history.select(1);
        // One file at a time.
        assert!(history.view(None).export_busy);
        assert!(history.start_export().is_none());
        history.exported(Ok("Saved".to_owned()));
        let view = history.view(None);
        assert!(!view.export_busy && !view.export_ok);
        assert_eq!(view.export_message, "");
        assert!(history.start_export().is_some());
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
                plan: None,
                // After the end (a clock step): the start is clamped to the end.
                start: UnixMillis(20_000),
                utc_offset: None,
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
