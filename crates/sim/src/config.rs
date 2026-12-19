//! What the simulated treadmill supports and how its belt moves.
//!
//! The app has been tried on very few treadmills, and **every number here is made up**. The profiles stand
//! for what a probe can find, not for any product: **A** speed and incline targets accepted,
//! **B** incline accepted and speed refused, **C** data only.

use std::time::Duration;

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
    /// Where the machine departs from the specification.
    pub quirks: Quirks,
}

/// Which control point procedures the machine carries out without ever answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum Silence {
    /// Everything is answered.
    #[default]
    Never,
    /// Request Control is not answered.
    RequestControl,
    /// Speed and incline targets are not answered.
    Targets,
    /// Nothing is answered.
    Always,
}

/// How the machine answers Request Control, and what it does for a client it refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ControlAccess {
    /// Control is granted.
    #[default]
    Granted,
    /// Refused with "Operation Failed" while the belt stands, granted while it runs. Control
    /// once granted stays when the belt stops.
    WhileRunning,
    /// Always refused with "Operation Failed", but every command is carried out.
    RefusedButObeys,
    /// Always refused with "Operation Failed". Every other command is answered with "Success"
    /// and has no effect, Stop included.
    RefusedAndIgnores,
}

/// Ways in which a machine departs from FTMS, or does what FTMS leaves open in an awkward way.
/// All off by default. Each can be combined with every other.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Quirks {
    /// Procedures that are carried out and not answered.
    pub silence: Silence,
    /// How many Request Control procedures are refused with "Operation Failed", on each link,
    /// before one is granted.
    pub refuse_control: u8,
    /// Who gets control, once [`Self::refuse_control`] is used up.
    pub control: ControlAccess,
    /// Speed targets are refused with "Control Not Permitted" until the client has sent Start
    /// or Resume on this link, whoever started the belt.
    pub speed_needs_start: bool,
    /// Start or Resume is refused with "Operation Failed" while Stop and Pause work.
    pub refuse_start: bool,
    /// Start from the client is accepted, but the belt stands until a speed target arrives.
    pub start_needs_speed: bool,
    /// How long the belt stands after any start before it moves.
    pub start_countdown: Duration,
    /// A target written by the client comes back as a "changed" status event, twice.
    pub echo_targets: bool,
    /// Speed targets off the increment grid are refused with "Invalid Parameter".
    pub reject_off_grid: bool,
    /// The belt runs at whole tenths of a mile per hour: speed targets are rounded to them.
    pub tenth_mph: bool,
    /// Every notification and indication has one more octet than it should.
    pub extra_octet: bool,
    /// No Treadmill Data from a stop or pause until the next start: the last speed a client
    /// heard is the one before the belt slowed down.
    pub quiet_when_stopped: bool,
    /// A moving belt is reported this much faster than it is, 0.01 km/h.
    pub reads_high: u16,
    /// A speed target starts a standing belt.
    pub starts_on_speed: bool,
    /// Pause is accepted and the belt runs on.
    pub ignores_pause: bool,
    /// A speed or incline target is accepted and dropped if it comes sooner than this after the
    /// one before it. Stop, Pause and Start are always carried out.
    pub target_spacing: Duration,
}

impl Quirks {
    /// None: [`Default`] as a constant.
    pub const NONE: Self = Self {
        silence: Silence::Never,
        refuse_control: 0,
        control: ControlAccess::Granted,
        speed_needs_start: false,
        refuse_start: false,
        start_needs_speed: false,
        start_countdown: Duration::ZERO,
        echo_targets: false,
        reject_off_grid: false,
        tenth_mph: false,
        extra_octet: false,
        quiet_when_stopped: false,
        reads_high: 0,
        starts_on_speed: false,
        ignores_pause: false,
        target_spacing: Duration::ZERO,
    };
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
            quirks: Quirks::NONE,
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
