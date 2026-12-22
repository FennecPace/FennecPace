//! [`BeltController`]: the one type the app drives to control the belt.
//!
//! It owns the FTMS [`Session`] and composes the pieces of this crate around it: the bounds of
//! [`crate::safety::caps`], the plans of [`crate::control::targets`], the machine picture of
//! [`crate::control::follow`] and the write gate of [`crate::safety::link`]. Like the session it
//! is sans-IO: [`BeltController::handle`] takes one [`Input`] and returns the [`Effect`]s that
//! follow. No clock, no thread, no transport.
//!
//! ```text
//! app ── Input::Intent(..) ───────────────┐
//! BLE ── Input::Session(Event::..) ──► BeltController::handle ──► Vec<Effect>
//! timer ─ Input::Session(Event::Elapsed) ─┘                        ├─ Effect::Gatt(action): perform, feed the result back
//!                                                                  └─ everything else: show or record
//! ```
//!
//! Where the safety rules of [`crate::safety`] live:
//!
//! - **Rule 2** (never above caps or outside the machine range): a target reaches the session
//!   only as a [`BoundedSpeed`] / [`BoundedIncline`], made by the bounds in force at that moment.
//! - **Rule 3** (no target writes after a reconnect unless the belt runs on as before, or the
//!   user confirms): every belt-moving command passes [`LinkGate::authorize`]. This module
//!   cannot build an FTMS request by itself: it does not name the request type (checked by a
//!   test against this file's text). Whether the run carries on by itself is decided by
//!   [`LinkGate::carry_on`] from the first belt speed reported on the new link; the app is told
//!   with [`Effect::CarriedOn`].
//!
//!   The one exception is a latched Stop. A Stop asked for while the link is down or the
//!   reconnect confirmation is pending, or one interrupted by a link loss, is latched in the
//!   gate and carried out as soon as the link is usable again, without the confirmation: the
//!   machine's Stop if it has one, else a ramp down to the machine minimum. The speed writes of
//!   that ramp pass [`LinkGate::authorize_reduction`], which lets through nothing but a speed
//!   target at or below the belt speed the machine reports. An incline change, Start or Resume
//!   and any higher speed still wait for the confirmation. A latched Stop that still waits
//!   after [`LATCHED_STOP_EXPIRY`] is dropped and nothing is written for it
//!   ([`BeltController::stop_expired`]). See [`crate::safety::link`] and [`Intent::Stop`].
//! - **Rule 4** (the machine wins): a [`MachineChange`] drops the app's plan for that value. The
//!   machine's echo of the app's own target is no such change ([`Adaptation::EchoIgnored`]).
//! - **Rule 6** (ramp, never jump): speed is written one [`ramp_step`] at a time. The rate can
//!   be changed while the controller exists ([`Intent::SetRampRate`]), within the limits of
//!   [`RampRate`].
//! - **Rule 7** (every write acknowledged or surfaced): a command that failed for good becomes
//!   an [`Effect::CommandFailed`], and [`TargetView`] shows only what the machine accepted or
//!   what the belt was seen to do. What the controller tries before it gives up is listed
//!   below, and every such step is reported as [`Effect::Adapted`].
//! - **Rule 8** (Stop and Pause depend on the machine): see [`Intent::Stop`] and
//!   [`Intent::Pause`].
//!
//! Machines do not all keep to FTMS. What the controller does about it, each of it bounded:
//!
//! - **A target is not answered.** The goal stays and the ramp carries on from the belt speed
//!   the machine reports, so a step is never larger than the ramp allows, whatever became of
//!   the write. After [`UNANSWERED_LIMIT`] writes without any effect on the belt the goal is
//!   dropped and the failure surfaced.
//! - **A target is refused for want of control, or fails.** Control is asked for again and the
//!   goal is sent once more. If the belt runs and the machine refuses it still, Start or Resume
//!   is sent, once per link and whatever the answer, and the goal is sent a last time. Some
//!   machines take targets only from the client that "started" them. This command never goes to
//!   a belt that is not running.
//! - **Control was taken away at the machine.** It is not asked back for the old goal. It is
//!   asked for when a new target is requested.
//! - **An exact speed is refused as invalid.** From then on speeds are rounded to the machine's
//!   increment ([`SpeedGrid`]).
//! - **Start is accepted and the belt stands.** After [`START_KICK_AFTER`] the machine's lowest
//!   speed is written, once. It is the one speed target written to a standing belt, unless
//!   [`Habits::start`] says that this machine wants it at another moment.
//! - **The machine needs something else to start, loses targets that come too fast, or has no
//!   working Pause.** A control test finds that out and the app hands it over as [`Habits`].
//! - **Control was refused while the belt stood.** Some machines give it only while the belt
//!   runs. It is asked for again once the belt runs, once per start of the belt
//!   ([`Adaptation::ControlForRunningBelt`]). Asking moves nothing. It is not done for control
//!   that the machine took away.
//! - **Control is refused, and the machine obeys all the same.** Nothing is written to such a
//!   machine unless [`Habits::despite_refusal`] is set, see there for what that covers.
//! - **Stop is not answered.** A belt that stands is answer enough. While it is slowing down,
//!   Stop is sent again, and no speed target.
//! - **Stop is refused for want of control.** Control is asked for and Stop is sent once more;
//!   meanwhile the user is asked to stop on the console.
//!
//! One thing the controller does without being asked for it by an intent of its own: after a
//! Stop it sets the deck level again, see [`ControlConfig::level_after_stop`]. After a latched
//! Stop it does not: it offers that in the reconnect confirmation ([`ReconnectOffer::level`])
//! and writes the incline only once the user has confirmed.
//!
//! Two further choices, both on the careful side:
//!
//! - A belt-moving command is handed to the session only when the session has nothing in
//!   flight and nothing queued, so no target ever waits in a queue where it could go stale.
//! - Speed targets are written only while the belt is running: the machine reports a speed
//!   above zero and has not reported a stop or pause since. A target loaded into a standing
//!   machine would take effect, unramped, the moment someone presses Start. The exception is
//!   the lowest speed around the app's own Start, see above and [`StartWay`].
//!
//! [`ramp_step`]: crate::control::targets::ramp_step

use std::collections::VecDeque;
use std::num::NonZeroU16;
use std::time::Duration;

use fennecpace_ftms::codec::feature::TargetSettingFeatures;
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::codec::treadmill_data::TreadmillData;
use fennecpace_ftms::session::{
    Action, Capabilities, CommandId, CommandOutcome, ControlState, Event, NoControl, Output,
    Session, SessionConfig, SessionState, SetupFailure, SubmitError,
};

use self::adapt::EchoWindow;
use crate::control::follow::{Follower, MachineChange, Motion, WriteTicket};
use crate::control::targets::{InclinePlan, Next, RampConfig, RampRate, SpeedPlan, TargetConfig};
use crate::safety::caps::{
    BoundedIncline, BoundedSpeed, InclineBounds, InclineLimits, LimitsError, ResolvedIncline,
    ResolvedSpeed, SpeedBounds, SpeedGrid, SpeedLimits, UserCaps,
};
pub use crate::safety::link::LATCHED_STOP_EXPIRY;
use crate::safety::link::{
    AuthorizedWrite, BeltBefore, BeltWrite, GateClosed, GateState, LinkGate, Proposal, SafeCommand,
};
use crate::units::{Incline, Speed};

mod adapt;
#[cfg(test)]
mod tests;

/// Whether the machine's own Start, Stop and Pause procedures are used (safety rule 8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MachineCommands {
    /// Send them and learn from the answer. A machine that answers "op code not supported" is
    /// not asked again on this link.
    Probe,
    /// Never send them: a probe of the machine showed it does not support them.
    Unsupported,
}

/// Ramp to walking pace before stopping ("gentle stop").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GentleStop {
    /// The speed to slow down to before the belt is stopped.
    pub walking_pace: Speed,
    /// Longest wait for the belt to actually reach that speed after the last ramp step was
    /// accepted. After it the belt is stopped regardless.
    pub settle_timeout: Duration,
}

impl Default for GentleStop {
    /// 4.00 km/h, waiting at most 10 s for the belt to get there.
    // A choice, not a measurement: no belt's deceleration has been timed.
    fn default() -> Self {
        Self {
            walking_pace: Speed::from_centi_kmh(400),
            settle_timeout: Duration::from_secs(10),
        }
    }
}

/// What it takes to get the belt of this machine moving.
///
/// Every speed written for it is the lowest one within the machine's range and the user's caps
/// ([`SpeedBounds::lowest`]), written only to a belt that is known to stand, and through the
/// write gate like every target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum StartWay {
    /// Not known: Start or Resume, and the lowest speed if the belt still stands after
    /// [`START_KICK_AFTER`].
    #[default]
    Unknown,
    /// Start or Resume and nothing else.
    Start,
    /// Start or Resume, and the lowest speed as soon as it is answered.
    StartThenSpeed,
    /// The lowest speed and nothing else.
    Speed,
    /// The lowest speed, and Start or Resume once it is accepted.
    SpeedThenStart,
}

impl StartWay {
    /// Whether the first thing sent is a speed.
    const fn speed_first(self) -> bool {
        matches!(self, Self::Speed | Self::SpeedThenStart)
    }
}

/// What is known about the machine on the link beyond what it says about itself, from a control
/// test the user ran with it. [`Default`] is a machine nothing is known about.
///
/// Nothing in here raises a limit, and nothing changes what a Stop does or what is written after
/// a reconnect: the bounds, the write gate and the Stop sequence do not look at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Habits {
    /// How the belt is started and resumed.
    pub start: StartWay,
    /// Whether the machine's Pause is used. Without it a pause holds the plan timer only.
    pub pause: bool,
    /// Shortest time between the answer to one target and the next target. It makes a ramp
    /// slower, never its steps larger, and the ramp of a Stop does not wait for it.
    pub spacing: Duration,
    /// Control despite a refusal: the machine refuses control, and the user has allowed the app
    /// to command it all the same.
    ///
    /// It covers one state only, [`NoControl::Refused`] on a machine that has not had the app in
    /// control: from the moment control is granted, taken away at the machine or ended by a
    /// "control not permitted", this controller does not fall back on it any more, whatever
    /// the machine answers later. See [`BeltController::commands_despite_refusal`].
    pub despite_refusal: bool,
}

impl Default for Habits {
    fn default() -> Self {
        Self {
            start: StartWay::Unknown,
            pause: true,
            spacing: Duration::ZERO,
            despite_refusal: false,
        }
    }
}

/// Settings of a [`BeltController`]. The user's caps are not part of it: they have no default
/// and are passed to [`BeltController::new`] separately.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ControlConfig {
    /// Timeouts of the FTMS session.
    pub session: SessionConfig,
    /// Ramp and coalescing of target writes.
    pub targets: TargetConfig,
    /// Whether the machine's Start, Stop and Pause are used.
    pub machine_commands: MachineCommands,
    /// Gentle stop, or `None` to stop at once.
    pub gentle_stop: Option<GentleStop>,
    /// Whether the deck is set level again after a Stop: a run that ended leaves no incline
    /// behind.
    ///
    /// # When
    ///
    /// After [`Intent::Stop`] or [`Intent::StopNow`], once the stop sequence is over and the
    /// machine has confirmed or reported the stop, or reports the belt standing. So the
    /// machine's Stop is written and answered first, and the incline target follows it. On a
    /// machine without its own Stop the target follows the stop on the console. Never on
    /// [`Intent::Pause`]: a paused run keeps its incline.
    ///
    /// The order is a choice. Before the Stop, the incline write would hold the Stop back for
    /// up to a command timeout, because one command is in flight at a time. Together with the
    /// Stop it would wait in the session's queue, which this controller keeps free of targets.
    /// Waiting until the belt stands would gain nothing and would be late for a window that
    /// closes when it does. FTMS 1.0 does not make the order matter: control permission ends
    /// with the connection, with the status Control Permission Lost and with Reset
    /// (§4.16.2.1), not with Stop or Pause (§4.16.2.9), and Set Target Inclination has no
    /// condition on a running training session (§4.16.2.4). Any procedure may still be
    /// answered with Operation Failed (Table 4.24), and what a real machine does after a Stop
    /// has not been measured: it may level the deck by itself, refuse the target, or drop
    /// control.
    ///
    /// # What is written
    ///
    /// One Set Target Inclination with [`InclineBounds::level`]: 0.0 % where the machine can
    /// be set to it, else the writable value next to it. It passes [`LinkGate::authorize`]
    /// like every incline target (rule 3). Nothing is written if the machine has no incline
    /// control, or if the deck is level already as far as the machine has said: it holds that
    /// target, or it holds no known target and reports that incline. If it has said neither,
    /// the target is written.
    ///
    /// # What it never does
    ///
    /// - It never holds back, delays or replaces a Stop. The write is handed over only when
    ///   the stop sequence is over and the session has nothing in flight and nothing queued.
    /// - It is not part of the exception to rule 3. A latched Stop (asked for while the gate
    ///   is closed, or interrupted by a link loss) levels nothing by itself: only its speed
    ///   reduction passes [`LinkGate::authorize_reduction`], and that path cannot build an
    ///   incline write. See below for what the reconnect confirmation offers instead.
    /// - It is not repeated. A refused or unanswered write is reported once as
    ///   [`Effect::LevelFailed`], which is not a failure of the stop: the belt stopped.
    /// - It does not fight (rule 4): a start, an incline set on the console or asked for by
    ///   an intent, a reset, lost control or a lost link before the write drop it.
    ///
    /// # After a latched Stop: offered, and written only once the user confirmed
    ///
    /// A latched Stop leaves the deck where it is. What it leaves open is offered in the
    /// reconnect confirmation instead: [`ReconnectOffer::level`] carries the incline of a level
    /// deck, and [`Intent::ConfirmReconnect`] with `resume: true` is the user's word for it
    /// (rule 3: the confirmation shows what will be sent). That answer opens the gate and arms
    /// the same levelling as after any Stop: one write through [`LinkGate::authorize`], handed
    /// over once the stop sequence is over and the belt is stopped, never repeated, dropped by
    /// everything listed above. With `resume: false` the gate opens and the deck stays.
    ///
    /// The offer is made while all of this holds:
    ///
    /// - this setting is on, and a Stop was latched that has not expired
    ///   ([`LATCHED_STOP_EXPIRY`]): after an expired Stop the belt may be running on purpose;
    /// - the Stop still waits or is being carried out, or it was carried out (or the belt
    ///   found standing) on the link that is up now. A link lost after that ends the offer:
    ///   what the machine did meanwhile is not known;
    /// - the confirmation is pending and proposes no target of its own;
    /// - the machine takes incline targets and the app holds control;
    /// - the deck is not level as far as the machine has said (as for the write above);
    /// - since the Stop was latched nobody started the belt, set the incline on the console
    ///   or reset the machine, control was not lost, and no [`Intent::Start`] was asked for.
    ///
    /// When one of these changes while the confirmation is pending,
    /// [`Effect::ConfirmReconnect`] is sent again with the offer as it is then.
    pub level_after_stop: bool,
    /// What is known about this machine from a control test.
    pub habits: Habits,
}

impl Default for ControlConfig {
    /// Default timeouts and ramp, machine commands probed, gentle stop on, deck levelled after
    /// a Stop.
    fn default() -> Self {
        Self {
            session: SessionConfig::default(),
            targets: TargetConfig::default(),
            machine_commands: MachineCommands::Probe,
            gentle_stop: Some(GentleStop::default()),
            level_after_stop: true,
            habits: Habits::default(),
        }
    }
}

/// What the user, or the workout engine on their behalf, wants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Intent {
    /// Go to this speed. Clamped, snapped and ramped; the result is reported in
    /// [`Effect::SpeedResolved`].
    SetSpeed(Speed),
    /// Go to this incline. Clamped and snapped; reported in [`Effect::InclineResolved`].
    SetIncline(Incline),
    /// Start the belt, or resume after a pause.
    ///
    /// After a pause that only held the plan timer, with the belt still running, this only
    /// releases the timer. Otherwise the machine's Start or Resume is sent, through the write
    /// gate; if the machine does not support it, [`Effect::StartOnConsole`] asks the user.
    Start,
    /// Pause (safety rule 8). Always answers with [`Effect::PlanTimer`] `Hold`. If the machine
    /// supports Pause it is sent; if not, or if it fails, the pause holds the plan timer only
    /// and [`Effect::PauseHoldsTimerOnly`] says that the belt keeps moving. A machine that
    /// carries Pause out without answering is told by its belt.
    Pause,
    /// Stop (safety rule 8). Never refused and never held back by the write gate.
    ///
    /// With gentle stop configured the speed is first ramped down to walking pace. Then, if the
    /// machine supports Stop, it is sent and [`Effect::Stopped`] follows. If it does not, or
    /// the command fails, [`Effect::StopOnConsole`] asks the user and the speed is ramped down
    /// to the machine minimum, as far as target writes are possible at all. A second `Stop`
    /// during a gentle ramp stops at once.
    ///
    /// Once the belt is stopped the deck is set level again, if the write gate was open when
    /// the Stop was asked for. If it was not, levelling is offered in the reconnect
    /// confirmation and waits for the user's answer: see [`ControlConfig::level_after_stop`].
    ///
    /// A `Stop` is never lost. While the link is down nothing can be sent, so it is latched
    /// ([`StopState::Latched`]) and [`Effect::StopOnConsole`] asks the user meanwhile. When the
    /// link is usable again it is carried out without waiting for the reconnect confirmation,
    /// the one exception to safety rule 3: once the machine has reported its belt speed (or
    /// after [`LATCHED_STOP_REPORT_WAIT`] without a report, on a machine with its own Stop),
    /// the machine's Stop is sent, or the speed is ramped down to the machine minimum. There is
    /// no gentle ramp first. If the machine reports the belt standing, nothing is written. The
    /// same holds for a `Stop` during the pending confirmation, and for a stop that a link loss
    /// interrupted. After it the reconnect confirmation offers no old target to resume; what it
    /// may offer is to level the deck ([`ReconnectOffer::level`]).
    ///
    /// The latch lasts [`LATCHED_STOP_EXPIRY`], counted in the time fed in as elapsed events
    /// while the Stop waits: while the link is down, and while the link is up but nothing
    /// can be written for it. If the link is usable again before that, the Stop is carried
    /// out as described. Otherwise it is dropped, nothing is written, and
    /// [`BeltController::stop_expired`] says so: by then the user has dealt with the belt by
    /// hand, and a late Stop would be a surprise. The link coming and going does not restart
    /// the clock; another `Stop` does, and so does a link loss that interrupts a stop already
    /// being written. A stop that is being written is never cut off by the expiry.
    Stop,
    /// Stop without the gentle ramp.
    StopNow,
    /// The user's answer to [`Effect::ConfirmReconnect`] (safety rule 3). `resume: true` takes
    /// up what was shown: the offered targets, or the levelling of the deck after a latched
    /// Stop ([`ReconnectOffer::level`]), which is then written once the stop sequence is over
    /// and the belt is stopped. `false` opens the gate for new requests and sends nothing.
    ConfirmReconnect {
        /// Whether to request what was offered.
        resume: bool,
    },
    /// Ask the machine for control again after it was lost or refused.
    RequestControl,
    /// Reset the machine, as part of a control test. Sent only while the belt is known to stand
    /// and nothing else is going on, otherwise [`Refusal::NotStanding`]. Afterwards the app
    /// holds no control and has to ask for it. The machine may level its deck by itself.
    Reset,
    /// Replace the user's caps. Takes effect for the next write.
    SetCaps(UserCaps),
    /// Replace the ramp rate (safety rule 6). Takes effect for the next speed write; nothing
    /// is written because of it.
    ///
    /// The rate is within its limits by construction ([`RampRate`]). A ramp under way keeps its
    /// goal and carries on from the target the machine holds, one step of the new rate per
    /// second: it never jumps, and every step is clamped to the caps and the machine range as
    /// before (rule 2). The ramps of a Stop (gentle stop, and the ramp to the machine minimum
    /// on a machine without its own Stop) use this same rate, as they always did: there is one
    /// ramp rate, and a change during such a ramp applies to its next step.
    SetRampRate(RampRate),
}

/// Where a Stop the user asked for stands. See [`BeltController::stop_state`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopState {
    /// No stop is waiting or in progress.
    Idle,
    /// A Stop is latched and waits for the link: nothing can be sent now.
    Latched,
    /// The belt is being stopped: waiting for the machine's first report after a reconnect,
    /// ramping down, or waiting for the answer to the machine's Stop.
    InProgress,
}

/// Longest wait, after a reconnect, for the machine to report its belt speed before a latched
/// Stop is sent without knowing it. Only the machine's own Stop is ever sent that way: a speed
/// target is never written while the belt speed is unknown.
// A choice, not a measurement: it assumes Treadmill Data about once a second, and the app has
// been tried on very few treadmills.
pub const LATCHED_STOP_REPORT_WAIT: Duration = Duration::from_secs(2);

/// How long the belt may stand after the app's Start before the machine's lowest speed is
/// written, counted from the moment Start is handed over. Longer than a machine's countdown.
// A choice. The one machine seen so far counts down for 3.4 s.
pub const START_KICK_AFTER: Duration = Duration::from_secs(6);

/// A belt speed older than this says nothing about the belt any more: a machine may send no data
/// while its belt stands.
// A choice. Machines report about once a second while the belt runs.
const SPEED_STALE_AFTER: Duration = Duration::from_secs(3);

/// The smallest step of [`BeltController::probe_spacing`], in 0.01 km/h: small for a person, and
/// several of them show in the speed the machine reports.
pub const PROBE_STEP: u16 = 10;

/// How many speed targets in a row may go unanswered, without the belt moving towards them,
/// before the goal is dropped. One is written every two seconds or so.
// A choice, not a measurement.
pub const UNANSWERED_LIMIT: u8 = 10;

/// As [`UNANSWERED_LIMIT`], for the incline. Fewer: every write holds the same value.
const UNANSWERED_INCLINE_LIMIT: u8 = 3;

/// How long a refused Stop waits for control before it is given up.
const STOP_CONTROL_WAIT: Duration = Duration::from_secs(3);

/// The widest [`speed_tolerance`]: a tenth of a mile per hour and the rounding of its reports, in
/// 0.01 km/h.
const WIDEST_TOLERANCE: i32 = 17;

/// How far above the walking pace, in 0.01 km/h, a reported speed may lie and still be it at the
/// end of a gentle stop. Covers a belt that runs at whole tenths of a mile per hour (0.16 km/h)
/// and a machine that reports a few hundredths too much. It decides only when the machine's Stop
/// goes out, so it may be wider than [`WIDEST_TOLERANCE`], which tells an echo from a press on
/// the console.
const WALKING_PACE_SLACK: u16 = 20;

/// An incline is written as a value the machine has, so its echo differs by rounding at most.
const INCLINE_TOLERANCE: i32 = 1;

/// How often an unanswered Stop is sent again while the belt is slowing down.
const STOP_REPEATS: u8 = 2;

/// Longest wait, after a reconnect, for the belt speeds that decide whether the run goes on.
/// Without them the user is asked. Machines report about once per second.
const CARRY_ON_WAIT: Duration = Duration::from_secs(5);

/// One input to [`BeltController::handle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Input<'a> {
    /// Something from the link or the clock, passed on to the FTMS session.
    Session(Event<'a>),
    /// Something the user or the workout engine wants.
    Intent(Intent),
}

/// What the app can do with the connected machine, decided by what it accepts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ProductMode {
    /// Mode A: speed and incline targets are written.
    FullControl,
    /// Mode B: incline is written; speed is a prompt to the user.
    InclineControl,
    /// Speed is written; incline is a prompt to the user.
    SpeedControl,
    /// Mode C: nothing is written; every target is a prompt to the user.
    Coach,
}

/// Why nothing can be written on one axis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Unavailable {
    /// No link, or the connect sequence has not finished.
    NotConnected,
    /// The app holds no control permission.
    NoControl(NoControl),
    /// The machine does not offer this target: its feature bits say so, could not be read, or
    /// it answered a write with "op code not supported".
    NotSupported,
    /// The machine's range cannot be used, so no value can be shown to be inside it.
    Range(LimitsError),
    /// The user cap lies below the machine minimum.
    CapBelowMachineMinimum,
}

/// Why an intent led to no write.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Refusal {
    /// The write gate is closed (safety rule 3). The request was recorded for the reconnect
    /// confirmation.
    Gate(GateClosed),
    /// Nothing can be written on this axis. The app shows the target as a prompt instead.
    Axis(Unavailable),
    /// A stop is in progress.
    Stopping,
    /// The session did not accept the command.
    Session(SubmitError),
    /// There is no reconnect confirmation to answer.
    NothingToConfirm,
    /// A Reset was asked for and the belt is not known to stand, or a command is under way.
    NotStanding,
}

/// A command sent to the machine, for [`Effect::CommandFailed`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BeltCommand {
    /// A speed target.
    Speed(Speed),
    /// An incline target.
    Incline(Incline),
    /// Start or resume.
    Start,
    /// Stop.
    Stop,
    /// Pause.
    Pause,
    /// Request control.
    RequestControl,
    /// Reset.
    Reset,
}

/// What the plan timer of the workout engine should do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PlanTimer {
    /// Hold it.
    Hold,
    /// Let it run.
    Run,
}

/// The targets to display (safety rule 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TargetView {
    /// The speed target the machine accepted or announced last. The only speed target to show
    /// as current.
    pub speed: Option<Speed>,
    /// Where the app is ramping to, if it is; to be shown as "going to", not as current.
    pub speed_goal: Option<Speed>,
    /// The incline target the machine accepted or announced last.
    pub incline: Option<Incline>,
    /// The incline the app is about to write, if any.
    pub incline_goal: Option<Incline>,
}

/// What confirming a reconnect would request, resolved against the machine now connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ReconnectOffer {
    /// The speed that would be ramped to, or `None` if no speed would be sent.
    pub speed: Option<ResolvedSpeed>,
    /// The incline that would be written, or `None` if none would be sent.
    pub incline: Option<ResolvedIncline>,
    /// After a latched Stop: the incline of a level deck ([`InclineBounds::level`]), which
    /// confirming would write once the belt is stopped. `None` if the deck would not be
    /// moved. Never set together with `speed` or `incline`: it is not a target taken up
    /// again but what the Stop left open, see [`ControlConfig::level_after_stop`].
    pub level: Option<Incline>,
}

/// Something the controller did to get along with the machine. For the log: what went on
/// between a request and its success or failure. See the [module documentation](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Adaptation {
    /// The machine announced the app's own target as a change. Ignored.
    EchoIgnored(MachineChange),
    /// A target was not answered, or its write failed on the way. The goal stays.
    Unanswered {
        /// The target.
        command: BeltCommand,
        /// How the command ended.
        outcome: CommandOutcome,
        /// The belt speed the machine reported last.
        measured: Option<Speed>,
    },
    /// A command was refused. Control is asked for again, then it is sent once more.
    AskedForControl {
        /// What was refused.
        command: BeltCommand,
        /// The answer.
        outcome: CommandOutcome,
    },
    /// Control was away when a target was requested. It is asked for; the target waits.
    ControlForTarget,
    /// An exact speed was refused as invalid: from now on speeds are rounded to the machine's
    /// increment.
    SpeedOnIncrement(Speed),
    /// The machine kept refusing the speed: Start or Resume was sent to the running belt.
    StartForTargets,
    /// How that ended. Has no consequence.
    StartForTargetsEnded(CommandOutcome),
    /// Start was not answered. Taken as accepted.
    StartUnanswered,
    /// The belt stood after Start: the machine's lowest speed was sent.
    LowestSpeedAfterStart(Speed),
    /// How that ended.
    LowestSpeedEnded(CommandOutcome),
    /// The machine's lowest speed was sent to start the belt ([`StartWay`]).
    LowestSpeedToStart(Speed),
    /// Control was refused earlier and the belt runs now: it is asked for once more.
    ControlForRunningBelt,
}

/// One consequence of an input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Perform this GATT operation and feed its result back as [`Input::Session`].
    Gatt(Action),
    /// The connect sequence finished.
    Connected {
        /// What the machine offers.
        capabilities: Capabilities,
        /// Whether control was granted.
        control: ControlState,
        /// What the app can do with it.
        mode: ProductMode,
    },
    /// The device cannot be used as a treadmill.
    Unusable(SetupFailure),
    /// The link dropped. Every pending ramp and command is gone.
    LinkLost {
        /// What the app was pursuing; offered again after a reconnect.
        would_resume: Proposal,
    },
    /// Reconnected: nothing is written until the user answers with
    /// [`Intent::ConfirmReconnect`]. Shows what would be sent (safety rule 3). Sent again when
    /// a new request is made, and whenever the offer changes for another reason (the caps,
    /// what the machine takes, whether levelling the deck is still offered).
    ConfirmReconnect(ReconnectOffer),
    /// Reconnected, and the belt runs on as before the dropout: the run goes on without a
    /// question, and what was asked for meanwhile is sent.
    CarriedOn {
        /// The belt speed the machine reported.
        measured: Speed,
        /// What is requested now.
        request: Proposal,
    },
    /// The controller worked around something the machine did. For the log.
    Adapted(Adaptation),
    /// Treadmill Data arrived.
    Data(TreadmillData),
    /// The machine changed something by itself; the app's plan for it was dropped (rule 4).
    MachineChanged(MachineChange),
    /// Control permission changed.
    ControlChanged(ControlState),
    /// The product mode changed, for example after control was lost.
    Mode(ProductMode),
    /// The targets to display changed.
    Target(TargetView),
    /// A speed request was accepted as a goal: what was asked, what will be sent, and why they
    /// differ if they do.
    SpeedResolved(ResolvedSpeed),
    /// As [`Effect::SpeedResolved`], for incline.
    InclineResolved(ResolvedIncline),
    /// An intent led to no write.
    NotWritten {
        /// The intent.
        intent: Intent,
        /// Why.
        reason: Refusal,
    },
    /// A command was not confirmed by the machine (safety rule 7). The plan behind it was
    /// dropped; [`Effect::Target`] shows what the machine last accepted.
    CommandFailed {
        /// The command.
        command: BeltCommand,
        /// How it ended.
        outcome: CommandOutcome,
    },
    /// A speed goal is waiting because the belt is not running. The user starts it on the
    /// console, or the app sends [`Intent::Start`].
    WaitingForBelt,
    /// The machine confirmed Stop.
    Stopped,
    /// The app cannot stop the belt: tell the user to press Stop on the console.
    StopOnConsole,
    /// The app cannot start the belt: tell the user to press Start on the console.
    StartOnConsole,
    /// The pause only holds the plan timer: the belt keeps moving.
    PauseHoldsTimerOnly,
    /// Hold or release the plan timer.
    PlanTimer(PlanTimer),
    /// The machine did not confirm the incline target that sets the deck level after a Stop
    /// ([`ControlConfig::level_after_stop`]). To be logged, not shown as a failed command: the
    /// stop itself is not in question, and the deck stays where the machine leaves it.
    LevelFailed {
        /// The incline that was written.
        incline: Incline,
        /// How it ended.
        outcome: CommandOutcome,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Axis<B> {
    Available(B),
    Unavailable(Unavailable),
}

impl<B> Axis<B> {
    /// Whether the machine could be controlled on this axis, caps aside.
    const fn machine_capable(&self) -> bool {
        matches!(
            self,
            Self::Available(_) | Self::Unavailable(Unavailable::CapBelowMachineMinimum)
        )
    }
}

#[derive(Debug, Clone, Copy)]
struct PendingWrite<T> {
    id: CommandId,
    value: T,
    ticket: WriteTicket,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopPhase {
    None,
    /// Ramping down to walking pace.
    GentleRamp {
        goal: Speed,
    },
    /// Walking pace was accepted; waiting for the belt to get there.
    GentleSettle {
        goal: Speed,
        remaining: Duration,
    },
    /// The machine's Stop is in flight.
    Commanded,
    /// The machine refused its Stop for want of control, which is being asked for.
    AwaitingControl {
        remaining: Duration,
    },
    /// The machine cannot stop; ramping down to its minimum.
    FallbackRamp,
    /// A latched Stop after a reconnect: waiting for the machine to report its belt speed.
    /// `blind_stop_in` is how long until the machine's Stop is sent without that report;
    /// `None` once that was tried or cannot be done.
    AwaitingReport {
        blind_stop_in: Option<Duration>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PauseState {
    None,
    /// The machine's Pause is in flight.
    Requested,
    /// The machine is paused by the app.
    Machine,
    /// Only the plan timer is held.
    TimerOnly,
}

/// How far the controller has gone to get a refused speed accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Refusals {
    None,
    /// Refused once; control was asked for and the goal is sent again.
    AskedForControl,
    /// Refused again; Start or Resume was sent, or is due.
    Started,
}

/// Whether a Start refused for want of control is sent again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StartRetry {
    /// Not refused yet.
    Unused,
    /// Waits for control.
    Waiting,
    /// Was sent again.
    Used,
}

/// Most rounds of "process session outputs, then look for the next write" per input. Each
/// round either hands one command to the session or ends the loop, and only a few kinds of
/// command can become due at once; the bound only makes termination obvious.
const MAX_ROUNDS: usize = 8;

/// Drives one treadmill. See the [module documentation](self).
#[derive(Debug)]
pub struct BeltController {
    config: ControlConfig,
    caps: UserCaps,
    session: Session,
    gate: LinkGate,
    follower: Follower,
    speed_plan: SpeedPlan,
    incline_plan: InclinePlan,
    speed_axis: Axis<SpeedBounds>,
    incline_axis: Axis<InclineBounds>,
    /// The machine answered a speed write with "op code not supported" on this link.
    speed_refused: bool,
    incline_refused: bool,
    machine_stop_usable: bool,
    machine_start_usable: bool,
    speed_write: Option<PendingWrite<BoundedSpeed>>,
    incline_write: Option<PendingWrite<BoundedIncline>>,
    /// The deck is set level once the belt is stopped ([`ControlConfig::level_after_stop`]):
    /// a Stop was asked for with the gate open, or the user confirmed the reconnect that
    /// offered it after a latched Stop.
    level_armed: bool,
    /// A Stop was latched, so its levelling could not be armed: the reconnect confirmation
    /// may offer it ([`Self::offer`]). This flag writes nothing and arms nothing by itself;
    /// only [`Intent::ConfirmReconnect`] with `resume: true` turns it into `level_armed`.
    level_offer: bool,
    /// The offer the app was told last on this link, so a changed one is told again.
    offered: Option<ReconnectOffer>,
    /// The incline write that sets the deck level, in flight.
    level_write: Option<PendingWrite<BoundedIncline>>,
    stop_command: Option<CommandId>,
    pause_command: Option<CommandId>,
    start_command: Option<CommandId>,
    /// The machine reported a stop or a pause since that Start was asked for: no answer to it
    /// then means that it did not start.
    start_overruled: bool,
    control_command: Option<CommandId>,
    stop: StopPhase,
    /// The last Stop asked for expired while latched; nothing was written for it.
    stop_expired: bool,
    pause: PauseState,
    /// Taken when the machine's Pause was sent.
    pause_ticket: Option<WriteTicket>,
    /// Time since the machine last reported a belt speed.
    since_speed: Duration,
    waiting_for_belt: bool,
    speed_echo: EchoWindow,
    incline_echo: EchoWindow,
    /// The machine announced the target of the speed write in flight: it holds it, whether it
    /// answers or not.
    speed_echoed: bool,
    incline_echoed: bool,
    /// Which speeds are written. Back to exact on every new link.
    speed_grid: SpeedGrid,
    /// Goals that wait for control.
    held: Proposal,
    refusals: Refusals,
    /// The belt speed when the first of them came.
    refused_at: Option<Speed>,
    incline_refused_once: bool,
    /// Speed writes without an answer since the belt last moved towards one.
    unanswered: u8,
    /// The belt speed when the first of them was counted.
    unanswered_from: Option<Speed>,
    unanswered_incline: u8,
    unanswered_incline_from: Option<Incline>,
    /// Start or Resume is to be sent for the sake of the targets.
    start_for_targets_due: bool,
    /// It was sent on this link.
    start_for_targets_used: bool,
    start_for_targets: Option<CommandId>,
    /// Time until the lowest speed is written if the belt still stands.
    start_kick: Option<Duration>,
    start_kick_write: Option<PendingWrite<BoundedSpeed>>,
    /// The lowest speed that starts the belt, or comes before Start ([`StartWay`]).
    start_speed: Option<PendingWrite<BoundedSpeed>>,
    /// Time until the next target may be written ([`Habits::spacing`]).
    target_wait: Duration,
    /// The app has held control, or the machine has taken it away: a refusal from here on is
    /// not one that [`Habits::despite_refusal`] covers. Never goes back.
    control_seen: bool,
    /// The last refusal of control came while the belt was not running: it says nothing about a
    /// running belt.
    ask_when_running: bool,
    reset_command: Option<CommandId>,
    start_retry: StartRetry,
    /// The user asked for Stop, and since then neither for a speed or a start nor has anybody
    /// started the belt. Such a run does not carry on by itself after a dropout, also if the
    /// machine could not be stopped from here.
    stop_wanted: bool,
    /// The Stop in progress was already sent again after a refusal.
    stop_retried: bool,
    /// How often it was sent again for want of an answer.
    stop_repeats: u8,
    /// The belt speed when the machine's Stop was sent.
    stop_from: Option<Speed>,
    /// The ramp down to the machine minimum has written a step.
    fallback_written: bool,
    /// The lowest speed target the machine may hold after it left a Stop, or a step of the
    /// ramp that followed, unanswered: no ramp of a Stop starts above it. Forgotten as soon as
    /// the machine's target is known again, the belt halts or starts, another speed is
    /// written for anything but a Stop, or the link drops.
    stop_ceiling: Option<Speed>,
    /// The user asked for control and has not been told the outcome.
    control_asked: bool,
    /// A target whose answer the link loss cut off.
    lost_write: (Option<Speed>, Option<Incline>),
    /// How long the first belt speed after a reconnect is still waited for.
    carry_on_wait: Duration,
    /// Session outputs not yet processed.
    inbox: VecDeque<Output>,
    shown: TargetView,
    mode: Option<ProductMode>,
    /// The mode the app was last told.
    published_mode: Option<ProductMode>,
}

impl BeltController {
    /// A controller without a link.
    ///
    /// `caps` are the user's limits. They must come from the user's settings: there is no
    /// default, see [`crate::safety::caps`].
    #[must_use]
    pub fn new(config: ControlConfig, caps: UserCaps) -> Self {
        let usable = config.machine_commands == MachineCommands::Probe;
        Self {
            config,
            caps,
            session: Session::new(config.session),
            gate: LinkGate::new(),
            follower: Follower::new(),
            speed_plan: SpeedPlan::new(config.targets),
            incline_plan: InclinePlan::new(config.targets),
            speed_axis: Axis::Unavailable(Unavailable::NotConnected),
            incline_axis: Axis::Unavailable(Unavailable::NotConnected),
            speed_refused: false,
            incline_refused: false,
            machine_stop_usable: usable,
            machine_start_usable: usable,
            speed_write: None,
            incline_write: None,
            level_armed: false,
            level_offer: false,
            offered: None,
            level_write: None,
            stop_command: None,
            pause_command: None,
            start_command: None,
            start_overruled: false,
            control_command: None,
            stop: StopPhase::None,
            stop_expired: false,
            pause: PauseState::None,
            pause_ticket: None,
            since_speed: Duration::ZERO,
            waiting_for_belt: false,
            speed_echo: EchoWindow::default(),
            incline_echo: EchoWindow::default(),
            speed_echoed: false,
            incline_echoed: false,
            speed_grid: SpeedGrid::Exact,
            held: Proposal::default(),
            refusals: Refusals::None,
            refused_at: None,
            incline_refused_once: false,
            unanswered: 0,
            unanswered_from: None,
            unanswered_incline: 0,
            unanswered_incline_from: None,
            start_for_targets_due: false,
            start_for_targets_used: false,
            start_for_targets: None,
            start_kick: None,
            start_kick_write: None,
            start_speed: None,
            target_wait: Duration::ZERO,
            control_seen: false,
            ask_when_running: false,
            reset_command: None,
            start_retry: StartRetry::Unused,
            stop_wanted: false,
            stop_retried: false,
            stop_repeats: 0,
            stop_from: None,
            fallback_written: false,
            stop_ceiling: None,
            control_asked: false,
            lost_write: (None, None),
            carry_on_wait: Duration::ZERO,
            inbox: VecDeque::new(),
            shown: TargetView::default(),
            mode: None,
            published_mode: None,
        }
    }

    /// Takes one input and returns what follows from it, in order.
    pub fn handle(&mut self, input: Input<'_>) -> Vec<Effect> {
        let mut fx = Vec::new();
        match input {
            Input::Session(event) => {
                if let Event::Elapsed(span) = event {
                    self.elapsed(span);
                }
                let mut out = Vec::new();
                self.session.handle(event, &mut out);
                self.inbox.extend(out);
            }
            Input::Intent(intent) => self.intent(intent, &mut fx),
        }
        for _ in 0..MAX_ROUNDS {
            self.drain(&mut fx);
            if !self.advance(&mut fx) {
                break;
            }
        }
        self.drain(&mut fx);
        self.publish(&mut fx);
        fx
    }

    /// The targets to display right now.
    #[must_use]
    pub fn view(&self) -> TargetView {
        TargetView {
            speed: self.follower.speed_target(),
            speed_goal: match (&self.speed_axis, self.speed_plan.goal()) {
                (Axis::Available(bounds), Some(goal)) => Some(bounds.resolve(goal).target.speed()),
                _ => None,
            },
            incline: self.follower.incline_target(),
            incline_goal: match (&self.incline_axis, self.incline_plan.goal()) {
                (Axis::Available(bounds), Some(goal)) => {
                    Some(bounds.resolve(goal).target.incline())
                }
                _ => None,
            },
        }
    }

    /// What the app can do with the machine, or `None` while not connected.
    #[must_use]
    pub const fn mode(&self) -> Option<ProductMode> {
        self.mode
    }

    /// The state of the write gate (safety rule 3).
    #[must_use]
    pub const fn gate(&self) -> GateState {
        self.gate.state()
    }

    /// Where a Stop the user asked for stands: latched until the link is back, in progress, or
    /// neither.
    #[must_use]
    pub fn stop_state(&self) -> StopState {
        if self.stop != StopPhase::None {
            StopState::InProgress
        } else if self.gate.stop_latched() {
            StopState::Latched
        } else {
            StopState::Idle
        }
    }

    /// Whether the last Stop asked for expired while it was latched: [`LATCHED_STOP_EXPIRY`]
    /// passed before anything could be written for it, so nothing was and nothing will be.
    /// Stays `true` until the next [`Intent::Stop`] or [`Intent::StopNow`].
    #[must_use]
    pub const fn stop_expired(&self) -> bool {
        self.stop_expired
    }

    /// Whether the link is back and the machine has not said yet whether the belt runs on as
    /// before. Until it has, the app does not ask the user to confirm the reconnect.
    #[must_use]
    pub const fn may_carry_on(&self) -> bool {
        self.gate.may_carry_on()
    }

    /// The run is over or given up while the link was away: what was asked for in it is not sent
    /// by itself when the link comes back, only if the user confirms it.
    pub const fn ask_before_resuming(&mut self) {
        self.gate.ask_first();
    }

    /// Changes the gentle stop for the next Stop. A Stop that is ramping down already keeps the
    /// pace it heads for; nothing is written because of the change.
    pub const fn set_gentle_stop(&mut self, gentle: Option<GentleStop>) {
        self.config.gentle_stop = gentle;
    }

    /// Replaces what is known about the machine. Nothing is written because of it. Taking back
    /// [`Habits::despite_refusal`] drops every target that rested on it.
    pub fn set_habits(&mut self, habits: Habits) {
        self.config.habits = habits;
        self.target_wait = self.target_wait.min(habits.spacing);
        self.refresh_axes();
    }

    /// What is known about the machine, as last handed over.
    #[must_use]
    pub const fn habits(&self) -> Habits {
        self.config.habits
    }

    /// For a control test: ramps in small steps with this time from the answer to the next
    /// write, until it is taken back with `None` or the belt is stopped. A step is the smallest
    /// multiple of the machine's increment that is at least [`PROBE_STEP`], and it is returned.
    /// `None` if the pace is not used, because it would be faster than the ramp in force or no
    /// speed can be written.
    pub fn probe_spacing(&mut self, spacing: Option<Duration>) -> Option<NonZeroU16> {
        let ramp = self.config.targets.ramp;
        self.speed_plan.set_ramp(ramp);
        let (Some(interval), Axis::Available(bounds)) = (spacing, self.speed_axis) else {
            return None;
        };
        if self.stop_state() != StopState::Idle {
            return None;
        }
        let increment = bounds.limits().increment();
        let step = increment.saturating_mul(
            NonZeroU16::new(PROBE_STEP.div_ceil(increment.get())).unwrap_or(NonZeroU16::MIN),
        );
        // Compared as products: no division, no rounding.
        let wanted = u128::from(step.get()).saturating_mul(ramp.interval.as_millis());
        let allowed = u128::from(ramp.step.get()).saturating_mul(interval.as_millis());
        if wanted > allowed {
            return None;
        }
        self.speed_plan.set_ramp(RampConfig { step, interval });
        Some(step)
    }

    /// Whether the machine refuses control and is commanded all the same: the user allowed it
    /// ([`Habits::despite_refusal`]), the last answer to a request for control was a refusal,
    /// and this controller has neither held control nor seen it taken away.
    #[must_use]
    pub const fn commands_despite_refusal(&self) -> bool {
        self.config.habits.despite_refusal
            && !self.control_seen
            && matches!(
                self.session.control(),
                ControlState::Denied(NoControl::Refused(_))
            )
    }

    /// Whether targets and Start may be sent: the app holds control, or
    /// [`Self::commands_despite_refusal`].
    #[must_use]
    pub const fn may_command(&self) -> bool {
        self.session.control().is_usable() || self.commands_despite_refusal()
    }

    /// Whether control is missing and being asked for right now.
    #[must_use]
    pub fn regaining_control(&self) -> bool {
        self.session.regaining_control()
    }

    /// Whether [`Intent::Start`] would send something to the machine now.
    #[must_use]
    pub fn can_start(&self) -> bool {
        (self.machine_start_usable
            || (self.config.habits.start == StartWay::Speed
                && matches!(self.speed_axis, Axis::Available(_))))
            && self.session.state() == SessionState::Ready
            && self.may_command()
            && self.gate.state() == GateState::Open
    }

    /// Whether a Stop could do anything to the belt right now: the session is ready, and the
    /// machine has its own Stop (as far as known) or takes speed targets. `false` while the
    /// link is down and on a machine the app cannot control.
    #[must_use]
    pub fn can_stop_or_slow(&self) -> bool {
        (self.machine_stop_usable && self.session.can_write_stop())
            || matches!(self.speed_axis, Axis::Available(_))
    }

    /// Where the FTMS session is.
    #[must_use]
    pub const fn session_state(&self) -> SessionState {
        self.session.state()
    }

    /// Whether the app holds control permission.
    #[must_use]
    pub const fn control(&self) -> ControlState {
        self.session.control()
    }

    /// The user's caps in force.
    #[must_use]
    pub const fn caps(&self) -> UserCaps {
        self.caps
    }

    /// The speed ramp in force: the one of the [`ControlConfig`], or of the last
    /// [`Intent::SetRampRate`].
    #[must_use]
    pub const fn ramp(&self) -> RampConfig {
        self.config.targets.ramp
    }

    /// The machine as last reported.
    #[must_use]
    pub const fn machine(&self) -> &Follower {
        &self.follower
    }

    /// The speeds that may be written now.
    ///
    /// # Errors
    ///
    /// [`Unavailable`] if no speed can be written, with the reason.
    pub const fn speed_bounds(&self) -> Result<SpeedBounds, Unavailable> {
        match self.speed_axis {
            Axis::Available(bounds) => Ok(bounds),
            Axis::Unavailable(reason) => Err(reason),
        }
    }

    /// The inclines that may be written now.
    ///
    /// # Errors
    ///
    /// [`Unavailable`] if no incline can be written, with the reason.
    pub const fn incline_bounds(&self) -> Result<InclineBounds, Unavailable> {
        match self.incline_axis {
            Axis::Available(bounds) => Ok(bounds),
            Axis::Unavailable(reason) => Err(reason),
        }
    }

    /// The speeds that could be written if the app were allowed to command the machine, control
    /// permission aside: for a question to the user before control is there. Nothing is written
    /// by these bounds.
    #[must_use]
    pub fn speed_bounds_with_control(&self) -> Option<SpeedBounds> {
        match self.speed_axis_of(self.session.capabilities()?) {
            Axis::Available(bounds) => Some(bounds),
            Axis::Unavailable(_) => None,
        }
    }

    /// As [`Self::speed_bounds_with_control`], for the incline.
    #[must_use]
    pub fn incline_bounds_with_control(&self) -> Option<InclineBounds> {
        match self.incline_axis_of(self.session.capabilities()?) {
            Axis::Available(bounds) => Some(bounds),
            Axis::Unavailable(_) => None,
        }
    }

    // --- intents --------------------------------------------------------------------------

    fn intent(&mut self, intent: Intent, fx: &mut Vec<Effect>) {
        match intent {
            Intent::SetSpeed(speed) => self.set_speed(speed, fx),
            Intent::SetIncline(incline) => self.set_incline(incline, fx),
            Intent::Start => self.start(fx),
            Intent::Pause => self.pause(fx),
            Intent::Stop => self.stop(false, fx),
            Intent::StopNow => self.stop(true, fx),
            Intent::ConfirmReconnect { resume } => {
                // Whether levelling the deck is offered right now: what the user was shown.
                let level = self.offer().level.is_some();
                match self.gate.confirm(resume) {
                    Some(proposal) => {
                        // Answered. The offer to level is not made again for this Stop.
                        self.level_offer = false;
                        self.offered = None;
                        if let Some(speed) = proposal.speed {
                            self.set_speed(speed, fx);
                        }
                        if let Some(incline) = proposal.incline {
                            self.set_incline(incline, fx);
                        }
                        if resume && level {
                            // The user's word for the incline write (rule 3). Nothing is
                            // written here: the gate is open now, and `level_due` hands the
                            // write over once the stop sequence is over and the belt stopped.
                            self.level_armed = true;
                        }
                    }
                    None => fx.push(Effect::NotWritten {
                        intent,
                        reason: Refusal::NothingToConfirm,
                    }),
                }
            }
            Intent::RequestControl => match self.submit_safe(SafeCommand::RequestControl) {
                Ok(id) => {
                    self.control_command = Some(id);
                    self.control_asked = true;
                }
                Err(error) => fx.push(Effect::NotWritten {
                    intent,
                    reason: Refusal::Session(error),
                }),
            },
            Intent::Reset => self.reset(fx),
            Intent::SetCaps(caps) => self.set_caps(caps, fx),
            Intent::SetRampRate(rate) => {
                self.config.targets.ramp = RampConfig::from_rate(rate);
                self.speed_plan.set_ramp(self.config.targets.ramp);
            }
        }
    }

    fn set_speed(&mut self, speed: Speed, fx: &mut Vec<Effect>) {
        let intent = Intent::SetSpeed(speed);
        // A latched Stop counts as stopping: no speed is pursued or proposed until it is done.
        if self.stop_state() != StopState::Idle {
            fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Stopping,
            });
            return;
        }
        if let Some(closed) = self.gate.closed() {
            self.gate.propose_speed(speed);
            fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Gate(closed),
            });
            if closed == GateClosed::AwaitingConfirmation {
                self.push_offer(fx);
            }
            return;
        }
        if matches!(
            self.speed_axis,
            Axis::Unavailable(Unavailable::NoControl(_))
        ) && self.ask_for_control(fx)
        {
            self.held.speed = Some(speed);
            return;
        }
        match self.speed_axis {
            Axis::Available(bounds) => {
                fx.push(Effect::SpeedResolved(bounds.resolve(speed)));
                if self.speed_plan.goal().is_none() {
                    self.forget_speed_trouble();
                }
                self.stop_wanted = false;
                self.speed_plan.request(speed);
            }
            Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Axis(reason),
            }),
        }
    }

    /// A target is wanted and control is away: asks for it, unless that is under way already.
    /// Returns whether control may come.
    fn ask_for_control(&mut self, fx: &mut Vec<Effect>) -> bool {
        if self.session.regaining_control() {
            return true;
        }
        let asked = self.submit_safe(SafeCommand::RequestControl).is_ok();
        if asked {
            fx.push(Effect::Adapted(Adaptation::ControlForTarget));
        }
        asked
    }

    /// A new speed goal starts with a clean sheet.
    const fn forget_speed_trouble(&mut self) {
        self.refusals = Refusals::None;
        self.unanswered = 0;
        self.unanswered_from = None;
    }

    /// Drops everything the controller would still do by itself to move or speed up the belt,
    /// the plans aside: the user stops or pauses, or somebody is at the console.
    const fn drop_speed_attempts(&mut self) {
        self.held.speed = None;
        self.start_for_targets_due = false;
        self.start_kick = None;
        self.start_retry = StartRetry::Used;
    }

    fn set_incline(&mut self, incline: Incline, fx: &mut Vec<Effect>) {
        let intent = Intent::SetIncline(incline);
        if let Some(closed) = self.gate.closed() {
            self.gate.propose_incline(incline);
            fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Gate(closed),
            });
            if closed == GateClosed::AwaitingConfirmation {
                self.push_offer(fx);
            }
            return;
        }
        // Asked for after the Stop: this incline, not a level deck.
        self.level_armed = false;
        if matches!(
            self.incline_axis,
            Axis::Unavailable(Unavailable::NoControl(_))
        ) && self.ask_for_control(fx)
        {
            self.held.incline = Some(incline);
            return;
        }
        match self.incline_axis {
            Axis::Available(bounds) => {
                fx.push(Effect::InclineResolved(bounds.resolve(incline)));
                if self.incline_plan.goal() != Some(incline) {
                    self.unanswered_incline = 0;
                    self.incline_refused_once = false;
                }
                self.incline_plan.request(incline);
            }
            Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Axis(reason),
            }),
        }
    }

    fn set_caps(&mut self, caps: UserCaps, fx: &mut Vec<Effect>) {
        self.caps = caps;
        let speed_goal = self.speed_plan.goal();
        let incline_goal = self.incline_plan.goal();
        self.refresh_axes();
        // Show again what the goals in progress turn into under the new caps.
        if let Some(goal) = speed_goal {
            match self.speed_axis {
                Axis::Available(bounds) => fx.push(Effect::SpeedResolved(bounds.resolve(goal))),
                Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                    intent: Intent::SetSpeed(goal),
                    reason: Refusal::Axis(reason),
                }),
            }
        }
        if let Some(goal) = incline_goal {
            match self.incline_axis {
                Axis::Available(bounds) => fx.push(Effect::InclineResolved(bounds.resolve(goal))),
                Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                    intent: Intent::SetIncline(goal),
                    reason: Refusal::Axis(reason),
                }),
            }
        }
    }

    fn start(&mut self, fx: &mut Vec<Effect>) {
        if self.pause == PauseState::TimerOnly {
            if !self.belt_halted() {
                self.release_timer(fx);
                return;
            }
            // The belt came to stand after all: it has to be started like any other.
            self.follower.paused_unconfirmed();
        }
        if self.stop_state() != StopState::Idle {
            fx.push(Effect::NotWritten {
                intent: Intent::Start,
                reason: Refusal::Stopping,
            });
            return;
        }
        // The belt is to run again: the deck is not moved for a stop that is over, and
        // moving it is not offered any more either.
        self.level_armed = false;
        self.level_offer = false;
        self.stop_wanted = false;
        if self.start_command.is_some() || self.start_speed.is_some() {
            return;
        }
        if self.config.habits.start.speed_first() && self.start_with_speed(fx) {
            self.start_retry = StartRetry::Unused;
            return;
        }
        if !self.machine_start_usable {
            self.start_on_console(fx);
            return;
        }
        // Starting moves the belt, so it passes the gate like a target (rule 3).
        match self.gate.authorize(BeltWrite::Start) {
            Ok(write) => match self.submit_write(write) {
                Ok(id) => {
                    self.start_command = Some(id);
                    self.start_overruled = false;
                    self.start_kick = self.kick_delay();
                    self.start_retry = StartRetry::Unused;
                }
                Err(_) => self.start_on_console(fx),
            },
            Err(closed) => fx.push(Effect::NotWritten {
                intent: Intent::Start,
                reason: Refusal::Gate(closed),
            }),
        }
    }

    /// The user has to start the belt. A pause that held the timer only is over with that: the
    /// machine need not say when its belt runs again, so nothing else would release the timer.
    fn start_on_console(&mut self, fx: &mut Vec<Effect>) {
        if self.pause == PauseState::TimerOnly {
            self.release_timer(fx);
        }
        fx.push(Effect::StartOnConsole);
    }

    fn release_timer(&mut self, fx: &mut Vec<Effect>) {
        self.pause = PauseState::None;
        fx.push(Effect::PlanTimer(PlanTimer::Run));
    }

    /// Whether the belt stands for all the app can tell: the machine says so, or it has stopped
    /// reporting the speed of a belt it reported before.
    fn belt_halted(&self) -> bool {
        self.belt_stands()
            || (self.follower.measured_speed().is_some() && self.since_speed >= SPEED_STALE_AFTER)
    }

    /// How long after a Start the lowest speed is due if the belt still stands.
    const fn kick_delay(&self) -> Option<Duration> {
        match self.config.habits.start {
            StartWay::Unknown => Some(START_KICK_AFTER),
            // As soon as Start is answered: nothing is written while it is in flight.
            StartWay::StartThenSpeed => Some(Duration::ZERO),
            StartWay::Start | StartWay::Speed | StartWay::SpeedThenStart => None,
        }
    }

    /// Whether the machine has said that the belt stands.
    #[must_use]
    pub fn belt_stands(&self) -> bool {
        self.follower.measured_speed() == Some(Speed::ZERO)
            || (matches!(self.follower.motion(), Motion::Stopped | Motion::Paused)
                && !self.follower.belt_moving())
    }

    /// Writes the lowest speed to a standing belt to start it ([`StartWay`]). Returns whether it
    /// was handed over; if not, nothing was written.
    fn start_with_speed(&mut self, fx: &mut Vec<Effect>) -> bool {
        let Axis::Available(bounds) = self.speed_axis else {
            return false;
        };
        if !self.belt_stands() || !self.session_idle() {
            return false;
        }
        let value = bounds.lowest();
        let ticket = self.follower.speed_ticket();
        let Ok(id) = self.authorized(BeltWrite::Speed(value)) else {
            return false;
        };
        self.start_speed = Some(PendingWrite { id, value, ticket });
        self.start_overruled = false;
        self.start_kick = None;
        self.speed_echo.wrote(i32::from(value.centi_kmh()));
        fx.push(Effect::Adapted(Adaptation::LowestSpeedToStart(
            value.speed(),
        )));
        true
    }

    /// The answer to [`Self::start_with_speed`].
    fn start_speed_finished(
        &mut self,
        write: PendingWrite<BoundedSpeed>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            self.follower.speed_accepted(write.ticket, write.value);
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.speed_refused = true;
            self.refresh_axes();
            fx.push(Effect::CommandFailed {
                command: BeltCommand::Speed(write.value.speed()),
                outcome,
            });
            self.start_on_console(fx);
            return;
        }
        if outcome.is_success()
            && self.config.habits.start == StartWay::SpeedThenStart
            && self.machine_start_usable
            && !self.start_overruled
            && self.stop_state() == StopState::Idle
            && let Ok(id) = self.authorized(BeltWrite::Start)
        {
            self.start_command = Some(id);
            return;
        }
        self.start_finished(outcome, fx);
    }

    fn reset(&mut self, fx: &mut Vec<Effect>) {
        let idle = self.stop_state() == StopState::Idle
            && self.gate.state() == GateState::Open
            && self.session_idle();
        let reason = if !idle || !self.belt_stands() {
            Refusal::NotStanding
        } else {
            match self.submit_safe(SafeCommand::Reset) {
                Ok(id) => {
                    self.reset_command = Some(id);
                    return;
                }
                Err(error) => Refusal::Session(error),
            }
        };
        fx.push(Effect::NotWritten {
            intent: Intent::Reset,
            reason,
        });
    }

    fn pause(&mut self, fx: &mut Vec<Effect>) {
        fx.push(Effect::PlanTimer(PlanTimer::Hold));
        if self.pause != PauseState::None || self.stop != StopPhase::None {
            return;
        }
        // Whatever happens next, the app stops speeding the belt up.
        self.speed_plan.cancel();
        // Nor does a paused run carry on by itself when the link comes back.
        self.gate.ask_first();
        self.drop_speed_attempts();
        // Nor does a Start still on its way release the timer again, however it ends.
        self.start_command = None;
        self.start_speed = None;
        if self.machine_stop_usable
            && self.config.habits.pause
            && let Ok(id) = self.submit_safe(SafeCommand::Pause)
        {
            self.pause_command = Some(id);
            self.pause_ticket = Some(self.follower.speed_ticket());
            self.pause = PauseState::Requested;
            return;
        }
        self.pause = PauseState::TimerOnly;
        fx.push(Effect::PauseHoldsTimerOnly);
    }

    fn stop(&mut self, now: bool, fx: &mut Vec<Effect>) {
        // After a stop, confirming a reconnect must not speed the belt up again.
        self.gate.withdraw_speed();
        self.stop_wanted = true;
        self.stop_expired = false;
        // A Stop ramps at the user's pace, whatever a test was doing.
        self.probe_spacing(None);
        self.drop_speed_attempts();
        self.held.incline = None;
        // The exception to rule 3: a Stop asked for while the gate is closed is latched, so
        // it is carried out as soon as the link allows, without the confirmation.
        let latched = self.gate.state() != GateState::Open && self.gate.latch_stop();
        // The deck is set level after this stop only if the gate is open now. With the gate
        // closed the Stop is latched, and levelling is not part of that exception: no incline
        // is written before the user confirmed the reconnect. The confirmation offers it
        // instead, and only the user's answer arms it.
        self.level_armed = self.config.level_after_stop && self.gate.state() == GateState::Open;
        self.level_offer = self.config.level_after_stop && latched;
        if self.level_armed {
            // An incline still on its way to the machine is not sent after the Stop.
            self.incline_plan.cancel();
        }
        match self.stop {
            StopPhase::Commanded => return,
            StopPhase::FallbackRamp | StopPhase::AwaitingControl { .. } => {
                fx.push(Effect::StopOnConsole);
                return;
            }
            // A second Stop during the gentle ramp means "now".
            StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. } => {
                self.command_stop(fx);
                return;
            }
            // Asked again before the machine reported its speed: the machine's Stop needs no
            // speed and goes out now. A ramp does need it and keeps waiting.
            StopPhase::AwaitingReport { .. } => {
                if self.machine_stop_usable {
                    self.command_stop(fx);
                } else {
                    fx.push(Effect::StopOnConsole);
                }
                return;
            }
            StopPhase::None => {
                self.stop_retried = false;
                self.stop_repeats = 0;
            }
        }
        if self.gate.state() == GateState::Down {
            // Nothing can be sent. The Stop stays latched (after a first link); meanwhile only
            // the console or the safety key can stop the belt.
            self.speed_plan.cancel();
            fx.push(Effect::StopOnConsole);
            return;
        }
        // The ramp would wait for the answer to a Pause or Start still on its way, for seconds
        // on a machine that gives none. The machine's Stop does not wait. A Stop still on its way
        // belongs to a stop that is over: its late answer must not end this one.
        let blocked = self.stop_command.is_some()
            || self.pause_command.is_some()
            || self.start_command.is_some()
            || self.start_speed.is_some()
            || self.start_for_targets.is_some();
        let gentle = if now || blocked {
            None
        } else {
            self.gentle_goal()
        };
        match gentle {
            Some(goal) => {
                self.stop = StopPhase::GentleRamp { goal };
                self.speed_plan.request_now(goal);
            }
            None => self.command_stop(fx),
        }
    }

    /// The target the next speed step starts from. The ramp of a Stop does not start above the
    /// belt: a belt still speeding up to its target would go on doing so. That holds for every
    /// step of the gentle ramp and for the first step of the ramp down to the machine minimum.
    /// Once that ramp has written a step, a belt below it is slowing down faster than the ramp
    /// for a reason of its own, and [`Self::stop_step_raises`] ends the ramp.
    fn ramp_target(&self) -> Option<Speed> {
        let target = self.follower.speed_target();
        let from_belt = match self.stop {
            StopPhase::GentleRamp { .. } => true,
            StopPhase::FallbackRamp => !self.fallback_written,
            _ => false,
        };
        let (true, Axis::Available(bounds)) = (from_belt, self.speed_axis) else {
            return target;
        };
        let goal = self
            .speed_plan
            .goal()
            .map(|goal| bounds.resolve(goal).target.speed());
        match (target, self.follower.measured_speed(), goal) {
            // A target that is the goal already is left to be found reached.
            (Some(target), Some(measured), Some(goal)) if measured < target && goal < target => {
                Some(measured)
            }
            // Nor does it start above a target the machine may hold, where it has left the
            // Stop or a step of this ramp unanswered.
            (None, Some(measured), _) => self.stop_ceiling.filter(|held| *held < measured),
            _ => target,
        }
    }

    /// The walking pace to ramp down to, if a gentle ramp is configured, possible and needed.
    fn gentle_goal(&self) -> Option<Speed> {
        let gentle = self.config.gentle_stop?;
        let Axis::Available(bounds) = self.speed_axis else {
            return None;
        };
        if self.gate.state() != GateState::Open || !self.follower.belt_running() {
            return None;
        }
        let goal = bounds.resolve(gentle.walking_pace).target.speed();
        // What counts is the belt, not the target it is still speeding up to: a ramp down from
        // that target would make a slow belt faster first.
        let current = self
            .follower
            .measured_speed()
            .or(self.follower.speed_target())?;
        (current > goal).then_some(goal)
    }

    /// Sends the machine's Stop, or falls back if that is not possible (rule 8).
    fn command_stop(&mut self, fx: &mut Vec<Effect>) {
        self.speed_plan.cancel();
        if self.machine_stop_usable
            && let Ok(id) = self.submit_safe(SafeCommand::Stop)
        {
            self.stop_command = Some(id);
            self.stop = StopPhase::Commanded;
            self.stop_from = self.follower.measured_speed();
            return;
        }
        self.fallback_stop(fx);
    }

    /// Rule 8 without a machine Stop: tell the user, and ramp down to the machine minimum as
    /// far as target writes are possible. The ramp obeys the gate like any other write; before
    /// the reconnect confirmation it runs only for a latched Stop, through the reduce-only
    /// path of the gate (the exception to rule 3).
    fn fallback_stop(&mut self, fx: &mut Vec<Effect>) {
        fx.push(Effect::StopOnConsole);
        self.speed_plan.cancel();
        let latched = self.gate.stop_latched();
        let may_ramp = match self.gate.state() {
            GateState::Open => true,
            GateState::AwaitingConfirmation => latched,
            GateState::Down => false,
        };
        let Axis::Available(bounds) = self.speed_axis else {
            self.end_stop();
            return;
        };
        if !may_ramp {
            self.end_stop();
        } else if self.follower.belt_running() {
            self.stop = StopPhase::FallbackRamp;
            self.fallback_written = false;
            self.speed_plan.request_now(bounds.lowest().speed());
        } else if latched
            && self.follower.measured_speed().is_none()
            && !matches!(self.follower.motion(), Motion::Stopped | Motion::Paused)
        {
            // The ramp needs the belt speed, which the machine has not reported on this link
            // yet. The latched Stop waits for it.
            self.stop = StopPhase::AwaitingReport {
                blind_stop_in: None,
            };
        } else {
            self.end_stop();
        }
    }

    /// The stop is over, as far as the app can take it. Ends the latch with it, and so the
    /// exception to rule 3.
    fn end_stop(&mut self) {
        self.stop = StopPhase::None;
        self.gate.release_stop();
    }

    // --- the two ways to the session ------------------------------------------------------

    /// Hands a gate-authorized, belt-moving command to the session.
    fn submit_write(&mut self, write: AuthorizedWrite) -> Result<CommandId, SubmitError> {
        let mut out = Vec::new();
        let request = write.request();
        let id = if self.commands_despite_refusal() {
            self.session.submit_despite_refusal(request, &mut out)
        } else {
            self.session.submit(request, &mut out)
        };
        self.inbox.extend(out);
        id
    }

    /// Hands a command that needs no gate to the session.
    fn submit_safe(&mut self, command: SafeCommand) -> Result<CommandId, SubmitError> {
        let mut out = Vec::new();
        let request = command.request();
        let id = if command == SafeCommand::Pause && self.commands_despite_refusal() {
            self.session.submit_despite_refusal(request, &mut out)
        } else {
            self.session.submit(request, &mut out)
        };
        self.inbox.extend(out);
        id
    }

    // --- time and the next write ----------------------------------------------------------

    fn elapsed(&mut self, span: Duration) {
        self.since_speed = self.since_speed.saturating_add(span);
        self.speed_plan.elapsed(span);
        self.incline_plan.elapsed(span);
        self.speed_echo.elapsed(span);
        self.incline_echo.elapsed(span);
        self.target_wait = self.target_wait.saturating_sub(span);
        if let Some(wait) = self.start_kick.as_mut() {
            *wait = wait.saturating_sub(span);
        }
        if self.gate.may_carry_on() {
            self.carry_on_wait = self.carry_on_wait.saturating_sub(span);
            if self.carry_on_wait.is_zero() {
                self.gate.ask_first();
            }
        }
        // The expiry clock of a latched Stop runs while the Stop waits: with the link down, and
        // with the link up before anything is written for it. It expires only where nothing
        // can be written: not during the short wait for the machine's first report, after
        // which the Stop is carried out, and never once a stop is being written.
        if matches!(
            self.stop,
            StopPhase::None | StopPhase::AwaitingReport { .. }
        ) {
            self.gate.latch_elapsed(span);
            if self.gate.latch_expired()
                && matches!(
                    self.stop,
                    StopPhase::None
                        | StopPhase::AwaitingReport {
                            blind_stop_in: None
                        }
                )
            {
                // Too late to be the stop the user asked for: dropped, nothing is written.
                // The belt may be running on purpose by now, so the deck is not levelled for
                // this Stop either, offered or already confirmed.
                self.end_stop();
                self.stop_expired = true;
                self.level_offer = false;
                self.level_armed = false;
            }
        }
        match self.stop {
            StopPhase::GentleSettle { goal, remaining } => {
                self.stop = StopPhase::GentleSettle {
                    goal,
                    remaining: remaining.saturating_sub(span),
                };
            }
            StopPhase::AwaitingReport {
                blind_stop_in: Some(wait),
            } => {
                self.stop = StopPhase::AwaitingReport {
                    blind_stop_in: Some(wait.saturating_sub(span)),
                };
            }
            StopPhase::AwaitingControl { remaining } => {
                self.stop = StopPhase::AwaitingControl {
                    remaining: remaining.saturating_sub(span),
                };
            }
            _ => {}
        }
    }

    /// A latched Stop after a reconnect: acts once the machine has said what the belt does.
    /// Returns whether anything changed.
    fn resolve_latched_stop(
        &mut self,
        blind_stop_in: Option<Duration>,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let standing = self.follower.motion() == Motion::Stopped
            || self.follower.measured_speed() == Some(Speed::ZERO);
        if standing {
            // The belt already stands: nothing is written.
            self.end_stop();
            return true;
        }
        if self.follower.measured_speed().is_some() {
            self.command_stop(fx);
            return true;
        }
        if blind_stop_in.is_some_and(|wait| wait.is_zero()) {
            // No report in time. The machine's Stop can only stop the belt, so it is sent
            // without knowing the speed; a speed target is not.
            self.stop = StopPhase::AwaitingReport {
                blind_stop_in: None,
            };
            if self.machine_stop_usable
                && let Ok(id) = self.submit_safe(SafeCommand::Stop)
            {
                self.stop_command = Some(id);
                self.stop = StopPhase::Commanded;
            }
            return true;
        }
        false
    }

    /// Looks for the next thing to hand to the session. Returns whether anything changed, in
    /// which case the caller processes the session's outputs and asks again.
    fn advance(&mut self, fx: &mut Vec<Effect>) -> bool {
        if self.follower.speed_target().is_some()
            || matches!(self.follower.motion(), Motion::Stopped | Motion::Paused)
        {
            self.stop_ceiling = None;
        }
        let mut changed = self.give_up_on_control(fx);
        changed |= self.ask_for_running_belt(fx);

        if let StopPhase::AwaitingControl { remaining } = self.stop
            && remaining.is_zero()
        {
            self.fallback_stop(fx);
            changed = true;
        }

        if self.session_idle()
            && (self.start_for_targets(fx) || (self.target_due() && self.kick_after_start(fx)))
        {
            changed = true;
        }
        self.settle_unanswered();

        if self.speed_plan.goal().is_none() {
            self.waiting_for_belt = false;
            // A stop ramp whose plan was dropped elsewhere (caps changed, axis lost) must not
            // hang: it carries on without the ramp.
            if self.speed_write.is_none()
                && matches!(
                    self.stop,
                    StopPhase::GentleRamp { .. } | StopPhase::FallbackRamp
                )
            {
                self.speed_plan_failed(fx);
                changed = true;
            }
        }

        if let StopPhase::AwaitingReport { blind_stop_in } = self.stop
            && self.resolve_latched_stop(blind_stop_in, fx)
        {
            changed = true;
        }

        if let StopPhase::GentleSettle { goal, remaining } = self.stop {
            let slow_enough = self.follower.measured_speed().is_none_or(|measured| {
                measured.centi_kmh() <= goal.centi_kmh().saturating_add(WALKING_PACE_SLACK)
            });
            if slow_enough || remaining.is_zero() {
                self.command_stop(fx);
                changed = true;
            }
        }

        if self.session_idle()
            && self.speed_write.is_none()
            && !self.start_for_targets_due
            && self.target_due()
            && let Axis::Available(bounds) = self.speed_axis
        {
            let next =
                self.speed_plan
                    .next(&bounds, self.ramp_target(), self.follower.measured_speed());
            match next {
                Next::Idle | Next::Wait => {}
                Next::Reached => {
                    self.speed_plan.cancel();
                    self.speed_goal_reached();
                    changed = true;
                }
                Next::Write(_) if !self.follower.belt_running() => {
                    if self.stop == StopPhase::None {
                        if !self.waiting_for_belt {
                            self.waiting_for_belt = true;
                            fx.push(Effect::WaitingForBelt);
                        }
                    } else {
                        // A stop does not wait for a belt that is not running any more.
                        self.speed_plan.cancel();
                        self.speed_plan_failed(fx);
                        changed = true;
                    }
                }
                Next::Write(value) if self.stop_step_raises(&bounds, value) => {
                    // The belt is as slow as this ramp can make it: the machine heads for
                    // the goal or below it already, or the belt is below it.
                    self.speed_plan.cancel();
                    self.speed_goal_reached();
                    changed = true;
                }
                Next::Write(value) => {
                    self.waiting_for_belt = false;
                    changed = true;
                    let ticket = self.follower.speed_ticket();
                    match self.authorized_speed(value) {
                        Ok(id) => {
                            self.speed_write = Some(PendingWrite { id, value, ticket });
                            self.speed_echo.wrote(i32::from(value.centi_kmh()));
                            self.speed_echoed = false;
                            self.fallback_written = self.stop == StopPhase::FallbackRamp;
                        }
                        Err(reason) => {
                            if let Some(goal) = self.speed_plan.goal() {
                                fx.push(Effect::NotWritten {
                                    intent: Intent::SetSpeed(goal),
                                    reason,
                                });
                            }
                            self.speed_plan.cancel();
                            self.speed_plan_failed(fx);
                        }
                    }
                }
            }
        }

        if self.level_due()
            && self.session_idle()
            && self.incline_write.is_none()
            && self.target_due()
        {
            // One attempt per Stop, whatever becomes of it.
            self.level_armed = false;
            if self.level_deck() {
                changed = true;
            }
        }

        if self.session_idle()
            && self.incline_write.is_none()
            && self.target_due()
            && let Axis::Available(bounds) = self.incline_axis
        {
            match self
                .incline_plan
                .next(&bounds, self.follower.incline_target())
            {
                Next::Idle | Next::Wait => {}
                Next::Reached => {
                    self.incline_plan.cancel();
                    changed = true;
                }
                Next::Write(value) => {
                    changed = true;
                    let ticket = self.follower.incline_ticket();
                    match self.authorized(BeltWrite::Incline(value)) {
                        Ok(id) => {
                            self.incline_write = Some(PendingWrite { id, value, ticket });
                            self.incline_echo.wrote(i32::from(value.deci_percent()));
                            self.incline_echoed = false;
                        }
                        Err(reason) => {
                            if let Some(goal) = self.incline_plan.goal() {
                                fx.push(Effect::NotWritten {
                                    intent: Intent::SetIncline(goal),
                                    reason,
                                });
                            }
                            self.incline_plan.cancel();
                        }
                    }
                }
            }
        }
        changed
    }

    /// Whether a step of the ramp of a Stop would not slow the belt down: it lies above the
    /// target the machine holds or, where that is not known, above the belt speed it reports.
    /// A Stop writes no such step: its ramp is over then. The machine's lowest speed is the
    /// exception: there is nothing slower to ask for.
    fn stop_step_raises(&self, bounds: &SpeedBounds, value: BoundedSpeed) -> bool {
        if !matches!(
            self.stop,
            StopPhase::GentleRamp { .. } | StopPhase::FallbackRamp
        ) || value.centi_kmh() == bounds.lowest().centi_kmh()
        {
            return false;
        }
        let held = self.follower.speed_target().or(self.stop_ceiling);
        let measured = self.follower.measured_speed();
        if held.is_some_and(|target| value.speed() > target) {
            return true;
        }
        // The gentle ramp may tell a belt that is slower than the walking pace that pace, if
        // it lies below the target the belt heads for. The ramp to the minimum only goes down.
        (held.is_none() || self.stop == StopPhase::FallbackRamp)
            && measured.is_some_and(|measured| value.speed() > measured)
    }

    /// Whether the next target may be written as far as [`Habits::spacing`] goes. The ramp of a
    /// Stop does not wait for it.
    fn target_due(&self) -> bool {
        self.target_wait.is_zero() || self.stop != StopPhase::None
    }

    /// Control was refused and the belt has started since: asks once more. Not if control was
    /// taken away at the machine or lost. Returns whether it was asked for.
    fn ask_for_running_belt(&mut self, fx: &mut Vec<Effect>) -> bool {
        if !self.ask_when_running
            || self.control_seen
            || !self.follower.belt_running()
            || self.session.regaining_control()
            || self.stop_state() != StopState::Idle
            || !self.session_idle()
            || !matches!(
                self.session.control(),
                ControlState::Denied(NoControl::Refused(_))
            )
        {
            return false;
        }
        self.ask_when_running = false;
        let asked = self.submit_safe(SafeCommand::RequestControl).is_ok();
        if asked {
            fx.push(Effect::Adapted(Adaptation::ControlForRunningBelt));
        }
        asked
    }

    /// Control was asked for and will not come: what waited for it is dropped and surfaced.
    fn give_up_on_control(&mut self, fx: &mut Vec<Effect>) -> bool {
        let reason = match self.session.control() {
            _ if self.session.regaining_control() => return false,
            ControlState::Denied(reason) => reason,
            ControlState::Granted | ControlState::Assumed => {
                self.control_asked = false;
                return false;
            }
        };
        if std::mem::take(&mut self.control_asked) {
            fx.push(Effect::CommandFailed {
                command: BeltCommand::RequestControl,
                outcome: match reason {
                    NoControl::Refused(outcome) => outcome,
                    _ => CommandOutcome::ControlNotPermitted,
                },
            });
        }
        let held = std::mem::take(&mut self.held);
        let refused = Refusal::Axis(Unavailable::NoControl(reason));
        let mut given_up = false;
        for intent in [
            held.speed.map(Intent::SetSpeed),
            held.incline.map(Intent::SetIncline),
        ]
        .into_iter()
        .flatten()
        {
            fx.push(Effect::NotWritten {
                intent,
                reason: refused,
            });
            given_up = true;
        }
        self.start_for_targets_due = false;
        if self.start_retry == StartRetry::Waiting {
            self.start_retry = StartRetry::Used;
            fx.push(Effect::StartOnConsole);
            given_up = true;
        }
        given_up
    }

    /// The last resort for a machine that refuses speed targets while its belt runs: Start or
    /// Resume, once per link. Never to a belt that is not known to run, and never during a
    /// Stop. Returns whether it was sent.
    fn start_for_targets(&mut self, fx: &mut Vec<Effect>) -> bool {
        if !self.start_for_targets_due || !self.may_command() {
            return false;
        }
        self.start_for_targets_due = false;
        // A belt that slows down while it refuses speeds is being stopped at the machine, whose
        // report of it may be late or never come.
        let slowing = closer(Speed::ZERO, self.refused_at, self.follower.measured_speed());
        if self.stop != StopPhase::None || !self.follower.belt_running() || slowing {
            return false;
        }
        let Ok(id) = self.authorized(BeltWrite::Start) else {
            return false;
        };
        self.start_for_targets_used = true;
        self.start_for_targets = Some(id);
        fx.push(Effect::Adapted(Adaptation::StartForTargets));
        true
    }

    /// The belt still stands a while after the app's Start: writes the machine's lowest speed,
    /// once. Returns whether it was written.
    fn kick_after_start(&mut self, fx: &mut Vec<Effect>) -> bool {
        if self.follower.belt_moving() {
            self.start_kick = None;
        }
        if self.start_kick != Some(Duration::ZERO) {
            return false;
        }
        // The confirmed Start made the last speed worthless. A belt that reported one a moment
        // ago may still be coasting: its next report tells.
        if self.follower.measured_speed().is_none() && self.since_speed < SPEED_STALE_AFTER {
            return false;
        }
        self.start_kick = None;
        let Axis::Available(bounds) = self.speed_axis else {
            return false;
        };
        if self.stop != StopPhase::None
            || matches!(self.follower.motion(), Motion::Stopped | Motion::Paused)
        {
            return false;
        }
        let value = bounds.lowest();
        let ticket = self.follower.speed_ticket();
        let Ok(id) = self.authorized(BeltWrite::Speed(value)) else {
            return false;
        };
        self.start_kick_write = Some(PendingWrite { id, value, ticket });
        self.speed_echo.wrote(i32::from(value.centi_kmh()));
        fx.push(Effect::Adapted(Adaptation::LowestSpeedAfterStart(
            value.speed(),
        )));
        true
    }

    /// The machine does not answer speed targets, but the belt has reached the goal that was
    /// written last: that is its target then, as good as accepted.
    fn settle_unanswered(&mut self) {
        let (Axis::Available(bounds), Some(goal), Some(measured)) = (
            self.speed_axis,
            self.speed_plan.goal(),
            self.follower.measured_speed(),
        ) else {
            return;
        };
        let goal = bounds.resolve(goal).target;
        if self.unanswered > 0
            && self.speed_write.is_none()
            && self.follower.speed_target().is_none()
            && self.follower.belt_running()
            && self.speed_echo.written() == Some(i32::from(goal.centi_kmh()))
            && i32::from(measured.centi_kmh().abs_diff(goal.centi_kmh()))
                <= speed_tolerance(&bounds)
        {
            let ticket = self.follower.speed_ticket();
            self.follower.speed_accepted(ticket, goal);
            self.unanswered = 0;
        }
    }

    /// Whether the deck is to be set level now: a Stop was asked for with the gate open, or
    /// the user confirmed the reconnect that offered the levelling after a latched Stop; the
    /// stop sequence is over; and the machine has confirmed or reported the stop or reports
    /// the belt standing. Never while a Stop is being carried out or is latched, and never
    /// with the gate closed.
    fn level_due(&self) -> bool {
        self.level_armed
            && self.stop == StopPhase::None
            && !self.gate.stop_latched()
            && self.gate.state() == GateState::Open
            && (self.follower.motion() == Motion::Stopped
                || self.follower.measured_speed() == Some(Speed::ZERO))
    }

    /// Writes the incline target of a level deck, through the gate like every target (rule 3:
    /// a closed gate refuses it; there is no path around it for an incline). Returns whether a
    /// write was handed to the session. None is if the machine takes no incline target, or if
    /// the deck is level already as far as the machine has said.
    fn level_deck(&mut self) -> bool {
        let Axis::Available(bounds) = self.incline_axis else {
            return false;
        };
        let level = bounds.level();
        if self.deck_is_level(level) {
            return false;
        }
        let ticket = self.follower.incline_ticket();
        // A refusal here means the link or the control permission went away in this very
        // input; the deck stays as it is and the loss is reported by its own effect.
        let Ok(id) = self.authorized(BeltWrite::Incline(level)) else {
            return false;
        };
        self.level_write = Some(PendingWrite {
            id,
            value: level,
            ticket,
        });
        self.incline_echo.wrote(i32::from(level.deci_percent()));
        true
    }

    /// Whether the deck is level already as far as the machine has said: it holds that
    /// target, or it holds no known target and reports that incline.
    fn deck_is_level(&self, level: BoundedIncline) -> bool {
        let known = self
            .follower
            .incline_target()
            .or(self.follower.measured_incline());
        known == Some(level.incline())
    }

    /// Gate, then session: the only path of a target to the machine.
    fn authorized(&mut self, write: BeltWrite) -> Result<CommandId, Refusal> {
        let target = !matches!(write, BeltWrite::Start);
        if self.stop == StopPhase::None && matches!(write, BeltWrite::Speed(_) | BeltWrite::Start) {
            // The belt is started or sent to another speed.
            self.stop_ceiling = None;
        }
        let write = self.gate.authorize(write).map_err(Refusal::Gate)?;
        let id = self.submit_write(write).map_err(Refusal::Session)?;
        if target {
            self.target_wait = self.config.habits.spacing;
        }
        Ok(id)
    }

    /// As [`Self::authorized`], for a speed target. The ramp of a latched Stop before the
    /// reconnect confirmation takes the reduce-only path of the gate instead (the exception to
    /// rule 3): the gate itself refuses a target above the belt speed the machine reports.
    fn authorized_speed(&mut self, value: BoundedSpeed) -> Result<CommandId, Refusal> {
        if self.stop != StopPhase::FallbackRamp || self.gate.state() == GateState::Open {
            return self.authorized(BeltWrite::Speed(value));
        }
        let write = self
            .gate
            .authorize_reduction(BeltWrite::Speed(value), self.follower.measured_speed())
            .map_err(|_| Refusal::Gate(GateClosed::AwaitingConfirmation))?;
        self.submit_write(write).map_err(Refusal::Session)
    }

    /// Nothing in flight and nothing queued: a target handed over now is written now.
    fn session_idle(&self) -> bool {
        self.session.in_flight().is_none() && self.session.queued() == 0
    }

    fn speed_goal_reached(&mut self) {
        match self.stop {
            StopPhase::GentleRamp { goal } => {
                let remaining = self
                    .config
                    .gentle_stop
                    .map_or(Duration::ZERO, |gentle| gentle.settle_timeout);
                self.stop = StopPhase::GentleSettle { goal, remaining };
            }
            StopPhase::FallbackRamp => self.end_stop(),
            StopPhase::None
            | StopPhase::GentleSettle { .. }
            | StopPhase::Commanded
            | StopPhase::AwaitingControl { .. }
            | StopPhase::AwaitingReport { .. } => {}
        }
    }

    /// The speed plan ended without reaching its goal. A stop that was using it carries on
    /// without the ramp.
    fn speed_plan_failed(&mut self, fx: &mut Vec<Effect>) {
        match self.stop {
            StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. } => self.command_stop(fx),
            StopPhase::FallbackRamp => self.end_stop(),
            StopPhase::None
            | StopPhase::Commanded
            | StopPhase::AwaitingControl { .. }
            | StopPhase::AwaitingReport { .. } => {}
        }
    }

    // --- session outputs ------------------------------------------------------------------

    fn drain(&mut self, fx: &mut Vec<Effect>) {
        while let Some(output) = self.inbox.pop_front() {
            let reported = self.follower.measured_speed().is_some();
            match output {
                Output::Do(action) => fx.push(Effect::Gatt(action)),
                Output::Ready {
                    capabilities,
                    control,
                } => self.on_ready(capabilities, control, fx),
                Output::SetupFailed(failure) => fx.push(Effect::Unusable(failure)),
                Output::LinkDown => self.on_link_down(fx),
                Output::Data(data) => {
                    self.follower.data(&data);
                    fx.push(Effect::Data(data));
                    if data.instantaneous_speed.is_some() {
                        self.since_speed = Duration::ZERO;
                        self.carry_on_if_unchanged(fx);
                    }
                }
                Output::Status(status) => {
                    if let Some(echo) = self.echo_of(&status) {
                        fx.push(Effect::Adapted(Adaptation::EchoIgnored(echo)));
                    } else if let Some(change) = self.follower.status(&status) {
                        self.on_machine_change(change, fx);
                    }
                }
                Output::Finished {
                    id,
                    request,
                    outcome,
                } => {
                    if request == SafeCommand::RequestControl.request() && !outcome.is_success() {
                        self.ask_when_running = !self.follower.belt_running();
                    }
                    self.on_finished(id, outcome, fx);
                }
                Output::ControlChanged(control) => self.on_control_changed(control, fx),
                // Diagnostics of the session; nothing to act on.
                Output::Undecodable { .. } | Output::UnexpectedResponse { .. } => {}
            }
            if reported && self.follower.measured_speed().is_none() {
                // The belt speed was forgotten because the belt starts anew. How long the
                // machine is silent about the new one counts from here: time that passed
                // before, however much in one step of the clock, says nothing about it.
                self.since_speed = Duration::ZERO;
            }
        }
    }

    /// Whether a status event only repeats a target the app wrote, and which.
    fn echo_of(&mut self, status: &Status) -> Option<MachineChange> {
        match *status {
            Status::TargetSpeedChanged(speed) => {
                let value = i32::from(speed);
                let tolerance = match &self.speed_axis {
                    Axis::Available(bounds) => speed_tolerance(bounds),
                    Axis::Unavailable(_) => 0,
                };
                let echo = self.speed_echo.take_echo(value, tolerance);
                self.speed_echoed |= echo;
                echo.then_some(MachineChange::Speed(Speed::from_centi_kmh(speed)))
            }
            Status::TargetInclineChanged(incline) => {
                let value = i32::from(incline);
                let echo = self.incline_echo.take_echo(value, INCLINE_TOLERANCE);
                self.incline_echoed |= echo;
                echo.then_some(MachineChange::Incline(Incline::from_deci_percent(incline)))
            }
            _ => None,
        }
    }

    /// The machine reported its belt speed. After a reconnect this decides whether the run
    /// carries on without a question ([`LinkGate::carry_on`]).
    fn carry_on_if_unchanged(&mut self, fx: &mut Vec<Effect>) {
        let Some(measured) = self.follower.measured_speed() else {
            return;
        };
        let incline = self.follower.measured_incline();
        let Some(request) = self.gate.carry_on(measured, incline) else {
            return;
        };
        self.offered = None;
        self.level_offer = false;
        fx.push(Effect::CarriedOn { measured, request });
        if let Some(speed) = request.speed {
            self.set_speed(speed, fx);
        }
        if let Some(incline) = request.incline {
            self.set_incline(incline, fx);
        }
    }

    fn on_ready(
        &mut self,
        capabilities: Capabilities,
        control: ControlState,
        fx: &mut Vec<Effect>,
    ) {
        // What an earlier machine refused says nothing about this link.
        let usable = self.config.machine_commands == MachineCommands::Probe;
        self.machine_stop_usable = usable;
        self.machine_start_usable = usable;
        self.speed_refused = false;
        self.incline_refused = false;
        self.speed_grid = SpeedGrid::Exact;
        self.start_for_targets_used = false;
        self.carry_on_wait = CARRY_ON_WAIT;
        if control.is_usable() {
            self.control_seen = true;
        }
        self.refresh_axes();
        let mode = self.current_mode();
        self.mode = Some(mode);
        self.published_mode = Some(mode);
        let gate = self.gate.link_ready();
        fx.push(Effect::Connected {
            capabilities,
            control,
            mode,
        });
        if gate == GateState::AwaitingConfirmation {
            self.push_offer(fx);
        }
        if self.gate.stop_latched() {
            // The exception to rule 3: the latched Stop does not wait for the confirmation. It
            // acts as soon as the machine has reported what the belt is doing.
            self.stop = StopPhase::AwaitingReport {
                blind_stop_in: Some(LATCHED_STOP_REPORT_WAIT),
            };
        }
    }

    fn on_link_down(&mut self, fx: &mut Vec<Effect>) {
        let stopping = self.stop != StopPhase::None;
        // A stop that was being written, as opposed to a latched one still waiting.
        let writing = !matches!(
            self.stop,
            StopPhase::None | StopPhase::AwaitingReport { .. }
        );
        // Levelling the deck stays on offer only with a Stop that is still to be finished on
        // the next link: one that waits latched, or one that was being written and is latched
        // below (then also if its levelling was armed, by the open gate or by the user's
        // answer). A Stop that was carried out is over: what the machine does while the link
        // is down is not known, so its offer ends here.
        let level_offer = if writing {
            self.level_offer || self.level_armed
        } else {
            self.level_offer && self.gate.stop_latched()
        };
        // What the app was pursuing: its goal if it had one, else the target the machine held.
        let pursued = Proposal {
            speed: if stopping {
                None
            } else {
                self.speed_plan
                    .goal()
                    .or(self.held.speed)
                    .or(self.follower.speed_target())
            },
            incline: self
                .incline_plan
                .goal()
                .or(self.held.incline)
                .or(self.follower.incline_target()),
        };
        // What the belt can be doing if nobody touches it until the link is back. Only a run
        // that was going on carries on: not one that was paused or is being stopped.
        let lost_write = std::mem::take(&mut self.lost_write);
        let belt = match self.follower.measured_speed() {
            Some(measured)
                if self.follower.belt_running()
                    && !stopping
                    && !self.stop_wanted
                    && self.pause == PauseState::None =>
            {
                Some(BeltBefore::new(
                    (measured, self.follower.measured_incline()),
                    &[
                        (self.follower.speed_target(), self.follower.incline_target()),
                        lost_write,
                    ],
                ))
            }
            _ => None,
        };
        self.gate.link_lost(pursued, belt);
        if stopping {
            // The stop could not be completed from here. It is latched and carried out when
            // the link is back (the exception to rule 3). A Stop that was only waiting stays
            // latched with its expiry clock as it is: a flapping link does not extend it.
            self.gate.withdraw_speed();
            if writing {
                self.gate.latch_stop();
            }
            fx.push(Effect::StopOnConsole);
        }
        // Rule 3: nothing pending survives the link. That includes the levelling of the deck
        // after a Stop: whatever armed it, it is not armed on the next link. At most it is
        // offered there, and then written only after the user confirmed that reconnect.
        self.speed_plan.cancel();
        self.incline_plan.cancel();
        self.speed_write = None;
        self.incline_write = None;
        self.level_armed = false;
        self.level_offer = level_offer;
        self.offered = None;
        self.level_write = None;
        self.stop_command = None;
        self.pause_command = None;
        self.start_command = None;
        self.control_command = None;
        self.stop = StopPhase::None;
        self.stop_ceiling = None;
        self.pause = PauseState::None;
        self.waiting_for_belt = false;
        self.drop_speed_attempts();
        self.forget_speed_trouble();
        self.held = Proposal::default();
        self.speed_echo = EchoWindow::default();
        self.incline_echo = EchoWindow::default();
        self.unanswered_incline = 0;
        self.incline_refused_once = false;
        self.start_for_targets = None;
        self.start_kick_write = None;
        self.start_speed = None;
        self.reset_command = None;
        self.target_wait = Duration::ZERO;
        self.ask_when_running = false;
        self.probe_spacing(None);
        self.control_asked = false;
        self.follower.link_lost();
        self.refresh_axes();
        self.mode = None;
        self.published_mode = None;
        fx.push(Effect::LinkLost {
            would_resume: self.gate.proposal(),
        });
    }

    /// Rule 4: the machine wins. The app drops its own plan and does not send it again.
    fn on_machine_change(&mut self, change: MachineChange, fx: &mut Vec<Effect>) {
        // Somebody was at the machine since the link came back: the user is asked.
        self.gate.ask_first();
        if change.overrides_speed() {
            self.speed_plan.cancel();
            self.drop_speed_attempts();
            self.waiting_for_belt = false;
            // What the machine announces from here on is not the echo of an earlier write.
            self.speed_echo.close();
            match (self.stop, change) {
                // The machine stopped: whatever the app was doing to stop is done. A Stop
                // command still in flight is answered later and needs no fallback then.
                (_, MachineChange::Stopped(_)) => self.end_stop(),
                // Someone is at the console during a gentle stop: finish the stop with the
                // machine's own Stop, not with more target writes.
                (StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. }, _) => {
                    self.command_stop(fx);
                }
                // Without a machine Stop there is nothing left but the console, which the user
                // is already at.
                (StopPhase::FallbackRamp, _) => self.end_stop(),
                // A latched Stop that still waits for the belt speed keeps waiting.
                (
                    StopPhase::None
                    | StopPhase::Commanded
                    | StopPhase::AwaitingControl { .. }
                    | StopPhase::AwaitingReport { .. },
                    _,
                ) => {}
            }
        }
        if change.overrides_incline() {
            self.incline_plan.cancel();
            self.held.incline = None;
            self.incline_echo.close();
            // The console set the incline, or the machine was reset: the deck is the machine's.
            self.level_armed = false;
            self.level_offer = false;
        }
        if change == MachineChange::Started {
            self.stop_wanted = false;
            // The belt runs again: the stop the deck was to be levelled for is over.
            self.level_armed = false;
            self.level_offer = false;
        }
        match change {
            MachineChange::Started if self.pause == PauseState::Machine => {
                self.pause = PauseState::None;
                fx.push(Effect::PlanTimer(PlanTimer::Run));
            }
            // Said instead of an answer, or after the app gave up waiting for one.
            MachineChange::Paused
                if matches!(self.pause, PauseState::Requested | PauseState::TimerOnly) =>
            {
                self.pause = PauseState::Machine;
            }
            MachineChange::Stopped(_) => self.pause = PauseState::None,
            _ => {}
        }
        if matches!(change, MachineChange::Stopped(_) | MachineChange::Paused) {
            self.start_overruled = true;
        }
        // Nor does a Start that still waits its turn go out after that. Only the announcement
        // of the app's own Pause says nothing about a Start asked for since.
        if matches!(change, MachineChange::Stopped(_))
            || (change == MachineChange::Paused && self.pause_command.is_none())
        {
            let mut out = Vec::new();
            self.session.cancel_queued_start(&mut out);
            self.inbox.extend(out);
        }
        fx.push(Effect::MachineChanged(change));
    }

    fn on_control_changed(&mut self, control: ControlState, fx: &mut Vec<Effect>) {
        // Granted, or taken away: from here on a refusal is not the one the user was asked
        // about. A refusal leaves it as it is, and so does the app's own Reset.
        if !matches!(
            control,
            ControlState::Denied(NoControl::Refused(_) | NoControl::ClientReset)
        ) {
            self.control_seen = true;
        }
        match control {
            // Being asked for again: what the app is after waits for it.
            ControlState::Denied(NoControl::NotPermitted | NoControl::Refused(_)) => {
                if self.stop == StopPhase::None {
                    self.held.speed = self.speed_plan.goal().or(self.held.speed);
                }
                self.held.incline = self.incline_plan.goal().or(self.held.incline);
            }
            // Taken away at the machine: the old goals are over (rule 4).
            ControlState::Denied(_) => {
                self.drop_speed_attempts();
                self.held = Proposal::default();
            }
            ControlState::Granted | ControlState::Assumed => {}
        }
        self.refresh_axes();
        if matches!(control, ControlState::Denied(_)) {
            // Nothing can be written now, and the deck is not moved whenever control returns.
            self.level_armed = false;
            self.level_offer = false;
            match self.stop {
                // The ramp cannot continue without control. The machine's Stop needs none.
                StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. } => {
                    self.command_stop(fx);
                }
                StopPhase::FallbackRamp => {
                    self.end_stop();
                    fx.push(Effect::StopOnConsole);
                }
                StopPhase::None
                | StopPhase::Commanded
                | StopPhase::AwaitingControl { .. }
                | StopPhase::AwaitingReport { .. } => {}
            }
        }
        fx.push(Effect::ControlChanged(control));
        if control.is_usable() {
            self.take_up_held(fx);
        }
    }

    /// Control is back: sends what waited for it, the Stop before everything else.
    fn take_up_held(&mut self, fx: &mut Vec<Effect>) {
        if matches!(self.stop, StopPhase::AwaitingControl { .. }) {
            self.command_stop(fx);
            return;
        }
        if self.stop_state() != StopState::Idle || self.gate.state() != GateState::Open {
            self.held = Proposal::default();
            return;
        }
        let held = std::mem::take(&mut self.held);
        if let (Some(speed), Axis::Available(_)) = (held.speed, self.speed_axis) {
            self.speed_plan.request_now(speed);
        }
        if let (Some(incline), Axis::Available(_)) = (held.incline, self.incline_axis) {
            self.incline_plan.request(incline);
        }
        if self.start_retry == StartRetry::Waiting {
            self.start_retry = StartRetry::Used;
            if self.config.habits.start.speed_first() && self.start_with_speed(fx) {
                return;
            }
            if let Ok(id) = self.authorized(BeltWrite::Start) {
                self.start_command = Some(id);
                self.start_kick = self.kick_delay();
            }
        }
    }

    fn on_finished(&mut self, id: CommandId, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        let target = [
            self.speed_write.map(|write| write.id),
            self.start_kick_write.map(|write| write.id),
            self.start_speed.map(|write| write.id),
            self.incline_write.map(|write| write.id),
            self.level_write.map(|write| write.id),
        ]
        .contains(&Some(id));
        if target {
            // The spacing counts from the answer.
            self.target_wait = self.config.habits.spacing;
        }
        if let Some(write) = self.speed_write.take_if(|write| write.id == id) {
            self.speed_finished(write, outcome, fx);
        } else if let Some(write) = self.incline_write.take_if(|write| write.id == id) {
            self.incline_finished(write, outcome, fx);
        } else if let Some(write) = self.level_write.take_if(|write| write.id == id) {
            self.level_finished(write, outcome, fx);
        } else if self
            .stop_command
            .take_if(|command| *command == id)
            .is_some()
        {
            self.stop_finished(outcome, fx);
        } else if self
            .pause_command
            .take_if(|command| *command == id)
            .is_some()
        {
            self.pause_finished(outcome, fx);
        } else if self
            .start_command
            .take_if(|command| *command == id)
            .is_some()
        {
            self.start_finished(outcome, fx);
        } else if self
            .start_for_targets
            .take_if(|command| *command == id)
            .is_some()
        {
            // Only the speed target that follows tells whether it helped.
            fx.push(Effect::Adapted(Adaptation::StartForTargetsEnded(outcome)));
        } else if let Some(write) = self.start_speed.take_if(|write| write.id == id) {
            self.start_speed_finished(write, outcome, fx);
        } else if self
            .reset_command
            .take_if(|command| *command == id)
            .is_some()
        {
            if !outcome.is_success() {
                fx.push(Effect::CommandFailed {
                    command: BeltCommand::Reset,
                    outcome,
                });
            }
        } else if let Some(write) = self.start_kick_write.take_if(|write| write.id == id) {
            fx.push(Effect::Adapted(Adaptation::LowestSpeedEnded(outcome)));
            if outcome.is_success() {
                self.follower.speed_accepted(write.ticket, write.value);
                return;
            }
            if matches!(
                outcome,
                CommandOutcome::Timeout
                    | CommandOutcome::Overtaken
                    | CommandOutcome::AttError(_)
                    | CommandOutcome::WriteFailed
            ) {
                // Whether the machine took it is not known, so neither is the target it holds:
                // the next step starts from the belt speed it reports.
                self.follower.speed_unanswered(write.ticket);
            }
            if !matches!(
                outcome,
                CommandOutcome::Timeout | CommandOutcome::Overtaken | CommandOutcome::LinkLost
            ) {
                fx.push(Effect::StartOnConsole);
            }
        }
        // Anything else is a Request Control. What it led to is reported by `Ready`, by
        // `ControlChanged`, and by `give_up_on_control` if the user asked for it in vain.
    }

    fn speed_finished(
        &mut self,
        write: PendingWrite<BoundedSpeed>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            // If the console changed the speed meanwhile, the machine's value stands and the
            // plan is already dropped (rule 4).
            if self.follower.speed_accepted(write.ticket, write.value) {
                self.speed_plan.accepted();
            }
            self.forget_speed_trouble();
            return;
        }
        if outcome == CommandOutcome::Overtaken || self.speed_goal_stays(write, outcome, fx) {
            // A Stop went ahead and has dropped the goal already, or the goal is still pursued.
            return;
        }
        // Rule 7: surfaced, and the goal is dropped so the view falls back to what the machine
        // last accepted.
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Speed(write.value.speed()),
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            // `on_link_down` follows and records the goal as the reconnect proposal.
            self.lost_write.0 = Some(write.value.speed());
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.speed_refused = true;
            self.refresh_axes();
        }
        self.speed_plan.cancel();
        self.drop_speed_attempts();
        self.forget_speed_trouble();
        self.speed_plan_failed(fx);
    }

    /// A speed target was not confirmed. Returns whether its goal is pursued all the same, see
    /// the [module documentation](self) for what is tried.
    fn speed_goal_stays(
        &mut self,
        write: PendingWrite<BoundedSpeed>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let command = BeltCommand::Speed(write.value.speed());
        match outcome {
            CommandOutcome::Timeout | CommandOutcome::AttError(_) | CommandOutcome::WriteFailed => {
                if self.speed_echoed && self.follower.speed_accepted(write.ticket, write.value) {
                    // It announced the target instead of answering.
                    self.speed_plan.accepted();
                    self.forget_speed_trouble();
                    return true;
                }
                // A gentle stop does not wait for a machine that does not answer.
                if !matches!(self.stop, StopPhase::None | StopPhase::FallbackRamp) {
                    return false;
                }
                let measured = self.follower.measured_speed();
                if closer(write.value.speed(), self.unanswered_from, measured) {
                    self.unanswered = 0;
                }
                if self.unanswered == 0 {
                    self.unanswered_from = measured;
                }
                self.unanswered = self.unanswered.saturating_add(1);
                if self.unanswered > UNANSWERED_LIMIT {
                    return false;
                }
                fx.push(Effect::Adapted(Adaptation::Unanswered {
                    command,
                    outcome,
                    measured,
                }));
                self.follower.speed_unanswered(write.ticket);
                if self.stop == StopPhase::FallbackRamp {
                    // The machine holds this target or the one before it: the ramp goes on
                    // from the lower of the two, never back up to the belt.
                    let written = write.value.speed();
                    self.stop_ceiling =
                        Some(self.stop_ceiling.map_or(written, |held| held.min(written)));
                }
                self.speed_plan.accepted();
                true
            }
            CommandOutcome::InvalidParameter if self.speed_grid == SpeedGrid::Exact => {
                self.speed_grid = SpeedGrid::Increment;
                self.refresh_axes();
                fx.push(Effect::Adapted(Adaptation::SpeedOnIncrement(
                    write.value.speed(),
                )));
                true
            }
            CommandOutcome::ControlNotPermitted
            | CommandOutcome::OperationFailed
            | CommandOutcome::UnknownResult(_)
                if self.stop == StopPhase::None && self.speed_plan.goal().is_some() =>
            {
                match self.refusals {
                    Refusals::None => {
                        self.refusals = Refusals::AskedForControl;
                        self.refused_at = self.follower.measured_speed();
                        if outcome != CommandOutcome::ControlNotPermitted {
                            // For "not permitted" the session asks by itself.
                            let _asked = self.submit_safe(SafeCommand::RequestControl);
                        }
                        fx.push(Effect::Adapted(Adaptation::AskedForControl {
                            command,
                            outcome,
                        }));
                    }
                    Refusals::AskedForControl
                        if self.machine_start_usable
                            && !self.start_for_targets_used
                            && self.follower.belt_running() =>
                    {
                        self.refusals = Refusals::Started;
                        self.start_for_targets_due = true;
                    }
                    Refusals::AskedForControl | Refusals::Started => return false,
                }
                // The next try waits as long as a ramp step.
                self.speed_plan.accepted();
                true
            }
            _ => false,
        }
    }

    fn incline_finished(
        &mut self,
        write: PendingWrite<BoundedIncline>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            self.follower.incline_accepted(write.ticket, write.value);
            self.unanswered_incline = 0;
            self.incline_refused_once = false;
            return;
        }
        if outcome == CommandOutcome::Overtaken || self.incline_goal_stays(write, outcome, fx) {
            return;
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Incline(write.value.incline()),
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            self.lost_write.1 = Some(write.value.incline());
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.incline_refused = true;
            self.refresh_axes();
        }
        self.incline_plan.cancel();
    }

    /// An incline target was not confirmed. Returns whether that is no failure, or not yet one.
    fn incline_goal_stays(
        &mut self,
        write: PendingWrite<BoundedIncline>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) -> bool {
        let command = BeltCommand::Incline(write.value.incline());
        match outcome {
            CommandOutcome::Timeout | CommandOutcome::AttError(_) | CommandOutcome::WriteFailed => {
                let measured = self.follower.measured_incline();
                if self.unanswered_incline == 0 {
                    self.unanswered_incline_from = measured;
                }
                self.unanswered_incline = self.unanswered_incline.saturating_add(1);
                let gap =
                    |incline: Incline| incline.deci_percent().abs_diff(write.value.deci_percent());
                let obeyed = self.incline_echoed
                    || match (self.unanswered_incline_from, measured) {
                        (_, Some(now)) if gap(now) == 0 => true,
                        (Some(from), Some(now)) => gap(now) < gap(from),
                        _ => false,
                    };
                if obeyed {
                    // The deck is on its way, or the machine announced the target.
                    self.follower.incline_accepted(write.ticket, write.value);
                    self.unanswered_incline = 0;
                } else if self.unanswered_incline >= UNANSWERED_INCLINE_LIMIT {
                    return false;
                }
                fx.push(Effect::Adapted(Adaptation::Unanswered {
                    command,
                    outcome,
                    measured: self.follower.measured_speed(),
                }));
                true
            }
            CommandOutcome::ControlNotPermitted
                if !self.incline_refused_once && self.incline_plan.goal().is_some() =>
            {
                self.incline_refused_once = true;
                fx.push(Effect::Adapted(Adaptation::AskedForControl {
                    command,
                    outcome,
                }));
                true
            }
            _ => false,
        }
    }

    /// The answer to the incline write that sets the deck level after a Stop. A failure is
    /// reported for the log and has no other consequence: it is not a failed command of the
    /// user's (the stop is done), it is not tried again, and it is not taken as "this machine
    /// has no incline control", because an answer given while stopped says nothing certain
    /// about a running machine.
    fn level_finished(
        &mut self,
        write: PendingWrite<BoundedIncline>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            self.follower.incline_accepted(write.ticket, write.value);
        } else {
            fx.push(Effect::LevelFailed {
                incline: write.value.incline(),
                outcome,
            });
        }
    }

    fn stop_finished(&mut self, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        if outcome == CommandOutcome::Timeout && self.stop == StopPhase::None {
            // The machine reported the stop instead of answering, and whatever the belt did
            // since then is not this Stop's.
            return;
        }
        // Not answered, but the belt is slower than any target can make it: that is the answer.
        // A Stop that was repeated may also be refused because the belt stands already.
        let measured = self.follower.measured_speed();
        let lowest = match self.speed_axis {
            Axis::Available(bounds) => bounds.lowest().speed(),
            Axis::Unavailable(_) => Speed::from_centi_kmh(1),
        };
        let stands = (outcome == CommandOutcome::Timeout || self.stop_repeats > 0)
            && outcome != CommandOutcome::LinkLost
            && measured.is_some_and(|speed| speed < lowest);
        if outcome.is_success() || stands {
            self.follower.stop_confirmed();
            self.end_stop();
            self.pause = PauseState::None;
            self.speed_plan.cancel();
            fx.push(Effect::Stopped);
            return;
        }
        if outcome == CommandOutcome::ControlNotPermitted
            && self.stop == StopPhase::Commanded
            && !self.stop_retried
        {
            self.stop_retried = true;
            // The session asks by itself if it held control until now. The user wants the belt
            // stopped, so control is asked for also if it was taken away at the machine.
            if self.session.regaining_control()
                || self.submit_safe(SafeCommand::RequestControl).is_ok()
            {
                self.stop = StopPhase::AwaitingControl {
                    remaining: STOP_CONTROL_WAIT,
                };
                fx.push(Effect::Adapted(Adaptation::AskedForControl {
                    command: BeltCommand::Stop,
                    outcome,
                }));
                fx.push(Effect::StopOnConsole);
                return;
            }
        }
        if outcome == CommandOutcome::Timeout && self.stop == StopPhase::Commanded {
            // Whether the machine took it is not known, so neither is the target it holds.
            let ticket = self.follower.speed_ticket();
            self.stop_ceiling = self.follower.speed_target().or(self.stop_ceiling);
            self.follower.speed_unanswered(ticket);
            if self.stop_repeats < STOP_REPEATS && closer(Speed::ZERO, self.stop_from, measured) {
                // The belt is slowing down. No speed target may get in its way; another Stop
                // can do no harm.
                self.stop_repeats += 1;
                fx.push(Effect::Adapted(Adaptation::Unanswered {
                    command: BeltCommand::Stop,
                    outcome,
                    measured,
                }));
                self.command_stop(fx);
                return;
            }
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Stop,
            outcome,
        });
        if outcome == CommandOutcome::LinkLost || self.stop != StopPhase::Commanded {
            // Link lost: still stopping, and `on_link_down` tells the user to stop on the
            // console. Otherwise the machine reported a stop by itself meanwhile.
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.machine_stop_usable = false;
        }
        self.fallback_stop(fx);
    }

    fn pause_finished(&mut self, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        if outcome.is_success() {
            self.follower.pause_confirmed();
            self.pause = PauseState::Machine;
            return;
        }
        if outcome == CommandOutcome::Overtaken {
            self.pause = PauseState::None;
            return;
        }
        // Not answered, but the machine announced a halt meanwhile or its belt stands: that is
        // the answer. A start or stop since then is the machine's word as well.
        let announced = self.pause != PauseState::Requested;
        let stands = self.belt_stands();
        if outcome == CommandOutcome::Timeout
            && let Some(ticket) = self.pause_ticket.take()
        {
            // Whether the machine took it is not known, so neither is the target it holds.
            self.follower.speed_unanswered(ticket);
        }
        if outcome == CommandOutcome::Timeout && (announced || stands) {
            fx.push(Effect::Adapted(Adaptation::Unanswered {
                command: BeltCommand::Pause,
                outcome,
                measured: self.follower.measured_speed(),
            }));
            if !announced {
                self.follower.paused_unconfirmed();
                self.pause = PauseState::Machine;
            }
            return;
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Pause,
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.machine_stop_usable = false;
        }
        if announced {
            return;
        }
        self.pause = PauseState::TimerOnly;
        if !stands {
            fx.push(Effect::PauseHoldsTimerOnly);
        }
    }

    fn start_finished(&mut self, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        if matches!(
            outcome,
            CommandOutcome::Overtaken | CommandOutcome::Cancelled
        ) {
            // A stop came first, at the app or at the machine.
            self.start_kick = None;
            return;
        }
        if outcome.is_success() || outcome == CommandOutcome::Timeout {
            if !outcome.is_success() {
                fx.push(Effect::Adapted(Adaptation::StartUnanswered));
                if self.start_overruled {
                    return;
                }
            }
            self.follower.start_confirmed();
            self.pause = PauseState::None;
            fx.push(Effect::PlanTimer(PlanTimer::Run));
            return;
        }
        self.start_kick = None;
        if outcome == CommandOutcome::ControlNotPermitted && self.start_retry == StartRetry::Unused
        {
            self.start_retry = StartRetry::Waiting;
            fx.push(Effect::Adapted(Adaptation::AskedForControl {
                command: BeltCommand::Start,
                outcome,
            }));
            return;
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Start,
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.machine_start_usable = false;
        }
        self.start_on_console(fx);
    }

    // --- derived state --------------------------------------------------------------------

    /// Recomputes what may be written from the session's capabilities, control permission and
    /// the caps. A plan on an axis that is no longer writable is dropped.
    fn refresh_axes(&mut self) {
        let (speed, incline) = match (self.session.capabilities(), self.session.control()) {
            (None, _) => (
                Axis::Unavailable(Unavailable::NotConnected),
                Axis::Unavailable(Unavailable::NotConnected),
            ),
            (Some(_), ControlState::Denied(reason)) if !self.commands_despite_refusal() => (
                Axis::Unavailable(Unavailable::NoControl(reason)),
                Axis::Unavailable(Unavailable::NoControl(reason)),
            ),
            (Some(capabilities), _) => (
                self.speed_axis_of(capabilities),
                self.incline_axis_of(capabilities),
            ),
        };
        self.speed_axis = speed;
        self.incline_axis = incline;
        if matches!(self.speed_axis, Axis::Unavailable(_)) {
            self.speed_plan.cancel();
        }
        if matches!(self.incline_axis, Axis::Unavailable(_)) {
            self.incline_plan.cancel();
        }
        if self.mode.is_some() {
            self.mode = Some(self.current_mode());
        }
    }

    fn speed_axis_of(&self, capabilities: &Capabilities) -> Axis<SpeedBounds> {
        // Unreadable feature bits count as "not offered": nothing is tried on a guess.
        let offered = capabilities.feature.is_some_and(|feature| {
            feature
                .target_setting
                .contains(TargetSettingFeatures::SPEED)
        });
        if !offered || self.speed_refused {
            return Axis::Unavailable(Unavailable::NotSupported);
        }
        match SpeedLimits::from_report(&capabilities.speed_range) {
            Err(error) => Axis::Unavailable(Unavailable::Range(error)),
            Ok(limits) => match SpeedBounds::new(limits, &self.caps, self.speed_grid) {
                Ok(bounds) => Axis::Available(bounds),
                Err(_) => Axis::Unavailable(Unavailable::CapBelowMachineMinimum),
            },
        }
    }

    fn incline_axis_of(&self, capabilities: &Capabilities) -> Axis<InclineBounds> {
        let offered = capabilities.feature.is_some_and(|feature| {
            feature
                .target_setting
                .contains(TargetSettingFeatures::INCLINATION)
        });
        if !offered || self.incline_refused {
            return Axis::Unavailable(Unavailable::NotSupported);
        }
        match InclineLimits::from_report(&capabilities.inclination_range) {
            Err(error) => Axis::Unavailable(Unavailable::Range(error)),
            Ok(limits) => match InclineBounds::new(limits, &self.caps) {
                Ok(bounds) => Axis::Available(bounds),
                Err(_) => Axis::Unavailable(Unavailable::CapBelowMachineMinimum),
            },
        }
    }

    fn current_mode(&self) -> ProductMode {
        match (
            self.speed_axis.machine_capable(),
            self.incline_axis.machine_capable(),
        ) {
            (true, true) => ProductMode::FullControl,
            (false, true) => ProductMode::InclineControl,
            (true, false) => ProductMode::SpeedControl,
            (false, false) => ProductMode::Coach,
        }
    }

    /// What confirming the reconnect would request, under the bounds in force now.
    ///
    /// Levelling the deck is part of it only after a latched Stop (`level_offer`), only if no
    /// target is proposed, the incline can be written, and the deck is not level already as
    /// far as the machine has said. See [`ControlConfig::level_after_stop`].
    fn offer(&self) -> ReconnectOffer {
        let proposal = self.gate.proposal();
        ReconnectOffer {
            level: match self.incline_axis {
                Axis::Available(bounds) if self.level_offer && proposal.is_empty() => {
                    let level = bounds.level();
                    (!self.deck_is_level(level)).then_some(level.incline())
                }
                _ => None,
            },
            speed: match (self.speed_axis, proposal.speed) {
                (Axis::Available(bounds), Some(speed)) => Some(bounds.resolve(speed)),
                _ => None,
            },
            incline: match (self.incline_axis, proposal.incline) {
                (Axis::Available(bounds), Some(incline)) => Some(bounds.resolve(incline)),
                _ => None,
            },
        }
    }

    /// Tells the app what confirming the reconnect would request.
    fn push_offer(&mut self, fx: &mut Vec<Effect>) {
        let offer = self.offer();
        self.offered = Some(offer);
        fx.push(Effect::ConfirmReconnect(offer));
    }

    /// Reports the view and the mode if they changed since the last input, and the reconnect
    /// offer if it is not what the app was told last (rule 3: the confirmation shows what
    /// will be sent).
    fn publish(&mut self, fx: &mut Vec<Effect>) {
        if self.gate.state() == GateState::AwaitingConfirmation
            && self.offered.is_some_and(|told| told != self.offer())
        {
            self.push_offer(fx);
        }
        let view = self.view();
        if view != self.shown {
            self.shown = view;
            fx.push(Effect::Target(view));
        }
        // Control that is being asked for again is expected back in a moment: the app keeps the
        // mode it shows until that is decided.
        if let Some(mode) = self.mode
            && !self.session.regaining_control()
            && self.published_mode != Some(mode)
        {
            self.published_mode = Some(mode);
            fx.push(Effect::Mode(mode));
        }
    }
}

/// How far an announced or measured speed may lie from a written one and still be it: one
/// increment of the machine, plus the rounding of its reports. Never more than
/// [`WIDEST_TOLERANCE`]: on a machine with coarse increments the next one is a change that
/// somebody made.
fn speed_tolerance(bounds: &SpeedBounds) -> i32 {
    i32::from(bounds.limits().increment().get())
        .saturating_add(1)
        .min(WIDEST_TOLERANCE)
}

/// Whether the belt went from `from` towards `target` by more than a flicker.
fn closer(target: Speed, from: Option<Speed>, now: Option<Speed>) -> bool {
    let (Some(from), Some(now)) = (from, now) else {
        return false;
    };
    let gap = |speed: Speed| speed.centi_kmh().abs_diff(target.centi_kmh());
    gap(now).saturating_add(5) <= gap(from)
}
