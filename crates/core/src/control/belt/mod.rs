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
//! - **Rule 3** (no target writes after a reconnect until the user confirms): every belt-moving
//!   command passes [`LinkGate::authorize`]. This module cannot build an FTMS request by itself:
//!   it does not name the request type (checked by a test against this file's text).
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
//! - **Rule 4** (the machine wins): a [`MachineChange`] drops the app's plan for that value.
//! - **Rule 6** (ramp, never jump): speed is written one [`ramp_step`] at a time. The rate can
//!   be changed while the controller exists ([`Intent::SetRampRate`]), within the limits of
//!   [`RampRate`].
//! - **Rule 7** (every write acknowledged or surfaced): each command's failure becomes an
//!   [`Effect::CommandFailed`], and [`TargetView`] shows only what the machine accepted.
//! - **Rule 8** (Stop and Pause depend on the machine): see [`Intent::Stop`] and
//!   [`Intent::Pause`].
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
//!   machine would take effect, unramped, the moment someone presses Start.
//!
//! [`ramp_step`]: crate::control::targets::ramp_step

use std::collections::VecDeque;
use std::time::Duration;

use fennecpace_ftms::codec::feature::TargetSettingFeatures;
use fennecpace_ftms::codec::treadmill_data::TreadmillData;
use fennecpace_ftms::session::{
    Action, Capabilities, CommandId, CommandOutcome, ControlState, Event, NoControl, Output,
    Session, SessionConfig, SessionState, SetupFailure, SubmitError,
};

use crate::control::follow::{Follower, MachineChange, Motion, WriteTicket};
use crate::control::targets::{InclinePlan, Next, RampConfig, RampRate, SpeedPlan, TargetConfig};
use crate::safety::caps::{
    BoundedIncline, BoundedSpeed, InclineBounds, InclineLimits, LimitsError, ResolvedIncline,
    ResolvedSpeed, SpeedBounds, SpeedLimits, UserCaps,
};
pub use crate::safety::link::LATCHED_STOP_EXPIRY;
use crate::safety::link::{
    AuthorizedWrite, BeltWrite, GateClosed, GateState, LinkGate, Proposal, SafeCommand,
};
use crate::units::{Incline, Speed};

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
    /// After a pause that only held the plan timer this only releases the timer. Otherwise the
    /// machine's Start or Resume is sent, through the write gate; if the machine does not
    /// support it, [`Effect::StartOnConsole`] asks the user.
    Start,
    /// Pause (safety rule 8). Always answers with [`Effect::PlanTimer`] `Hold`. If the machine
    /// supports Pause it is sent; if not, or if it fails, the pause holds the plan timer only
    /// and [`Effect::PauseHoldsTimerOnly`] says that the belt keeps moving.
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
// A choice, not a measurement: it assumes Treadmill Data about once a second, which no real
// machine has been timed for yet.
pub const LATCHED_STOP_REPORT_WAIT: Duration = Duration::from_secs(2);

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

/// Most rounds of "process session outputs, then look for the next write" per input. Each
/// round either hands one command to the session or ends the loop, and at most three kinds of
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
    control_command: Option<CommandId>,
    stop: StopPhase,
    /// The last Stop asked for expired while latched; nothing was written for it.
    stop_expired: bool,
    pause: PauseState,
    waiting_for_belt: bool,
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
            control_command: None,
            stop: StopPhase::None,
            stop_expired: false,
            pause: PauseState::None,
            waiting_for_belt: false,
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

    /// Whether a Stop could do anything to the belt right now: the session is ready, the app
    /// holds control, and the machine has its own Stop (as far as known) or takes speed
    /// targets. `false` while the link is down and on a machine the app cannot control.
    #[must_use]
    pub fn can_stop_or_slow(&self) -> bool {
        self.session.state() == SessionState::Ready
            && self.session.control() == ControlState::Granted
            && (self.machine_stop_usable || matches!(self.speed_axis, Axis::Available(_)))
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
                Ok(id) => self.control_command = Some(id),
                Err(error) => fx.push(Effect::NotWritten {
                    intent,
                    reason: Refusal::Session(error),
                }),
            },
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
        match self.speed_axis {
            Axis::Available(bounds) => {
                fx.push(Effect::SpeedResolved(bounds.resolve(speed)));
                self.speed_plan.request(speed);
            }
            Axis::Unavailable(reason) => fx.push(Effect::NotWritten {
                intent,
                reason: Refusal::Axis(reason),
            }),
        }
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
        match self.incline_axis {
            Axis::Available(bounds) => {
                fx.push(Effect::InclineResolved(bounds.resolve(incline)));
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
            self.pause = PauseState::None;
            fx.push(Effect::PlanTimer(PlanTimer::Run));
            return;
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
        if self.start_command.is_some() {
            return;
        }
        if !self.machine_start_usable {
            fx.push(Effect::StartOnConsole);
            return;
        }
        // Starting moves the belt, so it passes the gate like a target (rule 3).
        match self.gate.authorize(BeltWrite::Start) {
            Ok(write) => match self.submit_write(write) {
                Ok(id) => self.start_command = Some(id),
                Err(_) => fx.push(Effect::StartOnConsole),
            },
            Err(closed) => fx.push(Effect::NotWritten {
                intent: Intent::Start,
                reason: Refusal::Gate(closed),
            }),
        }
    }

    fn pause(&mut self, fx: &mut Vec<Effect>) {
        fx.push(Effect::PlanTimer(PlanTimer::Hold));
        if self.pause != PauseState::None || self.stop != StopPhase::None {
            return;
        }
        // Whatever happens next, the app stops speeding the belt up.
        self.speed_plan.cancel();
        if self.machine_stop_usable
            && let Ok(id) = self.submit_safe(SafeCommand::Pause)
        {
            self.pause_command = Some(id);
            self.pause = PauseState::Requested;
            return;
        }
        self.pause = PauseState::TimerOnly;
        fx.push(Effect::PauseHoldsTimerOnly);
    }

    fn stop(&mut self, now: bool, fx: &mut Vec<Effect>) {
        // After a stop, confirming a reconnect must not speed the belt up again.
        self.gate.withdraw_speed();
        self.stop_expired = false;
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
            StopPhase::FallbackRamp => {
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
            StopPhase::None => {}
        }
        if self.gate.state() == GateState::Down {
            // Nothing can be sent. The Stop stays latched (after a first link); meanwhile only
            // the console or the safety key can stop the belt.
            self.speed_plan.cancel();
            fx.push(Effect::StopOnConsole);
            return;
        }
        let gentle = if now { None } else { self.gentle_goal() };
        match gentle {
            Some(goal) => {
                self.stop = StopPhase::GentleRamp { goal };
                self.speed_plan.request_now(goal);
            }
            None => self.command_stop(fx),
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
        let fastest = self
            .follower
            .speed_target()
            .max(self.follower.measured_speed())?;
        (fastest > goal).then_some(goal)
    }

    /// Sends the machine's Stop, or falls back if that is not possible (rule 8).
    fn command_stop(&mut self, fx: &mut Vec<Effect>) {
        self.speed_plan.cancel();
        if self.machine_stop_usable
            && let Ok(id) = self.submit_safe(SafeCommand::Stop)
        {
            self.stop_command = Some(id);
            self.stop = StopPhase::Commanded;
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
        let id = self.session.submit(write.request(), &mut out);
        self.inbox.extend(out);
        id
    }

    /// Hands a command that needs no gate to the session.
    fn submit_safe(&mut self, command: SafeCommand) -> Result<CommandId, SubmitError> {
        let mut out = Vec::new();
        let id = self.session.submit(command.request(), &mut out);
        self.inbox.extend(out);
        id
    }

    // --- time and the next write ----------------------------------------------------------

    fn elapsed(&mut self, span: Duration) {
        self.speed_plan.elapsed(span);
        self.incline_plan.elapsed(span);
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
        let mut changed = false;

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
            let slow_enough = self
                .follower
                .measured_speed()
                .is_none_or(|measured| measured <= goal);
            if slow_enough || remaining.is_zero() {
                self.command_stop(fx);
                changed = true;
            }
        }

        if self.session_idle()
            && self.speed_write.is_none()
            && let Axis::Available(bounds) = self.speed_axis
        {
            let next = self.speed_plan.next(
                &bounds,
                self.follower.speed_target(),
                self.follower.measured_speed(),
            );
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
                Next::Write(value) => {
                    self.waiting_for_belt = false;
                    changed = true;
                    let ticket = self.follower.speed_ticket();
                    match self.authorized_speed(value) {
                        Ok(id) => self.speed_write = Some(PendingWrite { id, value, ticket }),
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

        if self.level_due() && self.session_idle() && self.incline_write.is_none() {
            // One attempt per Stop, whatever becomes of it.
            self.level_armed = false;
            if self.level_deck() {
                changed = true;
            }
        }

        if self.session_idle()
            && self.incline_write.is_none()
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
                        Ok(id) => self.incline_write = Some(PendingWrite { id, value, ticket }),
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
        let write = self.gate.authorize(write).map_err(Refusal::Gate)?;
        self.submit_write(write).map_err(Refusal::Session)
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
            | StopPhase::AwaitingReport { .. } => {}
        }
    }

    /// The speed plan ended without reaching its goal. A stop that was using it carries on
    /// without the ramp.
    fn speed_plan_failed(&mut self, fx: &mut Vec<Effect>) {
        match self.stop {
            StopPhase::GentleRamp { .. } | StopPhase::GentleSettle { .. } => self.command_stop(fx),
            StopPhase::FallbackRamp => self.end_stop(),
            StopPhase::None | StopPhase::Commanded | StopPhase::AwaitingReport { .. } => {}
        }
    }

    // --- session outputs ------------------------------------------------------------------

    fn drain(&mut self, fx: &mut Vec<Effect>) {
        while let Some(output) = self.inbox.pop_front() {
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
                }
                Output::Status(status) => {
                    if let Some(change) = self.follower.status(&status) {
                        self.on_machine_change(change, fx);
                    }
                }
                Output::Finished { id, outcome, .. } => self.on_finished(id, outcome, fx),
                Output::ControlChanged(control) => self.on_control_changed(control, fx),
                // Diagnostics of the session; nothing to act on.
                Output::Undecodable { .. } | Output::UnexpectedResponse { .. } => {}
            }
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
                self.speed_plan.goal().or(self.follower.speed_target())
            },
            incline: self.incline_plan.goal().or(self.follower.incline_target()),
        };
        self.gate.link_lost(pursued);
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
        self.pause = PauseState::None;
        self.waiting_for_belt = false;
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
        if change.overrides_speed() {
            self.speed_plan.cancel();
            self.waiting_for_belt = false;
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
                (StopPhase::None | StopPhase::Commanded | StopPhase::AwaitingReport { .. }, _) => {}
            }
        }
        if change.overrides_incline() {
            self.incline_plan.cancel();
            // The console set the incline, or the machine was reset: the deck is the machine's.
            self.level_armed = false;
            self.level_offer = false;
        }
        if change == MachineChange::Started {
            // The belt runs again: the stop the deck was to be levelled for is over.
            self.level_armed = false;
            self.level_offer = false;
        }
        match change {
            MachineChange::Started if self.pause == PauseState::Machine => {
                self.pause = PauseState::None;
                fx.push(Effect::PlanTimer(PlanTimer::Run));
            }
            MachineChange::Stopped(_) => self.pause = PauseState::None,
            _ => {}
        }
        fx.push(Effect::MachineChanged(change));
    }

    fn on_control_changed(&mut self, control: ControlState, fx: &mut Vec<Effect>) {
        self.refresh_axes();
        if matches!(control, ControlState::Denied(_)) {
            // Nothing can be written now, and the deck is not moved whenever control returns.
            self.level_armed = false;
            self.level_offer = false;
            match self.stop {
                StopPhase::GentleRamp { .. }
                | StopPhase::GentleSettle { .. }
                | StopPhase::FallbackRamp => {
                    // The ramp cannot continue without control.
                    self.end_stop();
                    fx.push(Effect::StopOnConsole);
                }
                StopPhase::None | StopPhase::Commanded | StopPhase::AwaitingReport { .. } => {}
            }
        }
        fx.push(Effect::ControlChanged(control));
    }

    fn on_finished(&mut self, id: CommandId, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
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
            .control_command
            .take_if(|command| *command == id)
            .is_some()
            && !outcome.is_success()
        {
            fx.push(Effect::CommandFailed {
                command: BeltCommand::RequestControl,
                outcome,
            });
        }
        // Anything else is the Request Control of the connect sequence, reported by `Ready`.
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
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.speed_refused = true;
            self.refresh_axes();
        }
        self.speed_plan.cancel();
        self.speed_plan_failed(fx);
    }

    fn incline_finished(
        &mut self,
        write: PendingWrite<BoundedIncline>,
        outcome: CommandOutcome,
        fx: &mut Vec<Effect>,
    ) {
        if outcome.is_success() {
            self.follower.incline_accepted(write.ticket, write.value);
            return;
        }
        fx.push(Effect::CommandFailed {
            command: BeltCommand::Incline(write.value.incline()),
            outcome,
        });
        if outcome == CommandOutcome::LinkLost {
            return;
        }
        if outcome == CommandOutcome::OpCodeNotSupported {
            self.incline_refused = true;
            self.refresh_axes();
        }
        self.incline_plan.cancel();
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
        if outcome.is_success() {
            self.follower.stop_confirmed();
            self.end_stop();
            self.pause = PauseState::None;
            self.speed_plan.cancel();
            fx.push(Effect::Stopped);
            return;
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
        self.pause = PauseState::TimerOnly;
        fx.push(Effect::PauseHoldsTimerOnly);
    }

    fn start_finished(&mut self, outcome: CommandOutcome, fx: &mut Vec<Effect>) {
        if outcome.is_success() {
            self.follower.start_confirmed();
            self.pause = PauseState::None;
            fx.push(Effect::PlanTimer(PlanTimer::Run));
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
        fx.push(Effect::StartOnConsole);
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
            (Some(_), ControlState::Denied(reason)) => (
                Axis::Unavailable(Unavailable::NoControl(reason)),
                Axis::Unavailable(Unavailable::NoControl(reason)),
            ),
            (Some(capabilities), ControlState::Granted) => (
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
            Ok(limits) => match SpeedBounds::new(limits, &self.caps) {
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
        if let Some(mode) = self.mode
            && self.published_mode != Some(mode)
        {
            self.published_mode = Some(mode);
            fx.push(Effect::Mode(mode));
        }
    }
}
