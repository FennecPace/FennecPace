//! FTMS GATT session as a sans-IO state machine.
//!
//! The session performs no I/O, reads no clock and spawns nothing. The caller feeds it
//! [`Event`]s (link up or down, results of GATT operations, received values, time passed) and
//! performs the [`Action`]s it returns inside [`Output::Do`]. The same logic therefore runs
//! unchanged over the simulator and over real Bluetooth, and every path is testable
//! deterministically.
//!
//! What it owns:
//!
//! - The connect sequence: enable indications on the control point (`0x2AD9`),
//!   enable notifications on Treadmill Data (`0x2ACD`) and Fitness Machine Status (`0x2ADA`),
//!   read Fitness Machine Feature (`0x2ACC`) and both supported ranges (`0x2AD4`, `0x2AD5`),
//!   then Request Control and wait for its response.
//! - The command queue: exactly one control point command in flight (FTMS §4.16.3 answers a
//!   second write with ATT error "Procedure Already in Progress"), each with a timeout, each
//!   ending in one [`CommandOutcome`]. This is the base of the safety rule "every write is
//!   acknowledged or surfaced": no command ends silently.
//! - Coalescing: a queued command is replaced by a newer one with the same op code, so only the
//!   latest target is ever sent.
//! - Control permission. Request Control that gets no answer is not a refusal: after
//!   [`SessionConfig::control_timeout`] the session carries on in [`ControlState::Assumed`] and
//!   commands are sent. A refusal, of Request Control itself or of a command answered with
//!   "Control Not Permitted", is asked again by the session, a limited number of times
//!   ([`SessionConfig::control_retries`]). Until it is granted the session is in
//!   [`ControlState::Denied`] and takes only Request Control and Stop. Control that the machine
//!   took away (status "Control Permission Lost", a reset) is not asked back by the session:
//!   someone is at the console.
//! - Stop. It never waits for the answer to another command: it is written at once and the
//!   command before it ends as [`CommandOutcome::Overtaken`]. It is also written without
//!   control permission, as long as there is a control point: the machine may refuse it, which
//!   costs nothing.
//! - Decoding of Treadmill Data, status events and capabilities for the layer above.
//!
//! What it does not own: clamping, ramping, following the console and reconnect confirmation.
//! Those are policy and live in `fennecpace-core`; the session sends exactly what it is given.
//!
//! Known limit: FTMS responses carry the request op code but no sequence number. A response that
//! arrives after its command timed out, while a newer command with the same op code is in
//! flight, is taken as the answer to the newer one.

use std::time::Duration;

use crate::codec::DecodeError;
use crate::codec::control_point::{OpCode, Request, Response, ResultCode, StopKind};
use crate::codec::feature::FitnessMachineFeature;
use crate::codec::range::{InclinationRange, SpeedRange};
use crate::codec::status::Status;
use crate::codec::treadmill_data::TreadmillData;
use crate::transport::{TransportError, error_code};
use crate::uuid;

#[cfg(test)]
mod tests;

/// The characteristics the session uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Characteristic {
    /// Fitness Machine Control Point (`0x2AD9`).
    ControlPoint,
    /// Treadmill Data (`0x2ACD`).
    TreadmillData,
    /// Fitness Machine Status (`0x2ADA`).
    Status,
    /// Fitness Machine Feature (`0x2ACC`).
    Feature,
    /// Supported Speed Range (`0x2AD4`).
    SpeedRange,
    /// Supported Inclination Range (`0x2AD5`).
    InclinationRange,
}

impl Characteristic {
    /// Every characteristic, for lookups.
    pub const ALL: [Self; 6] = [
        Self::ControlPoint,
        Self::TreadmillData,
        Self::Status,
        Self::Feature,
        Self::SpeedRange,
        Self::InclinationRange,
    ];

    /// The full 128-bit UUID, as the transport addresses it.
    #[must_use]
    pub const fn uuid(self) -> u128 {
        uuid::expand(match self {
            Self::ControlPoint => uuid::FITNESS_MACHINE_CONTROL_POINT,
            Self::TreadmillData => uuid::TREADMILL_DATA,
            Self::Status => uuid::FITNESS_MACHINE_STATUS,
            Self::Feature => uuid::FITNESS_MACHINE_FEATURE,
            Self::SpeedRange => uuid::SUPPORTED_SPEED_RANGE,
            Self::InclinationRange => uuid::SUPPORTED_INCLINATION_RANGE,
        })
    }

    /// The characteristic with this 128-bit UUID, if the session uses it.
    #[must_use]
    pub fn from_uuid(value: u128) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.uuid() == value)
    }
}

/// Why a GATT operation failed, as far as the session needs to tell failures apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GattFailure {
    /// The peripheral does not expose the characteristic.
    NotFound,
    /// The peripheral answered with an ATT Error Response. Holds its error code.
    Att(u8),
    /// The link is gone. The session treats this like [`Event::LinkDown`].
    Disconnected,
    /// No result arrived within the session's timeout. Produced by the session itself.
    Timeout,
    /// Any other failure reported by the BLE backend.
    Other,
}

impl From<&TransportError> for GattFailure {
    fn from(error: &TransportError) -> Self {
        match error {
            TransportError::Disconnected => Self::Disconnected,
            TransportError::CharacteristicNotFound { .. } => Self::NotFound,
            TransportError::ErrorResponse { code } => Self::Att(*code),
            TransportError::Backend(_) => Self::Other,
        }
    }
}

/// Identifies one submitted command from [`Session::submit`] to its [`Output::Finished`].
///
/// Ids are unique within one `Session` value and increase with every submission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CommandId(u64);

/// How a control point command ended. Every submitted command ends in exactly one of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CommandOutcome {
    /// Result code `0x01`: the machine carried the procedure out (FTMS §4.16.2.22, Table 4.24).
    Success,
    /// Result code `0x02`: the machine does not support this op code.
    OpCodeNotSupported,
    /// Result code `0x03`: the parameter is outside what the machine accepts.
    InvalidParameter,
    /// Result code `0x04`: the machine could not carry the procedure out.
    OperationFailed,
    /// Result code `0x05`: this client does not hold control permission.
    ControlNotPermitted,
    /// The machine answered with a result code that FTMS reserves. Holds the code.
    UnknownResult(u8),
    /// No response indication arrived in time (see [`SessionConfig`]). Whether the machine
    /// carried the command out is unknown.
    Timeout,
    /// Written, but a Stop was written before the answer arrived. Whether the machine carried
    /// the command out is unknown.
    Overtaken,
    /// The link dropped before the command was answered, or before it was sent.
    LinkLost,
    /// The write itself was rejected with an ATT error, so no procedure started (FTMS §4.16.3).
    AttError(u8),
    /// The write failed in the BLE backend for another reason.
    WriteFailed,
    /// Never sent: a newer command with the same op code replaced it in the queue.
    Superseded,
    /// Never sent: removed from the queue by the caller, or by a Stop or Pause that overtook it.
    Cancelled,
    /// Never sent: control permission ended while it was queued.
    ControlLost,
}

impl CommandOutcome {
    /// Whether the machine confirmed the command.
    #[must_use]
    pub const fn is_success(self) -> bool {
        matches!(self, Self::Success)
    }

    /// Whether the command was written to the machine at all. `false` for commands that ended
    /// while still queued.
    #[must_use]
    pub const fn was_sent(self) -> bool {
        !matches!(self, Self::Superseded | Self::Cancelled | Self::ControlLost)
    }

    const fn from_result(result: ResultCode) -> Self {
        match result {
            ResultCode::Success => Self::Success,
            ResultCode::OpCodeNotSupported => Self::OpCodeNotSupported,
            ResultCode::InvalidParameter => Self::InvalidParameter,
            ResultCode::OperationFailed => Self::OperationFailed,
            ResultCode::ControlNotPermitted => Self::ControlNotPermitted,
        }
    }
}

/// What the machine reported in a supported range characteristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RangeReport<R> {
    /// The characteristic is missing or could not be read.
    Absent,
    /// A usable range.
    Valid(R),
    /// Six octets that do not form a usable range: minimum above maximum, or a zero increment.
    /// Holds the values as sent so the layer above can decide what, if anything, is still safe.
    Invalid {
        /// Reported minimum, in the unit of the characteristic.
        minimum: i32,
        /// Reported maximum, in the unit of the characteristic.
        maximum: i32,
        /// Reported increment, in the unit of the characteristic.
        increment: u16,
    },
    /// The value has the wrong length.
    Malformed,
}

/// What the machine offers, collected during the connect sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Capabilities {
    /// Fitness Machine Feature, `None` if it could not be read or decoded.
    pub feature: Option<FitnessMachineFeature>,
    /// Supported Speed Range.
    pub speed_range: RangeReport<SpeedRange>,
    /// Supported Inclination Range.
    pub inclination_range: RangeReport<InclinationRange>,
    /// Whether the control point exists and its indications are enabled.
    pub control_point: bool,
    /// Whether Fitness Machine Status notifications are enabled.
    pub status: bool,
}

impl Capabilities {
    const NONE: Self = Self {
        feature: None,
        speed_range: RangeReport::Absent,
        inclination_range: RangeReport::Absent,
        control_point: false,
        status: false,
    };
}

/// Why the client holds no control permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NoControl {
    /// No link, or the connect sequence has not finished.
    NotConnected,
    /// The machine has no control point: data only.
    ControlPointAbsent,
    /// The control point exists but its indications could not be enabled, so no response could
    /// ever be received (FTMS §4.16.3).
    IndicationsUnavailable(GattFailure),
    /// Fitness Machine Status could not be subscribed. Without it the client cannot learn of
    /// console changes or of losing control, so the session does not take control at all.
    StatusUnavailable(GattFailure),
    /// Request Control did not succeed. Holds how it ended.
    Refused(CommandOutcome),
    /// The machine took the permission away: status "Control Permission Lost". Not asked back
    /// by the session.
    PermissionLost,
    /// A command was answered with "Control Not Permitted" although control was held. The
    /// session asks for it again.
    NotPermitted,
    /// The machine reported a Reset in Fitness Machine Status.
    // Unverified against FTMS 1.0 spec: that a Reset by another party ends this client's
    // control permission. Treated as lost, which at worst costs one more Request Control.
    MachineReset,
    /// This client's own Reset procedure succeeded, which ends its permission (FTMS §4.16.2.1).
    ClientReset,
}

/// Whether the client may send commands other than Request Control and Stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ControlState {
    /// Request Control succeeded and the permission has not ended since.
    Granted,
    /// Request Control was not answered. Commands are sent all the same: a machine that does
    /// not answer may still obey, and one that does not says so to the first command.
    Assumed,
    /// No permission. Whether the session is asking for it again says
    /// [`Session::regaining_control`].
    Denied(NoControl),
}

impl ControlState {
    /// Whether commands may be sent: control was granted, or at least not refused.
    #[must_use]
    pub const fn is_usable(self) -> bool {
        matches!(self, Self::Granted | Self::Assumed)
    }
}

/// Why the connect sequence ended without a usable session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SetupFailure {
    /// Treadmill Data could not be subscribed: the device is of no use as a treadmill.
    TreadmillDataUnavailable(GattFailure),
}

/// Where the session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionState {
    /// No link.
    Idle,
    /// The connect sequence is running.
    Connecting,
    /// The connect sequence finished. Data flows; see [`Session::control`] for commands.
    Ready,
    /// The connect sequence failed. Stays here until the link goes down.
    Failed(SetupFailure),
}

/// Timeouts and retries of a [`Session`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionConfig {
    /// Longest wait for the response to Start, Stop, Pause and Reset, counted from the moment
    /// the write is handed out. An elapsed timeout ends the command with
    /// [`CommandOutcome::Timeout`].
    pub command_timeout: Duration,
    /// As `command_timeout`, for a speed or incline target. Short: the belt speed the machine
    /// reports says more than a missing answer.
    pub target_timeout: Duration,
    /// As `command_timeout`, for Request Control. After it the session carries on without the
    /// answer ([`ControlState::Assumed`]).
    pub control_timeout: Duration,
    /// How often a refused Request Control, or a command refused for want of control, makes the
    /// session ask again by itself. Counted afresh on every link, after every command the
    /// machine carried out, and when the caller submits Request Control.
    pub control_retries: u8,
    /// The pause before asking again after Request Control itself was refused.
    pub control_retry_interval: Duration,
    /// Longest wait for the result of one subscribe or read of the connect sequence. An elapsed
    /// timeout counts as a failure of that step.
    pub setup_timeout: Duration,
}

impl Default for SessionConfig {
    /// 5 s per command, 1 s per target, 500 ms for Request Control, 5 retries 1 s apart, and
    /// 10 s per connect step.
    // Unverified against FTMS 1.0 spec: FTMS names no procedure timeout that was checked here;
    // all values are a choice and need a test on real hardware.
    fn default() -> Self {
        Self {
            command_timeout: Duration::from_secs(5),
            target_timeout: Duration::from_secs(1),
            control_timeout: Duration::from_millis(500),
            control_retries: 5,
            control_retry_interval: Duration::from_secs(1),
            setup_timeout: Duration::from_secs(10),
        }
    }
}

/// An input to [`Session::handle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event<'a> {
    /// A GATT link is connected and its services are discovered. Starts the connect sequence.
    LinkUp,
    /// The link is gone.
    LinkDown,
    /// Result of an [`Action::Subscribe`].
    Subscribed {
        /// The characteristic of the action.
        characteristic: Characteristic,
        /// How it went.
        result: Result<(), GattFailure>,
    },
    /// Result of an [`Action::Read`].
    ReadDone {
        /// The characteristic of the action.
        characteristic: Characteristic,
        /// The value read, or the failure.
        result: Result<&'a [u8], GattFailure>,
    },
    /// Result of an [`Action::Write`]: the write response, not the command result.
    Written {
        /// The id from the action.
        id: CommandId,
        /// How it went.
        result: Result<(), GattFailure>,
    },
    /// A notification or indication arrived.
    Notification {
        /// Its characteristic.
        characteristic: Characteristic,
        /// Its raw value.
        value: &'a [u8],
    },
    /// Time passed since the previous `Elapsed` event (or since the session was created). Any
    /// span is fine, including zero and `Duration::MAX`.
    Elapsed(Duration),
}

/// A GATT operation for the caller to perform. Its result comes back as an [`Event`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Enable notifications or indications; answer with [`Event::Subscribed`].
    Subscribe(Characteristic),
    /// Read the value; answer with [`Event::ReadDone`].
    Read(Characteristic),
    /// Write `value` to the control point with response; answer with [`Event::Written`].
    Write {
        /// Echo this in [`Event::Written`].
        id: CommandId,
        /// The octets to write.
        value: Vec<u8>,
    },
}

impl Action {
    /// The control point request this writes, if it writes one.
    fn request(&self) -> Option<Request> {
        match self {
            Self::Write { value, .. } => Request::decode(value).ok(),
            Self::Subscribe(_) | Self::Read(_) => None,
        }
    }

    /// Whether this writes the machine's Stop.
    #[must_use]
    pub fn is_stop(&self) -> bool {
        self.request() == Some(STOP)
    }

    /// Whether this writes a target or starts the belt: what a later Stop makes pointless.
    #[must_use]
    pub fn moves_belt(&self) -> bool {
        matches!(
            self.request(),
            Some(
                Request::SetTargetSpeed(_)
                    | Request::SetTargetInclination(_)
                    | Request::StartOrResume
            )
        )
    }
}

/// What [`Session::handle`] and [`Session::submit`] produce.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Output {
    /// A GATT operation to perform.
    Do(Action),
    /// The connect sequence finished.
    Ready {
        /// What the machine offers.
        capabilities: Capabilities,
        /// Whether control was granted.
        control: ControlState,
    },
    /// The connect sequence failed; the session is in [`SessionState::Failed`].
    SetupFailed(SetupFailure),
    /// The session went back to [`SessionState::Idle`]: the link is gone. Every command that was
    /// in flight or queued has been finished with [`CommandOutcome::LinkLost`] before this.
    LinkDown,
    /// A decoded Treadmill Data notification.
    Data(TreadmillData),
    /// A decoded Fitness Machine Status notification.
    Status(Status),
    /// A command ended.
    Finished {
        /// The id [`Session::submit`] returned. The Request Control of the connect sequence has
        /// an id of its own.
        id: CommandId,
        /// The command.
        request: Request,
        /// How it ended.
        outcome: CommandOutcome,
    },
    /// Control permission changed after the connect sequence.
    ControlChanged(ControlState),
    /// A received value could not be decoded and was ignored. Normal for status op codes that
    /// do not concern a treadmill.
    Undecodable {
        /// Where it came from.
        characteristic: Characteristic,
        /// Why it was rejected.
        error: DecodeError,
    },
    /// A control point response that matches no command in flight was ignored.
    UnexpectedResponse {
        /// The request op code it names.
        request_op_code: u8,
    },
}

/// Why [`Session::submit`] did not accept a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SubmitError {
    /// The session is not in [`SessionState::Ready`].
    NotReady,
    /// The client holds no control permission. Only Request Control and Stop are accepted, and
    /// only when the machine has a usable control point.
    NoControl(NoControl),
}

impl std::fmt::Display for SubmitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotReady => f.write_str("session is not ready"),
            Self::NoControl(_) => f.write_str("no control permission"),
        }
    }
}

impl std::error::Error for SubmitError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SetupStep {
    Subscribe(Characteristic),
    Read(Characteristic),
}

/// The connect sequence before Request Control, in this order. The control point
/// comes first so its indications are on before anything is written (FTMS §4.16.3).
const SETUP_STEPS: [SetupStep; 6] = [
    SetupStep::Subscribe(Characteristic::ControlPoint),
    SetupStep::Subscribe(Characteristic::TreadmillData),
    SetupStep::Subscribe(Characteristic::Status),
    SetupStep::Read(Characteristic::Feature),
    SetupStep::Read(Characteristic::SpeedRange),
    SetupStep::Read(Characteristic::InclinationRange),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    /// Waiting for the result of `SETUP_STEPS[index]`.
    Setup {
        index: usize,
        remaining: Duration,
    },
    /// Waiting for the Request Control of the connect sequence.
    AwaitingControl,
    Ready,
    Failed(SetupFailure),
}

#[derive(Debug, Clone, Copy)]
struct Command {
    id: CommandId,
    request: Request,
    /// Handed over with [`Session::submit_despite_refusal`]: another refusal of control does
    /// not take it out of the queue.
    despite_refusal: bool,
}

#[derive(Debug, Clone, Copy)]
struct InFlight {
    command: Command,
    remaining: Duration,
    /// A Stop the machine was too busy to take: how long until it is written again.
    resend_in: Option<Duration>,
    /// A Stop that overtook a Pause, which has the same op code: the first answer may be the
    /// one to the Pause.
    after_pause: bool,
}

/// How long a Stop waits before it is written again when the machine answered the write with
/// "Procedure Already in Progress". That can only happen to a Stop, because only a Stop is
/// written before the command ahead of it was answered. Any answer brings it forward.
const STOP_RESEND: Duration = Duration::from_millis(250);

/// How long a Stop that overtook a Pause waits for its own answer after the first one, before it
/// is written once more.
const STOP_AGAIN: Duration = Duration::from_secs(1);

const STOP: Request = Request::StopOrPause(StopKind::Stop);
const PAUSE: Request = Request::StopOrPause(StopKind::Pause);

/// The FTMS session state machine. See the [module documentation](self).
#[derive(Debug)]
pub struct Session {
    config: SessionConfig,
    phase: Phase,
    control: ControlState,
    capabilities: Capabilities,
    /// First reason found during setup why control cannot be requested.
    setup_reason: Option<NoControl>,
    in_flight: Option<InFlight>,
    /// Commands not yet written. At most one per op code.
    queue: Vec<Command>,
    next_id: u64,
    /// How often the session may still ask for control by itself.
    asks_left: u8,
    /// Time until it does.
    ask_in: Option<Duration>,
    /// A Request Control was written and not answered: a late answer still counts.
    control_unanswered: bool,
}

impl Session {
    /// An idle session. Nothing happens until [`Event::LinkUp`].
    #[must_use]
    pub const fn new(config: SessionConfig) -> Self {
        Self {
            config,
            phase: Phase::Idle,
            control: ControlState::Denied(NoControl::NotConnected),
            capabilities: Capabilities::NONE,
            setup_reason: None,
            in_flight: None,
            queue: Vec::new(),
            next_id: 0,
            asks_left: config.control_retries,
            ask_in: None,
            control_unanswered: false,
        }
    }

    /// Where the session is.
    #[must_use]
    pub const fn state(&self) -> SessionState {
        match self.phase {
            Phase::Idle => SessionState::Idle,
            Phase::Setup { .. } | Phase::AwaitingControl => SessionState::Connecting,
            Phase::Ready => SessionState::Ready,
            Phase::Failed(failure) => SessionState::Failed(failure),
        }
    }

    /// Whether commands other than Request Control and Stop are accepted.
    #[must_use]
    pub const fn control(&self) -> ControlState {
        self.control
    }

    /// Whether control is missing and being asked for right now: a Request Control is on its
    /// way or due. `false` once the retries are used up.
    #[must_use]
    pub fn regaining_control(&self) -> bool {
        let asking = |command: &Command| command.request == Request::RequestControl;
        self.phase == Phase::Ready
            && !self.control.is_usable()
            && (self.ask_in.is_some()
                || self.in_flight.is_some_and(|flight| asking(&flight.command))
                || self.queue.iter().any(asking))
    }

    /// Whether a Stop can be written: the session is ready and the machine has a control
    /// point. Control permission is not needed for it.
    #[must_use]
    pub fn can_write_stop(&self) -> bool {
        self.phase == Phase::Ready && self.capabilities.control_point
    }

    /// What the machine offers. `None` until the session is [`SessionState::Ready`].
    #[must_use]
    pub const fn capabilities(&self) -> Option<&Capabilities> {
        match self.phase {
            Phase::Ready => Some(&self.capabilities),
            _ => None,
        }
    }

    /// The command that has been written and not answered yet.
    #[must_use]
    pub fn in_flight(&self) -> Option<(CommandId, Request)> {
        self.in_flight
            .map(|flight| (flight.command.id, flight.command.request))
    }

    /// Number of commands waiting to be written. Never more than one per op code.
    #[must_use]
    pub const fn queued(&self) -> usize {
        self.queue.len()
    }

    /// Queues a command and, if nothing is in flight, hands out its write.
    ///
    /// A queued command with the same op code is replaced and ends as
    /// [`CommandOutcome::Superseded`]. Stop or Pause jumps the queue and cancels a queued Set
    /// Target Speed and Start or Resume, so the belt is not sped up again right after a stop.
    /// A queued Stop is never replaced by a Pause: the Pause ends as `Superseded` instead.
    ///
    /// Only Stop overtakes a command in flight: it is written at once and the other command
    /// ends as [`CommandOutcome::Overtaken`].
    ///
    /// # Errors
    ///
    /// [`SubmitError::NotReady`] outside [`SessionState::Ready`];
    /// [`SubmitError::NoControl`] without control permission, except for Request Control on a
    /// machine with a usable control point and for Stop on one with any control point.
    pub fn submit(
        &mut self,
        request: Request,
        out: &mut Vec<Output>,
    ) -> Result<CommandId, SubmitError> {
        if self.phase != Phase::Ready {
            return Err(SubmitError::NotReady);
        }
        let mut after_pause = false;
        match (request, self.control) {
            (Request::RequestControl, _) => {
                if !(self.capabilities.control_point && self.capabilities.status) {
                    return Err(SubmitError::NoControl(
                        self.setup_reason.unwrap_or(NoControl::ControlPointAbsent),
                    ));
                }
                self.asks_left = self.config.control_retries;
                self.ask_in = None;
            }
            (STOP, _) if self.capabilities.control_point => {
                after_pause = self.make_way_for_stop(out);
            }
            (_, ControlState::Denied(reason)) => return Err(SubmitError::NoControl(reason)),
            (_, ControlState::Granted | ControlState::Assumed) => {}
        }
        let id = self.enqueue(request, false, out);
        self.send_next(out);
        if after_pause && let Some(flight) = self.in_flight.as_mut() {
            flight.after_pause = true;
        }
        Ok(id)
    }

    /// As [`Self::submit`], for a caller who has been told by the user to command a machine
    /// that refuses control and obeys all the same. The decision is the caller's; the session
    /// only keeps it narrow: a target, Start or Pause is taken if the last Request Control was
    /// refused ([`NoControl::Refused`]), not if control is missing for any other reason. So
    /// control that the machine took away is never worked around here, nor is a missing control
    /// point or missing status notifications.
    ///
    /// # Errors
    ///
    /// As [`Self::submit`].
    pub fn submit_despite_refusal(
        &mut self,
        request: Request,
        out: &mut Vec<Output>,
    ) -> Result<CommandId, SubmitError> {
        let refused = matches!(self.control, ControlState::Denied(NoControl::Refused(_)));
        let covered = matches!(
            request,
            Request::SetTargetSpeed(_)
                | Request::SetTargetInclination(_)
                | Request::StartOrResume
                | Request::StopOrPause(StopKind::Pause)
        );
        if self.phase != Phase::Ready || !refused || !covered {
            return self.submit(request, out);
        }
        let id = self.enqueue(request, true, out);
        self.send_next(out);
        Ok(id)
    }

    /// Removes the queued command with this op code, if any, ending it as
    /// [`CommandOutcome::Cancelled`]. A command in flight cannot be recalled. Returns whether
    /// one was removed.
    pub fn cancel_queued(&mut self, op_code: OpCode, out: &mut Vec<Output>) -> bool {
        let before = self.queue.len();
        self.drop_queued(
            |command| command.request.op_code() == op_code,
            CommandOutcome::Cancelled,
            out,
        );
        self.queue.len() != before
    }

    /// Removes a Start or Resume that still waits its turn, as [`Self::cancel_queued`].
    pub fn cancel_queued_start(&mut self, out: &mut Vec<Output>) -> bool {
        self.cancel_queued(OpCode::StartOrResume, out)
    }

    /// Feeds one event in and appends what follows from it to `out`.
    pub fn handle(&mut self, event: Event<'_>, out: &mut Vec<Output>) {
        match event {
            Event::LinkUp => {
                self.link_down(out);
                self.begin_step(0, out);
            }
            Event::LinkDown => self.link_down(out),
            Event::Subscribed {
                characteristic,
                result,
            } => self.step_result(
                SetupStep::Subscribe(characteristic),
                result.map(|()| None),
                out,
            ),
            Event::ReadDone {
                characteristic,
                result,
            } => self.step_result(SetupStep::Read(characteristic), result.map(Some), out),
            Event::Written { id, result } => self.written(id, result, out),
            Event::Notification {
                characteristic,
                value,
            } => self.notification(characteristic, value, out),
            Event::Elapsed(span) => self.elapsed(span, out),
        }
    }

    // --- connect sequence -----------------------------------------------------------------

    fn begin_step(&mut self, index: usize, out: &mut Vec<Output>) {
        match SETUP_STEPS.get(index) {
            Some(step) => {
                self.phase = Phase::Setup {
                    index,
                    remaining: self.config.setup_timeout,
                };
                out.push(Output::Do(match *step {
                    SetupStep::Subscribe(c) => Action::Subscribe(c),
                    SetupStep::Read(c) => Action::Read(c),
                }));
            }
            None if self.capabilities.control_point && self.capabilities.status => {
                self.phase = Phase::AwaitingControl;
                self.enqueue(Request::RequestControl, false, out);
                self.send_next(out);
            }
            None => {
                // Data only and its relatives: a defined state without control, reached
                // without writing anything to the control point.
                self.control = ControlState::Denied(
                    self.setup_reason.unwrap_or(NoControl::ControlPointAbsent),
                );
                self.finish_setup(out);
            }
        }
    }

    fn finish_setup(&mut self, out: &mut Vec<Output>) {
        self.phase = Phase::Ready;
        out.push(Output::Ready {
            capabilities: self.capabilities,
            control: self.control,
        });
    }

    fn step_result(
        &mut self,
        step: SetupStep,
        result: Result<Option<&[u8]>, GattFailure>,
        out: &mut Vec<Output>,
    ) {
        let Phase::Setup { index, .. } = self.phase else {
            return;
        };
        // A result for anything but the awaited step is stale (for example after a timeout).
        if SETUP_STEPS.get(index) != Some(&step) {
            return;
        }
        if result == Err(GattFailure::Disconnected) {
            self.link_down(out);
            return;
        }
        match step {
            SetupStep::Subscribe(Characteristic::ControlPoint) => match result {
                Ok(_) => self.capabilities.control_point = true,
                Err(GattFailure::NotFound) => self.note_reason(NoControl::ControlPointAbsent),
                Err(failure) => self.note_reason(NoControl::IndicationsUnavailable(failure)),
            },
            SetupStep::Subscribe(Characteristic::TreadmillData) => {
                if let Err(failure) = result {
                    let failure = SetupFailure::TreadmillDataUnavailable(failure);
                    self.phase = Phase::Failed(failure);
                    out.push(Output::SetupFailed(failure));
                    return;
                }
            }
            SetupStep::Subscribe(Characteristic::Status) => match result {
                Ok(_) => self.capabilities.status = true,
                Err(failure) => self.note_reason(NoControl::StatusUnavailable(failure)),
            },
            SetupStep::Read(Characteristic::Feature) => {
                if let Ok(Some(bytes)) = result {
                    match FitnessMachineFeature::decode(bytes) {
                        Ok(feature) => self.capabilities.feature = Some(feature),
                        Err(error) => out.push(Output::Undecodable {
                            characteristic: Characteristic::Feature,
                            error,
                        }),
                    }
                }
            }
            SetupStep::Read(Characteristic::SpeedRange) => {
                if let Ok(Some(bytes)) = result {
                    self.capabilities.speed_range = speed_report(bytes);
                }
            }
            SetupStep::Read(Characteristic::InclinationRange) => {
                if let Ok(Some(bytes)) = result {
                    self.capabilities.inclination_range = inclination_report(bytes);
                }
            }
            // Not part of SETUP_STEPS.
            SetupStep::Subscribe(_) | SetupStep::Read(_) => {}
        }
        self.begin_step(index.saturating_add(1), out);
    }

    fn note_reason(&mut self, reason: NoControl) {
        if self.setup_reason.is_none() {
            self.setup_reason = Some(reason);
        }
    }

    // --- link -----------------------------------------------------------------------------

    fn link_down(&mut self, out: &mut Vec<Output>) {
        if self.phase == Phase::Idle {
            return;
        }
        if let Some(flight) = self.in_flight.take() {
            out.push(finished(flight.command, CommandOutcome::LinkLost));
        }
        self.drop_queued(|_| true, CommandOutcome::LinkLost, out);
        self.phase = Phase::Idle;
        // Control permission ends with the connection (FTMS §4.16.2.1).
        self.control = ControlState::Denied(NoControl::NotConnected);
        self.capabilities = Capabilities::NONE;
        self.setup_reason = None;
        self.asks_left = self.config.control_retries;
        self.ask_in = None;
        self.control_unanswered = false;
        out.push(Output::LinkDown);
    }

    // --- commands -------------------------------------------------------------------------

    /// Ends the command in flight so that a Stop can be written now. A Stop already in flight
    /// is left alone: another one changes nothing. Returns whether a Pause was ended.
    fn make_way_for_stop(&mut self, out: &mut Vec<Output>) -> bool {
        let Some(flight) = self
            .in_flight
            .take_if(|flight| flight.command.request != STOP)
        else {
            return false;
        };
        out.push(finished(flight.command, CommandOutcome::Overtaken));
        if flight.command.request == Request::RequestControl {
            self.control_unanswered = true;
            if !self.control.is_usable() {
                self.ask_in = Some(self.config.control_retry_interval);
            }
        }
        flight.command.request == PAUSE
    }

    /// Plans to ask for control again after `wait`, if there are tries left.
    fn ask_again(&mut self, wait: Duration) {
        if self.asks_left > 0 {
            self.asks_left -= 1;
            self.ask_in = Some(wait);
        } else {
            self.ask_in = None;
        }
    }

    /// Writes the planned Request Control once its wait is over.
    fn ask_if_due(&mut self, out: &mut Vec<Output>) {
        if self.phase == Phase::Ready
            && !self.control.is_usable()
            && self.ask_in.is_some_and(|wait| wait.is_zero())
        {
            self.ask_in = None;
            self.enqueue(Request::RequestControl, false, out);
        }
    }

    /// What the answer to a Request Control, or its absence, makes of the permission.
    fn control_after(&mut self, outcome: CommandOutcome) -> ControlState {
        match outcome {
            CommandOutcome::Success => {
                self.ask_in = None;
                ControlState::Granted
            }
            // No answer is not a no.
            CommandOutcome::Timeout if self.control == ControlState::Granted => self.control,
            CommandOutcome::Timeout => {
                self.ask_in = None;
                ControlState::Assumed
            }
            _ => {
                self.ask_again(self.config.control_retry_interval);
                ControlState::Denied(NoControl::Refused(outcome))
            }
        }
    }

    fn enqueue(
        &mut self,
        request: Request,
        despite_refusal: bool,
        out: &mut Vec<Output>,
    ) -> CommandId {
        let id = CommandId(self.next_id);
        // 2^64 commands cannot be reached; saturating keeps the arithmetic total.
        self.next_id = self.next_id.saturating_add(1);
        let command = Command {
            id,
            request,
            despite_refusal,
        };
        let op_code = request.op_code();

        if op_code == OpCode::StopOrPause {
            // The belt must not be sped up or restarted by something queued before the stop.
            self.drop_queued(
                |queued| {
                    matches!(
                        queued.request.op_code(),
                        OpCode::SetTargetSpeed | OpCode::StartOrResume
                    )
                },
                CommandOutcome::Cancelled,
                out,
            );
        }

        match self
            .queue
            .iter_mut()
            .find(|queued| queued.request.op_code() == op_code)
        {
            Some(queued) => {
                let keep_stop = matches!(
                    (queued.request, request),
                    (STOP, Request::StopOrPause(StopKind::Pause))
                );
                if keep_stop {
                    out.push(finished(command, CommandOutcome::Superseded));
                } else {
                    let old = std::mem::replace(queued, command);
                    out.push(finished(old, CommandOutcome::Superseded));
                }
            }
            None => self.queue.push(command),
        }
        id
    }

    fn drop_queued(
        &mut self,
        mut matches: impl FnMut(&Command) -> bool,
        outcome: CommandOutcome,
        out: &mut Vec<Output>,
    ) {
        self.queue.retain(|command| {
            if matches(command) {
                out.push(finished(*command, outcome));
                false
            } else {
                true
            }
        });
    }

    /// Writes the next queued command if none is in flight. The only place a write is handed
    /// out, so "one command in flight" holds by construction.
    fn send_next(&mut self, out: &mut Vec<Output>) {
        if self.in_flight.is_some() {
            return;
        }
        let index = self
            .queue
            .iter()
            .position(|queued| queued.request.op_code() == OpCode::StopOrPause)
            .unwrap_or(0);
        if index >= self.queue.len() {
            return;
        }
        let command = self.queue.remove(index);
        self.in_flight = Some(InFlight {
            command,
            remaining: match command.request.op_code() {
                OpCode::RequestControl => self.config.control_timeout,
                OpCode::SetTargetSpeed | OpCode::SetTargetInclination => self.config.target_timeout,
                _ => self.config.command_timeout,
            },
            resend_in: None,
            after_pause: false,
        });
        out.push(Output::Do(Action::Write {
            id: command.id,
            value: command.request.encode(),
        }));
    }

    fn written(&mut self, id: CommandId, result: Result<(), GattFailure>, out: &mut Vec<Output>) {
        // The id ties the result to its write: a late result for an earlier command must not
        // end the one now in flight.
        if self.in_flight.map(|flight| flight.command.id) != Some(id) {
            return;
        }
        let outcome = match result {
            // Only the bytes arrived. The command result comes as an indication.
            Ok(()) => return,
            Err(GattFailure::Disconnected) => {
                self.link_down(out);
                return;
            }
            Err(GattFailure::Att(error_code::PROCEDURE_ALREADY_IN_PROGRESS))
                if let Some(flight) = self.in_flight.as_mut()
                    && flight.command.request == STOP =>
            {
                flight.resend_in = Some(STOP_RESEND);
                return;
            }
            Err(GattFailure::Att(code)) => CommandOutcome::AttError(code),
            Err(GattFailure::Timeout) => CommandOutcome::Timeout,
            Err(GattFailure::NotFound | GattFailure::Other) => CommandOutcome::WriteFailed,
        };
        self.finish_in_flight(outcome, out);
    }

    fn finish_in_flight(&mut self, outcome: CommandOutcome, out: &mut Vec<Output>) {
        let Some(flight) = self.in_flight.take() else {
            return;
        };
        let command = flight.command;
        out.push(finished(command, outcome));

        match (command.request, outcome) {
            (Request::RequestControl, _) => {
                self.control_unanswered = outcome == CommandOutcome::Timeout;
                let control = self.control_after(outcome);
                if self.phase == Phase::AwaitingControl {
                    self.control = control;
                    self.finish_setup(out);
                } else {
                    self.set_control(control, out);
                }
            }
            (Request::Reset, CommandOutcome::Success) => {
                self.set_control(ControlState::Denied(NoControl::ClientReset), out);
            }
            (_, CommandOutcome::ControlNotPermitted) => {
                // A reason that is there already is the more useful one.
                if self.control.is_usable() {
                    self.ask_again(Duration::ZERO);
                    self.set_control(ControlState::Denied(NoControl::NotPermitted), out);
                }
            }
            (_, CommandOutcome::Success) => self.asks_left = self.config.control_retries,
            _ => {}
        }
        self.ask_if_due(out);
        self.send_next(out);
    }

    /// Changes control permission after setup. Losing it empties the queue: nothing queued
    /// under the old permission may be written later, except a Stop. What was queued despite a
    /// refusal had no permission to lose and stays for as long as it is still that.
    fn set_control(&mut self, control: ControlState, out: &mut Vec<Output>) {
        if let ControlState::Denied(reason) = control {
            let refused = matches!(reason, NoControl::Refused(_));
            self.drop_queued(
                |command| {
                    !matches!(command.request, Request::RequestControl | STOP)
                        && !(command.despite_refusal && refused)
                },
                CommandOutcome::ControlLost,
                out,
            );
        }
        if self.control != control {
            self.control = control;
            out.push(Output::ControlChanged(control));
        }
    }

    // --- received values ------------------------------------------------------------------

    fn notification(
        &mut self,
        characteristic: Characteristic,
        value: &[u8],
        out: &mut Vec<Output>,
    ) {
        if matches!(self.phase, Phase::Idle | Phase::Failed(_)) {
            return;
        }
        match characteristic {
            Characteristic::ControlPoint => self.response(value, out),
            Characteristic::TreadmillData => out.push(match TreadmillData::decode(value) {
                Ok(data) => Output::Data(data),
                Err(error) => Output::Undecodable {
                    characteristic,
                    error,
                },
            }),
            Characteristic::Status => match Status::decode(value) {
                Ok(status) => {
                    out.push(Output::Status(status));
                    let lost = match status {
                        Status::ControlPermissionLost => Some(NoControl::PermissionLost),
                        Status::Reset => Some(NoControl::MachineReset),
                        _ => None,
                    };
                    // Before the first grant there is nothing to lose, and an existing reason
                    // for having no control stays the more useful one.
                    if let Some(reason) = lost
                        && self.phase == Phase::Ready
                        && self.control.is_usable()
                    {
                        // Taken away at the machine: not asked back by itself.
                        self.ask_in = None;
                        self.control_unanswered = false;
                        self.set_control(ControlState::Denied(reason), out);
                    }
                }
                Err(error) => out.push(Output::Undecodable {
                    characteristic,
                    error,
                }),
            },
            // Read-only characteristics do not notify.
            Characteristic::Feature
            | Characteristic::SpeedRange
            | Characteristic::InclinationRange => {}
        }
    }

    fn response(&mut self, value: &[u8], out: &mut Vec<Output>) {
        let (request_op_code, outcome) = match Response::decode(value) {
            Ok(response) => (
                response.request_op_code,
                CommandOutcome::from_result(response.result),
            ),
            // A reserved result code still answers the procedure (FTMS §4.16.2.22): the layout
            // is response op code, request op code, result code.
            Err(DecodeError::UnknownResultCode(code)) => match value.get(1) {
                Some(&op) => (op, CommandOutcome::UnknownResult(code)),
                None => return,
            },
            Err(error) => {
                out.push(Output::Undecodable {
                    characteristic: Characteristic::ControlPoint,
                    error,
                });
                return;
            }
        };
        let expected = self
            .in_flight
            .map(|flight| u8::from(flight.command.request.op_code()));
        if expected == Some(request_op_code) {
            if let Some(flight) = self.in_flight.as_mut()
                && std::mem::take(&mut flight.after_pause)
            {
                // Most likely the answer to the Pause. If it was the one to the Stop, no other
                // follows and the Stop is written once more, which changes nothing.
                out.push(Output::UnexpectedResponse { request_op_code });
                if flight.resend_in.is_some() {
                    self.resend_stop(Duration::MAX, out);
                } else {
                    flight.resend_in = Some(STOP_AGAIN);
                }
                return;
            }
            self.finish_in_flight(outcome, out);
            return;
        }
        out.push(Output::UnexpectedResponse { request_op_code });
        if request_op_code == u8::from(OpCode::RequestControl) && self.control_unanswered {
            // The late answer to a Request Control that was given up on.
            self.control_unanswered = false;
            if self.phase == Phase::Ready && self.control != ControlState::Granted {
                let control = self.control_after(outcome);
                self.set_control(control, out);
            }
        }
        // The machine is done with the command the Stop overtook.
        self.resend_stop(Duration::MAX, out);
    }

    // --- time -----------------------------------------------------------------------------

    /// Writes a Stop again that the machine was too busy to take, once `span` has used up its
    /// wait.
    fn resend_stop(&mut self, span: Duration, out: &mut Vec<Output>) {
        if let Some(flight) = self.in_flight.as_mut()
            && let Some(wait) = flight.resend_in
        {
            let wait = wait.saturating_sub(span);
            if wait.is_zero() {
                flight.resend_in = None;
                out.push(Output::Do(Action::Write {
                    id: flight.command.id,
                    value: flight.command.request.encode(),
                }));
            } else {
                flight.resend_in = Some(wait);
            }
        }
    }

    fn elapsed(&mut self, span: Duration, out: &mut Vec<Output>) {
        if let Phase::Setup { index, remaining } = self.phase {
            let remaining = remaining.saturating_sub(span);
            if remaining.is_zero() {
                if let Some(step) = SETUP_STEPS.get(index).copied() {
                    self.step_result(step, Err(GattFailure::Timeout), out);
                }
            } else {
                self.phase = Phase::Setup { index, remaining };
            }
            return;
        }
        // At most one command times out per call: the next one starts its own full timeout,
        // so even `Duration::MAX` cannot drain the queue in a loop.
        let timed_out = match self.in_flight.as_mut() {
            Some(flight) => {
                flight.remaining = flight.remaining.saturating_sub(span);
                flight.remaining.is_zero()
            }
            None => false,
        };
        if timed_out {
            self.finish_in_flight(CommandOutcome::Timeout, out);
            return;
        }
        self.resend_stop(span, out);
        if let Some(wait) = self.ask_in.as_mut() {
            *wait = wait.saturating_sub(span);
        }
        self.ask_if_due(out);
        self.send_next(out);
    }
}

const fn finished(command: Command, outcome: CommandOutcome) -> Output {
    Output::Finished {
        id: command.id,
        request: command.request,
        outcome,
    }
}

fn speed_report(bytes: &[u8]) -> RangeReport<SpeedRange> {
    match SpeedRange::decode(bytes) {
        Ok(range) => RangeReport::Valid(range),
        Err(DecodeError::InvalidRange) => match <[u8; SpeedRange::LEN]>::try_from(bytes) {
            Ok([a, b, c, d, e, f]) => RangeReport::Invalid {
                minimum: i32::from(u16::from_le_bytes([a, b])),
                maximum: i32::from(u16::from_le_bytes([c, d])),
                increment: u16::from_le_bytes([e, f]),
            },
            Err(_) => RangeReport::Malformed,
        },
        Err(_) => RangeReport::Malformed,
    }
}

fn inclination_report(bytes: &[u8]) -> RangeReport<InclinationRange> {
    match InclinationRange::decode(bytes) {
        Ok(range) => RangeReport::Valid(range),
        Err(DecodeError::InvalidRange) => match <[u8; InclinationRange::LEN]>::try_from(bytes) {
            Ok([a, b, c, d, e, f]) => RangeReport::Invalid {
                minimum: i32::from(i16::from_le_bytes([a, b])),
                maximum: i32::from(i16::from_le_bytes([c, d])),
                increment: u16::from_le_bytes([e, f]),
            },
            Err(_) => RangeReport::Malformed,
        },
        Err(_) => RangeReport::Malformed,
    }
}
