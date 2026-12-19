//! The simulated treadmill as a device: console actions from the simulator panel, and the
//! snapshot the panel shows. Used by the driver and by the model tests alike.

use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};
use fennecpace_sim::{BeltState, SimConfig, SimulatedHeartRateSensor, SimulatedTreadmill};

use crate::model::{SimOp, SimSnapshot};

/// `config` with a range that reaches the user's limits, speed in 0.01 km/h and incline in
/// 0.1 %: the simulated treadmill can do whatever the user allows. Never a smaller range than
/// the profile's, and the ends stay on its steps.
#[must_use]
pub fn reaching(mut config: SimConfig, (speed, incline): (u16, i16)) -> SimConfig {
    let range = config.speed_range;
    let step = range.increment();
    let top = speed.max(range.maximum());
    let top = range.minimum()
        + (top - range.minimum())
            .div_ceil(step)
            .min((u16::MAX - range.minimum()) / step)
            * step;
    if let Ok(wider) = SpeedRange::new(range.minimum(), top, step) {
        config.speed_range = wider;
    }
    let range = config.inclination_range;
    if incline > range.maximum()
        && let Ok(wider) = InclinationRange::new(range.minimum(), incline, range.increment())
    {
        config.inclination_range = wider;
    }
    config
}

/// A simulated treadmill whose link can be held down from the console panel.
#[derive(Debug, Default)]
pub struct SimDevice {
    /// The machine.
    pub sim: SimulatedTreadmill,
    /// "Drop link" was pressed: new links are refused until "Restore link".
    pub link_blocked: bool,
    /// What the machine was built as.
    pub config: SimConfig,
}

impl SimDevice {
    /// A machine with this configuration and a heart-rate sensor, so the heart-rate chart and
    /// zones can be tried without hardware.
    #[must_use]
    pub fn new(config: SimConfig) -> Self {
        let sim = SimulatedTreadmill::new(config);
        sim.fit_heart_rate_sensor();
        Self {
            sim,
            link_blocked: false,
            config,
        }
    }

    /// The belt stands.
    #[must_use]
    pub fn at_rest(&self) -> bool {
        self.sim.state().belt != BeltState::Running && self.sim.state().speed == 0
    }

    /// Does what the console panel asked.
    pub fn apply(&mut self, op: SimOp) {
        let state = self.sim.state();
        match op {
            SimOp::StartBelt => self.sim.console_start(),
            SimOp::StopBelt => self.sim.console_stop(),
            SimOp::ChangeSpeed(delta) => {
                let base = if state.target_speed > 0 {
                    state.target_speed
                } else {
                    state.speed
                };
                let next = i64::from(base).saturating_add(i64::from(delta)).max(0);
                self.sim
                    .console_set_speed(u16::try_from(next).unwrap_or(u16::MAX));
            }
            SimOp::ChangeIncline(delta) => {
                let next = i64::from(state.target_incline)
                    .saturating_add(i64::from(delta))
                    .clamp(i64::from(i16::MIN), i64::from(i16::MAX));
                self.sim
                    .console_set_incline(i16::try_from(next).unwrap_or(0));
            }
            SimOp::PullKey => self.sim.pull_safety_key(),
            SimOp::InsertKey => self.sim.insert_safety_key(),
            SimOp::DropLink => {
                self.link_blocked = true;
                self.sim.drop_link();
            }
            SimOp::RestoreLink => self.link_blocked = false,
            // The heart-rate sensor is a device of its own: see `apply_sensor`.
            SimOp::SensorContact(_) | SimOp::SensorInRange(_) => {}
        }
    }

    /// What the console panel shows.
    #[must_use]
    pub fn snapshot(&self) -> SimSnapshot {
        let state = self.sim.state();
        SimSnapshot {
            running: state.belt == BeltState::Running,
            speed: state.speed,
            target_speed: state.target_speed,
            incline: state.incline,
            safety_key_in: state.safety_key_in,
            link_blocked: self.link_blocked,
        }
    }
}

/// Does to the simulated heart-rate sensor what the console panel asked. Other operations are
/// the treadmill's and change nothing here.
pub fn apply_sensor(sensor: &SimulatedHeartRateSensor, op: SimOp) {
    match op {
        SimOp::SensorContact(contact) => sensor.set_contact(contact),
        SimOp::SensorInRange(in_range) => sensor.set_in_range(in_range),
        SimOp::StartBelt
        | SimOp::StopBelt
        | SimOp::ChangeSpeed(_)
        | SimOp::ChangeIncline(_)
        | SimOp::PullKey
        | SimOp::InsertKey
        | SimOp::DropLink
        | SimOp::RestoreLink => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fennecpace_scan::sim::Profile;

    fn ends(caps: (u16, i16)) -> (u16, i16) {
        let config = reaching(Profile::FullControl.config(), caps);
        (
            config.speed_range.maximum(),
            config.inclination_range.maximum(),
        )
    }

    #[test]
    fn the_simulated_treadmill_reaches_the_users_limits() {
        assert_eq!(ends((2500, 200)), (2500, 200));
        // Off its steps: the next step above, so the limit itself can be reached.
        assert_eq!(ends((2505, 150)), (2510, 150));
    }

    #[test]
    fn low_limits_leave_the_simulated_treadmill_as_it_is() {
        assert_eq!(ends((1200, 100)), (2000, 150));
        assert_eq!(ends((2000, 150)), (2000, 150));
        assert_eq!(ends((0, 0)), (2000, 150));
    }

    #[test]
    fn a_limit_past_every_range_saturates() {
        let (speed, incline) = ends((u16::MAX, i16::MAX));
        assert!(speed > 65_500, "{speed}");
        assert_eq!(incline, i16::MAX);
    }
}
