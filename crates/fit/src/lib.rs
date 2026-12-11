//! Export of one recorded indoor treadmill run as a FIT activity file ([`fit`]) or a TCX file
//! ([`tcx`]).
//!
//! Pure library: plain input types in, bytes or text out. No I/O, no clock, no dependency on the
//! other workspace crates; the app maps its run record onto [`Activity`].
//!
//! Times inside an [`Activity`] are milliseconds since [`Activity::start_unix_s`] on the wall
//! clock, pauses included. Paused time is described by [`Activity::pauses`]; it is written as
//! timer stop and start events (FIT) and is not counted as timer (moving) time.
//!
//! Indoor only: no position fields are written.
//!
//! FIT numbers (message and field numbers, base types, scales, enum values, header layout, CRC)
//! were checked against the profile and the encoder and decoder of the official FIT SDK for
//! Python, profile 21.223. Anything not checked carries a comment
//! `// Unverified against the FIT specification`.

pub mod fit;
pub mod tcx;

mod crc;

/// Readers for tests (feature `test-support`).
#[cfg(any(test, feature = "test-support"))]
pub mod decode;

pub use crc::crc16;

/// What kind of run it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Sport {
    /// Running on a treadmill.
    #[default]
    TreadmillRun,
    /// Walking on a treadmill.
    TreadmillWalk,
}

/// What closed a lap.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum LapTrigger {
    /// The user pressed Lap (also a workout step that ended).
    #[default]
    Manual,
    /// A lap time was reached.
    Time,
    /// A lap distance was reached.
    Distance,
    /// The run ended.
    SessionEnd,
}

/// One sample of the run.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Record {
    /// Milliseconds since the start, wall clock (pauses included). FIT keeps whole seconds.
    pub t_ms: u64,
    /// Distance since the start, metres.
    pub distance_m: f64,
    /// Belt speed, metres per second.
    pub speed_m_per_s: f64,
    /// Incline (grade), percent; `None` if the machine did not report it.
    pub incline_percent: Option<f64>,
    /// Heart rate, beats per minute.
    pub heart_rate: Option<u8>,
    /// Cadence, steps per minute as the source reports it.
    pub cadence: Option<u8>,
}

/// One lap.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Lap {
    /// Milliseconds since the start of the run at the start of the lap, wall clock.
    pub start_ms: u64,
    /// Wall-clock length of the lap, pauses included.
    pub elapsed_ms: u64,
    /// Moving time of the lap, pauses excluded.
    pub timer_ms: u64,
    /// Lap distance, metres.
    pub distance_m: f64,
    /// Average speed, metres per second.
    pub avg_speed_m_per_s: f64,
    /// Highest speed, metres per second.
    pub max_speed_m_per_s: f64,
    /// Average heart rate.
    pub avg_heart_rate: Option<u8>,
    /// Highest heart rate.
    pub max_heart_rate: Option<u8>,
    /// What closed the lap.
    pub trigger: LapTrigger,
}

/// A pause: the timer stood still from `start_ms` to `end_ms` (both since the start of the run).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Pause {
    /// When the pause began.
    pub start_ms: u64,
    /// When the run went on. A pause still open at the end of the run ends at
    /// [`Activity::total_elapsed_ms`].
    pub end_ms: u64,
}

/// The app that wrote the file. Never a real manufacturer or product.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Default)]
pub struct Device {
    /// Product name, free text.
    pub product_name: String,
    /// Software version, "major.minor[.patch]".
    pub software_version: String,
}

/// One recorded indoor run.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Activity {
    /// Start time, seconds since the Unix epoch (UTC).
    pub start_unix_s: i64,
    /// Offset of local time from UTC at the start, seconds; `None` if unknown.
    pub utc_offset_s: Option<i32>,
    /// Running or walking.
    pub sport: Sport,
    /// Wall-clock length of the run, pauses included.
    pub total_elapsed_ms: u64,
    /// Moving time, pauses excluded.
    pub total_timer_ms: u64,
    /// Total distance, metres.
    pub total_distance_m: f64,
    /// Total climb, metres.
    pub total_ascent_m: Option<u32>,
    /// Average heart rate over the run.
    pub avg_heart_rate: Option<u8>,
    /// Highest heart rate of the run.
    pub max_heart_rate: Option<u8>,
    /// Energy, kilocalories.
    pub calories_kcal: Option<u32>,
    /// Laps in order. Empty: one lap over the whole run is written.
    pub laps: Vec<Lap>,
    /// Samples in time order (sorted on export if they are not).
    pub records: Vec<Record>,
    /// Pauses in time order.
    pub pauses: Vec<Pause>,
    /// The app that wrote the file.
    pub device: Device,
}

impl Activity {
    /// The highest record speed, metres per second; 0 without records.
    #[must_use]
    pub fn max_speed_m_per_s(&self) -> f64 {
        self.records
            .iter()
            .map(|r| r.speed_m_per_s)
            .filter(|s| s.is_finite())
            .fold(0.0, f64::max)
    }

    /// Average speed over the moving time, metres per second; 0 without moving time.
    #[must_use]
    pub fn avg_speed_m_per_s(&self) -> f64 {
        if self.total_timer_ms == 0 {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)] // ms counts stay far below 2^52
        let seconds = self.total_timer_ms as f64 / 1000.0;
        self.total_distance_m / seconds
    }

    /// The laps to write: the given ones, or one lap over the whole run if there are none.
    #[must_use]
    pub fn laps_or_whole(&self) -> Vec<Lap> {
        if !self.laps.is_empty() {
            return self.laps.clone();
        }
        vec![Lap {
            start_ms: 0,
            elapsed_ms: self.total_elapsed_ms,
            timer_ms: self.total_timer_ms,
            distance_m: self.total_distance_m,
            avg_speed_m_per_s: self.avg_speed_m_per_s(),
            max_speed_m_per_s: self.max_speed_m_per_s(),
            avg_heart_rate: self.avg_heart_rate,
            max_heart_rate: self.max_heart_rate,
            trigger: LapTrigger::SessionEnd,
        }]
    }

    /// Records sorted by time (stable).
    pub(crate) fn sorted_records(&self) -> Vec<Record> {
        let mut records = self.records.clone();
        records.sort_by_key(|r| r.t_ms);
        records
    }
}
