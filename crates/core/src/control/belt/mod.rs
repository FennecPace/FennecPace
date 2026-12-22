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
mod answers;
mod goals;
mod link;
mod start;
mod stop;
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
    /// the target is written. It is also written after an incline target the machine left
    /// unanswered, until it accepts or announces one: the deck may be on its way to that
    /// target, whatever incline it still reports.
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
pub(crate) const WALKING_PACE_SLACK: u16 = 20;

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

    /// Whether the machine has said that the belt stands.
    #[must_use]
    pub fn belt_stands(&self) -> bool {
        self.follower.measured_speed() == Some(Speed::ZERO)
            || (matches!(self.follower.motion(), Motion::Stopped | Motion::Paused)
                && !self.follower.belt_moving())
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
