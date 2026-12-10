//! The simulated treadmill as a device: console actions from the simulator panel, and the
//! snapshot the panel shows. Used by the driver and by the model tests alike.

use fennecpace_sim::{BeltState, SimulatedHeartRateSensor, SimulatedTreadmill};

use crate::model::{SimOp, SimSnapshot};

/// A simulated treadmill whose link can be held down from the console panel.
#[derive(Debug, Default)]
pub struct SimDevice {
    /// The machine.
    pub sim: SimulatedTreadmill,
    /// "Drop link" was pressed: new links are refused until "Restore link".
    pub link_blocked: bool,
}

impl SimDevice {
    /// A machine with this configuration and a heart-rate sensor, so the heart-rate chart and
    /// zones can be tried without hardware.
    #[must_use]
    pub fn new(config: fennecpace_sim::SimConfig) -> Self {
        let sim = SimulatedTreadmill::new(config);
        sim.fit_heart_rate_sensor();
        Self {
            sim,
            link_blocked: false,
        }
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
