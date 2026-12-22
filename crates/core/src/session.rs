//! Recording of a run: samples and laps.
//!
//! Sans-IO like the engine: the caller feeds [`Recorder::tick`] with the time since the last tick
//! and the latest machine [`Reading`]; [`Recorder::lap`] closes a lap by hand or for a workout
//! step; [`Recorder::finish`] turns the recording into a [`RunRecord`]. Storage is out of scope:
//! the record is what the local store saves.
//!
//! - **Samples** at most once per second of running time (1 Hz): the first tick at or after each
//!   whole second records one sample with the latest reading. Long ticks record one sample, not
//!   one per second they span.
//! - **Distance** comes from the machine's reported total, never from app-side integration. As in
//!   the engine, forward deltas are summed: a value going backwards is a new baseline, and
//!   distance reported while paused is not counted.
//! - **Speed correction factor**: an integer ratio applied to every recorded distance (samples,
//!   laps, summary) and so to every pace derived from it. Sample speeds stay as the machine
//!   reported them; the factor is stored in the record so raw values can be recovered.
//! - **Laps**: in a workout the caller closes one lap per step ([`LapTrigger::Step`]) and auto lap
//!   is off (each step is already a lap). In a free run auto lap closes a lap every N metres of
//!   corrected distance (default 1000 m); a manual lap restarts the auto lap distance. A lap that
//!   overshoots its boundary carries the extra metres into the next lap; a jump over several
//!   boundaries in one tick closes one lap of several whole lap distances. Lap time is cut at the
//!   tick that reaches the boundary.
//! - **Pause**: time while paused counts as paused time only; no samples, no distance.

use std::num::NonZeroU32;
use std::time::Duration;

use crate::units::{Distance, Incline, Pace, Speed};
use crate::workout::model::WorkoutId;

/// Identifier of a recorded run: a 128-bit UUID value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunId(u128);

impl RunId {
    /// Wraps a UUID value.
    #[must_use]
    pub const fn from_u128(uuid: u128) -> Self {
        Self(uuid)
    }

    /// Returns the UUID value.
    #[must_use]
    pub const fn as_u128(self) -> u128 {
        self.0
    }
}

/// A wall-clock time supplied by the caller, in milliseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UnixMillis(pub u64);

/// Speed correction factor as an integer ratio: recorded distance = reported × numerator /
/// denominator. `1035 / 1000` means the belt runs 3.5 % longer than the machine reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Correction {
    numerator: NonZeroU32,
    denominator: NonZeroU32,
}

impl Correction {
    /// No correction.
    pub const NONE: Self = Self {
        numerator: NonZeroU32::MIN,
        denominator: NonZeroU32::MIN,
    };

    /// A factor of `numerator / denominator`. `None` if either is zero.
    #[must_use]
    pub const fn new(numerator: u32, denominator: u32) -> Option<Self> {
        match (NonZeroU32::new(numerator), NonZeroU32::new(denominator)) {
            (Some(numerator), Some(denominator)) => Some(Self {
                numerator,
                denominator,
            }),
            _ => None,
        }
    }

    /// The numerator.
    #[must_use]
    pub const fn numerator(self) -> u32 {
        self.numerator.get()
    }

    /// The denominator.
    #[must_use]
    pub const fn denominator(self) -> u32 {
        self.denominator.get()
    }

    /// Applies the factor to `metres`, rounding down and saturating at [`u32::MAX`].
    #[must_use]
    pub fn apply(self, metres: u32) -> u32 {
        let scaled =
            u64::from(metres) * u64::from(self.numerator.get()) / u64::from(self.denominator.get());
        u32::try_from(scaled).unwrap_or(u32::MAX)
    }
}

impl Default for Correction {
    fn default() -> Self {
        Self::NONE
    }
}

/// Recorder settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RecorderConfig {
    /// Auto lap distance (corrected metres). `None` or zero: off. Off during workouts.
    pub auto_lap: Option<Distance>,
    /// Speed correction factor.
    pub correction: Correction,
}

impl Default for RecorderConfig {
    /// Auto lap every 1000 m, no correction.
    fn default() -> Self {
        Self {
            auto_lap: Some(Distance::from_metres(1000)),
            correction: Correction::NONE,
        }
    }
}

/// The latest values from the machine (and the heart-rate strap). The default is a stopped belt
/// with nothing else reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Reading {
    /// Measured belt speed.
    pub speed: Speed,
    /// Measured incline, if reported.
    pub incline: Option<Incline>,
    /// Reported total distance, if reported.
    pub total_distance: Option<Distance>,
    /// Heart rate in beats per minute, if a strap is connected.
    pub heart_rate: Option<u16>,
}

impl Default for Reading {
    fn default() -> Self {
        Self {
            speed: Speed::ZERO,
            incline: None,
            total_distance: None,
            heart_rate: None,
        }
    }
}

/// One recorded sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Sample {
    /// Running time since start, pauses excluded.
    pub time: Duration,
    /// Belt speed as reported (not corrected).
    pub speed: Speed,
    /// Incline, if reported.
    pub incline: Option<Incline>,
    /// Corrected distance since start.
    pub distance: Distance,
    /// Heart rate, if any.
    pub heart_rate: Option<u16>,
}

/// What closed a lap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LapTrigger {
    /// The user pressed Lap.
    Manual,
    /// The auto lap distance was reached.
    Auto,
    /// A workout step ended.
    Step,
    /// The run ended.
    End,
}

/// A closed lap; also what the lap flash shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Lap {
    /// Zero-based lap number.
    pub index: u32,
    /// What closed it.
    pub trigger: LapTrigger,
    /// Running time at the start of the lap.
    pub start: Duration,
    /// Lap time.
    pub time: Duration,
    /// Corrected lap distance.
    pub distance: Distance,
}

impl Lap {
    /// Average pace of the lap; `None` without distance.
    #[must_use]
    pub fn pace(&self) -> Option<Pace> {
        average_pace(self.time, self.distance)
    }
}

/// Totals of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Summary {
    /// Running time, pauses excluded.
    pub active_time: Duration,
    /// Time spent paused.
    pub paused_time: Duration,
    /// Corrected distance.
    pub distance: Distance,
    /// Average pace over the running time; `None` without distance.
    pub average_pace: Option<Pace>,
    /// Number of laps.
    pub laps: usize,
}

/// A finished run, ready for the local store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    /// Stable identifier.
    pub id: RunId,
    /// Last change, supplied by the caller.
    pub updated_at: UnixMillis,
    /// Soft delete flag, for sync.
    pub deleted: bool,
    /// The workout that was run, if any.
    pub workout: Option<WorkoutId>,
    /// The correction factor the distances were recorded with.
    pub correction: Correction,
    /// 1 Hz samples.
    pub samples: Vec<Sample>,
    /// Laps in order.
    pub laps: Vec<Lap>,
    /// Totals.
    pub summary: Summary,
}

impl RunRecord {
    /// Marks the record deleted.
    pub const fn delete(&mut self, updated_at: UnixMillis) {
        self.deleted = true;
        self.updated_at = updated_at;
    }
}

/// Average pace for `time` over `distance`, rounded to the nearest second, saturating at
/// [`u16::MAX`] s/km. `None` for zero distance.
#[must_use]
pub fn average_pace(time: Duration, distance: Distance) -> Option<Pace> {
    let metres = u128::from(distance.metres());
    if metres == 0 {
        return None;
    }
    // Milliseconds per metre equal seconds per kilometre.
    let millis = time.as_millis();
    let secs = millis / metres + u128::from((millis % metres) * 2 >= metres);
    Some(Pace::from_secs_per_km(
        u16::try_from(secs).unwrap_or(u16::MAX),
    ))
}

/// What a machine's running total rose by while it was watched. Backwards is a new baseline, as
/// for the distance of a [`Recorder`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Rise {
    last: Option<u32>,
    sum: u32,
}

impl Rise {
    /// The machine reports `total` now; `None`: it does not say.
    pub const fn report(&mut self, total: Option<u32>) {
        if let Some(now) = total {
            if let Some(before) = self.last {
                self.sum = self.sum.saturating_add(now.saturating_sub(before));
            }
            self.last = total;
        }
    }

    /// The sum so far; `None` if the machine never reported a total.
    #[must_use]
    pub const fn total(&self) -> Option<u32> {
        match self.last {
            Some(_) => Some(self.sum),
            None => None,
        }
    }
}

/// Records one run. See the module docs.
#[derive(Debug, Clone)]
pub struct Recorder {
    config: RecorderConfig,
    paused: bool,
    active_time: Duration,
    paused_time: Duration,
    /// Sum of forward deltas of the reported distance while recording, uncorrected.
    raw_distance: u32,
    last_reported: Option<u32>,
    next_sample: Duration,
    samples: Vec<Sample>,
    laps: Vec<Lap>,
    lap_start_time: Duration,
    lap_start_distance: u32,
}

impl Recorder {
    /// A new recording, running.
    #[must_use]
    pub const fn new(config: RecorderConfig) -> Self {
        Self {
            config,
            paused: false,
            active_time: Duration::ZERO,
            paused_time: Duration::ZERO,
            raw_distance: 0,
            last_reported: None,
            next_sample: Duration::ZERO,
            samples: Vec::new(),
            laps: Vec::new(),
            lap_start_time: Duration::ZERO,
            lap_start_distance: 0,
        }
    }

    /// Whether recording is paused.
    #[must_use]
    pub const fn is_paused(&self) -> bool {
        self.paused
    }

    /// Stops counting time and distance.
    pub const fn pause(&mut self) {
        self.paused = true;
    }

    /// Counts again.
    pub const fn resume(&mut self) {
        self.paused = false;
    }

    /// Corrected distance since start.
    #[must_use]
    pub fn distance(&self) -> Distance {
        Distance::from_metres(self.config.correction.apply(self.raw_distance))
    }

    /// Samples so far.
    #[must_use]
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }

    /// Closed laps so far.
    #[must_use]
    pub fn laps(&self) -> &[Lap] {
        &self.laps
    }

    /// Advances by `elapsed` with the latest `reading`. Returns the lap auto lap closed, if any.
    pub fn tick(&mut self, elapsed: Duration, reading: &Reading) -> Option<Lap> {
        let reported = reading.total_distance.map(Distance::metres);
        if self.paused {
            self.paused_time = self.paused_time.saturating_add(elapsed);
            if reported.is_some() {
                self.last_reported = reported;
            }
            return None;
        }
        self.active_time = self.active_time.saturating_add(elapsed);
        if let (Some(now), Some(before)) = (reported, self.last_reported) {
            // Backwards is a new baseline: saturating_sub gives no progress.
            self.raw_distance = self.raw_distance.saturating_add(now.saturating_sub(before));
        }
        if reported.is_some() {
            self.last_reported = reported;
        }
        let distance = self.config.correction.apply(self.raw_distance);
        if self.active_time >= self.next_sample {
            self.samples.push(Sample {
                time: self.active_time,
                speed: reading.speed,
                incline: reading.incline,
                distance: Distance::from_metres(distance),
                heart_rate: reading.heart_rate,
            });
            self.next_sample = Duration::from_secs(self.active_time.as_secs().saturating_add(1));
        }
        let every = self.config.auto_lap.map_or(0, Distance::metres);
        if every == 0 {
            return None;
        }
        let covered = distance.saturating_sub(self.lap_start_distance);
        if covered < every {
            return None;
        }
        let boundary = self
            .lap_start_distance
            .saturating_add(covered / every * every);
        Some(self.close_lap(LapTrigger::Auto, boundary))
    }

    /// Closes the current lap now (Lap button, or a workout step ended). Returns `None` when the
    /// lap would be empty (no time and no distance), for example on a double press.
    ///
    /// A step that ends in the tick auto lap closed a lap in is that lap: it becomes the step's,
    /// with the metres that were over.
    pub fn lap(&mut self, trigger: LapTrigger) -> Option<Lap> {
        let distance = self.config.correction.apply(self.raw_distance);
        if trigger == LapTrigger::Step
            && self.active_time == self.lap_start_time
            && let Some(last) = self.laps.last_mut()
            && last.trigger == LapTrigger::Auto
        {
            let over = distance.saturating_sub(self.lap_start_distance);
            last.trigger = trigger;
            last.distance = Distance::from_metres(last.distance.metres().saturating_add(over));
            self.lap_start_distance = distance;
            return Some(*last);
        }
        if self.active_time == self.lap_start_time && distance == self.lap_start_distance {
            return None;
        }
        Some(self.close_lap(trigger, distance))
    }

    fn close_lap(&mut self, trigger: LapTrigger, end: u32) -> Lap {
        let lap = Lap {
            index: u32::try_from(self.laps.len()).unwrap_or(u32::MAX),
            trigger,
            start: self.lap_start_time,
            time: self.active_time.saturating_sub(self.lap_start_time),
            distance: Distance::from_metres(end.saturating_sub(self.lap_start_distance)),
        };
        self.laps.push(lap);
        self.lap_start_time = self.active_time;
        self.lap_start_distance = end;
        lap
    }

    /// Totals so far.
    #[must_use]
    pub fn summary(&self) -> Summary {
        let distance = self.distance();
        Summary {
            active_time: self.active_time,
            paused_time: self.paused_time,
            distance,
            average_pace: average_pace(self.active_time, distance),
            laps: self.laps.len(),
        }
    }

    /// Ends the recording: closes the last lap if it is not empty and builds the record.
    #[must_use]
    pub fn finish(
        mut self,
        id: RunId,
        updated_at: UnixMillis,
        workout: Option<WorkoutId>,
    ) -> RunRecord {
        // An empty final lap is dropped by `lap`.
        let _ = self.lap(LapTrigger::End);
        let summary = self.summary();
        RunRecord {
            id,
            updated_at,
            deleted: false,
            workout,
            correction: self.config.correction,
            samples: self.samples,
            laps: self.laps,
            summary,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    fn at(metres: u32) -> Reading {
        Reading {
            speed: Speed::from_centi_kmh(1440),
            incline: None,
            total_distance: Some(Distance::from_metres(metres)),
            heart_rate: Some(150),
        }
    }

    fn free_run() -> Recorder {
        Recorder::new(RecorderConfig::default())
    }

    /// Runs `secs` one-second ticks at 4 m/s from `from` metres; returns auto laps.
    fn run(r: &mut Recorder, from: u32, secs: u32) -> Vec<Lap> {
        (1..=secs)
            .filter_map(|s| r.tick(SEC, &at(from + s * 4)))
            .collect()
    }

    #[test]
    fn samples_are_recorded_at_most_once_per_second() {
        let mut r = free_run();
        for _ in 0..40 {
            r.tick(Duration::from_millis(250), &at(0));
        }
        let times: Vec<u128> = r.samples().iter().map(|s| s.time.as_millis()).collect();
        let mut expected = vec![250];
        expected.extend((1..=10).map(|s| s * 1000));
        assert_eq!(times, expected);
        assert_eq!(r.samples().first().and_then(|s| s.heart_rate), Some(150));
    }

    #[test]
    fn a_long_tick_records_one_sample() {
        let mut r = free_run();
        r.tick(Duration::from_secs(3600), &at(0));
        assert_eq!(r.samples().len(), 1);
    }

    #[test]
    fn auto_lap_closes_every_1000_m_with_time_and_pace() {
        let mut r = free_run();
        r.tick(Duration::ZERO, &at(0));
        let laps = run(&mut r, 0, 500);
        let got: Vec<(Duration, u32, Option<Pace>)> = laps
            .iter()
            .map(|l| (l.time, l.distance.metres(), l.pace()))
            .collect();
        let lap = (
            Duration::from_secs(250),
            1000,
            Some(Pace::from_secs_per_km(250)),
        );
        assert_eq!(got, vec![lap, lap]);
        assert_eq!(laps.first().map(|l| l.trigger), Some(LapTrigger::Auto));
    }

    #[test]
    fn auto_lap_overshoot_carries_into_the_next_lap() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        let lap = r.tick(SEC, &at(1003));
        assert_eq!(lap.map(|l| l.distance.metres()), Some(1000));
        let next = r.tick(SEC, &at(2000));
        assert_eq!(next.map(|l| l.distance.metres()), Some(1000));
    }

    #[test]
    fn a_jump_over_several_boundaries_closes_one_lap() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        let lap = r.tick(SEC, &at(3500));
        assert_eq!(lap.map(|l| l.distance.metres()), Some(3000));
        assert_eq!(r.laps().len(), 1);
    }

    #[test]
    fn a_jump_to_max_distance_saturates() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        let lap = r.tick(SEC, &at(u32::MAX));
        assert_eq!(
            lap.map(|l| l.distance.metres()),
            Some(u32::MAX / 1000 * 1000)
        );
        assert_eq!(r.distance(), Distance::from_metres(u32::MAX));
    }

    #[test]
    fn manual_lap_restarts_the_auto_lap_distance() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        run(&mut r, 0, 100); // 400 m
        let manual = r.lap(LapTrigger::Manual);
        assert_eq!(
            manual.map(|l| (l.trigger, l.distance.metres())),
            Some((LapTrigger::Manual, 400))
        );
        let auto = run(&mut r, 400, 250);
        assert_eq!(
            auto.first().map(|l| (l.distance.metres(), l.time)),
            Some((1000, Duration::from_secs(250)))
        );
    }

    #[test]
    fn a_step_that_ends_with_an_auto_lap_is_one_lap() {
        for end in [1000, 1002] {
            let mut r = free_run();
            r.tick(SEC, &at(0));
            r.tick(SEC, &at(998));
            assert!(r.tick(SEC, &at(end)).is_some());
            let step = r.lap(LapTrigger::Step);
            assert_eq!(
                step.map(|l| (l.index, l.trigger, l.distance.metres())),
                Some((0, LapTrigger::Step, end))
            );
            assert_eq!(r.laps().len(), 1);
            // The next lap starts where the step ended.
            let next = r.tick(SEC, &at(end + 1000));
            assert_eq!(next.map(|l| l.distance.metres()), Some(1000));
        }
    }

    #[test]
    fn a_rise_counts_from_the_first_report_and_through_a_reset() {
        let mut rise = Rise::default();
        rise.report(None);
        assert_eq!(rise.total(), None);
        for (report, total) in [(300, 0), (310, 10), (0, 10), (5, 15), (u32::MAX, u32::MAX)] {
            rise.report(Some(report));
            assert_eq!(rise.total(), Some(total), "{report}");
        }
        rise.report(None);
        assert_eq!(rise.total(), Some(u32::MAX));
    }

    #[test]
    fn empty_manual_lap_is_ignored() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        assert!(r.lap(LapTrigger::Manual).is_some());
        assert_eq!(r.lap(LapTrigger::Manual), None);
    }

    #[test]
    fn auto_lap_off_and_zero_close_no_laps() {
        for auto_lap in [None, Some(Distance::ZERO)] {
            let mut r = Recorder::new(RecorderConfig {
                auto_lap,
                ..RecorderConfig::default()
            });
            r.tick(SEC, &at(0));
            assert!(run(&mut r, 0, 1000).is_empty());
        }
    }

    #[test]
    fn auto_lap_of_one_metre_laps_each_tick() {
        let mut r = Recorder::new(RecorderConfig {
            auto_lap: Some(Distance::from_metres(1)),
            ..RecorderConfig::default()
        });
        r.tick(SEC, &at(0));
        assert_eq!(run(&mut r, 0, 3).len(), 3);
    }

    #[test]
    fn workout_steps_become_laps() {
        let mut r = Recorder::new(RecorderConfig {
            auto_lap: None,
            ..RecorderConfig::default()
        });
        r.tick(SEC, &at(0));
        run(&mut r, 0, 40);
        let lap = r.lap(LapTrigger::Step);
        assert_eq!(
            lap.map(|l| (l.index, l.trigger, l.distance.metres())),
            Some((0, LapTrigger::Step, 160))
        );
    }

    #[test]
    fn pause_counts_no_time_samples_or_distance() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        r.tick(SEC, &at(100));
        r.pause();
        assert!(r.is_paused());
        assert_eq!(r.tick(Duration::from_secs(60), &at(900)), None);
        r.resume();
        r.tick(SEC, &at(950));
        let s = r.summary();
        assert_eq!(
            (s.active_time, s.paused_time),
            (Duration::from_secs(3), Duration::from_secs(60))
        );
        assert_eq!(s.distance, Distance::from_metres(150));
        assert_eq!(r.samples().len(), 3);
    }

    #[test]
    fn distance_going_backwards_is_a_new_baseline() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        r.tick(SEC, &at(500));
        r.tick(SEC, &at(10));
        r.tick(SEC, &at(60));
        assert_eq!(r.distance(), Distance::from_metres(550));
    }

    #[test]
    fn correction_factor_scales_distance_laps_and_pace() {
        let mut r = Recorder::new(RecorderConfig {
            correction: Correction::new(1035, 1000).unwrap_or_default(),
            ..RecorderConfig::default()
        });
        r.tick(SEC, &at(0));
        r.tick(Duration::from_secs(299), &at(966));
        // 966 * 1.035 = 999.8 -> 999: not yet a lap.
        assert_eq!(r.laps().len(), 0);
        let lap = r.tick(SEC, &at(967));
        assert_eq!(lap.map(|l| l.distance.metres()), Some(1000));
        assert_eq!(r.distance(), Distance::from_metres(1000));
        assert_eq!(r.summary().average_pace, Some(Pace::from_secs_per_km(301)));
        assert_eq!(
            r.samples().last().map(|s| s.speed),
            Some(Speed::from_centi_kmh(1440))
        );
    }

    #[test]
    fn correction_saturates_at_max_distance() {
        let c = Correction::new(2, 1).unwrap_or_default();
        assert_eq!(c.apply(u32::MAX), u32::MAX);
        assert_eq!(c.apply(0), 0);
        let max = Correction::new(u32::MAX, 1).unwrap_or_default();
        assert_eq!(max.apply(u32::MAX), u32::MAX);
    }

    #[test]
    fn correction_with_a_zero_part_is_refused() {
        assert_eq!(Correction::new(0, 1), None);
        assert_eq!(Correction::new(1, 0), None);
        let c = Correction::new(u32::MAX, u32::MAX).unwrap_or_default();
        assert_eq!(c.apply(1234), 1234);
    }

    #[test]
    fn average_pace_limits() {
        assert_eq!(average_pace(SEC, Distance::ZERO), None);
        assert_eq!(
            average_pace(Duration::ZERO, Distance::from_metres(1)),
            Some(Pace::from_secs_per_km(0))
        );
        assert_eq!(
            average_pace(Duration::MAX, Distance::from_metres(1)),
            Some(Pace::from_secs_per_km(u16::MAX))
        );
        // 5:32.41 per 1000 m rounds to 5:32.
        assert_eq!(
            average_pace(Duration::from_millis(332_410), Distance::from_metres(1000)),
            Some(Pace::from_secs_per_km(332))
        );
    }

    #[test]
    fn tick_of_duration_max_saturates() {
        let mut r = free_run();
        r.tick(Duration::MAX, &at(0));
        r.tick(Duration::MAX, &at(0));
        assert_eq!(r.summary().active_time, Duration::MAX);
        assert_eq!(r.samples().len(), 2);
    }

    #[test]
    fn tick_without_distance_reports_keeps_distance() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        r.tick(SEC, &at(100));
        r.tick(SEC, &Reading::default());
        r.tick(SEC, &at(150));
        assert_eq!(r.distance(), Distance::from_metres(150));
    }

    #[test]
    fn finish_closes_the_last_lap_and_builds_the_record() {
        let mut r = free_run();
        r.tick(SEC, &at(0));
        run(&mut r, 0, 300); // 1200 m: one auto lap + 200 m
        let record = r.finish(RunId::from_u128(5), UnixMillis(1_700_000_000_000), None);
        let laps: Vec<(LapTrigger, u32)> = record
            .laps
            .iter()
            .map(|l| (l.trigger, l.distance.metres()))
            .collect();
        assert_eq!(laps, vec![(LapTrigger::Auto, 1000), (LapTrigger::End, 200)]);
        assert_eq!(record.summary.laps, 2);
        assert_eq!(record.summary.distance, Distance::from_metres(1200));
        assert!(!record.deleted);
        assert_eq!(record.id, RunId::from_u128(5));
    }

    #[test]
    fn finish_of_an_empty_run_has_no_laps() {
        let record = free_run().finish(
            RunId::from_u128(1),
            UnixMillis(0),
            Some(WorkoutId::from_u128(2)),
        );
        assert!(record.laps.is_empty());
        assert_eq!(record.summary.average_pace, None);
        assert_eq!(record.workout, Some(WorkoutId::from_u128(2)));
    }

    #[test]
    fn delete_sets_the_flag_and_the_time() {
        let mut record = free_run().finish(RunId::from_u128(1), UnixMillis(1), None);
        record.delete(UnixMillis(2));
        assert!(record.deleted);
        assert_eq!(record.updated_at, UnixMillis(2));
    }
}
