//! What the simulated treadmill supports and how its belt moves.
//!
//! No real machine has been probed yet, so **every number here is made up**. The profiles stand
//! for what a probe can find, not for any product: **A** speed and incline targets accepted,
//! **B** incline accepted and speed refused, **C** data only.

use fennecpace_ftms::codec::control_point::ResultCode;
use fennecpace_ftms::codec::range::{InclinationRange, SpeedRange};

/// How the machine answers one kind of control point procedure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Support {
    /// The procedure is carried out as FTMS describes it.
    Accepted,
    /// The procedure is answered with this result code and has no effect.
    ///
    /// [`ResultCode::OpCodeNotSupported`] is reported even without control permission, as for
    /// any unsupported op code. Every other code is reported only once the client holds control.
    /// `Refused(ResultCode::Success)` models a machine that acknowledges a command and ignores it.
    Refused(ResultCode),
}

/// Configuration of a [`crate::SimulatedTreadmill`].
///
/// Rates are per second of virtual time. A rate of `0` means "instant": the value jumps to its
/// target at once. The largest rate, `u16::MAX`, takes a belt from 0 to 20 km/h in about 31 ms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimConfig {
    /// Served from Supported Speed Range (`0x2AD4`). Targets outside it are refused.
    pub speed_range: SpeedRange,
    /// Served from Supported Inclination Range (`0x2AD5`). Targets outside it are refused.
    pub inclination_range: InclinationRange,
    /// Belt acceleration in 0.01 km/h per second.
    pub acceleration: u16,
    /// Belt deceleration in 0.01 km/h per second.
    pub deceleration: u16,
    /// Incline motor speed in 0.1 % per second, both directions.
    pub incline_rate: u16,
    /// Whether the Fitness Machine Control Point (`0x2AD9`) exists at all. Without it every
    /// access to it returns `CharacteristicNotFound`.
    pub control_point: bool,
    /// Answer to Set Target Speed.
    pub speed_target: Support,
    /// Answer to Set Target Inclination.
    pub inclination_target: Support,
    /// Answer to Start or Resume and to Stop or Pause.
    pub start_stop: Support,
    /// Whether the belt stops by itself when the link drops. What a real machine does is open;
    /// the profiles assume the worse case, that it keeps running.
    pub stop_on_link_loss: bool,
}

/// Made up: 1.00 to 20.00 km/h in 0.10 km/h steps.
const SPEED_RANGE: SpeedRange = match SpeedRange::new(100, 2000, 10) {
    Ok(range) => range,
    Err(_) => unreachable!(),
};

/// Made up: 0.0 to 15.0 % in 0.5 % steps.
const INCLINATION_RANGE: InclinationRange = match InclinationRange::new(0, 150, 5) {
    Ok(range) => range,
    Err(_) => unreachable!(),
};

impl SimConfig {
    /// Outcome **A**, full control: speed and incline targets, Start and Stop accepted.
    ///
    /// Made-up belt: 1.00 km/h per second up (so 9 to 17 km/h takes 8 s), 1.50 km/h per
    /// second down, incline 0.5 % per second.
    #[must_use]
    pub const fn full_control() -> Self {
        Self {
            speed_range: SPEED_RANGE,
            inclination_range: INCLINATION_RANGE,
            acceleration: 100,
            deceleration: 150,
            incline_rate: 5,
            control_point: true,
            speed_target: Support::Accepted,
            inclination_target: Support::Accepted,
            start_stop: Support::Accepted,
            stop_on_link_loss: false,
        }
    }

    /// Outcome **B**: incline accepted, speed refused with "Op Code not supported",
    /// Start and Stop refused the same way (the belt is started on the console).
    #[must_use]
    pub const fn incline_only() -> Self {
        Self {
            speed_target: Support::Refused(ResultCode::OpCodeNotSupported),
            start_stop: Support::Refused(ResultCode::OpCodeNotSupported),
            ..Self::full_control()
        }
    }

    /// Outcome **C**: data only. No control point; the machine still notifies Treadmill
    /// Data and Fitness Machine Status.
    #[must_use]
    pub const fn data_only() -> Self {
        Self {
            control_point: false,
            speed_target: Support::Refused(ResultCode::OpCodeNotSupported),
            inclination_target: Support::Refused(ResultCode::OpCodeNotSupported),
            start_stop: Support::Refused(ResultCode::OpCodeNotSupported),
            ..Self::full_control()
        }
    }
}

impl Default for SimConfig {
    /// [`SimConfig::full_control`].
    fn default() -> Self {
        Self::full_control()
    }
}
