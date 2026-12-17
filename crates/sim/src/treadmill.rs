//! The simulated treadmill: an FTMS server with a belt model on a virtual clock.

use std::collections::VecDeque;
use std::future;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Poll, Waker};
use std::time::Duration;

use fennecpace_ftms::codec::DecodeError;
use fennecpace_ftms::codec::Uint24;
use fennecpace_ftms::codec::control_point::{OpCode, Request, Response, ResultCode, StopKind};
use fennecpace_ftms::codec::feature::{
    FitnessMachineFeature, MachineFeatures, TargetSettingFeatures,
};
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::codec::treadmill_data::{Inclination, SINT16_NOT_AVAILABLE, TreadmillData};
use fennecpace_ftms::transport::{Notification, Transport, TransportError, error_code};
use fennecpace_ftms::uuid;

use crate::config::{ControlAccess, Silence, SimConfig, Support};
use crate::heart_rate::{heart_rate_goal_milli, settle_milli};
use crate::physics::{self, METRE_AREA2, SCALE};

/// Most notifications one link holds before the oldest is dropped, and most Treadmill Data
/// notifications one [`SimulatedTreadmill::advance`] call produces.
///
/// A real server does not store notifications it could not send (FTMS §4.18), so a client that
/// stops reading loses data rather than growing memory. The pending control point response is
/// never the one dropped.
pub const QUEUE_CAPACITY: usize = 64;

const FEATURE: u128 = uuid::expand(uuid::FITNESS_MACHINE_FEATURE);
const TREADMILL_DATA: u128 = uuid::expand(uuid::TREADMILL_DATA);
const SPEED_RANGE: u128 = uuid::expand(uuid::SUPPORTED_SPEED_RANGE);
const INCLINATION_RANGE: u128 = uuid::expand(uuid::SUPPORTED_INCLINATION_RANGE);
const CONTROL_POINT: u128 = uuid::expand(uuid::FITNESS_MACHINE_CONTROL_POINT);
const STATUS: u128 = uuid::expand(uuid::FITNESS_MACHINE_STATUS);

/// What the belt is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BeltState {
    /// No training session. The belt slows to a stop and the elapsed time does not count.
    Stopped,
    /// Training session running. The belt moves towards the target speed.
    Running,
    /// Training session paused. The belt slows to a stop and keeps the target for resuming.
    Paused,
}

/// A snapshot of the simulated machine, for tests and the host UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SimState {
    /// Virtual time since the simulator was created.
    pub now: Duration,
    /// Belt state.
    pub belt: BeltState,
    /// Current belt speed in 0.01 km/h.
    pub speed: u16,
    /// Target speed in 0.01 km/h. The belt only moves towards it while running.
    pub target_speed: u16,
    /// Current incline in 0.1 %.
    pub incline: i16,
    /// Target incline in 0.1 %.
    pub target_incline: i16,
    /// Distance as reported in Treadmill Data, in metres. Stays at [`Uint24::MAX`] once reached.
    pub total_distance: Uint24,
    /// Elapsed time as reported in Treadmill Data, in seconds. Stays at `u16::MAX` once reached.
    pub elapsed_time: u16,
    /// Whether the safety key is in.
    pub safety_key_in: bool,
    /// Whether a client is connected.
    pub connected: bool,
    /// Whether the connected client holds control permission.
    pub control_granted: bool,
    /// Notifications dropped because a link queue was full or an `advance` call spanned more
    /// than [`QUEUE_CAPACITY`] seconds. Saturates at `u64::MAX`.
    pub dropped_notifications: u64,
}

#[derive(Debug)]
struct Link {
    id: u64,
    data_on: bool,
    status_on: bool,
    control_point_on: bool,
    control: bool,
    /// Request Control procedures still to be refused ([`Quirks::refuse_control`]).
    ///
    /// [`Quirks::refuse_control`]: crate::Quirks::refuse_control
    refusals_left: u8,
    /// The client has sent Start or Resume on this link.
    start_sent: bool,
    /// When the last speed or incline target came in.
    last_target: Option<Duration>,
    response_pending: bool,
    queue: VecDeque<Notification>,
}

/// Heart rate of the simulated runner at rest, bpm. Made up.
pub const HR_REST: u8 = 70;
/// How long the simulated heart rate takes to settle on a new belt speed (time constant).
/// Made up.
pub const HR_LAG: Duration = Duration::from_secs(25);

#[derive(Debug)]
struct Machine {
    config: SimConfig,
    now: Duration,
    belt: BeltState,
    /// Belt speed in fine units (see [`physics`]).
    speed: i128,
    target_speed: u16,
    /// Incline in fine units.
    incline: i128,
    target_incline: i16,
    /// Until when the belt stands after a start.
    countdown_until: Duration,
    /// Twice the integral of the belt speed, see [`METRE_AREA2`].
    distance_area2: i128,
    elapsed_nanos: i128,
    /// Simulated heart rate in thousandths of a bpm; `None` without the heart-rate sensor.
    heart_rate_milli: Option<i128>,
    safety_key_in: bool,
    link: Option<Link>,
    next_link_id: u64,
    dropped: u64,
    waker: Option<Waker>,
}

/// A simulated FTMS treadmill on a virtual clock.
///
/// This handle is the machine and its console. The client side, the GATT link, is a [`SimLink`]
/// from [`SimulatedTreadmill::connect`]; it implements [`Transport`]. Both share the machine, so
/// the host can drive time and the console while the app holds the link.
///
/// Time moves only in [`SimulatedTreadmill::advance`]. There is no wall clock, no thread and no
/// randomness: the same calls give the same bytes.
///
/// FTMS behaviour modelled (FTMS v1.0 sections):
/// - Reads of Fitness Machine Feature, Supported Speed Range and Supported Inclination Range
///   (§4.3, §4.11, §4.12).
/// - Treadmill Data notified once per virtual second while subscribed (§4.4.1), with
///   Instantaneous Speed, Total Distance, Inclination (Ramp Angle "not available"), Elapsed
///   Time, and Heart Rate once [`SimulatedTreadmill::fit_heart_rate_sensor`] was called.
/// - Control point (§4.16): ATT errors when indications are off or a procedure is unanswered
///   (§4.16.3), control permission (§4.16.2.1), and the result codes of Table 4.24.
/// - Fitness Machine Status for console actions (§4.17). Changes made through the control point
///   are not echoed to the client that made them (§4.17.1).
/// - Elapsed Time counts only while running and is zeroed only by Reset (§4.16.2.2, §4.16.2.8,
///   §4.16.2.9). Total Distance is zeroed by Reset.
///
/// Simulator choices where FTMS is silent:
/// - Total Distance and Elapsed Time stop at their maximum (`0xFF_FFFF` m, `0xFFFF` s).
/// - Off-increment targets inside the range are accepted and rounded down to the increment grid
///   that starts at the range minimum.
/// - Start from stopped runs at the last target, or at the range minimum if there is none. Stop
///   clears the target; Pause keeps it.
/// - Pulling the safety key stops the belt at once and refuses Start and Set Target Speed with
///   "Operation Failed" until the key is back.
/// - An empty control point write is rejected with ATT error "Write Request Rejected".
///
/// [`Quirks`](crate::Quirks) adds departures from the above, all off unless asked for.
#[derive(Debug)]
pub struct SimulatedTreadmill {
    machine: Arc<Mutex<Machine>>,
}

/// The client end of a GATT link to a [`SimulatedTreadmill`]. Implements [`Transport`].
///
/// Every future it returns completes on its first poll, except
/// [`Transport::next_notification`] with nothing queued: that one waits until the host calls
/// [`SimulatedTreadmill::advance`] or a console method that queues something, or drops the link.
///
/// Once the link is dropped (by either side, or by a newer [`SimulatedTreadmill::connect`]),
/// every call returns [`TransportError::Disconnected`]. A reconnect is a new `SimLink`.
#[derive(Debug)]
pub struct SimLink {
    machine: Arc<Mutex<Machine>>,
    id: u64,
}

fn lock(machine: &Mutex<Machine>) -> MutexGuard<'_, Machine> {
    // A panic while holding the lock leaves the machine in a valid state; carry on with it.
    machine.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SimulatedTreadmill {
    /// A stopped machine at virtual time zero with no client connected.
    #[must_use]
    pub fn new(config: SimConfig) -> Self {
        Self {
            machine: Arc::new(Mutex::new(Machine {
                config,
                now: Duration::ZERO,
                belt: BeltState::Stopped,
                speed: 0,
                target_speed: 0,
                incline: 0,
                target_incline: 0,
                countdown_until: Duration::ZERO,
                distance_area2: 0,
                elapsed_nanos: 0,
                heart_rate_milli: None,
                safety_key_in: true,
                link: None,
                next_link_id: 0,
                dropped: 0,
                waker: None,
            })),
        }
    }

    /// Opens a new link. A link that is still open is dropped first: the machine accepts one
    /// connection. The new link starts with nothing subscribed and no control.
    #[must_use]
    pub fn connect(&self) -> SimLink {
        let mut m = lock(&self.machine);
        m.end_link();
        let id = m.next_link_id;
        // Wrapping is harmless: an id is only compared with the one current link.
        m.next_link_id = id.wrapping_add(1);
        let refusals_left = m.config.quirks.refuse_control;
        m.link = Some(Link {
            id,
            data_on: false,
            status_on: false,
            control_point_on: false,
            control: false,
            refusals_left,
            start_sent: false,
            last_target: None,
            response_pending: false,
            queue: VecDeque::new(),
        });
        SimLink {
            machine: Arc::clone(&self.machine),
            id,
        }
    }

    /// Moves virtual time forward, moving the belt and incline and notifying Treadmill Data at
    /// every whole virtual second passed.
    ///
    /// Any span is fine, up to `Duration::MAX`: the clock saturates there. Only the Treadmill
    /// Data of the last [`QUEUE_CAPACITY`] seconds of a span is produced; earlier seconds are
    /// counted in [`SimState::dropped_notifications`], so the cost is bounded whatever the span.
    pub fn advance(&self, span: Duration) {
        lock(&self.machine).advance(span);
    }

    /// The user presses Start on the console. Notifies "Started or Resumed by the User". Ignored
    /// while running or without the safety key.
    pub fn console_start(&self) {
        let mut m = lock(&self.machine);
        if m.safety_key_in && m.belt != BeltState::Running {
            m.start();
            m.notify_status(Status::StartedOrResumedByUser);
        }
    }

    /// The user presses Stop on the console. Notifies "Stopped or Paused by the User" with Stop.
    /// Ignored while stopped.
    pub fn console_stop(&self) {
        let mut m = lock(&self.machine);
        if m.belt != BeltState::Stopped {
            m.stop();
            m.notify_status(Status::StoppedOrPausedByUser(StopKind::Stop));
        }
    }

    /// The user presses Pause on the console. Notifies "Stopped or Paused by the User" with
    /// Pause. Ignored unless running.
    pub fn console_pause(&self) {
        let mut m = lock(&self.machine);
        if m.belt == BeltState::Running {
            m.belt = BeltState::Paused;
            m.notify_status(Status::StoppedOrPausedByUser(StopKind::Pause));
        }
    }

    /// The user sets a speed on the console, in 0.01 km/h. The value is clamped into the speed
    /// range and rounded down to its increment, then notified as "Target Speed Changed". The
    /// client keeps control: the machine wins without taking control away.
    pub fn console_set_speed(&self, speed: u16) {
        let mut m = lock(&self.machine);
        let range = m.config.speed_range;
        let speed = snap(
            i32::from(speed.clamp(range.minimum(), range.maximum())),
            i32::from(range.minimum()),
            i32::from(range.increment()),
        );
        let speed = u16::try_from(speed).unwrap_or(range.minimum());
        m.target_speed = speed;
        m.notify_status(Status::TargetSpeedChanged(speed));
    }

    /// The user sets an incline on the console, in 0.1 %. Clamped and rounded as for speed, then
    /// notified as "Target Incline Changed".
    pub fn console_set_incline(&self, incline: i16) {
        let mut m = lock(&self.machine);
        let range = m.config.inclination_range;
        let incline = snap(
            i32::from(incline.clamp(range.minimum(), range.maximum())),
            i32::from(range.minimum()),
            i32::from(range.increment()),
        );
        let incline = i16::try_from(incline).unwrap_or(range.minimum());
        m.target_incline = incline;
        m.notify_status(Status::TargetInclineChanged(incline));
    }

    /// The user pulls the safety key. The belt stops at once and the session ends; notifies
    /// "Stopped by Safety Key". Ignored if the key is already out.
    pub fn pull_safety_key(&self) {
        let mut m = lock(&self.machine);
        if m.safety_key_in {
            m.safety_key_in = false;
            m.stop();
            m.speed = 0;
            m.notify_status(Status::StoppedBySafetyKey);
        }
    }

    /// The user puts the safety key back. The belt stays stopped.
    pub fn insert_safety_key(&self) {
        lock(&self.machine).safety_key_in = true;
    }

    /// The user takes control on the console. If the client held control it loses it and is
    /// notified "Control Permission Lost" (FTMS §4.17.1).
    pub fn console_take_control(&self) {
        let mut m = lock(&self.machine);
        if let Some(link) = m.link.as_mut().filter(|link| link.control) {
            link.control = false;
            m.notify_status(Status::ControlPermissionLost);
        }
    }

    /// The machine forgets that the client holds control, without telling it: the next command
    /// is answered with "Control Not Permitted".
    pub fn forget_control(&self) {
        if let Some(link) = lock(&self.machine).link.as_mut() {
            link.control = false;
        }
    }

    /// Drops the link from the machine side, as when the phone walks out of range. The link's
    /// queued notifications are discarded (FTMS §4.18), control permission ends, and a client
    /// waiting in `next_notification` gets [`TransportError::Disconnected`].
    pub fn drop_link(&self) {
        lock(&self.machine).end_link();
    }

    /// Fits a heart-rate sensor: from now on Treadmill Data carries Heart Rate (and Fitness
    /// Machine Feature says so). The made-up runner rests at [`HR_REST`] bpm and settles towards
    /// a rate that rises with belt speed and incline, with a lag of [`HR_LAG`]; no randomness.
    pub fn fit_heart_rate_sensor(&self) {
        let mut m = lock(&self.machine);
        if m.heart_rate_milli.is_none() {
            m.heart_rate_milli = Some(i128::from(HR_REST) * 1000);
        }
    }

    /// A snapshot of the machine.
    #[must_use]
    pub fn state(&self) -> SimState {
        lock(&self.machine).state()
    }
}

impl Default for SimulatedTreadmill {
    /// A machine with [`SimConfig::default`].
    fn default() -> Self {
        Self::new(SimConfig::default())
    }
}

/// Rounds `value` down to the grid `minimum + k * increment`. `value >= minimum` and
/// `increment > 0` are guaranteed by the callers.
fn snap(value: i32, minimum: i32, increment: i32) -> i32 {
    let steps = (value.saturating_sub(minimum)) / increment.max(1);
    minimum.saturating_add(steps.saturating_mul(increment))
}

/// `speed` (0.01 km/h) rounded to the nearest tenth of a mile per hour, which is 0.1609344 km/h.
fn nearest_tenth_mph(speed: u16) -> u16 {
    const TENTH: u64 = 1_609_344;
    const CENTI_KMH: u64 = 100_000;
    let tenths = (u64::from(speed) * CENTI_KMH + TENTH / 2) / TENTH;
    u16::try_from((tenths * TENTH + CENTI_KMH / 2) / CENTI_KMH).unwrap_or(u16::MAX)
}

impl Machine {
    fn state(&self) -> SimState {
        let link = self.link.as_ref();
        SimState {
            now: self.now,
            belt: self.belt,
            speed: self.reported_speed(),
            target_speed: self.target_speed,
            incline: self.reported_incline(),
            target_incline: self.target_incline,
            total_distance: self.reported_distance(),
            elapsed_time: self.reported_elapsed(),
            safety_key_in: self.safety_key_in,
            connected: link.is_some(),
            control_granted: link.is_some_and(|l| l.control),
            dropped_notifications: self.dropped,
        }
    }

    fn reported_speed(&self) -> u16 {
        u16::try_from(physics::coarse(self.speed)).unwrap_or(u16::MAX)
    }

    fn reported_incline(&self) -> i16 {
        let incline = physics::coarse(self.incline);
        i16::try_from(incline).unwrap_or(if incline < 0 { i16::MIN } else { i16::MAX })
    }

    fn reported_distance(&self) -> Uint24 {
        let metres = self.distance_area2 / METRE_AREA2;
        Uint24::saturating_from(u32::try_from(metres).unwrap_or(u32::MAX))
    }

    fn reported_elapsed(&self) -> u16 {
        u16::try_from(self.elapsed_nanos / SCALE).unwrap_or(u16::MAX)
    }

    /// The heart rate to report, whole bpm, rounded.
    fn reported_heart_rate(&self) -> Option<u8> {
        self.heart_rate_milli
            .map(|milli| u8::try_from((milli + 500) / 1000).unwrap_or(u8::MAX))
    }

    /// Moves the simulated heart rate `dt` nanoseconds towards the rate the belt asks for.
    fn settle_heart_rate(&mut self, dt: i128) {
        let Some(milli) = self.heart_rate_milli else {
            return;
        };
        let goal = heart_rate_goal_milli(self.reported_speed(), self.reported_incline());
        self.heart_rate_milli = Some(settle_milli(milli, goal, dt));
    }

    fn treadmill_data(&self) -> TreadmillData {
        let speed = match self.reported_speed() {
            0 => 0,
            speed => speed.saturating_add(self.config.quirks.reads_high),
        };
        TreadmillData {
            heart_rate: self.reported_heart_rate(),
            instantaneous_speed: Some(speed),
            total_distance: Some(self.reported_distance()),
            inclination: Some(Inclination {
                inclination: self.reported_incline(),
                ramp_angle: SINT16_NOT_AVAILABLE,
            }),
            elapsed_time: Some(self.reported_elapsed()),
            ..TreadmillData::default()
        }
    }

    fn feature(&self) -> FitnessMachineFeature {
        let mut target_setting = TargetSettingFeatures::default();
        if self.config.control_point && self.config.speed_target == Support::Accepted {
            target_setting = target_setting.union(TargetSettingFeatures::SPEED);
        }
        if self.config.control_point && self.config.inclination_target == Support::Accepted {
            target_setting = target_setting.union(TargetSettingFeatures::INCLINATION);
        }
        let mut machine = MachineFeatures::TOTAL_DISTANCE
            .union(MachineFeatures::INCLINATION)
            .union(MachineFeatures::ELAPSED_TIME);
        if self.heart_rate_milli.is_some() {
            machine = machine.union(MachineFeatures::HEART_RATE_MEASUREMENT);
        }
        FitnessMachineFeature {
            machine,
            target_setting,
        }
    }

    // --- belt -------------------------------------------------------------------------------

    fn start(&mut self) {
        if self.belt == BeltState::Stopped && self.target_speed == 0 {
            self.target_speed = self.config.speed_range.minimum();
        }
        if self.belt != BeltState::Running {
            self.countdown_until = self.now.saturating_add(self.config.quirks.start_countdown);
        }
        self.belt = BeltState::Running;
    }

    fn stop(&mut self) {
        self.belt = BeltState::Stopped;
        self.target_speed = 0;
    }

    fn advance(&mut self, span: Duration) {
        let end = self.now.saturating_add(span);
        if let Some(first) = self.now.as_secs().checked_add(1) {
            let last = end.as_secs();
            if last >= first {
                let ticks = last - first + 1;
                let limit = u64::try_from(QUEUE_CAPACITY).unwrap_or(u64::MAX);
                let mut tick = first;
                if ticks > limit {
                    tick = last - (limit - 1);
                    if self.link.as_ref().is_some_and(|l| l.data_on) {
                        self.dropped = self.dropped.saturating_add(ticks - limit);
                    }
                }
                loop {
                    self.step_to(Duration::from_secs(tick));
                    if self.belt == BeltState::Running || !self.config.quirks.quiet_when_stopped {
                        let data = self.treadmill_data().encode();
                        self.notify(TREADMILL_DATA, data);
                    }
                    if tick == last {
                        break;
                    }
                    tick += 1;
                }
            }
        }
        self.step_to(end);
    }

    fn step_to(&mut self, time: Duration) {
        if self.countdown_until > self.now && self.countdown_until < time {
            self.step_to(self.countdown_until);
        }
        let dt = i128::try_from(time.saturating_sub(self.now).as_nanos()).unwrap_or(i128::MAX);
        let goal = if self.belt == BeltState::Running && self.now >= self.countdown_until {
            physics::fine(i128::from(self.target_speed))
        } else {
            0
        };
        let rate = if goal >= self.speed {
            self.config.acceleration
        } else {
            self.config.deceleration
        };
        let (speed, area2) = physics::ramp(self.speed, goal, rate, dt);
        self.speed = speed;
        self.distance_area2 = self.distance_area2.saturating_add(area2);
        let incline_goal = physics::fine(i128::from(self.target_incline));
        (self.incline, _) = physics::ramp(self.incline, incline_goal, self.config.incline_rate, dt);
        if self.belt == BeltState::Running {
            self.elapsed_nanos = self.elapsed_nanos.saturating_add(dt);
        }
        self.settle_heart_rate(dt);
        self.now = time.max(self.now);
    }

    // --- link -------------------------------------------------------------------------------

    fn end_link(&mut self) {
        if self.link.take().is_some() && self.config.stop_on_link_loss {
            self.stop();
        }
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn link(&mut self, id: u64) -> Result<&mut Link, TransportError> {
        self.link
            .as_mut()
            .filter(|link| link.id == id)
            .ok_or(TransportError::Disconnected)
    }

    /// Queues a notification if the link has it switched on.
    fn notify(&mut self, characteristic: u128, mut value: Vec<u8>) {
        if self.config.quirks.extra_octet {
            value.push(0);
        }
        let Some(link) = self.link.as_mut() else {
            return;
        };
        let on = match characteristic {
            TREADMILL_DATA => link.data_on,
            STATUS => link.status_on,
            CONTROL_POINT => link.control_point_on,
            _ => false,
        };
        if !on {
            return;
        }
        if link.queue.len() >= QUEUE_CAPACITY
            && let Some(oldest) = link
                .queue
                .iter()
                .position(|n| n.characteristic != CONTROL_POINT)
        {
            link.queue.remove(oldest);
            self.dropped = self.dropped.saturating_add(1);
        }
        link.queue.push_back(Notification {
            characteristic,
            value,
        });
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }

    fn notify_status(&mut self, status: Status) {
        self.notify(STATUS, status.encode());
    }

    fn exists(&self, characteristic: u128) -> bool {
        match characteristic {
            FEATURE | TREADMILL_DATA | SPEED_RANGE | INCLINATION_RANGE | STATUS => true,
            CONTROL_POINT => self.config.control_point,
            _ => false,
        }
    }

    fn read(&mut self, id: u64, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        self.link(id)?;
        match characteristic {
            FEATURE => Ok(self.feature().encode().to_vec()),
            SPEED_RANGE => Ok(self.config.speed_range.encode().to_vec()),
            INCLINATION_RANGE => Ok(self.config.inclination_range.encode().to_vec()),
            c if self.exists(c) => Err(TransportError::Backend(
                "characteristic does not support read".into(),
            )),
            c => Err(TransportError::CharacteristicNotFound { characteristic: c }),
        }
    }

    fn subscribe(&mut self, id: u64, characteristic: u128) -> Result<(), TransportError> {
        let exists = self.exists(characteristic);
        let link = self.link(id)?;
        match characteristic {
            TREADMILL_DATA => link.data_on = true,
            STATUS => link.status_on = true,
            CONTROL_POINT if exists => link.control_point_on = true,
            c if exists => {
                return Err(TransportError::Backend(
                    format!("characteristic {c:032x} does not support notify or indicate").into(),
                ));
            }
            c => return Err(TransportError::CharacteristicNotFound { characteristic: c }),
        }
        Ok(())
    }

    fn write(&mut self, id: u64, characteristic: u128, value: &[u8]) -> Result<(), TransportError> {
        let exists = self.exists(characteristic);
        let link = self.link(id)?;
        if characteristic != CONTROL_POINT || !exists {
            return Err(if exists {
                TransportError::Backend("characteristic does not support write".into())
            } else {
                TransportError::CharacteristicNotFound { characteristic }
            });
        }
        // FTMS §4.16.3: these start no procedure and get no indication.
        if !link.control_point_on {
            return Err(TransportError::ErrorResponse {
                code: error_code::CCCD_IMPROPERLY_CONFIGURED,
            });
        }
        if link.response_pending {
            return Err(TransportError::ErrorResponse {
                code: error_code::PROCEDURE_ALREADY_IN_PROGRESS,
            });
        }
        let Some(&op) = value.first() else {
            return Err(TransportError::ErrorResponse {
                code: error_code::WRITE_REQUEST_REJECTED,
            });
        };
        link.response_pending = true;
        let result = self.execute(op, value);
        if result == ResultCode::Success && self.config.quirks.echo_targets {
            self.echo(value);
        }
        if self.is_silent(op) {
            if let Some(link) = self.link.as_mut() {
                link.response_pending = false;
            }
            return Ok(());
        }
        let response = Response {
            request_op_code: op,
            result,
        };
        self.notify(CONTROL_POINT, response.encode().to_vec());
        Ok(())
    }

    /// Tells the client about its own target as if somebody had set it on the console.
    fn echo(&mut self, value: &[u8]) {
        let status = match Request::decode(value) {
            Ok(Request::SetTargetSpeed(_)) => Status::TargetSpeedChanged(self.target_speed),
            Ok(Request::SetTargetInclination(_)) => {
                Status::TargetInclineChanged(self.target_incline)
            }
            _ => return,
        };
        self.notify_status(status);
        self.notify_status(status);
    }

    fn is_silent(&self, op: u8) -> bool {
        let op = OpCode::try_from(op);
        match self.config.quirks.silence {
            Silence::Never => false,
            Silence::RequestControl => op == Ok(OpCode::RequestControl),
            Silence::Targets => matches!(
                op,
                Ok(OpCode::SetTargetSpeed | OpCode::SetTargetInclination)
            ),
            Silence::Always => true,
        }
    }

    /// Runs one control point procedure and returns its result code (FTMS §4.16.2).
    fn execute(&mut self, op: u8, value: &[u8]) -> ResultCode {
        let decoded = Request::decode(value);
        if let Err(DecodeError::UnsupportedOpCode(_)) = decoded {
            return ResultCode::OpCodeNotSupported;
        }
        let support = match OpCode::try_from(op) {
            Ok(OpCode::SetTargetSpeed) => self.config.speed_target,
            Ok(OpCode::SetTargetInclination) => self.config.inclination_target,
            Ok(OpCode::StartOrResume | OpCode::StopOrPause) => self.config.start_stop,
            _ => Support::Accepted,
        };
        if support == Support::Refused(ResultCode::OpCodeNotSupported) {
            return ResultCode::OpCodeNotSupported;
        }
        let control = self.link.as_ref().is_some_and(|l| l.control);
        if op != u8::from(OpCode::RequestControl) && !control {
            match self.config.quirks.control {
                ControlAccess::RefusedButObeys => {}
                ControlAccess::RefusedAndIgnores => return ResultCode::Success,
                ControlAccess::Granted | ControlAccess::WhileRunning => {
                    return ResultCode::ControlNotPermitted;
                }
            }
        }
        if let Support::Refused(code) = support {
            return code;
        }
        let Ok(request) = decoded else {
            return ResultCode::InvalidParameter;
        };
        if matches!(
            request,
            Request::SetTargetSpeed(_) | Request::SetTargetInclination(_)
        ) && self.too_soon()
        {
            return ResultCode::Success;
        }
        match request {
            Request::RequestControl => {
                let Some(link) = self.link.as_mut() else {
                    return ResultCode::OperationFailed;
                };
                if link.refusals_left > 0 {
                    link.refusals_left -= 1;
                    return ResultCode::OperationFailed;
                }
                let granted = match self.config.quirks.control {
                    ControlAccess::Granted => true,
                    ControlAccess::WhileRunning => self.belt == BeltState::Running,
                    ControlAccess::RefusedButObeys | ControlAccess::RefusedAndIgnores => false,
                };
                if !granted {
                    return ResultCode::OperationFailed;
                }
                link.control = true;
                ResultCode::Success
            }
            Request::Reset => {
                self.stop();
                self.target_incline = 0;
                self.distance_area2 = 0;
                self.elapsed_nanos = 0;
                if let Some(link) = self.link.as_mut() {
                    link.control = false;
                }
                ResultCode::Success
            }
            Request::SetTargetSpeed(speed) => {
                let range = self.config.speed_range;
                let quirks = self.config.quirks;
                let start_sent = self.link.as_ref().is_some_and(|l| l.start_sent);
                let on_grid = (speed.saturating_sub(range.minimum()))
                    .is_multiple_of(range.increment().max(1));
                if quirks.speed_needs_start && !start_sent {
                    ResultCode::ControlNotPermitted
                } else if !range.contains(speed) || (quirks.reject_off_grid && !on_grid) {
                    ResultCode::InvalidParameter
                } else if !self.safety_key_in {
                    ResultCode::OperationFailed
                } else {
                    self.target_speed = if quirks.tenth_mph {
                        nearest_tenth_mph(speed).clamp(range.minimum(), range.maximum())
                    } else {
                        let snapped = snap(
                            i32::from(speed),
                            i32::from(range.minimum()),
                            i32::from(range.increment()),
                        );
                        u16::try_from(snapped).unwrap_or(range.minimum())
                    };
                    if quirks.starts_on_speed {
                        self.start();
                    }
                    ResultCode::Success
                }
            }
            Request::SetTargetInclination(incline) => {
                let range = self.config.inclination_range;
                if range.contains(incline) {
                    let snapped = snap(
                        i32::from(incline),
                        i32::from(range.minimum()),
                        i32::from(range.increment()),
                    );
                    self.target_incline = i16::try_from(snapped).unwrap_or(range.minimum());
                    ResultCode::Success
                } else {
                    ResultCode::InvalidParameter
                }
            }
            Request::StartOrResume => {
                if let Some(link) = self.link.as_mut() {
                    link.start_sent = true;
                }
                if !self.safety_key_in
                    || self.belt == BeltState::Running
                    || self.config.quirks.refuse_start
                {
                    ResultCode::OperationFailed
                } else {
                    let standing = self.target_speed == 0;
                    self.start();
                    if standing && self.config.quirks.start_needs_speed {
                        self.target_speed = 0;
                    }
                    ResultCode::Success
                }
            }
            Request::StopOrPause(StopKind::Stop) => {
                if self.belt == BeltState::Stopped {
                    ResultCode::OperationFailed
                } else {
                    self.stop();
                    ResultCode::Success
                }
            }
            Request::StopOrPause(StopKind::Pause) => {
                if self.belt == BeltState::Running {
                    if !self.config.quirks.ignores_pause {
                        self.belt = BeltState::Paused;
                    }
                    ResultCode::Success
                } else {
                    ResultCode::OperationFailed
                }
            }
        }
    }

    /// Notes a target, and says whether it came too soon after the one before it
    /// ([`Quirks::target_spacing`]).
    ///
    /// [`Quirks::target_spacing`]: crate::Quirks::target_spacing
    fn too_soon(&mut self) -> bool {
        let (now, spacing) = (self.now, self.config.quirks.target_spacing);
        let Some(link) = self.link.as_mut() else {
            return false;
        };
        let last = link.last_target.replace(now);
        last.is_some_and(|last| now.saturating_sub(last) < spacing)
    }

    fn poll_notification(
        &mut self,
        id: u64,
        waker: &Waker,
    ) -> Poll<Result<Notification, TransportError>> {
        let link = match self.link(id) {
            Ok(link) => link,
            Err(error) => return Poll::Ready(Err(error)),
        };
        if let Some(notification) = link.queue.pop_front() {
            if notification.characteristic == CONTROL_POINT {
                link.response_pending = false;
            }
            return Poll::Ready(Ok(notification));
        }
        self.waker = Some(waker.clone());
        Poll::Pending
    }
}

impl SimLink {
    fn machine(&self) -> MutexGuard<'_, Machine> {
        lock(&self.machine)
    }
}

impl Transport for SimLink {
    async fn read(&mut self, characteristic: u128) -> Result<Vec<u8>, TransportError> {
        let id = self.id;
        self.machine().read(id, characteristic)
    }

    /// Writes to the control point run the procedure at once and queue its response
    /// indication. Other characteristics are not writable.
    async fn write(&mut self, characteristic: u128, value: &[u8]) -> Result<(), TransportError> {
        let id = self.id;
        self.machine().write(id, characteristic, value)
    }

    async fn subscribe(&mut self, characteristic: u128) -> Result<(), TransportError> {
        let id = self.id;
        self.machine().subscribe(id, characteristic)
    }

    async fn next_notification(&mut self) -> Result<Notification, TransportError> {
        let id = self.id;
        future::poll_fn(|cx| self.machine().poll_notification(id, cx.waker())).await
    }

    async fn disconnect(&mut self) -> Result<(), TransportError> {
        let id = self.id;
        let mut m = self.machine();
        if m.link(id).is_ok() {
            m.end_link();
        }
        Ok(())
    }
}
