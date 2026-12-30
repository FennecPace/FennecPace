//! What the machine on the link reports and can do: readings, ranges, limits. Reads only, but for
//! taking in a new record.

use fennecpace_core::safety::link::GateState;
use fennecpace_core::session::Reading;
use fennecpace_core::units::{Distance, Incline, Speed};
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_ftms::codec::treadmill_data::TreadmillData;
use fennecpace_ftms::session::RangeReport;

use super::deck::real_incline;
use super::workouts::PREVIEW_INCREMENT;
use super::{App, DATA_STALE_AFTER, miles, workouts};

/// The "data not available" value of an unsigned 16-bit field of Treadmill Data.
const UINT16_NOT_AVAILABLE: u16 = 0xFFFF;

impl App {
    /// Treadmill Data came. The parts of a split record are put together: the last of them
    /// carries the speed and ends it. What a whole record leaves out is not known any more.
    pub(super) fn take_data(&mut self, data: TreadmillData) {
        let record = self.data_parts.take().unwrap_or_default().with(data);
        if data.more_follows() {
            self.data_parts = Some(record);
            self.last_data = Some(self.last_data.unwrap_or_default().with(data));
        } else {
            self.last_data = Some(record);
        }
    }

    /// Energy in kcal and climb in 0.1 m as the machine counts them, which need not have begun
    /// with the run; `None` where it does not say.
    pub(super) fn machine_totals(&self) -> (Option<u32>, Option<u32>) {
        let known = |v: u16| (v != UINT16_NOT_AVAILABLE).then(|| u32::from(v));
        let data = self.last_data.as_ref();
        (
            data.and_then(|d| d.energy).and_then(|e| known(e.total)),
            data.and_then(|d| d.elevation_gain)
                .and_then(|e| known(e.positive)),
        )
    }

    /// The machine's latest values for the recorder and the engine.
    pub(super) fn reading(&self) -> Reading {
        let data = self.last_data.as_ref();
        Reading {
            speed: Speed::from_centi_kmh(data.and_then(|d| d.instantaneous_speed).unwrap_or(0)),
            incline: self
                .belt
                .machine()
                .measured_incline()
                .map(|incline| real_incline(incline, self.incline_offset())),
            total_distance: data
                .and_then(|d| d.total_distance)
                .map(|d| Distance::from_metres(d.get())),
            heart_rate: self.heart_rate(),
        }
    }

    /// The heart rate to show and record, from the best source: a connected heart-rate sensor
    /// with skin contact and a fresh reading wins, otherwise the treadmill's own value.
    pub(super) fn heart_rate(&self) -> Option<u16> {
        self.sensor.bpm().or_else(|| self.treadmill_heart_rate())
    }

    /// Where [`Self::heart_rate`] comes from now, in plain words; `None` without a value.
    pub(super) fn heart_rate_source(&self) -> Option<&'static str> {
        if self.sensor.bpm().is_some() {
            Some(self.sensor.source_word())
        } else if self.treadmill_heart_rate().is_some() {
            Some("treadmill")
        } else {
            None
        }
    }

    /// The heart rate the treadmill reports, while its data is fresh; `None` without a reading,
    /// for 0 bpm (no contact) and once the data is older than [`DATA_STALE_AFTER`].
    fn treadmill_heart_rate(&self) -> Option<u16> {
        if !self.since_data.is_some_and(|age| age <= DATA_STALE_AFTER) {
            return None;
        }
        self.last_data
            .as_ref()
            .and_then(|d| d.heart_rate)
            .filter(|&bpm| bpm > 0)
            .map(u16::from)
    }

    /// The zone of the current heart rate, 1 to 5, while heart-rate zones are in use.
    pub(super) fn hr_zone(&self) -> Option<usize> {
        if !self.settings.zones_on() {
            return None;
        }
        self.heart_rate()
            .and_then(|bpm| self.settings.hr_zones.zone_of(bpm))
    }

    /// The link is up and the write gate is open: the app can act on the belt.
    pub(super) fn link_ok(&self) -> bool {
        self.linked() && (self.belt.gate() == GateState::Open || self.takes_no_commands())
    }

    /// The machine on this link only sends data. After a reconnect there is nothing to confirm:
    /// no write is possible, whatever the answer. The gate itself stays closed, so should the
    /// machine take commands later on this link, the confirmation is asked for then.
    pub(super) fn takes_no_commands(&self) -> bool {
        self.belt.mode() == Some(fennecpace_core::control::belt::ProductMode::Coach)
            && !self.belt.can_stop_or_slow()
    }

    /// Whether the machine says that the belt stands (or is coming to a stop).
    pub(super) fn belt_reported_stopped(&self) -> bool {
        let machine = self.belt.machine();
        self.linked() && machine.measured_speed().is_some() && !machine.belt_running()
    }

    /// As [`Self::hold`], for the numbers of a workout: its inclines are the real ones.
    pub(super) fn plan_hold(&self) -> workouts::Hold {
        let offset = self.incline_offset();
        workouts::Hold::new(
            &self.plan_caps(),
            self.speed_range().map(|r| r.maximum()),
            self.incline_range()
                .map(|r| r.maximum().saturating_add(offset)),
        )
    }

    /// Where the belt controller holds a target that asks for more, for the texts that say
    /// so: the lower of the user's limit and this machine's maximum.
    pub(super) fn hold(&self) -> workouts::Hold {
        workouts::Hold::new(
            &self.settings.caps(),
            self.speed_range().map(|r| r.maximum()),
            self.incline_range().map(|r| r.maximum()),
        )
    }

    /// The machine's speed range, if it reported a usable one.
    pub(super) fn speed_range(&self) -> Option<SpeedRange> {
        match self.capabilities?.speed_range {
            RangeReport::Valid(range) => Some(range),
            // Absent, invalid or malformed: nothing usable.
            _ => None,
        }
    }

    /// The machine's speed step as it reports it: how close to a target the belt can be
    /// expected to get. Not a grid for targets, see [`EXACT_SPEED`].
    pub(super) fn speed_increment(&self) -> Speed {
        self.speed_range().map_or(PREVIEW_INCREMENT, |range| {
            Speed::from_centi_kmh(range.increment())
        })
    }

    /// The machine counts in miles per hour, whatever unit the app displays.
    pub(super) fn counts_in_miles(&self) -> bool {
        self.speed_range()
            .is_some_and(|range| miles::counts_in_miles(&range))
    }

    /// The speed to request for one the user asked for, 0.01 km/h: the nearest the machine can
    /// show, if it counts in miles per hour, else as asked.
    pub(super) fn machine_speed(&self, value: i32) -> i64 {
        if self.counts_in_miles() {
            miles::nearest(value, self.speed_ceiling())
        } else {
            i64::from(value)
        }
    }

    /// The machine's inclination range, if it reported a usable one.
    pub(super) fn incline_range(&self) -> Option<InclinationRange> {
        match self.capabilities?.inclination_range {
            RangeReport::Valid(range) => Some(range),
            // Absent, invalid or malformed: nothing usable.
            _ => None,
        }
    }

    /// The ramp rate of the live belt controller, 0.01 km/h per second.
    #[must_use]
    pub const fn live_ramp_rate(&self) -> u16 {
        self.belt.ramp().step.get()
    }

    /// The caps of the live belt controller: speed in 0.01 km/h, incline in 0.1 %.
    #[must_use]
    pub const fn live_caps(&self) -> (u16, i16) {
        let caps = self.belt.caps();
        (
            caps.max_speed().centi_kmh(),
            caps.max_incline().deci_percent(),
        )
    }
}

/// A speed from the UI's integer, saturating into the FTMS range.
pub(super) fn speed_of(value: i64) -> Speed {
    Speed::from_centi_kmh(u16::try_from(value.max(0)).unwrap_or(u16::MAX))
}

/// An incline from the UI's integer, saturating.
pub(super) fn incline_of(value: i64) -> Incline {
    let clamped = value.clamp(i64::from(i16::MIN), i64::from(i16::MAX));
    Incline::from_deci_percent(i16::try_from(clamped).unwrap_or(0))
}
