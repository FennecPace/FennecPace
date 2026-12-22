//! Tests of the controller: end to end against the simulated treadmill, plus a scripted link
//! for the cases the simulator cannot produce (broken ranges, refused and unanswered writes).
//!
//! The simulator rig checks every control point write it passes on against the safety rules,
//! in every test, with its own bookkeeping that shares no code with the controller.

use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_ftms::codec::control_point::{Request, ResultCode, StopKind};
use fennecpace_ftms::codec::range::InclinationRange;
use fennecpace_ftms::codec::status::Status;
use fennecpace_ftms::session::{Characteristic, GattFailure};
use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_sim::{
    BeltState, ControlAccess, Quirks, Silence, SimConfig, SimLink, SimulatedTreadmill, Support,
};

use super::*;
use crate::safety::caps::Adjustment;

mod quirks;

/// Runs a simulator future. They all complete on the first poll, except waiting for a
/// notification when none is queued.
fn now<F: Future>(future: F) -> Option<F::Output> {
    match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(output) => Some(output),
        Poll::Pending => None,
    }
}

fn failure<T>(result: Option<Result<T, TransportError>>) -> Result<T, GattFailure> {
    match result {
        Some(result) => result.map_err(|error| GattFailure::from(&error)),
        None => Err(GattFailure::Other),
    }
}

fn kmh(centi: u16) -> Speed {
    Speed::from_centi_kmh(centi)
}

fn percent(deci: i16) -> Incline {
    Incline::from_deci_percent(deci)
}

fn caps(speed: u16, incline: i16) -> UserCaps {
    UserCaps::new(kmh(speed), percent(incline))
}

/// The test caps: 18.00 km/h and 10.0 %. Below the simulator's 20.00 km/h and 15.0 %.
const CAPS: (u16, i16) = (1800, 100);
const STEP: u16 = 50;

// --- simulator rig ------------------------------------------------------------------------

/// A controller wired to a simulated treadmill. Performs every GATT action at once and feeds
/// the result back, as the app's BLE task would.
struct Rig {
    sim: SimulatedTreadmill,
    config: SimConfig,
    link: Option<SimLink>,
    belt: BeltController,
    effects: Vec<Effect>,
    writes: Vec<Request>,
    /// Drop control point indications, as if the machine never answered.
    mute: bool,
    /// The machine forgot the control permission without a word, so the app cannot know.
    allow_without_control: bool,
    // Independent bookkeeping for the checks in `check_write`.
    caps: UserCaps,
    /// The largest change one speed write may make: the ramp step in force.
    step: u16,
    /// The speed a gentle stop slows down to, zero without one.
    walking_pace: u16,
    connected_before: bool,
    unconfirmed: bool,
    /// The speeds the belt may have after a dropout nobody used to touch it, until the
    /// reports on the new link are compared with them.
    runs_on: Option<(u16, u16)>,
    known_target: Option<u16>,
    /// `known_target` was not said by the machine: the rig took it from a belt seen at the
    /// speed written last, on a machine that does not answer.
    target_inferred: bool,
    /// What the machine announced last, where the rig took it for the echo of a write.
    announced: Option<u16>,
    measured: Option<u16>,
    /// Time fed to the controller since the machine last reported a belt speed.
    measured_age: Duration,
    last_speed_write: Option<u16>,
    /// The speed target whose answer the last dropout cut off.
    cut_write: Option<u16>,
    /// The machine showed that it holds the speed written last: it announced it, or its belt
    /// was seen at it.
    write_seen: bool,
    /// The speeds with which the rig let the run carry on, while the controller has not.
    carried_range: Option<(u16, u16)>,
    /// A Stop was asked for and no write has raised the speed or started the belt since.
    stop_asked: bool,
    /// A Stop was asked for and the belt has neither stopped nor slowed down to the machine's
    /// minimum since.
    stop_open: bool,
    /// Speed writes seen between a reconnect and its confirmation (the exception to rule 3).
    unconfirmed_reductions: usize,
}

impl Rig {
    fn new(config: SimConfig) -> Self {
        Self::with(config, ControlConfig::default())
    }

    fn with(config: SimConfig, control: ControlConfig) -> Self {
        let caps = caps(CAPS.0, CAPS.1);
        Self {
            sim: SimulatedTreadmill::new(config),
            config,
            link: None,
            belt: BeltController::new(control, caps),
            effects: Vec::new(),
            writes: Vec::new(),
            mute: false,
            allow_without_control: false,
            caps,
            step: control.targets.ramp.step.get(),
            walking_pace: control
                .gentle_stop
                .map_or(0, |gentle| gentle.walking_pace.centi_kmh()),
            connected_before: false,
            unconfirmed: false,
            runs_on: None,
            known_target: None,
            target_inferred: false,
            announced: None,
            measured: None,
            measured_age: Duration::ZERO,
            last_speed_write: None,
            cut_write: None,
            write_seen: false,
            carried_range: None,
            stop_asked: false,
            stop_open: false,
            unconfirmed_reductions: 0,
        }
    }

    /// A connected rig.
    fn connected(config: SimConfig) -> Self {
        let mut rig = Self::new(config);
        rig.connect();
        rig
    }

    /// A connected rig whose belt runs at the machine minimum, started on the console.
    fn running(config: SimConfig) -> Self {
        let mut rig = Self::connected(config);
        rig.sim.console_start();
        rig.pump();
        rig.run(2000);
        rig.clear();
        rig
    }

    fn connect(&mut self) {
        self.link = Some(self.sim.connect());
        // Rule 3 is about a link after one the app could use: a link that dropped before its
        // connect sequence was through carried no run, and nothing of it is left to send.
        self.unconfirmed = self.connected_before;
        self.forget_machine();
        self.feed(Input::Session(Event::LinkUp));
    }

    fn drop_link(&mut self) {
        self.sim.drop_link();
        self.pump();
    }

    /// The link is gone: what the belt may be doing until it is back.
    fn note_dropout(&mut self) {
        if self.unconfirmed {
            // Still not decided: the same question stays open, or is already answered.
            return;
        }
        if let Some(range) = self.carried_range.take() {
            // The rig would have let the run carry on, the controller had not yet: for it
            // the question is still the one of the dropout before.
            self.runs_on = Some(range);
            return;
        }
        self.runs_on = self.measured.filter(|_| !self.stop_open).map(|measured| {
            // Also a target whose answer the dropout cut off: the machine may hold it.
            let others = [self.known_target, self.last_speed_write, self.cut_write];
            others
                .into_iter()
                .flatten()
                .fold((measured, measured), |(low, high), target| {
                    (low.min(target), high.max(target))
                })
        });
    }

    fn forget_machine(&mut self) {
        self.known_target = None;
        self.target_inferred = false;
        self.announced = None;
        self.measured = None;
        self.last_speed_write = None;
    }

    fn intent(&mut self, intent: Intent) {
        match intent {
            Intent::SetCaps(caps) => self.caps = caps,
            Intent::SetRampRate(rate) => self.step = rate.centi_kmh_per_s(),
            Intent::SetSpeed(_) | Intent::Start if self.belt.stop_state() == StopState::Idle => {
                self.stop_open = false;
            }
            // Only a confirmation the controller can take: on a link whose connect sequence
            // is not through it refuses the answer, and the question stays open.
            Intent::ConfirmReconnect { .. }
                if self.link.is_some() && self.belt.gate() != GateState::Down =>
            {
                self.unconfirmed = false;
            }
            Intent::Stop | Intent::StopNow => {
                self.stop_asked = true;
                self.stop_open = true;
            }
            _ => {}
        }
        self.feed(Input::Intent(intent));
    }

    fn feed(&mut self, input: Input<'_>) {
        if let Input::Session(Event::Elapsed(span)) = input {
            self.measured_age = self.measured_age.saturating_add(span);
        }
        let effects = self.belt.handle(input);
        for effect in effects {
            if let Effect::Gatt(action) = &effect {
                self.perform(action);
            }
            if matches!(effect, Effect::Connected { .. }) {
                self.connected_before = true;
            }
            if let Effect::CommandFailed {
                command: BeltCommand::Speed(speed),
                outcome: CommandOutcome::LinkLost,
            } = effect
            {
                self.cut_write = Some(speed.centi_kmh());
            }
            self.effects.push(effect);
        }
    }

    fn perform(&mut self, action: &Action) {
        match action {
            Action::Subscribe(characteristic) => {
                let result = match self.link.as_mut() {
                    Some(link) => failure(now(link.subscribe(characteristic.uuid()))),
                    None => Err(GattFailure::Disconnected),
                };
                self.feed(Input::Session(Event::Subscribed {
                    characteristic: *characteristic,
                    result,
                }));
            }
            Action::Read(characteristic) => {
                let result = match self.link.as_mut() {
                    Some(link) => failure(now(link.read(characteristic.uuid()))),
                    None => Err(GattFailure::Disconnected),
                };
                self.feed(Input::Session(Event::ReadDone {
                    characteristic: *characteristic,
                    result: result.as_deref().map_err(|error| *error),
                }));
            }
            Action::Write { id, value } => {
                self.check_write(value);
                let result = match self.link.as_mut() {
                    Some(link) => {
                        failure(now(link.write(Characteristic::ControlPoint.uuid(), value)))
                    }
                    None => Err(GattFailure::Disconnected),
                };
                self.feed(Input::Session(Event::Written { id: *id, result }));
                self.pump();
            }
        }
    }

    /// Delivers every notification the simulator has queued, and a link loss if there is one.
    fn pump(&mut self) {
        loop {
            let next = match self.link.as_mut() {
                Some(link) => now(link.next_notification()),
                None => return,
            };
            match next {
                None => return,
                Some(Err(_)) => {
                    self.link = None;
                    self.cut_write = None;
                    if self.belt.gate() == GateState::Open {
                        self.carried_range = None;
                    }
                    self.feed(Input::Session(Event::LinkDown));
                    self.note_dropout();
                    self.forget_machine();
                    return;
                }
                Some(Ok(notification)) => {
                    let Some(characteristic) =
                        Characteristic::from_uuid(notification.characteristic)
                    else {
                        unreachable!("simulator notified an unknown characteristic")
                    };
                    if self.mute && characteristic == Characteristic::ControlPoint {
                        continue;
                    }
                    self.note(characteristic, &notification.value);
                    self.feed(Input::Session(Event::Notification {
                        characteristic,
                        value: &notification.value,
                    }));
                }
            }
        }
    }

    /// The machine does not say what became of a speed target.
    fn unanswering(&self) -> bool {
        self.mute
            || matches!(
                self.config.quirks.silence,
                Silence::Targets | Silence::Always
            )
    }

    fn advance(&mut self, span: Duration) {
        self.sim.advance(span);
        self.pump();
        self.feed(Input::Session(Event::Elapsed(span)));
    }

    /// Runs for `millis` of virtual time in 100 ms ticks.
    fn run(&mut self, millis: u64) {
        for _ in 0..millis / 100 {
            self.advance(Duration::from_millis(100));
        }
    }

    fn clear(&mut self) {
        self.effects.clear();
        self.writes.clear();
    }

    fn speed_writes(&self) -> Vec<u16> {
        self.writes
            .iter()
            .filter_map(|request| match request {
                Request::SetTargetSpeed(speed) => Some(*speed),
                _ => None,
            })
            .collect()
    }

    fn incline_writes(&self) -> Vec<i16> {
        self.writes
            .iter()
            .filter_map(|request| match request {
                Request::SetTargetInclination(incline) => Some(*incline),
                _ => None,
            })
            .collect()
    }

    fn wrote(&self, request: Request) -> usize {
        self.writes.iter().filter(|r| **r == request).count()
    }

    fn saw(&self, effect: &Effect) -> bool {
        self.effects.contains(effect)
    }

    fn saw_failure(&self, command: BeltCommand, outcome: CommandOutcome) -> bool {
        self.saw(&Effect::CommandFailed { command, outcome })
    }

    /// The rig's own picture of the machine, kept from the same notifications the controller
    /// gets but with separate code.
    fn note(&mut self, characteristic: Characteristic, value: &[u8]) {
        match (characteristic, value) {
            (Characteristic::TreadmillData, [flags, _, low, high, ..]) if flags & 1 == 0 => {
                let measured = u16::from_le_bytes([*low, *high]);
                let last = self.measured.replace(measured);
                self.measured_age = Duration::ZERO;
                // A machine that does not answer holds the target written last once its belt
                // runs at it.
                let tolerance = self
                    .config
                    .speed_range
                    .increment()
                    .saturating_add(1)
                    .min(17);
                if self
                    .last_speed_write
                    .is_some_and(|written| written.abs_diff(measured) <= tolerance)
                {
                    self.write_seen = true;
                    if self.unanswering() {
                        self.known_target = self.last_speed_write;
                        self.target_inferred = true;
                    }
                }
                // A belt that only passed that speed on its way elsewhere shows that the
                // machine does not hold it: what the rig inferred is taken back.
                if self.target_inferred
                    && self
                        .known_target
                        .is_some_and(|known| known.abs_diff(measured) > tolerance)
                {
                    self.known_target = None;
                    self.target_inferred = false;
                }
                if measured <= self.config.speed_range.minimum() {
                    self.stop_open = false;
                }
                if let Some((low, high)) = self.runs_on.filter(|_| self.unconfirmed) {
                    let kept = measured > 0
                        && (low.saturating_sub(30)..=high.saturating_add(30)).contains(&measured);
                    if !kept {
                        self.runs_on = None;
                    } else if !self.stop_open && last.is_some_and(|last| measured + 5 >= last) {
                        // The belt runs on as before: the run may carry on unasked (rule 3).
                        self.carried_range = self.runs_on.take();
                        self.unconfirmed = false;
                    }
                }
            }
            (Characteristic::Status, [0x05, low, high, ..]) => {
                let announced = u16::from_le_bytes([*low, *high]);
                // An echo differs from the written speed by one increment and the rounding of
                // the report at most, and never by more than a tenth of a mile per hour.
                let tolerance = self
                    .config
                    .speed_range
                    .increment()
                    .saturating_add(1)
                    .min(17);
                let echo = self
                    .last_speed_write
                    .is_some_and(|written| written.abs_diff(announced) <= tolerance);
                if echo {
                    // Which of the two the machine holds, the rig cannot tell: a console is
                    // one increment away from an echo.
                    self.known_target = self.last_speed_write;
                    self.target_inferred = false;
                    self.announced = Some(announced);
                    self.write_seen = true;
                } else {
                    self.known_target = Some(announced);
                    self.target_inferred = false;
                    self.last_speed_write = None;
                    self.runs_on = None;
                }
            }
            // Reset, stopped or paused, stopped by safety key.
            (Characteristic::Status, [0x01..=0x03, ..]) => {
                self.known_target = None;
                self.target_inferred = false;
                self.runs_on = None;
            }
            (Characteristic::ControlPoint, [0x80, 0x02, 0x01, ..]) => {
                self.known_target = self.last_speed_write;
                self.target_inferred = false;
                self.announced = None;
            }
            (Characteristic::ControlPoint, [0x80, 0x08, 0x01, ..]) => {
                self.known_target = None;
                self.target_inferred = false;
                self.stop_open = false;
            }
            (Characteristic::Status, [0x04, ..]) => self.stop_open = false,
            _ => {}
        }
    }

    /// The safety rules, asserted on every write before it reaches the simulator.
    fn check_write(&mut self, value: &[u8]) {
        let Ok(request) = Request::decode(value) else {
            unreachable!("controller wrote an undecodable request: {value:02x?}")
        };
        self.writes.push(request);
        let state = self.sim.state();
        assert!(
            state.control_granted
                || self.allow_without_control
                || self.belt.commands_despite_refusal()
                // A machine that does not answer Request Control does not say no either.
                || self.belt.control() == ControlState::Assumed
                || matches!(
                    request,
                    Request::RequestControl | Request::StopOrPause(StopKind::Stop)
                ),
            "{request:?} written without control permission"
        );
        let gated = matches!(
            request,
            Request::SetTargetSpeed(_) | Request::SetTargetInclination(_) | Request::StartOrResume
        );
        // Rule 3, and its one exception: before the confirmation a speed target may be written
        // if a Stop was asked for and the target does not raise the speed.
        if gated && self.unconfirmed {
            let Request::SetTargetSpeed(speed) = request else {
                unreachable!("{request:?} written after a reconnect before the user confirmed")
            };
            assert!(
                self.stop_asked,
                "speed {speed} written before the confirmation without a Stop"
            );
            let Some(measured) = self.measured else {
                unreachable!("speed {speed} written before the confirmation, belt speed unknown")
            };
            assert!(
                speed <= measured,
                "unconfirmed write raises the speed from {measured} to {speed}"
            );
            assert!(
                self.known_target.is_none_or(|known| speed <= known),
                "unconfirmed write raises the target to {speed}"
            );
            self.unconfirmed_reductions += 1;
        }
        let rises = match request {
            Request::SetTargetSpeed(speed) => self
                .known_target
                .or(self.measured)
                .is_some_and(|from| speed > from),
            Request::StartOrResume => true,
            _ => false,
        };
        // A Stop under way writes nothing but its own ramp, whose ceiling is asserted below:
        // the machine's lowest speed, written to a belt it reports slower, is that Stop still.
        let stops = self.belt.stop_state() != StopState::Idle && request != Request::StartOrResume;
        if rises && !stops {
            // Someone pursues a higher speed again: the earlier Stop is over.
            self.stop_asked = false;
            self.stop_open = false;
        }
        match request {
            Request::SetTargetSpeed(speed) => {
                let range = self.config.speed_range;
                let cap = self.caps.max_speed().centi_kmh();
                let increment = range.increment();
                // Rule 2.
                assert!(range.contains(speed), "speed {speed} outside machine range");
                assert!(speed <= cap, "speed {speed} above the user cap {cap}");
                // Rule 6: one step from where the machine is, measured from the nearest
                // writable value when the machine is outside what may be written.
                let ceiling = range.maximum().min(cap);
                let highest = ceiling;
                // Without an answer the machine's target is not known.
                let known = self.known_target.filter(|_| {
                    !self.unanswering()
                        || self.config.quirks.echo_targets
                        || self.last_speed_write.is_none()
                        || self.write_seen
                });
                // The lowest speed may be written to a belt that stands after the app's Start.
                // A belt that has not reported for three seconds counts as standing: a machine
                // may send nothing while it does.
                let silent = self.measured_age >= Duration::from_secs(3);
                let starts_belt =
                    speed == range.minimum() && (self.measured.unwrap_or(0) == 0 || silent);
                assert!(
                    starts_belt || known.or(self.measured).is_some(),
                    "speed {speed} written before the machine reported any speed"
                );
                let step = self.step.max(increment);
                let near = |from: u16| speed.abs_diff(from.clamp(range.minimum(), highest)) <= step;
                // One step from where the machine is: the target it holds, or the belt speed
                // it reports. A step from the belt moves it no faster than the ramp does,
                // whatever target the machine holds.
                let from_target = known.is_some_and(near);
                let from_belt = self.measured.is_some_and(near);
                // An announcement the rig took for an echo may have been a press on the
                // console, one increment away. That holds for one write, and for the next one
                // if the machine refused it: only an accepted write replaces what it announced.
                let from_announced = self.announced.is_some_and(near);
                if self.unanswering() {
                    self.announced = None;
                }
                // On a machine that does not answer, the target written last is repeated, and
                // it is the machine's target once the belt runs at it.
                let stopping = self.belt.stop_state() != StopState::Idle;
                let from_written = self.unanswering()
                    && self.last_speed_write.is_some_and(|written| {
                        speed == written
                            // The ramp of a Stop goes on down from what it wrote last.
                            || (stopping && speed <= written)
                            || (self.write_seen && near(written))
                    });
                assert!(
                    starts_belt || from_target || from_belt || from_announced || from_written,
                    "speed jumped to {speed}: target {known:?}, belt {:?}",
                    self.measured
                );
                // A Stop under way only slows the belt: nothing it writes lies above the belt
                // speed or above the target the machine holds. The machine's lowest speed is
                // the least it can write.
                if stopping {
                    // A belt slower than the walking pace of a gentle stop may be told that
                    // pace: it lies below the target the belt was heading for.
                    let belt = self
                        .measured
                        .map_or(u16::MAX, |belt| belt.max(self.walking_pace));
                    let ceiling = known
                        .map_or(belt, |known| known.min(belt))
                        .max(range.minimum());
                    assert!(
                        speed <= ceiling,
                        "a Stop wrote {speed}: target {known:?}, belt {:?}",
                        self.measured
                    );
                }
                self.last_speed_write = Some(speed);
                self.write_seen = false;
            }
            Request::SetTargetInclination(incline) => {
                let range = self.config.inclination_range;
                let cap = self.caps.max_incline().deci_percent();
                assert!(
                    range.contains(incline),
                    "incline {incline} outside machine range"
                );
                assert!(incline <= cap, "incline {incline} above the user cap {cap}");
                let offset = i32::from(incline) - i32::from(range.minimum());
                assert_eq!(offset % i32::from(range.increment()), 0, "incline off grid");
            }
            _ => {}
        }
    }
}

/// A machine that takes speed and incline targets but has no Start, Stop or Pause.
fn no_machine_stop() -> SimConfig {
    SimConfig {
        start_stop: Support::Refused(ResultCode::OpCodeNotSupported),
        ..SimConfig::full_control()
    }
}

// --- product modes ------------------------------------------------------------------------

#[test]
fn mode_a_full_control_connects_and_opens_the_gate() {
    let rig = Rig::connected(SimConfig::full_control());
    assert_eq!(rig.writes, vec![Request::RequestControl]);
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::Connected {
            control: ControlState::Granted,
            mode: ProductMode::FullControl,
            ..
        }
    )));
    assert_eq!(rig.belt.mode(), Some(ProductMode::FullControl));
    assert_eq!(rig.belt.gate(), GateState::Open);
    assert_eq!(rig.belt.session_state(), SessionState::Ready);
    assert!(
        rig.belt
            .speed_bounds()
            .is_ok_and(|b| b.highest().centi_kmh() == 1800)
    );
    assert!(
        rig.belt
            .incline_bounds()
            .is_ok_and(|b| b.highest().deci_percent() == 100)
    );
}

#[test]
fn mode_b_incline_control_writes_incline_and_turns_speed_into_a_prompt() {
    let mut rig = Rig::running(SimConfig::incline_only());
    assert_eq!(rig.belt.mode(), Some(ProductMode::InclineControl));
    rig.intent(Intent::SetSpeed(kmh(1100)));
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(1100)),
        reason: Refusal::Axis(Unavailable::NotSupported),
    }));
    rig.intent(Intent::SetIncline(percent(30)));
    rig.run(1000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    assert_eq!(rig.incline_writes(), vec![30]);
    assert_eq!(rig.sim.state().target_incline, 30);
    assert_eq!(rig.belt.view().incline, Some(percent(30)));
}

#[test]
fn mode_c_data_only_is_coach_mode_and_never_writes_to_the_control_point() {
    let mut rig = Rig::connected(SimConfig::data_only());
    assert_eq!(rig.belt.mode(), Some(ProductMode::Coach));
    assert_eq!(
        rig.belt.control(),
        ControlState::Denied(NoControl::ControlPointAbsent)
    );
    rig.sim.console_start();
    rig.pump();
    for intent in [
        Intent::SetSpeed(kmh(1100)),
        Intent::SetIncline(percent(30)),
        Intent::Start,
        Intent::Pause,
        Intent::StopNow,
        Intent::RequestControl,
    ] {
        rig.intent(intent);
        rig.run(1000);
    }
    assert_eq!(rig.writes, vec![]);
    // Data still arrives, and stopping is handed to the user.
    assert!(rig.effects.iter().any(|e| matches!(e, Effect::Data(_))));
    assert!(rig.saw(&Effect::StopOnConsole));
    assert!(rig.saw(&Effect::StartOnConsole));
    assert!(rig.saw(&Effect::PauseHoldsTimerOnly));
    let no_control = Unavailable::NoControl(NoControl::ControlPointAbsent);
    assert_eq!(rig.belt.speed_bounds(), Err(no_control));
}

#[test]
fn speed_only_machine_is_speed_control_mode() {
    let config = SimConfig {
        inclination_target: Support::Refused(ResultCode::OpCodeNotSupported),
        ..SimConfig::full_control()
    };
    let mut rig = Rig::running(config);
    assert_eq!(rig.belt.mode(), Some(ProductMode::SpeedControl));
    rig.intent(Intent::SetIncline(percent(30)));
    rig.intent(Intent::SetSpeed(kmh(130)));
    rig.run(1000);
    assert_eq!(rig.incline_writes(), Vec::<i16>::new());
    assert_eq!(rig.speed_writes(), vec![130]);
}

// --- safety rules -------------------------------------------------------------------------

#[test]
fn rule_2_cap_above_the_machine_maximum_writes_the_machine_maximum_and_never_more() {
    // The caps are the user's choice and may be meant for a faster machine: 25.00 km/h and
    // 40.0 % against the simulator's 20.00 km/h and 15.0 %.
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetCaps(caps(2500, 400)));
    rig.intent(Intent::SetSpeed(kmh(2500)));
    rig.intent(Intent::SetIncline(percent(400)));
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::SpeedResolved(resolved)
            if resolved.target.centi_kmh() == 2000
                && resolved.adjustment == Some(Adjustment::MachineMaximum)
    )));
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::InclineResolved(resolved)
            if resolved.target.deci_percent() == 150
                && resolved.adjustment == Some(Adjustment::MachineMaximum)
    )));
    rig.run(60_000);
    assert_eq!(rig.speed_writes().iter().max(), Some(&2000));
    assert_eq!(rig.incline_writes(), vec![150]);
}

#[test]
fn rule_2_cap_one_unit_above_the_machine_maximum_still_writes_the_machine_maximum() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetCaps(caps(2001, 151)));
    rig.intent(Intent::SetSpeed(kmh(u16::MAX)));
    rig.intent(Intent::SetIncline(percent(i16::MAX)));
    rig.run(60_000);
    assert_eq!(rig.speed_writes().iter().max(), Some(&2000));
    assert_eq!(rig.incline_writes(), vec![150]);
}

#[test]
fn rule_2_cap_one_step_below_the_machine_maximum_is_the_limit() {
    // One increment of the simulator (0.10 km/h, 0.5 %) under its maximum.
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetCaps(caps(1990, 145)));
    rig.intent(Intent::SetSpeed(kmh(2000)));
    rig.intent(Intent::SetIncline(percent(150)));
    rig.run(60_000);
    assert_eq!(rig.speed_writes().iter().max(), Some(&1990));
    assert_eq!(rig.incline_writes(), vec![145]);
}

#[test]
fn rule_2_request_above_the_cap_is_clamped_in_the_core_and_reported() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetCaps(caps(600, 20)));
    rig.intent(Intent::SetSpeed(kmh(1670)));
    rig.intent(Intent::SetIncline(percent(120)));
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::SpeedResolved(resolved)
            if resolved.requested == kmh(1670)
                && resolved.target.centi_kmh() == 600
                && resolved.adjustment == Some(Adjustment::UserCap)
    )));
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::InclineResolved(resolved)
            if resolved.target.deci_percent() == 20
                && resolved.adjustment == Some(Adjustment::UserCap)
    )));
    rig.run(30_000);
    assert_eq!(rig.speed_writes().iter().max(), Some(&600));
    assert_eq!(rig.incline_writes(), vec![20]);
    assert_eq!(rig.sim.state().target_speed, 600);
    assert_eq!(rig.belt.view().speed, Some(kmh(600)));
}

#[test]
fn rule_3_no_target_write_after_a_reconnect_until_the_user_confirms() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1200)));
    rig.intent(Intent::SetIncline(percent(20)));
    rig.run(5300);
    assert!(rig.speed_writes().len() >= 4);

    // The link drops mid-ramp: the ramp is gone, the goal is remembered as a proposal only.
    rig.drop_link();
    assert!(rig.saw(&Effect::LinkLost {
        would_resume: Proposal {
            speed: Some(kmh(1200)),
            incline: Some(percent(20)),
        },
    }));
    assert_eq!(rig.belt.view(), TargetView::default());
    assert_eq!(rig.belt.gate(), GateState::Down);
    // The workout engine keeps asking while the link is down: recorded, not written.
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(1300)));
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(1300)),
        reason: Refusal::Gate(GateClosed::LinkDown),
    }));
    rig.run(3000);
    assert_eq!(rig.writes, vec![]);

    // Somebody sets another speed at the machine meanwhile, so the belt does not run on as
    // before and the app must not go on by itself.
    rig.sim.console_set_speed(600);
    rig.sim.advance(Duration::from_secs(5));
    // Reconnected. Control is requested again, which is not a target write.
    rig.connect();
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    // The confirmation shows what would be sent.
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::ConfirmReconnect(offer)
            if offer.speed.is_some_and(|s| s.target.centi_kmh() == 1300)
                && offer.incline.is_some_and(|i| i.target.deci_percent() == 20)
    )));
    // However long the user takes and whatever the engine asks: nothing is written.
    rig.run(20_000);
    rig.intent(Intent::SetSpeed(kmh(1400)));
    rig.intent(Intent::Start);
    rig.run(20_000);
    assert_eq!(rig.writes, vec![Request::RequestControl]);
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::Start,
        reason: Refusal::Gate(GateClosed::AwaitingConfirmation),
    }));

    // Confirmed: the latest request is taken up, ramped from where the belt is now.
    let belt_speed = rig.sim.state().speed;
    rig.clear();
    rig.intent(Intent::ConfirmReconnect { resume: true });
    assert_eq!(rig.belt.gate(), GateState::Open);
    rig.run(1000);
    let first = rig.speed_writes().first().copied();
    assert!(first.is_some_and(|speed| speed.abs_diff(belt_speed) <= STEP));
    rig.run(40_000);
    assert_eq!(rig.sim.state().target_speed, 1400);
}

#[test]
fn rule_3_declining_the_reconnect_sends_nothing_and_new_requests_work_again() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1200)));
    rig.run(5300);
    rig.drop_link();
    rig.connect();
    rig.clear();
    rig.intent(Intent::ConfirmReconnect { resume: false });
    rig.run(10_000);
    assert_eq!(rig.writes, vec![]);
    assert_eq!(rig.belt.view().speed_goal, None);
    rig.intent(Intent::SetSpeed(kmh(300)));
    rig.run(1000);
    assert_eq!(rig.speed_writes().len(), 1);
    // A confirmation nobody asked for is refused.
    rig.clear();
    rig.intent(Intent::ConfirmReconnect { resume: true });
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::ConfirmReconnect { resume: true },
        reason: Refusal::NothingToConfirm,
    }));
}

#[test]
fn rule_4_console_override_mid_ramp_cancels_the_ramp_and_is_never_overwritten() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1600)));
    rig.run(5300);
    assert!(rig.belt.view().speed_goal.is_some());

    rig.sim.console_set_speed(600);
    rig.pump();
    assert!(rig.saw(&Effect::MachineChanged(MachineChange::Speed(kmh(600)))));
    let writes_before = rig.writes.len();
    rig.run(30_000);
    // The app does not fight: no write follows, and the machine's value is what is shown.
    assert_eq!(rig.writes.len(), writes_before);
    assert_eq!(rig.sim.state().target_speed, 600);
    assert_eq!(
        rig.belt.view(),
        TargetView {
            speed: Some(kmh(600)),
            ..TargetView::default()
        }
    );
    // A new request starts from the machine's value.
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(700)));
    rig.run(1000);
    assert_eq!(rig.speed_writes(), vec![650]);
}

#[test]
fn rule_4_console_incline_change_replaces_the_app_target() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetIncline(percent(50)));
    rig.run(1000);
    rig.sim.console_set_incline(15);
    rig.pump();
    rig.run(10_000);
    assert_eq!(rig.incline_writes(), vec![50]);
    assert_eq!(rig.belt.view().incline, Some(percent(15)));
    assert_eq!(rig.sim.state().target_incline, 15);
}

#[test]
fn rule_4_console_stop_mid_ramp_ends_the_ramp() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1600)));
    rig.run(5300);
    rig.sim.console_stop();
    rig.pump();
    let writes_before = rig.writes.len();
    rig.run(30_000);
    assert_eq!(rig.writes.len(), writes_before);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.belt.view(), TargetView::default());
}

#[test]
fn rule_6_speed_ramps_half_a_kmh_per_second_and_never_jumps() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    assert_eq!(rig.belt.view().speed_goal, Some(kmh(800)));
    // 200 ms settle, then one write per second.
    rig.run(200);
    assert_eq!(rig.speed_writes(), vec![150]);
    rig.run(900);
    assert_eq!(rig.speed_writes(), vec![150]);
    rig.run(100);
    assert_eq!(rig.speed_writes(), vec![150, 200]);
    rig.run(20_000);
    let expected: Vec<u16> = (150..=800).step_by(50).collect();
    assert_eq!(rig.speed_writes(), expected);
    assert_eq!(
        rig.belt.view(),
        TargetView {
            speed: Some(kmh(800)),
            ..TargetView::default()
        }
    );
    // And down again, the same way.
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(650)));
    rig.run(5000);
    assert_eq!(rig.speed_writes(), vec![750, 700, 650]);
}

#[test]
fn rule_7_unanswered_targets_are_followed_by_what_the_belt_does() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(300);
    assert_eq!(rig.belt.view().speed, Some(kmh(150)));

    // From now on the machine does not answer, but it obeys.
    rig.mute = true;
    rig.run(1000);
    assert_eq!(rig.speed_writes(), vec![150, 200]);
    // While the write is unanswered the shown target stays at what was accepted.
    assert_eq!(rig.belt.view().speed, Some(kmh(150)));
    assert_eq!(rig.belt.view().speed_goal, Some(kmh(800)));
    rig.run(60_000);
    // The ramp went on from the measured speed (`check_write` checks the steps) to the goal,
    // which counts as reached once the belt is there.
    assert_eq!(rig.sim.state().speed, 800);
    assert_eq!(rig.belt.view().speed, Some(kmh(800)));
    assert_eq!(rig.belt.view().speed_goal, None);
    assert_eq!(command_failures(&rig.effects), 0);
    let writes = rig.speed_writes().len();
    rig.run(20_000);
    assert_eq!(rig.speed_writes().len(), writes);
}

#[test]
fn rule_7_targets_without_answer_or_effect_are_given_up_and_surfaced() {
    let mut script = Script::running();
    script.answer = Answer::Silence;
    script.intent(Intent::SetSpeed(kmh(800)));
    script.elapse(200);
    // One write, its timeout and the ramp pause take two seconds.
    for _ in 0..UNANSWERED_LIMIT {
        assert_eq!(command_failures(&script.effects), 0);
        script.elapse(1000);
        script.elapse(1000);
    }
    script.elapse(1000);
    let limit = usize::from(UNANSWERED_LIMIT) + 1;
    // Never more than one step above the belt speed, however often it is written.
    assert_eq!(script.speed_writes(), vec![550; limit]);
    assert!(script.effects.contains(&Effect::CommandFailed {
        command: BeltCommand::Speed(kmh(550)),
        outcome: CommandOutcome::Timeout,
    }));
    assert_eq!(script.belt.view(), TargetView::default());
    script.elapse(60_000);
    assert_eq!(script.speed_writes().len(), limit);
}

#[test]
fn rule_8_machine_stop_and_pause_are_sent_when_the_machine_supports_them() {
    let mut rig = Rig::connected(SimConfig::full_control());
    rig.intent(Intent::Start);
    assert_eq!(rig.wrote(Request::StartOrResume), 1);
    assert_eq!(rig.sim.state().belt, BeltState::Running);
    rig.run(2000);

    rig.clear();
    rig.intent(Intent::Pause);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Pause)]);
    assert_eq!(
        rig.effects.first(),
        Some(&Effect::PlanTimer(PlanTimer::Hold))
    );
    assert!(!rig.saw(&Effect::PauseHoldsTimerOnly));
    assert_eq!(rig.sim.state().belt, BeltState::Paused);

    rig.clear();
    rig.intent(Intent::Start);
    assert_eq!(rig.writes, vec![Request::StartOrResume]);
    assert!(rig.saw(&Effect::PlanTimer(PlanTimer::Run)));
    assert_eq!(rig.sim.state().belt, BeltState::Running);

    rig.clear();
    rig.intent(Intent::StopNow);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
    assert!(rig.saw(&Effect::Stopped));
    assert!(!rig.saw(&Effect::StopOnConsole));
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

#[test]
fn rule_8_without_machine_stop_the_app_ramps_to_the_minimum_and_points_at_the_console() {
    let mut rig = Rig::running(no_machine_stop());
    rig.intent(Intent::SetSpeed(kmh(400)));
    rig.run(10_000);
    assert_eq!(rig.sim.state().target_speed, 400);

    // The first Stop finds out that the machine has none.
    rig.clear();
    rig.intent(Intent::StopNow);
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 1);
    assert!(rig.saw_failure(BeltCommand::Stop, CommandOutcome::OpCodeNotSupported));
    assert!(rig.saw(&Effect::StopOnConsole));
    // New speed requests are refused while the stop ramp runs.
    rig.intent(Intent::SetSpeed(kmh(900)));
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(900)),
        reason: Refusal::Stopping,
    }));
    rig.run(10_000);
    assert_eq!(rig.speed_writes(), vec![350, 300, 250, 200, 150, 100]);
    assert_eq!(rig.sim.state().target_speed, 100);
    // The belt still runs, at the minimum: only the console can stop it.
    assert_eq!(rig.sim.state().belt, BeltState::Running);

    // Pause holds the plan timer only, and nothing is sent: the machine was already asked.
    rig.clear();
    rig.intent(Intent::Pause);
    assert_eq!(
        rig.effects,
        vec![
            Effect::PlanTimer(PlanTimer::Hold),
            Effect::PauseHoldsTimerOnly
        ]
    );
    rig.intent(Intent::Start);
    assert!(rig.saw(&Effect::PlanTimer(PlanTimer::Run)));
    rig.intent(Intent::StopNow);
    assert_eq!(rig.writes, vec![]);
}

#[test]
fn rule_8_machine_commands_configured_as_unsupported_are_never_sent() {
    let control = ControlConfig {
        machine_commands: MachineCommands::Unsupported,
        ..ControlConfig::default()
    };
    let mut rig = Rig::with(SimConfig::full_control(), control);
    rig.connect();
    rig.intent(Intent::Start);
    assert!(rig.saw(&Effect::StartOnConsole));
    rig.sim.console_start();
    rig.pump();
    rig.run(2000);
    rig.intent(Intent::SetSpeed(kmh(200)));
    rig.run(5000);
    rig.intent(Intent::Pause);
    assert!(rig.saw(&Effect::PauseHoldsTimerOnly));
    rig.intent(Intent::Start);
    rig.intent(Intent::Stop);
    rig.run(5000);
    assert!(rig.saw(&Effect::StopOnConsole));
    assert!(
        !rig.writes
            .iter()
            .any(|request| matches!(request, Request::StartOrResume | Request::StopOrPause(_)))
    );
    // The stop ramp went down to the machine minimum.
    assert_eq!(rig.sim.state().target_speed, 100);
}

#[test]
fn rule_1_stop_is_honoured_with_the_link_down_and_before_the_reconnect_confirmation() {
    // Rule 1 itself (Stop always on screen, hold to stop) is a UI duty. What the core owes it:
    // Stop is never refused and never waits for the write gate.
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(500)));
    rig.run(10_000);
    rig.drop_link();
    rig.clear();
    rig.intent(Intent::Stop);
    assert_eq!(rig.effects, vec![Effect::StopOnConsole]);

    rig.connect();
    // After a stop request, confirming must not speed the belt up again.
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::ConfirmReconnect(offer) if offer.speed.is_none()
    )));
    rig.clear();
    rig.intent(Intent::StopNow);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
    assert!(rig.saw(&Effect::Stopped));
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
}

// --- stop variants ------------------------------------------------------------------------

#[test]
fn gentle_stop_ramps_to_walking_pace_before_stopping() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(20_000);
    rig.clear();

    rig.intent(Intent::Stop);
    rig.run(7000);
    // Still ramping: no Stop yet.
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 0);
    rig.run(8000);
    let mut expected: Vec<Request> = (400..=750)
        .rev()
        .step_by(50)
        .map(Request::SetTargetSpeed)
        .collect();
    expected.push(Request::StopOrPause(StopKind::Stop));
    assert_eq!(rig.writes, expected);
    assert!(rig.saw(&Effect::Stopped));
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

#[test]
fn second_stop_during_the_gentle_ramp_stops_at_once() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(20_000);
    rig.intent(Intent::Stop);
    rig.run(2500);
    rig.clear();
    rig.intent(Intent::Stop);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
    rig.run(10_000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

#[test]
fn gentle_stop_below_walking_pace_stops_directly() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(300)));
    rig.run(10_000);
    rig.clear();
    rig.intent(Intent::Stop);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
}

/// The belt is far below its target, still speeding up: a ramp down from the target would make
/// it faster first.
#[test]
fn gentle_stop_of_a_belt_that_still_speeds_up_never_makes_it_faster() {
    // Below the walking pace: the machine's own Stop, at once.
    let mut script = Script::running();
    script.notify(Characteristic::Status, &[0x05, 0xE8, 0x03]);
    script.data(200);
    script.intent(Intent::Stop);
    assert_eq!(script.stop_writes(), 1);
    assert_eq!(script.speed_writes(), Vec::<u16>::new());

    // Above it: down from where the belt is.
    let mut script = Script::running();
    script.notify(Characteristic::Status, &[0x05, 0xE8, 0x03]);
    script.data(600);
    script.intent(Intent::Stop);
    assert_eq!(script.speed_writes(), [550]);
    for measured in [580, 540, 490, 450, 410, 400, 400] {
        script.elapse(1000);
        script.data(measured);
    }
    script.elapse(5000);
    assert_eq!(script.speed_writes(), [550, 500, 450, 400]);
    assert_eq!(script.stop_writes(), 1);
}

#[test]
fn console_change_during_a_gentle_stop_ends_it_with_the_machine_stop() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(20_000);
    rig.intent(Intent::Stop);
    rig.run(2500);
    rig.clear();
    rig.sim.console_set_speed(1000);
    rig.pump();
    // No more target writes against the console; the stop itself is still carried out.
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

// --- link, control, belt state ------------------------------------------------------------

#[test]
fn link_drop_mid_command_surfaces_link_lost_and_drops_ramp_and_queue() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.mute = true;
    rig.run(300);
    // The write is in flight, unanswered.
    assert_eq!(rig.speed_writes(), vec![150]);
    rig.drop_link();
    assert!(rig.saw_failure(BeltCommand::Speed(kmh(150)), CommandOutcome::LinkLost));
    assert!(rig.saw(&Effect::LinkLost {
        would_resume: Proposal {
            speed: Some(kmh(800)),
            incline: None,
        },
    }));
    assert_eq!(rig.belt.view(), TargetView::default());
    assert_eq!(rig.belt.mode(), None);
    assert_eq!(rig.belt.speed_bounds(), Err(Unavailable::NotConnected));
    rig.mute = false;
    rig.run(20_000);
    assert_eq!(rig.speed_writes(), vec![150]);
}

#[test]
fn control_taken_at_the_machine_is_asked_back_only_for_a_new_target() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1600)));
    rig.run(5300);
    rig.clear();

    rig.sim.console_take_control();
    rig.pump();
    let lost = ControlState::Denied(NoControl::PermissionLost);
    assert!(rig.saw(&Effect::ControlChanged(lost)));
    assert!(rig.saw(&Effect::Mode(ProductMode::Coach)));
    assert_eq!(rig.belt.view().speed_goal, None);
    // The old goal is over: nothing is written for it, not even Request Control.
    rig.run(20_000);
    assert_eq!(rig.writes, vec![]);
    rig.intent(Intent::RequestControl);
    assert_eq!(rig.writes, vec![Request::RequestControl]);
    assert!(rig.saw(&Effect::ControlChanged(ControlState::Granted)));
    assert!(rig.saw(&Effect::Mode(ProductMode::FullControl)));
    rig.run(20_000);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());

    // Lost again. The next interval asks for control and is ramped to.
    rig.sim.console_take_control();
    rig.pump();
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(900)));
    assert!(rig.saw(&Effect::Adapted(Adaptation::ControlForTarget)));
    assert_eq!(rig.writes.first(), Some(&Request::RequestControl));
    rig.run(40_000);
    assert_eq!(rig.sim.state().target_speed, 900);
}

#[test]
fn speed_is_not_written_to_a_standing_belt() {
    let mut rig = Rig::connected(SimConfig::full_control());
    rig.run(2000);
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(1000)));
    rig.run(5000);
    assert_eq!(rig.writes, vec![]);
    assert_eq!(
        rig.effects
            .iter()
            .filter(|effect| **effect == Effect::WaitingForBelt)
            .count(),
        1
    );
    // Once the user starts the belt, the ramp begins from the speed the machine reports.
    rig.sim.console_start();
    rig.pump();
    rig.run(1500);
    assert_eq!(rig.speed_writes().first(), Some(&150));
}

#[test]
fn rapid_taps_coalesce_into_one_write() {
    let mut rig = Rig::running(SimConfig::full_control());
    for tap in [110, 120, 130] {
        rig.intent(Intent::SetSpeed(kmh(tap)));
        rig.advance(Duration::from_millis(50));
    }
    rig.run(5000);
    assert_eq!(rig.speed_writes(), vec![130]);
    // Incline taps likewise.
    for tap in [10, 20, 30, 40] {
        rig.intent(Intent::SetIncline(percent(tap)));
        rig.advance(Duration::from_millis(40));
    }
    rig.run(5000);
    assert_eq!(rig.incline_writes(), vec![40]);
}

#[test]
fn cap_lowered_mid_ramp_bounds_the_next_write() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1200)));
    rig.run(11_300);
    assert_eq!(rig.belt.view().speed, Some(kmh(700)));
    rig.clear();
    // The cap drops below the speed already reached: the next write is the cap itself.
    rig.intent(Intent::SetCaps(caps(600, 100)));
    assert!(rig.effects.iter().any(|effect| matches!(
        effect,
        Effect::SpeedResolved(resolved) if resolved.target.centi_kmh() == 600
    )));
    rig.run(10_000);
    assert_eq!(rig.speed_writes(), vec![600]);
    assert_eq!(rig.belt.caps(), caps(600, 100));
}

// --- ramp rate changed while the controller exists ----------------------------------------

#[test]
fn ramp_rate_changed_mid_ramp_continues_from_the_commanded_value_at_the_new_rate() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1200)));
    rig.run(2300);
    assert_eq!(rig.speed_writes(), vec![150, 200, 250]);
    rig.clear();

    // Mid-pause: the change writes nothing and brings no write forward.
    rig.intent(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(200)));
    assert_eq!(rig.writes, Vec::<Request>::new());
    assert_eq!(
        rig.belt.ramp(),
        RampConfig::from_rate(RampRate::from_centi_kmh_per_s(200))
    );
    assert_eq!(rig.belt.view().speed_goal, Some(kmh(1200)));
    rig.run(800);
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    // Then one step of the new rate per second, from the value the machine holds.
    rig.run(2100);
    assert_eq!(rig.speed_writes(), vec![450, 650, 850]);
    // Slower again: the same, downwards in step size.
    rig.intent(Intent::SetRampRate(RampRate::MIN));
    rig.run(3000);
    assert_eq!(rig.speed_writes(), vec![450, 650, 850, 860, 870, 880]);
}

#[test]
fn ramp_rate_changed_mid_ramp_never_writes_above_the_cap() {
    let mut rig = Rig::running(SimConfig::full_control());
    // Asked for more than the 18.00 km/h cap, at the fastest rate.
    rig.intent(Intent::SetSpeed(kmh(2000)));
    rig.run(1300);
    rig.intent(Intent::SetRampRate(RampRate::MAX));
    rig.run(20_000);
    let writes = rig.speed_writes();
    assert_eq!(writes.last(), Some(&CAPS.0));
    assert_eq!(writes.iter().max(), Some(&CAPS.0));
    // The last step is shortened to land on the cap.
    assert_eq!(writes[writes.len() - 2..], [1700, 1800]);
}

#[test]
fn ramp_rate_out_of_range_is_clamped_before_it_reaches_the_controller() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(
        u16::MAX,
    )));
    assert_eq!(rig.belt.ramp().step.get(), 300);
    rig.intent(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(0)));
    assert_eq!(rig.belt.ramp().step.get(), 10);
    assert_eq!(rig.belt.ramp().interval, Duration::from_secs(1));
    // The slowest rate on a 0.10 km/h grid still moves: 0.10 km/h per second.
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(200)));
    rig.run(3000);
    assert_eq!(rig.speed_writes(), vec![110, 120, 130]);
}

#[test]
fn slowest_ramp_rate_reaches_the_goal_exactly_and_then_writes_nothing() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetRampRate(RampRate::MIN));
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(150)));
    rig.run(10_000);
    // From 1.0 km/h: one 0.1 km/h step per second, ending on 1.5 km/h.
    assert_eq!(rig.speed_writes(), vec![110, 120, 130, 140, 150]);
    rig.clear();
    rig.run(10_000);
    assert_eq!(rig.writes, Vec::<Request>::new());
    // Down again the same way.
    rig.intent(Intent::SetSpeed(kmh(120)));
    rig.run(10_000);
    assert_eq!(rig.speed_writes(), vec![140, 130, 120]);
}

#[test]
fn ramp_rate_set_while_idle_or_without_a_link_applies_to_the_next_ramp_and_writes_nothing() {
    let mut rig = Rig::new(SimConfig::full_control());
    // No link yet.
    rig.intent(Intent::SetRampRate(RampRate::DEFAULT));
    assert_eq!(rig.effects, Vec::<Effect>::new());
    rig.connect();
    rig.sim.console_start();
    rig.pump();
    rig.run(2000);
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(400)));
    rig.run(3000);
    assert_eq!(rig.speed_writes(), vec![200, 300, 400]);
    // It survives a reconnect, and the reconnect gate still holds (rule 3).
    rig.drop_link();
    rig.sim.console_set_speed(800);
    rig.sim.advance(Duration::from_secs(5));
    rig.connect();
    rig.clear();
    rig.intent(Intent::SetRampRate(RampRate::MAX));
    rig.run(5000);
    assert_eq!(rig.writes, Vec::<Request>::new());
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(rig.belt.ramp().step.get(), 300);
}

#[test]
fn gentle_stop_ramps_at_the_ramp_rate_in_force_also_when_it_changes_during_the_stop() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetRampRate(RampRate::DEFAULT));
    rig.intent(Intent::SetSpeed(kmh(1000)));
    rig.run(15_000);
    rig.clear();

    rig.intent(Intent::Stop);
    rig.run(1500);
    assert_eq!(rig.speed_writes(), vec![900, 800]);
    // Changing the rate does not end, restart or cut short the stop.
    rig.intent(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(200)));
    assert_eq!(rig.belt.stop_state(), StopState::InProgress);
    rig.run(10_000);
    let mut expected: Vec<Request> = [900, 800, 600, 400]
        .into_iter()
        .map(Request::SetTargetSpeed)
        .collect();
    expected.push(Request::StopOrPause(StopKind::Stop));
    assert_eq!(rig.writes, expected);
    assert!(rig.saw(&Effect::Stopped));
}

#[test]
fn stop_now_is_not_delayed_by_any_ramp_rate() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetRampRate(RampRate::MIN));
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(5000);
    rig.clear();
    rig.intent(Intent::StopNow);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
}

#[test]
fn cap_below_the_machine_minimum_blocks_the_axis_until_it_is_raised() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetCaps(caps(99, -1)));
    assert_eq!(
        rig.belt.speed_bounds(),
        Err(Unavailable::CapBelowMachineMinimum)
    );
    assert_eq!(
        rig.belt.incline_bounds(),
        Err(Unavailable::CapBelowMachineMinimum)
    );
    // The machine could be controlled; only the caps forbid it. The mode does not change.
    assert_eq!(rig.belt.mode(), Some(ProductMode::FullControl));
    rig.intent(Intent::SetSpeed(kmh(500)));
    rig.intent(Intent::SetIncline(percent(10)));
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(500)),
        reason: Refusal::Axis(Unavailable::CapBelowMachineMinimum),
    }));
    rig.run(5000);
    assert_eq!(rig.writes, vec![]);
    rig.intent(Intent::SetCaps(caps(100, 0)));
    rig.intent(Intent::SetSpeed(kmh(500)));
    rig.run(5000);
    // With the cap exactly on the machine minimum there is one writable value.
    assert_eq!(rig.speed_writes(), vec![100]);
}

#[test]
fn machine_range_with_one_value_only_ever_gets_that_value() {
    let Ok(speed_range) = fennecpace_ftms::codec::range::SpeedRange::new(500, 500, 10) else {
        unreachable!("valid range")
    };
    let config = SimConfig {
        speed_range,
        ..SimConfig::full_control()
    };
    let mut rig = Rig::running(config);
    for request in [0, 499, 500, 501, u16::MAX] {
        rig.intent(Intent::SetSpeed(kmh(request)));
        rig.run(2000);
    }
    assert!(rig.speed_writes().iter().all(|speed| *speed == 500));
    assert_eq!(rig.belt.view().speed, Some(kmh(500)));
}

#[test]
fn zero_and_huge_time_steps_cause_no_burst() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(1600)));
    rig.run(300);
    assert_eq!(rig.speed_writes(), vec![150]);
    for _ in 0..10 {
        rig.feed(Input::Session(Event::Elapsed(Duration::ZERO)));
    }
    assert_eq!(rig.speed_writes(), vec![150]);
    // The whole of time passes at once: exactly one more step per input.
    rig.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    assert_eq!(rig.speed_writes(), vec![150, 200]);
    rig.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    assert_eq!(rig.speed_writes(), vec![150, 200, 250]);
}

// --- the property: every write is within range and caps, and speed never jumps -------------

/// A small linear congruential generator: deterministic, no dependency.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u32 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        u32::try_from(self.0 >> 33).unwrap_or(0)
    }

    fn below(&mut self, bound: u32) -> u32 {
        self.next() % bound.max(1)
    }

    fn speed(&mut self) -> Speed {
        let value = match self.below(10) {
            0 => 0,
            1 => u32::from(u16::MAX),
            2 => self.below(u32::from(u16::MAX)),
            _ => self.below(2500),
        };
        kmh(u16::try_from(value).unwrap_or(u16::MAX))
    }

    fn incline(&mut self) -> Incline {
        let value = match self.below(10) {
            0 => i32::from(i16::MIN),
            1 => i32::from(i16::MAX),
            _ => i32::try_from(self.below(400)).unwrap_or(0) - 100,
        };
        percent(i16::try_from(value).unwrap_or(0))
    }
}

fn fuzz(config: SimConfig, seed: u64) -> Rig {
    let mut rng = Lcg(seed);
    let mut rig = Rig::connected(config);
    for _ in 0..6000 {
        match rng.below(100) {
            0..25 => rig.intent(Intent::SetSpeed(rng.speed())),
            25..31 => rig.intent(Intent::SetIncline(rng.incline())),
            31..63 => rig.advance(Duration::from_millis(u64::from(rng.below(1500)))),
            // Stop at any moment: link up or down, before or after the confirmation.
            63..66 => rig.intent(if rng.below(4) == 0 {
                Intent::StopNow
            } else {
                Intent::Stop
            }),
            66..69 => {
                let speed = rng.speed().centi_kmh();
                rig.sim.console_set_speed(speed);
                rig.pump();
            }
            69..75 => {
                rig.sim.console_start();
                rig.pump();
            }
            75 => {
                if rng.below(2) == 0 {
                    rig.sim.console_stop();
                } else {
                    rig.sim.console_pause();
                }
                rig.pump();
            }
            76..80 => rig.intent(Intent::Start),
            80 => rig.intent(Intent::Pause),
            81 => rig.intent(if rng.below(2) == 0 {
                Intent::Stop
            } else {
                Intent::StopNow
            }),
            82 => rig.drop_link(),
            83..89 => {
                if rig.link.is_none() {
                    rig.connect();
                }
            }
            89..93 => rig.intent(Intent::ConfirmReconnect {
                resume: rng.below(2) == 0,
            }),
            93..95 => {
                // Mostly plausible caps, sometimes anything at all.
                let speed = if rng.below(4) == 0 {
                    rng.speed()
                } else {
                    kmh(u16::try_from(300 + rng.below(2200)).unwrap_or(300))
                };
                rig.intent(Intent::SetCaps(UserCaps::new(speed, rng.incline())));
            }
            95 => {
                rig.sim.console_take_control();
                rig.pump();
            }
            96..98 => rig.intent(Intent::RequestControl),
            // Any ramp rate at any moment, also far outside its limits.
            98 => {
                let rate = u16::try_from(rng.below(700)).unwrap_or(u16::MAX);
                rig.intent(Intent::SetRampRate(RampRate::from_centi_kmh_per_s(rate)));
            }
            _ => match rng.below(5) {
                0 => {
                    rig.sim.pull_safety_key();
                    rig.pump();
                }
                1 => rig.sim.insert_safety_key(),
                2 => rig.feed(Input::Session(Event::Elapsed(Duration::MAX))),
                3 => rig.advance(Duration::from_secs(3600)),
                _ => rig.feed(Input::Session(Event::Elapsed(Duration::ZERO))),
            },
        }
    }
    rig
}

/// The machines the random test drives: every simulator profile, and bundles of quirks.
fn profiles() -> [SimConfig; 8] {
    let Ok(coarse) = fennecpace_ftms::codec::range::SpeedRange::new(80, 1830, 250) else {
        unreachable!("valid range")
    };
    let Ok(decline) = fennecpace_ftms::codec::range::InclinationRange::new(-30, 122, 7) else {
        unreachable!("valid range")
    };
    [
        SimConfig::full_control(),
        SimConfig::incline_only(),
        SimConfig::data_only(),
        no_machine_stop(),
        // A coarse grid whose maximum is off the grid, and an incline range with a decline.
        SimConfig {
            speed_range: coarse,
            inclination_range: decline,
            ..SimConfig::full_control()
        },
        // Machines that do not keep to the specification, two bundles of quirks.
        SimConfig {
            quirks: Quirks {
                echo_targets: true,
                refuse_control: 2,
                reject_off_grid: true,
                start_needs_speed: true,
                ..Quirks::NONE
            },
            ..SimConfig::full_control()
        },
        SimConfig {
            quirks: Quirks {
                silence: Silence::Always,
                tenth_mph: true,
                extra_octet: true,
                start_countdown: Duration::from_millis(3400),
                ..Quirks::NONE
            },
            ..SimConfig::full_control()
        },
        // A machine that drops the belt when the link drops.
        SimConfig {
            stop_on_link_loss: true,
            ..SimConfig::full_control()
        },
    ]
}

#[test]
fn rules_2_3_and_6_hold_for_every_write_under_random_use_of_every_simulator_profile() {
    // The assertions are in `Rig::check_write`, which sees every write: inside the machine
    // range, at or below the caps in force, on the increment grid, never more than one ramp
    // step from where the machine is, never without control permission, and never between a
    // reconnect and its confirmation, except a speed target that follows a Stop and lies at or
    // below both the belt speed and the target the machine reports (the exception to rule 3).
    // Links drop and Stop is pressed at random moments throughout.
    let profiles = profiles();
    let mut speed_writes = 0;
    let mut incline_writes = 0;
    let mut unconfirmed_reductions = 0;
    for (index, config) in profiles.into_iter().enumerate() {
        for seed in [1, 0x5EED, 0xDEAD_BEEF, 0xB17E, 0x0123_4567_89AB_CDEF] {
            let rig = fuzz(config, seed + u64::try_from(index).unwrap_or(0));
            if !config.control_point {
                assert_eq!(rig.writes, vec![], "data-only machine was written to");
            }
            if config.speed_target != Support::Accepted {
                assert_eq!(rig.speed_writes(), Vec::<u16>::new());
            }
            speed_writes += rig.speed_writes().len();
            incline_writes += rig.incline_writes().len();
            unconfirmed_reductions += rig.unconfirmed_reductions;
        }
    }
    // The exception to rule 3 was exercised, not just permitted.
    assert!(
        unconfirmed_reductions > 50,
        "only {unconfirmed_reductions} unconfirmed reductions were checked"
    );
    // The run is not vacuous: plenty of writes were checked.
    assert!(speed_writes > 500, "only {speed_writes} speed writes");
    assert!(incline_writes > 100, "only {incline_writes} incline writes");
}

/// Seeds that once failed in the rig's own bookkeeping, not in the controller: a belt that
/// passed the speed written last on its way up was taken to hold it; the lowest speed a Stop
/// wrote to a belt reported slower was taken for the end of that Stop; and a target set on the
/// console was forgotten when the write that followed it was refused; and an answer to the
/// reconnect question was counted on a link that was not ready to take it.
#[test]
fn seeds_that_misled_the_rig_hold_the_rules() {
    let profiles = profiles();
    for (profile, seed) in [
        (6, 0x016e_91da_3638_6932),
        (3, 0x0b4a_e0fb_3d81_4781),
        (5, 0x5c5c_05c8_51f9_2a59),
        (6, 0x2ccf_6a68_6b67_4076),
    ] {
        let rig = fuzz(profiles[profile], seed);
        assert!(!rig.speed_writes().is_empty());
    }
}

/// The same rules over many more seeds than the test above has time for. Not part of the normal
/// run: `cargo test -p fennecpace-core --lib many_other_seeds -- --ignored`, with the number
/// of seeds per profile in `FENNECPACE_FUZZ_SEEDS` (2000 if unset). Lists every kind of failure
/// once, with how often it came and one profile and seed that shows it.
#[test]
#[ignore = "minutes of work; run it after a change to the belt control"]
fn rules_2_3_and_6_hold_under_random_use_with_many_other_seeds() {
    let seeds = std::env::var("FENNECPACE_FUZZ_SEEDS")
        .ok()
        .and_then(|text| text.parse::<u64>().ok())
        .unwrap_or(2000);
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let mut classes: Vec<(String, usize, String)> = Vec::new();
    for (index, config) in profiles().into_iter().enumerate() {
        let mut rng = Lcg(0xF0CA_CC1A ^ u64::try_from(index).unwrap_or(0));
        for _ in 0..seeds {
            let seed = u64::from(rng.next()) << 32 | u64::from(rng.next());
            let Err(panic) = std::panic::catch_unwind(|| fuzz(config, seed)) else {
                continue;
            };
            let message = panic
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| panic.downcast_ref::<&str>().map(|text| (*text).to_owned()))
                .unwrap_or_default();
            // The kind of failure: its message without the numbers.
            let mut class = String::new();
            for c in message.chars() {
                if !c.is_ascii_digit() {
                    class.push(c);
                } else if !class.ends_with('#') {
                    class.push('#');
                }
            }
            match classes.iter_mut().find(|(known, _, _)| *known == class) {
                Some((_, count, _)) => *count += 1,
                None => classes.push((
                    class,
                    1,
                    format!("profile {index}, seed {seed:#x}: {message}"),
                )),
            }
        }
    }
    std::panic::set_hook(hook);
    assert!(classes.is_empty(), "{classes:#?}");
}

// --- scripted link, for what the simulator cannot do --------------------------------------

/// How the scripted machine answers control point writes other than Request Control.
#[derive(Clone, Copy, PartialEq)]
enum Answer {
    Result(u8),
    Silence,
}

/// A link that answers from a script: fixed characteristic values, a chosen result code.
struct Script {
    belt: BeltController,
    speed_range: Option<&'static [u8]>,
    incline_range: Option<&'static [u8]>,
    answer: Answer,
    /// The answer to Set Target Inclination, if it differs from `answer`.
    incline_answer: Option<Answer>,
    /// The answer to Request Control.
    control_answer: Answer,
    /// Set Target Inclination fails on the way: the write itself ends with this.
    incline_write: Option<GattFailure>,
    writes: Vec<Vec<u8>>,
    effects: Vec<Effect>,
}

const SPEED_AND_INCLINE: &[u8] = &[0, 0, 0, 0, 0x03, 0, 0, 0];
const SPEED_1_TO_20: &[u8] = &[100, 0, 0xD0, 0x07, 10, 0];
const INCLINE_0_TO_15: &[u8] = &[0, 0, 150, 0, 5, 0];

impl Script {
    fn new(speed_range: Option<&'static [u8]>, incline_range: Option<&'static [u8]>) -> Self {
        Self::with(ControlConfig::default(), speed_range, incline_range)
    }

    fn with(
        config: ControlConfig,
        speed_range: Option<&'static [u8]>,
        incline_range: Option<&'static [u8]>,
    ) -> Self {
        let mut script = Self {
            belt: BeltController::new(config, caps(CAPS.0, CAPS.1)),
            speed_range,
            incline_range,
            answer: Answer::Result(0x01),
            incline_answer: None,
            control_answer: Answer::Result(0x01),
            incline_write: None,
            writes: Vec::new(),
            effects: Vec::new(),
        };
        script.feed(Input::Session(Event::LinkUp));
        script
    }

    /// Connected to a healthy machine whose belt runs at 5.00 km/h.
    fn running() -> Self {
        let mut script = Self::new(Some(SPEED_1_TO_20), Some(INCLINE_0_TO_15));
        script.data(500);
        script
    }

    fn feed(&mut self, input: Input<'_>) {
        let effects = self.belt.handle(input);
        for effect in effects {
            if let Effect::Gatt(action) = &effect {
                self.perform(action);
            }
            self.effects.push(effect);
        }
    }

    fn perform(&mut self, action: &Action) {
        match action {
            Action::Subscribe(characteristic) => self.feed(Input::Session(Event::Subscribed {
                characteristic: *characteristic,
                result: Ok(()),
            })),
            Action::Read(characteristic) => {
                let value = match characteristic {
                    Characteristic::Feature => Some(SPEED_AND_INCLINE),
                    Characteristic::SpeedRange => self.speed_range,
                    _ => self.incline_range,
                };
                self.feed(Input::Session(Event::ReadDone {
                    characteristic: *characteristic,
                    result: value.ok_or(GattFailure::NotFound),
                }));
            }
            Action::Write { id, value } => {
                self.writes.push(value.clone());
                let op = value.first().copied().unwrap_or(0);
                if let (0x03, Some(failure)) = (op, self.incline_write) {
                    self.feed(Input::Session(Event::Written {
                        id: *id,
                        result: Err(failure),
                    }));
                    return;
                }
                self.feed(Input::Session(Event::Written {
                    id: *id,
                    result: Ok(()),
                }));
                let answer = match (op, self.incline_answer) {
                    (0x00, _) => self.control_answer,
                    (0x03, Some(answer)) => answer,
                    _ => self.answer,
                };
                if let Answer::Result(result) = answer {
                    self.notify(Characteristic::ControlPoint, &[0x80, op, result]);
                }
            }
        }
    }

    fn notify(&mut self, characteristic: Characteristic, value: &[u8]) {
        self.feed(Input::Session(Event::Notification {
            characteristic,
            value,
        }));
    }

    /// Treadmill Data with only the instantaneous speed.
    fn data(&mut self, speed: u16) {
        let [low, high] = speed.to_le_bytes();
        self.notify(Characteristic::TreadmillData, &[0, 0, low, high]);
    }

    fn intent(&mut self, intent: Intent) {
        self.feed(Input::Intent(intent));
    }

    fn link_down(&mut self) {
        self.feed(Input::Session(Event::LinkDown));
    }

    /// A new link; the connect sequence runs at once. No Treadmill Data arrives by itself.
    fn link_up(&mut self) {
        self.feed(Input::Session(Event::LinkUp));
    }

    fn stop_writes(&self) -> usize {
        self.writes
            .iter()
            .filter(|value| value.as_slice() == [0x08, 0x01])
            .count()
    }

    fn elapse(&mut self, millis: u64) {
        self.feed(Input::Session(Event::Elapsed(Duration::from_millis(
            millis,
        ))));
    }

    fn speed_writes(&self) -> Vec<u16> {
        self.writes
            .iter()
            .filter_map(|value| match value.as_slice() {
                [0x02, low, high] => Some(u16::from_le_bytes([*low, *high])),
                _ => None,
            })
            .collect()
    }

    fn incline_writes(&self) -> Vec<i16> {
        self.writes
            .iter()
            .filter_map(|value| match value.as_slice() {
                [0x03, low, high] => Some(i16::from_le_bytes([*low, *high])),
                _ => None,
            })
            .collect()
    }
}

// --- an incline target of unknown fate ------------------------------------------------------

/// A scripted machine at 5.00 km/h that holds the incline target 0.0 %, accepted from the app.
fn script_on_a_level_deck() -> Script {
    let mut script = Script::running();
    script.intent(Intent::SetIncline(percent(0)));
    script.elapse(200);
    assert_eq!(script.belt.view().incline, Some(percent(0)));
    script.writes.clear();
    script.effects.clear();
    script
}

#[test]
fn incline_write_overtaken_by_a_stop_does_not_leave_the_deck_taken_for_level() {
    let mut script = script_on_a_level_deck();
    script.incline_answer = Some(Answer::Silence);
    script.intent(Intent::SetIncline(percent(50)));
    script.elapse(200);
    assert_eq!(script.incline_writes(), vec![50]);
    script.incline_answer = None;
    // The deck still reports 0.0 %: that is where it stood, not where it is heading.
    script.notify(
        Characteristic::TreadmillData,
        &[0x08, 0, 0xF4, 0x01, 0, 0, 0, 0],
    );
    assert_eq!(script.belt.machine().measured_incline(), Some(percent(0)));
    // The Stop goes ahead of the answer. The machine may have taken the 5.0 %.
    script.intent(Intent::StopNow);
    assert!(script.effects.contains(&Effect::Stopped));
    // So the deck is set level, although the last target the machine confirmed was 0.0 %.
    assert_eq!(
        script.writes,
        [vec![0x03, 50, 0], vec![0x08, 0x01], vec![0x03, 0, 0]]
    );
    assert_eq!(script.belt.view().incline, Some(percent(0)));
    assert_eq!(command_failures(&script.effects), 0);
    // Settled by that answer: the next Stop finds the deck level and writes no incline.
    script.notify(Characteristic::Status, &[0x04]);
    script.data(500);
    script.writes.clear();
    script.intent(Intent::StopNow);
    script.elapse(5000);
    assert_eq!(script.writes, [vec![0x08, 0x01]]);
}

#[test]
fn incline_given_up_unanswered_is_not_taken_for_the_old_target() {
    let mut script = script_on_a_level_deck();
    script.incline_answer = Some(Answer::Silence);
    script.intent(Intent::SetIncline(percent(50)));
    for _ in 0..10 {
        script.elapse(1000);
    }
    assert!(script.effects.contains(&Effect::CommandFailed {
        command: BeltCommand::Incline(percent(50)),
        outcome: CommandOutcome::Timeout,
    }));
    assert_eq!(script.incline_writes(), vec![50; 3]);
    // The machine may hold either target: none is shown (rule 7).
    assert_eq!(script.belt.view().incline, None);
    // Asked back to 0.0 %: written, not taken for reached.
    script.incline_answer = None;
    script.writes.clear();
    script.intent(Intent::SetIncline(percent(0)));
    script.elapse(200);
    assert_eq!(script.writes, [vec![0x03, 0, 0]]);
    assert_eq!(script.belt.view().incline, Some(percent(0)));
}

#[test]
fn incline_announced_by_the_machine_settles_an_unanswered_write() {
    let mut script = script_on_a_level_deck();
    script.incline_answer = Some(Answer::Silence);
    script.intent(Intent::SetIncline(percent(50)));
    for _ in 0..10 {
        script.elapse(1000);
    }
    assert_eq!(script.belt.view().incline, None);
    // Set on the console to 0.0 %: the machine's word, and the deck is level again.
    script.notify(Characteristic::Status, &[0x06, 0, 0]);
    assert_eq!(script.belt.view().incline, Some(percent(0)));
    script.writes.clear();
    script.intent(Intent::StopNow);
    script.elapse(5000);
    assert_eq!(script.writes, [vec![0x08, 0x01]]);
}

#[test]
fn incline_write_that_fails_on_the_way_is_tried_again_a_second_later_not_at_once() {
    for (failure, outcome) in [
        (GattFailure::Other, CommandOutcome::WriteFailed),
        (GattFailure::Att(0x0E), CommandOutcome::AttError(0x0E)),
    ] {
        let mut script = Script::running();
        script.incline_write = Some(failure);
        script.intent(Intent::SetIncline(percent(20)));
        script.elapse(200);
        assert_eq!(script.incline_writes(), vec![20]);
        script.elapse(999);
        assert_eq!(script.incline_writes(), vec![20]);
        assert_eq!(command_failures(&script.effects), 0);
        // The machine is over it: the second try gets through.
        script.incline_write = None;
        script.elapse(1);
        assert_eq!(script.incline_writes(), vec![20; 2]);
        assert_eq!(script.belt.view().incline, Some(percent(20)));
        assert_eq!(command_failures(&script.effects), 0);

        // One that keeps failing is given up after three tries, a second apart.
        let mut script = Script::running();
        script.incline_write = Some(failure);
        script.intent(Intent::SetIncline(percent(20)));
        script.elapse(200);
        script.elapse(1000);
        assert_eq!(script.incline_writes(), vec![20; 2]);
        assert_eq!(command_failures(&script.effects), 0);
        script.elapse(1000);
        assert_eq!(script.incline_writes(), vec![20; 3]);
        assert!(script.effects.contains(&Effect::CommandFailed {
            command: BeltCommand::Incline(percent(20)),
            outcome,
        }));
        script.elapse(10_000);
        assert_eq!(script.incline_writes(), vec![20; 3]);
    }
}

#[test]
fn stop_latched_by_a_link_loss_gets_its_retry_for_control_again_on_the_new_link() {
    let mut script = Script::running();
    // Stop is refused for want of control, and control does not come.
    script.answer = Answer::Result(0x05);
    script.control_answer = Answer::Silence;
    script.intent(Intent::StopNow);
    assert_eq!(script.stop_writes(), 1);
    assert_eq!(script.belt.stop_state(), StopState::InProgress);
    script.link_down();
    assert_eq!(script.belt.stop_state(), StopState::Latched);
    // The new link: the latched Stop is refused once more, for the first time on this link.
    script.control_answer = Answer::Result(0x01);
    script.writes.clear();
    script.effects.clear();
    script.link_up();
    script.data(500);
    // Control is asked for and the Stop is sent again, as on any link.
    assert!(
        script
            .effects
            .contains(&Effect::Adapted(Adaptation::AskedForControl {
                command: BeltCommand::Stop,
                outcome: CommandOutcome::ControlNotPermitted,
            }))
    );
    assert_eq!(script.stop_writes(), 2);
    // Never more than that one retry, and no speed target before the confirmation.
    script.elapse(10_000);
    assert_eq!(script.stop_writes(), 2);
    assert_eq!(script.speed_writes(), Vec::<u16>::new());
}

#[test]
fn lowest_speed_after_start_refused_as_unsupported_ends_speed_control() {
    let mut script = Script::new(Some(SPEED_1_TO_20), Some(INCLINE_0_TO_15));
    script.data(0);
    script.intent(Intent::Start);
    assert_eq!(script.writes.last(), Some(&vec![0x07]));
    // The belt still stands six seconds later, and the machine takes no speed target.
    script.answer = Answer::Result(0x02);
    for _ in 0..6 {
        script.elapse(1000);
        script.data(0);
    }
    assert_eq!(script.speed_writes(), vec![100]);
    assert_eq!(script.belt.speed_bounds(), Err(Unavailable::NotSupported));
    assert!(
        script
            .effects
            .contains(&Effect::Mode(ProductMode::InclineControl))
    );
    assert_eq!(command_failures(&script.effects), 1);
    assert!(script.effects.contains(&Effect::StartOnConsole));
}

#[test]
fn rule_7_speed_refused_again_and_again_surfaces_and_the_shown_target_reverts() {
    let mut script = Script::running();
    script.intent(Intent::SetSpeed(kmh(800)));
    script.elapse(200);
    assert_eq!(script.belt.view().speed, Some(kmh(550)));
    // The machine now answers "operation failed".
    script.answer = Answer::Result(0x04);
    script.effects.clear();
    script.writes.clear();
    for _ in 0..5 {
        script.elapse(1000);
    }
    // Control is asked for, the target sent again; then Start as the last resort, whose
    // refusal has no consequence of its own; then the target a last time.
    let target = vec![0x02, 0x58, 0x02];
    assert_eq!(
        script.writes,
        [
            target.clone(),
            vec![0x00],
            target.clone(),
            vec![0x07],
            target
        ]
    );
    assert!(script.effects.contains(&Effect::CommandFailed {
        command: BeltCommand::Speed(kmh(600)),
        outcome: CommandOutcome::OperationFailed,
    }));
    assert_eq!(command_failures(&script.effects), 1);
    assert_eq!(script.stop_writes(), 0);
    // The goal is gone and the view is back at what the machine accepted.
    let reverted = TargetView {
        speed: Some(kmh(550)),
        ..TargetView::default()
    };
    assert_eq!(script.belt.view(), reverted);
    assert!(script.effects.contains(&Effect::Target(reverted)));
    // Not retried for ever, and Start never again on this link.
    script.writes.clear();
    script.elapse(10_000);
    assert_eq!(script.writes, Vec::<Vec<u8>>::new());
    script.intent(Intent::SetSpeed(kmh(700)));
    for _ in 0..10 {
        script.elapse(1000);
    }
    assert!(!script.writes.contains(&vec![0x07]));
}

#[test]
fn every_failing_result_code_is_surfaced() {
    let cases = [
        (0x03, CommandOutcome::InvalidParameter),
        (0x04, CommandOutcome::OperationFailed),
        (0x09, CommandOutcome::UnknownResult(0x09)),
    ];
    for (code, outcome) in cases {
        let mut script = Script::running();
        script.answer = Answer::Result(code);
        script.intent(Intent::SetIncline(percent(20)));
        script.elapse(200);
        assert!(script.effects.contains(&Effect::CommandFailed {
            command: BeltCommand::Incline(percent(20)),
            outcome,
        }));
        assert_eq!(script.belt.view(), TargetView::default());
        assert_eq!(script.belt.mode(), Some(ProductMode::FullControl));
    }
}

#[test]
fn op_code_not_supported_at_run_time_turns_the_axis_into_a_prompt() {
    let mut script = Script::running();
    script.answer = Answer::Result(0x02);
    script.intent(Intent::SetSpeed(kmh(800)));
    script.elapse(200);
    assert!(script.effects.contains(&Effect::CommandFailed {
        command: BeltCommand::Speed(kmh(550)),
        outcome: CommandOutcome::OpCodeNotSupported,
    }));
    assert!(
        script
            .effects
            .contains(&Effect::Mode(ProductMode::InclineControl))
    );
    assert_eq!(script.belt.speed_bounds(), Err(Unavailable::NotSupported));
    // Asked once, never again on this link.
    script.intent(Intent::SetSpeed(kmh(800)));
    script.elapse(5000);
    assert_eq!(script.speed_writes(), vec![550]);
}

#[test]
fn a_machine_that_never_permits_a_speed_is_given_up_after_a_few_tries() {
    let mut script = Script::running();
    script.answer = Answer::Result(0x05);
    script.intent(Intent::SetSpeed(kmh(800)));
    for _ in 0..30 {
        script.elapse(1000);
    }
    let lost = ControlState::Denied(NoControl::NotPermitted);
    assert!(script.effects.contains(&Effect::ControlChanged(lost)));
    assert_eq!(script.speed_writes(), vec![550; 3]);
    let starts = script.writes.iter().filter(|w| **w == [0x07]).count();
    assert_eq!(starts, 1);
    assert_eq!(command_failures(&script.effects), 1);
    assert_eq!(script.stop_writes(), 0);
}

#[test]
fn rule_4_console_change_while_a_write_is_in_flight_wins_over_its_late_success() {
    let mut script = Script::running();
    script.answer = Answer::Silence;
    script.intent(Intent::SetSpeed(kmh(800)));
    script.elapse(200);
    assert_eq!(script.speed_writes(), vec![550]);
    // The console sets 7.00 km/h before the machine answers the app's write.
    script.notify(
        Characteristic::Status,
        &Status::TargetSpeedChanged(700).encode(),
    );
    script.notify(Characteristic::ControlPoint, &[0x80, 0x02, 0x01]);
    assert_eq!(
        script.belt.view(),
        TargetView {
            speed: Some(kmh(700)),
            ..TargetView::default()
        }
    );
    script.answer = Answer::Result(0x01);
    script.elapse(10_000);
    assert_eq!(script.speed_writes(), vec![550]);
}

#[test]
fn zero_increment_from_a_broken_machine_is_handled_on_a_one_unit_grid() {
    let mut script = Script::new(Some(&[100, 0, 0xD0, 0x07, 0, 0]), Some(INCLINE_0_TO_15));
    assert!(
        script
            .belt
            .speed_bounds()
            .is_ok_and(|bounds| bounds.limits().increment_assumed())
    );
    script.data(500);
    script.intent(Intent::SetSpeed(kmh(533)));
    script.elapse(200);
    assert_eq!(script.speed_writes(), vec![533]);
    script.intent(Intent::SetSpeed(kmh(700)));
    for _ in 0..10 {
        script.elapse(1000);
    }
    assert_eq!(script.speed_writes(), vec![533, 583, 633, 683, 700]);
}

#[test]
fn absent_or_inverted_ranges_mean_no_writes_on_that_axis() {
    // No speed range at all; an incline range with minimum above maximum.
    let mut script = Script::new(None, Some(&[50, 0, 0xF6, 0xFF, 5, 0]));
    assert_eq!(
        script.belt.speed_bounds(),
        Err(Unavailable::Range(LimitsError::Absent))
    );
    assert_eq!(
        script.belt.incline_bounds(),
        Err(Unavailable::Range(LimitsError::Inverted))
    );
    assert_eq!(script.belt.mode(), Some(ProductMode::Coach));
    script.data(500);
    script.intent(Intent::SetSpeed(kmh(800)));
    script.intent(Intent::SetIncline(percent(10)));
    script.elapse(5000);
    assert_eq!(script.writes, vec![vec![0x00]]);
    assert!(script.effects.contains(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(800)),
        reason: Refusal::Axis(Unavailable::Range(LimitsError::Absent)),
    }));
}

#[test]
fn pause_that_the_machine_refuses_falls_back_to_holding_the_timer() {
    let mut script = Script::running();
    script.answer = Answer::Result(0x04);
    script.intent(Intent::Pause);
    assert_eq!(script.writes.last(), Some(&vec![0x08, 0x02]));
    assert!(script.effects.contains(&Effect::CommandFailed {
        command: BeltCommand::Pause,
        outcome: CommandOutcome::OperationFailed,
    }));
    assert!(script.effects.contains(&Effect::PauseHoldsTimerOnly));
    script.effects.clear();
    script.intent(Intent::Start);
    assert_eq!(script.effects, vec![Effect::PlanTimer(PlanTimer::Run)]);
}

#[test]
fn stop_that_times_out_falls_back_to_the_ramp_and_the_console() {
    let mut script = Script::running();
    script.intent(Intent::SetSpeed(kmh(550)));
    script.elapse(200);
    script.answer = Answer::Silence;
    script.intent(Intent::StopNow);
    assert_eq!(script.writes.last(), Some(&vec![0x08, 0x01]));
    script.elapse(5000);
    assert!(script.effects.contains(&Effect::CommandFailed {
        command: BeltCommand::Stop,
        outcome: CommandOutcome::Timeout,
    }));
    assert!(script.effects.contains(&Effect::StopOnConsole));
    // The fallback ramp heads for the machine minimum, from the reported 5.00 km/h: what
    // target the machine holds after the unanswered Stop is not known.
    assert_eq!(script.belt.view().speed_goal, Some(kmh(100)));
    assert_eq!(script.speed_writes().last(), Some(&450));
}

// --- a Stop is never lost: the exception to rule 3 -----------------------------------------

/// A machine whose Start, Stop and Pause the app was told not to use.
fn without_machine_commands() -> ControlConfig {
    ControlConfig {
        machine_commands: MachineCommands::Unsupported,
        ..ControlConfig::default()
    }
}

/// A rig whose belt runs at `speed`, with the link dropped and a Stop asked for meanwhile.
fn stop_latched_at(config: SimConfig, control: ControlConfig, speed: u16) -> Rig {
    let mut rig = Rig::with(config, control);
    rig.connect();
    rig.sim.console_start();
    rig.pump();
    rig.run(2000);
    rig.intent(Intent::SetSpeed(kmh(speed)));
    rig.intent(Intent::SetIncline(percent(20)));
    rig.run(40_000);
    assert_eq!(rig.sim.state().speed, speed);
    rig.drop_link();
    rig.clear();
    rig.intent(Intent::Stop);
    assert_eq!(rig.effects, vec![Effect::StopOnConsole]);
    assert_eq!(rig.belt.stop_state(), StopState::Latched);
    rig
}

#[test]
fn stop_latched_while_the_link_is_down_is_sent_on_reconnect_without_confirmation() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    // While the link is down nothing can be sent, however long it takes.
    rig.run(30_000);
    assert_eq!(rig.writes, vec![]);
    assert!(!rig.belt.can_stop_or_slow());

    rig.connect();
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(rig.belt.stop_state(), StopState::InProgress);
    // The machine reports its belt speed with the next Treadmill Data; then Stop goes out.
    rig.run(1000);
    assert_eq!(
        rig.writes,
        vec![
            Request::RequestControl,
            Request::StopOrPause(StopKind::Stop)
        ]
    );
    assert!(rig.saw(&Effect::Stopped));
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    // The confirmation was never given, and nothing but the Stop was written.
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    rig.run(30_000);
    assert_eq!(rig.writes.len(), 2);
}

#[test]
fn latched_stop_without_machine_stop_ramps_down_unconfirmed_and_writes_nothing_else() {
    let mut rig = stop_latched_at(SimConfig::full_control(), without_machine_commands(), 800);
    rig.connect();
    rig.clear();
    // Whatever else is asked for meanwhile still waits for the confirmation (rule 3).
    rig.intent(Intent::SetSpeed(kmh(1500)));
    rig.intent(Intent::SetIncline(percent(50)));
    rig.intent(Intent::Start);
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(1500)),
        reason: Refusal::Stopping,
    }));
    rig.run(30_000);
    let expected: Vec<Request> = (100..=750)
        .rev()
        .step_by(50)
        .map(Request::SetTargetSpeed)
        .collect();
    assert_eq!(rig.writes, expected);
    assert_eq!(rig.unconfirmed_reductions, expected.len());
    assert!(rig.saw(&Effect::StopOnConsole));
    assert_eq!(rig.sim.state().target_speed, 100);
    assert_eq!(rig.sim.state().target_incline, 20);
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    // The stop is done: rule 3 applies in full again.
    rig.clear();
    rig.intent(Intent::SetSpeed(kmh(1500)));
    rig.intent(Intent::Start);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![]);
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::SetSpeed(kmh(1500)),
        reason: Refusal::Gate(GateClosed::AwaitingConfirmation),
    }));
}

#[test]
fn latched_stop_probes_the_machine_stop_first_and_then_ramps_down() {
    // The machine has no Stop, and the app learns that from its answer on the new link.
    let mut rig = stop_latched_at(no_machine_stop(), ControlConfig::default(), 600);
    rig.connect();
    rig.clear();
    rig.run(30_000);
    let mut expected = vec![Request::StopOrPause(StopKind::Stop)];
    expected.extend((100..=550).rev().step_by(50).map(Request::SetTargetSpeed));
    assert_eq!(rig.writes, expected);
    assert!(rig.saw_failure(BeltCommand::Stop, CommandOutcome::OpCodeNotSupported));
    assert!(rig.saw(&Effect::StopOnConsole));
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
}

#[test]
fn latched_stop_finds_the_belt_already_stopped_and_writes_nothing() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    // The user did what the notice said: stopped the belt on the console.
    rig.sim.console_stop();
    rig.run(30_000);
    assert_eq!(rig.sim.state().speed, 0);
    rig.connect();
    rig.run(30_000);
    assert_eq!(rig.writes, vec![Request::RequestControl]);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
}

#[test]
fn stop_during_the_pending_confirmation_without_machine_stop_ramps_down() {
    let mut rig = Rig::with(SimConfig::full_control(), without_machine_commands());
    rig.connect();
    rig.sim.console_start();
    rig.pump();
    rig.run(2000);
    rig.intent(Intent::SetSpeed(kmh(500)));
    rig.run(20_000);
    rig.drop_link();
    // Changed at the machine meanwhile, and back again after the app was told: it asks first.
    rig.sim.console_set_speed(700);
    rig.sim.advance(Duration::from_secs(5));
    rig.connect();
    rig.run(1500);
    rig.sim.console_set_speed(500);
    rig.run(5000);
    rig.clear();
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    rig.intent(Intent::Stop);
    assert!(rig.saw(&Effect::StopOnConsole));
    assert_eq!(rig.belt.stop_state(), StopState::InProgress);
    rig.run(20_000);
    let expected: Vec<Request> = (100..=450)
        .rev()
        .step_by(50)
        .map(Request::SetTargetSpeed)
        .collect();
    assert_eq!(rig.writes, expected);
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
}

#[test]
fn pause_is_not_latched() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(500)));
    rig.run(20_000);
    rig.drop_link();
    rig.clear();
    rig.intent(Intent::Pause);
    assert!(rig.saw(&Effect::PauseHoldsTimerOnly));
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    rig.connect();
    rig.run(30_000);
    assert_eq!(rig.writes, vec![Request::RequestControl]);
    assert_eq!(rig.sim.state().belt, BeltState::Running);
    assert_eq!(rig.sim.state().target_speed, 500);
}

#[test]
fn stop_before_the_first_link_is_not_latched() {
    let mut rig = Rig::new(SimConfig::full_control());
    rig.intent(Intent::Stop);
    assert_eq!(rig.effects, vec![Effect::StopOnConsole]);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    rig.connect();
    rig.sim.console_start();
    rig.pump();
    rig.run(10_000);
    assert_eq!(rig.writes, vec![Request::RequestControl]);
    assert_eq!(rig.belt.gate(), GateState::Open);
    assert_eq!(rig.sim.state().belt, BeltState::Running);
}

#[test]
fn reconnect_offers_no_old_target_to_resume_after_a_latched_stop() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    // Requests made while the Stop is latched are not kept for later either.
    rig.intent(Intent::SetIncline(percent(70)));
    rig.intent(Intent::SetSpeed(kmh(1200)));
    rig.connect();
    rig.run(5000);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    // No old target in any offer. The one thing offered is to set the deck level.
    let offers = offers(&rig.effects);
    assert!(!offers.is_empty());
    for offer in offers {
        assert_eq!(
            offer,
            ReconnectOffer {
                speed: None,
                incline: None,
                level: Some(percent(0)),
            }
        );
    }
    // Confirming with "resume" takes up none of them: the old 8.00 km/h and 2.0 % are gone,
    // and so are the 12.00 km/h and 7.0 % asked for meanwhile.
    rig.clear();
    rig.intent(Intent::ConfirmReconnect { resume: true });
    assert_eq!(rig.belt.gate(), GateState::Open);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![LEVEL]);
    assert_eq!(rig.belt.view().speed_goal, None);
    assert_eq!(rig.belt.view().incline_goal, None);
}

#[test]
fn link_flapping_keeps_the_stop_latched_until_it_is_carried_out() {
    let mut rig = stop_latched_at(SimConfig::full_control(), without_machine_commands(), 800);
    // The link comes and goes before the machine has reported anything.
    for _ in 0..4 {
        rig.connect();
        assert_eq!(rig.belt.stop_state(), StopState::InProgress);
        rig.drop_link();
        assert_eq!(rig.belt.stop_state(), StopState::Latched);
    }
    assert_eq!(rig.speed_writes(), Vec::<u16>::new());
    // It holds long enough for part of the ramp, then drops again mid-ramp.
    rig.connect();
    rig.run(4500);
    let part = rig.speed_writes();
    assert!(!part.is_empty() && part.len() < 14, "{part:?}");
    rig.drop_link();
    assert_eq!(rig.belt.stop_state(), StopState::Latched);
    rig.run(10_000);
    assert_eq!(rig.speed_writes(), part);
    // Back for good: the ramp carries on downwards from where the belt is, unconfirmed.
    rig.connect();
    rig.run(40_000);
    let writes = rig.speed_writes();
    assert!(
        writes.windows(2).all(|pair| pair[1] < pair[0]),
        "{writes:?}"
    );
    assert_eq!(writes.last(), Some(&100));
    assert_eq!(rig.sim.state().target_speed, 100);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(rig.incline_writes(), Vec::<i16>::new());
    assert_eq!(rig.wrote(Request::StartOrResume), 0);
}

#[test]
fn stop_interrupted_by_a_link_loss_is_finished_after_the_reconnect() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(20_000);
    // A gentle stop is under way when the link drops.
    rig.intent(Intent::Stop);
    rig.run(2500);
    rig.drop_link();
    assert!(rig.saw(&Effect::StopOnConsole));
    assert_eq!(rig.belt.stop_state(), StopState::Latched);
    rig.connect();
    rig.clear();
    rig.run(1000);
    // No gentle ramp this time: the machine's Stop at once.
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Stop)]);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
}

#[test]
fn latched_stop_with_unknown_belt_speed_sends_only_the_machine_stop_after_the_wait() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    // Reconnected, but the machine sends no Treadmill Data.
    script.link_up();
    assert_eq!(script.belt.stop_state(), StopState::InProgress);
    script.elapse(1999);
    assert_eq!(script.writes, vec![vec![0x00]]);
    // One past the wait: the machine's Stop goes out blind. It can only stop the belt.
    script.elapse(1);
    assert_eq!(script.writes, vec![vec![0x00], vec![0x08, 0x01]]);
    assert!(script.effects.contains(&Effect::Stopped));
    assert_eq!(script.belt.stop_state(), StopState::Idle);
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
}

#[test]
fn latched_stop_with_unknown_belt_speed_never_writes_a_speed_target() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    // This machine has no Stop of its own.
    script.answer = Answer::Result(0x02);
    script.link_up();
    script.elapse(2000);
    assert_eq!(script.stop_writes(), 1);
    // Without a belt speed there is no ceiling, so no speed is written. While the latch
    // lasts, the Stop is neither repeated nor forgotten.
    script.answer = Answer::Result(0x01);
    for _ in 0..50 {
        script.elapse(1000);
    }
    assert_eq!(script.stop_writes(), 1);
    assert_eq!(script.speed_writes(), Vec::<u16>::new());
    assert_eq!(script.belt.stop_state(), StopState::InProgress);
    assert!(!script.belt.stop_expired());
    // The first report gives the ceiling: the ramp starts below it.
    script.data(800);
    assert_eq!(script.speed_writes(), vec![750]);
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
}

#[test]
fn latched_stop_with_ranges_unreadable_after_the_reconnect() {
    // With a machine Stop: it is sent; no range is needed for it.
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    script.speed_range = None;
    script.link_up();
    assert_eq!(
        script.belt.speed_bounds(),
        Err(Unavailable::Range(LimitsError::Absent))
    );
    script.data(800);
    assert_eq!(script.writes, vec![vec![0x00], vec![0x08, 0x01]]);
    assert!(script.effects.contains(&Effect::Stopped));

    // Without one: no value can be shown to be inside the machine range (rule 2), so nothing
    // is written and the user is sent to the console.
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    script.effects.clear();
    script.speed_range = None;
    script.answer = Answer::Result(0x02);
    script.link_up();
    script.data(800);
    script.answer = Answer::Result(0x01);
    script.elapse(60_000);
    assert_eq!(script.writes, vec![vec![0x00], vec![0x08, 0x01]]);
    assert!(script.effects.contains(&Effect::StopOnConsole));
    assert_eq!(script.belt.stop_state(), StopState::Idle);
}

#[test]
fn duration_max_ticks_while_a_stop_is_carried_out_cause_no_burst() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    // Zero time, however often, changes nothing.
    for _ in 0..10 {
        script.feed(Input::Session(Event::Elapsed(Duration::ZERO)));
    }
    assert_eq!(script.belt.stop_state(), StopState::Latched);
    // After the reconnect the whole of time passes at once. That ends the wait for a report:
    // one blind Stop, which this machine refuses. The expiry does not get in its way.
    script.answer = Answer::Result(0x02);
    script.link_up();
    script.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    assert_eq!(script.writes, vec![vec![0x00], vec![0x08, 0x01]]);
    assert!(!script.belt.stop_expired());
    // Asked again, with the belt speed known: the ramp makes exactly one step per input, each
    // downwards, and is not cut off however much time passes at once.
    script.answer = Answer::Result(0x01);
    script.intent(Intent::Stop);
    script.data(500);
    assert_eq!(script.speed_writes(), vec![450]);
    script.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    assert_eq!(script.speed_writes(), vec![450, 400]);
    script.feed(Input::Session(Event::Elapsed(Duration::ZERO)));
    assert_eq!(script.speed_writes(), vec![450, 400]);
    script.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    assert_eq!(script.speed_writes(), vec![450, 400, 350]);
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
    assert!(!script.belt.stop_expired());
}

// --- the latched Stop expires ----------------------------------------------------------------

#[test]
fn latched_stop_is_carried_out_when_the_link_returns_one_tick_before_the_expiry() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    // 59.9 s with the link down.
    rig.run(59_900);
    assert_eq!(rig.belt.stop_state(), StopState::Latched);
    rig.connect();
    // The first report comes after the 60 s mark. The link was back in time: unchanged.
    rig.run(2000);
    assert_eq!(
        rig.writes,
        vec![
            Request::RequestControl,
            Request::StopOrPause(StopKind::Stop)
        ]
    );
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert!(!rig.belt.stop_expired());
}

#[test]
fn latched_stop_expires_at_sixty_seconds_and_then_nothing_is_written() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    script.effects.clear();
    // One millisecond short of the expiry: still latched.
    script.elapse(59_999);
    assert_eq!(script.belt.stop_state(), StopState::Latched);
    assert!(!script.belt.stop_expired());
    // At 60.000 s it is dropped.
    script.elapse(1);
    assert_eq!(script.belt.stop_state(), StopState::Idle);
    assert!(script.belt.stop_expired());

    // The link returns: a reconnect like any other. Nothing is written for the old Stop.
    script.link_up();
    script.data(800);
    for _ in 0..30 {
        script.elapse(1000);
    }
    assert_eq!(script.writes, vec![vec![0x00]]);
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(script.belt.stop_state(), StopState::Idle);
    // Rule 3 in full, and nothing old to resume.
    assert!(
        script
            .effects
            .contains(&Effect::ConfirmReconnect(ReconnectOffer {
                speed: None,
                incline: None,
                level: None,
            }))
    );
    script.intent(Intent::SetSpeed(kmh(900)));
    script.elapse(5000);
    assert_eq!(script.writes, vec![vec![0x00]]);
    script.intent(Intent::ConfirmReconnect { resume: true });
    script.elapse(1000);
    assert_eq!(script.speed_writes(), vec![850], "only the new request");
}

#[test]
fn latched_stop_expired_long_ago_writes_nothing_on_the_simulated_machine() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    rig.run(60_000);
    assert!(rig.belt.stop_expired());
    rig.run(600_000);
    rig.connect();
    rig.run(30_000);
    assert_eq!(rig.writes, vec![Request::RequestControl]);
    assert_eq!(rig.sim.state().belt, BeltState::Running);
    assert_eq!(rig.sim.state().target_speed, 800);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
}

#[test]
fn link_flapping_does_not_extend_the_expiry() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    // The machine has no Stop and reports no speed: nothing can be written while the link is
    // up, so each short reconnect leaves the Stop waiting.
    script.answer = Answer::Result(0x02);
    for _ in 0..5 {
        script.elapse(9000);
        script.link_up();
        script.elapse(1000);
        script.link_down();
    }
    // 50 s have passed in all; the clock ran through every reconnect.
    assert_eq!(script.belt.stop_state(), StopState::Latched);
    script.elapse(9999);
    assert!(!script.belt.stop_expired());
    script.elapse(1);
    assert!(script.belt.stop_expired());
    assert_eq!(script.belt.stop_state(), StopState::Idle);
    assert_eq!(script.speed_writes(), Vec::<u16>::new());
    script.answer = Answer::Result(0x01);
    script.link_up();
    script.data(800);
    script.elapse(10_000);
    assert_eq!(script.speed_writes(), Vec::<u16>::new());
}

#[test]
fn holding_stop_again_while_the_link_is_down_latches_it_for_a_fresh_minute() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    rig.run(50_000);
    rig.intent(Intent::Stop);
    // 100 s after the first Stop, 50 s after the second: still latched.
    rig.run(50_000);
    assert_eq!(rig.belt.stop_state(), StopState::Latched);
    rig.connect();
    rig.run(1000);
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 1);

    // And after an expiry, a new Stop is a new latch.
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    rig.run(70_000);
    assert!(rig.belt.stop_expired());
    rig.intent(Intent::Stop);
    assert!(!rig.belt.stop_expired());
    assert_eq!(rig.belt.stop_state(), StopState::Latched);
    rig.run(59_900);
    rig.connect();
    rig.run(1000);
    assert_eq!(rig.wrote(Request::StopOrPause(StopKind::Stop)), 1);
}

#[test]
fn latched_stop_expires_while_the_confirmation_is_pending_and_nothing_can_be_written() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    script.elapse(10_000);
    // Reconnected in time, but the machine has no Stop and reports no belt speed.
    script.answer = Answer::Result(0x02);
    script.link_up();
    script.elapse(2000);
    assert_eq!(script.stop_writes(), 1);
    script.answer = Answer::Result(0x01);
    script.elapse(47_999);
    assert_eq!(script.belt.stop_state(), StopState::InProgress);
    script.elapse(1);
    // 60 s after the latch: dropped. The first report comes too late to start a ramp.
    assert!(script.belt.stop_expired());
    assert_eq!(script.belt.stop_state(), StopState::Idle);
    script.data(800);
    script.elapse(30_000);
    assert_eq!(script.speed_writes(), Vec::<u16>::new());
    assert_eq!(script.belt.gate(), GateState::AwaitingConfirmation);
}

#[test]
fn stop_that_is_being_written_is_not_cut_off_by_the_expiry() {
    // A slow ramp on a machine without Stop: 20.00 km/h down to 1.00 in steps of 0.10.
    let slow = ControlConfig {
        targets: TargetConfig {
            ramp: crate::control::targets::RampConfig {
                step: std::num::NonZeroU16::MIN.saturating_add(9),
                interval: Duration::from_secs(1),
            },
            ..TargetConfig::default()
        },
        ..without_machine_commands()
    };
    let mut rig = Rig::with(SimConfig::full_control(), slow);
    rig.connect();
    rig.intent(Intent::SetCaps(caps(2000, 100)));
    rig.sim.console_start();
    rig.pump();
    rig.sim.console_set_speed(2000);
    rig.pump();
    rig.run(60_000);
    assert_eq!(rig.sim.state().speed, 2000);
    rig.drop_link();
    rig.intent(Intent::Stop);
    rig.run(30_000);
    rig.connect();
    rig.clear();
    // The ramp takes about 190 s, far past the 60 s: it runs to the end.
    rig.run(250_000);
    assert_eq!(rig.speed_writes().len(), 190);
    assert_eq!(rig.sim.state().target_speed, 100);
    assert!(!rig.belt.stop_expired());
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
}

#[test]
fn duration_max_tick_expires_a_waiting_latched_stop_without_overflow() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    script.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    assert!(script.belt.stop_expired());
    assert_eq!(script.belt.stop_state(), StopState::Idle);
    script.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    script.link_up();
    script.data(800);
    script.feed(Input::Session(Event::Elapsed(Duration::MAX)));
    assert_eq!(script.writes, vec![vec![0x00]]);
}

#[test]
fn unconfirmed_ramp_ends_when_the_belt_is_slower_than_the_next_step() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    script.answer = Answer::Result(0x02);
    script.link_up();
    script.elapse(2000);
    script.answer = Answer::Result(0x01);
    script.writes.clear();
    script.data(800);
    assert_eq!(script.speed_writes(), vec![750]);
    // The belt slows down faster than the ramp, for a reason the app does not know. The next
    // step, 7.00 km/h, would be above the belt speed: the gate refuses it and the ramp ends.
    script.data(300);
    script.elapse(1000);
    script.elapse(60_000);
    assert_eq!(script.speed_writes(), vec![750]);
    assert_eq!(script.belt.stop_state(), StopState::Idle);
}

#[test]
fn can_stop_or_slow_follows_what_the_machine_takes() {
    let rig = Rig::connected(SimConfig::full_control());
    assert!(rig.belt.can_stop_or_slow());
    let rig = Rig::connected(SimConfig::data_only());
    assert!(!rig.belt.can_stop_or_slow());
    let rig = Rig::new(SimConfig::full_control());
    assert!(!rig.belt.can_stop_or_slow());
    // Speed targets only, no machine Stop: the belt can still be slowed.
    let mut rig = Rig::with(SimConfig::full_control(), without_machine_commands());
    rig.connect();
    assert!(rig.belt.can_stop_or_slow());
    // Incline only and no machine Stop: nothing the app sends would slow the belt.
    let mut rig = Rig::with(SimConfig::incline_only(), without_machine_commands());
    rig.connect();
    assert!(!rig.belt.can_stop_or_slow());
}

// --- the deck is set level after a Stop ---------------------------------------------------

const STOP: Request = Request::StopOrPause(StopKind::Stop);
const LEVEL: Request = Request::SetTargetInclination(0);

/// A rig whose belt runs at 8.00 km/h on a deck at 5.0 %, both set by the app.
fn running_on_an_incline(config: SimConfig, control: ControlConfig) -> Rig {
    let mut rig = Rig::with(config, control);
    rig.connect();
    rig.sim.console_start();
    rig.pump();
    rig.run(2000);
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.intent(Intent::SetIncline(percent(50)));
    rig.run(40_000);
    assert_eq!(rig.sim.state().speed, 800);
    assert_eq!(rig.sim.state().incline, 50);
    rig.clear();
    rig
}

fn with_incline_range(minimum: i16, maximum: i16) -> SimConfig {
    let Ok(inclination_range) = InclinationRange::new(minimum, maximum, 5) else {
        unreachable!("test range is valid")
    };
    SimConfig {
        inclination_range,
        ..SimConfig::full_control()
    }
}

fn level_failures(effects: &[Effect]) -> Vec<CommandOutcome> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::LevelFailed { outcome, .. } => Some(*outcome),
            _ => None,
        })
        .collect()
}

fn command_failures(effects: &[Effect]) -> usize {
    effects
        .iter()
        .filter(|effect| matches!(effect, Effect::CommandFailed { .. }))
        .count()
}

#[test]
fn stop_from_an_incline_writes_the_stop_and_then_sets_the_deck_level() {
    let mut rig = running_on_an_incline(SimConfig::full_control(), ControlConfig::default());
    rig.intent(Intent::Stop);
    rig.run(30_000);
    // The gentle ramp, the machine's Stop, and only after its answer the incline target.
    let mut expected: Vec<Request> = (400..=750)
        .rev()
        .step_by(50)
        .map(Request::SetTargetSpeed)
        .collect();
    expected.push(STOP);
    expected.push(LEVEL);
    assert_eq!(rig.writes, expected);
    assert!(rig.saw(&Effect::Stopped));
    assert_eq!(command_failures(&rig.effects), 0);
    assert_eq!(level_failures(&rig.effects), vec![]);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    // The machine took the target and the deck went down.
    assert_eq!(rig.belt.view().incline, Some(percent(0)));
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.sim.state().target_incline, 0);
    assert_eq!(rig.sim.state().incline, 0);
}

#[test]
fn stop_sequence_is_the_same_with_and_without_the_levelling_apart_from_the_incline_write() {
    // Every write with the 100 ms tick it was made in, and what the stop reported.
    fn sequence(
        config: SimConfig,
        intent: Intent,
        level_after_stop: bool,
    ) -> (Vec<(usize, Request)>, Vec<Effect>) {
        let control = ControlConfig {
            level_after_stop,
            ..ControlConfig::default()
        };
        let mut rig = running_on_an_incline(config, control);
        let mut writes = Vec::new();
        rig.intent(intent);
        for tick in 0..400 {
            if tick == 300 {
                // For the machine without its own Stop: the user stops on the console.
                rig.sim.console_stop();
                rig.pump();
            }
            writes.extend(rig.writes.drain(..).map(|request| (tick, request)));
            rig.advance(Duration::from_millis(100));
        }
        writes.extend(rig.writes.drain(..).map(|request| (400, request)));
        let reported = rig
            .effects
            .iter()
            .filter(|effect| {
                matches!(
                    effect,
                    Effect::Stopped
                        | Effect::StopOnConsole
                        | Effect::CommandFailed { .. }
                        | Effect::NotWritten { .. }
                        | Effect::LevelFailed { .. }
                )
            })
            .cloned()
            .collect();
        (writes, reported)
    }

    for (config, intent) in [
        (SimConfig::full_control(), Intent::Stop),
        (SimConfig::full_control(), Intent::StopNow),
        (no_machine_stop(), Intent::Stop),
    ] {
        let (without, reported_without) = sequence(config, intent, false);
        let (with, reported_with) = sequence(config, intent, true);
        assert!(
            without
                .iter()
                .all(|(_, request)| !matches!(request, Request::SetTargetInclination(_))),
            "{intent:?}: no incline write without the levelling"
        );
        assert!(without.iter().any(|(_, request)| *request == STOP));
        // The one added write is the last one: nothing of the stop comes after it.
        assert_eq!(with.last().map(|(_, request)| *request), Some(LEVEL));
        let mut rest = with.clone();
        rest.pop();
        // Same writes, same order, each in the same tick: the stop is not held back.
        assert_eq!(rest, without, "{intent:?}");
        assert_eq!(reported_with, reported_without, "{intent:?}");
    }
}

#[test]
fn pause_keeps_the_incline() {
    let mut rig = running_on_an_incline(SimConfig::full_control(), ControlConfig::default());
    rig.intent(Intent::Pause);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![Request::StopOrPause(StopKind::Pause)]);
    assert_eq!(rig.sim.state().belt, BeltState::Paused);
    assert_eq!(rig.sim.state().target_incline, 50);
    assert_eq!(rig.sim.state().incline, 50);
    assert_eq!(rig.belt.view().incline, Some(percent(50)));
}

#[test]
fn latched_stop_reduces_the_speed_and_levels_nothing_before_the_confirmation_or_if_declined() {
    // The deck is at 2.0 %. The Stop was asked for with the link down.
    let mut rig = stop_latched_at(SimConfig::full_control(), without_machine_commands(), 800);
    rig.connect();
    rig.run(30_000);
    // The exception to rule 3 as it was: the speed comes down unconfirmed, and nothing else.
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(rig.unconfirmed_reductions, 14);
    assert_eq!(rig.speed_writes().last(), Some(&100));
    assert_eq!(rig.incline_writes(), vec![]);
    // The belt is stopped on the console, and still nothing is written, however long the
    // confirmation is left unanswered. Levelling is offered, no more.
    rig.sim.console_stop();
    rig.pump();
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
    assert_eq!(
        offers(&rig.effects).last().map(|offer| offer.level),
        Some(Some(percent(0)))
    );
    // The user declines: the gate is open, and no incline is written for that Stop.
    rig.intent(Intent::ConfirmReconnect { resume: false });
    assert_eq!(rig.belt.gate(), GateState::Open);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
    assert_eq!(rig.sim.state().target_incline, 20);
    assert_eq!(level_failures(&rig.effects), vec![]);
}

#[test]
fn stop_interrupted_by_a_link_loss_is_finished_after_the_reconnect_and_levels_only_if_confirmed() {
    let mut rig = running_on_an_incline(SimConfig::full_control(), ControlConfig::default());
    // Asked for with the gate open; the link drops during the gentle ramp.
    rig.intent(Intent::Stop);
    rig.run(1000);
    rig.drop_link();
    rig.clear();
    rig.connect();
    rig.run(5000);
    assert_eq!(rig.writes, vec![Request::RequestControl, STOP]);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    // The levelling that the open gate had armed did not survive the link. It is offered.
    rig.run(30_000);
    assert_eq!(rig.writes, vec![Request::RequestControl, STOP]);
    assert_eq!(rig.sim.state().target_incline, 50);
    assert_eq!(
        offers(&rig.effects).last().map(|offer| offer.level),
        Some(Some(percent(0)))
    );
    rig.intent(Intent::ConfirmReconnect { resume: true });
    rig.run(30_000);
    assert_eq!(rig.writes, vec![Request::RequestControl, STOP, LEVEL]);
    assert_eq!(rig.sim.state().incline, 0);
}

#[test]
fn machine_without_incline_control_gets_no_incline_write_after_a_stop() {
    let config = SimConfig {
        inclination_target: Support::Refused(ResultCode::OpCodeNotSupported),
        ..SimConfig::full_control()
    };
    let mut rig = Rig::running(config);
    assert_eq!(rig.belt.mode(), Some(ProductMode::SpeedControl));
    // The deck was raised on the console.
    rig.sim.console_set_incline(50);
    rig.pump();
    rig.run(12_000);
    assert_eq!(rig.sim.state().incline, 50);
    rig.clear();
    rig.intent(Intent::StopNow);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![STOP]);
    assert!(rig.saw(&Effect::Stopped));
    assert_eq!(level_failures(&rig.effects), vec![]);
    assert_eq!(rig.sim.state().incline, 50);
}

#[test]
fn machine_minimum_above_zero_is_the_level_that_is_written() {
    // 1.0 to 15.0 %: there is no 0.0 % on this machine.
    let mut rig = running_on_an_incline(with_incline_range(10, 150), ControlConfig::default());
    rig.intent(Intent::StopNow);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![STOP, Request::SetTargetInclination(10)]);
    assert_eq!(rig.sim.state().incline, 10);
    assert_eq!(level_failures(&rig.effects), vec![]);
}

#[test]
fn range_with_declines_is_levelled_to_zero_not_to_its_minimum() {
    // -3.0 to 15.0 %.
    let mut rig = running_on_an_incline(with_incline_range(-30, 150), ControlConfig::default());
    rig.intent(Intent::StopNow);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![STOP, LEVEL]);
    assert_eq!(rig.sim.state().incline, 0);
}

#[test]
fn deck_that_is_level_already_gets_no_write() {
    // The app never set an incline and the machine reports 0.0 %.
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::StopNow);
    rig.run(10_000);
    assert_eq!(rig.writes, vec![STOP]);

    // The machine holds the target 0.0 % already; the deck is still on its way down.
    let mut rig = running_on_an_incline(SimConfig::full_control(), ControlConfig::default());
    rig.intent(Intent::SetIncline(percent(0)));
    rig.run(2000);
    assert!(rig.sim.state().incline > 0);
    rig.clear();
    rig.intent(Intent::StopNow);
    rig.run(10_000);
    assert_eq!(rig.writes, vec![STOP]);
    assert_eq!(rig.sim.state().target_incline, 0);
}

#[test]
fn deck_of_unknown_incline_is_set_level() {
    // The machine reports no incline and the app set none: the target is written.
    let mut script = Script::running();
    script.intent(Intent::StopNow);
    script.elapse(10_000);
    assert_eq!(script.writes[1..], [vec![0x08, 0x01], vec![0x03, 0, 0]]);
    assert_eq!(script.belt.view().incline, Some(percent(0)));
}

/// A scripted machine at 5.00 km/h whose deck the app has set to 5.0 %.
fn script_on_an_incline() -> Script {
    let mut script = Script::running();
    script.intent(Intent::SetIncline(percent(50)));
    script.elapse(200);
    assert_eq!(script.writes.last(), Some(&vec![0x03, 50, 0]));
    assert_eq!(script.belt.view().incline, Some(percent(50)));
    script.writes.clear();
    script.effects.clear();
    script
}

#[test]
fn incline_write_refused_after_the_stop_is_reported_once_and_the_stop_stands() {
    for (code, outcome) in [
        (0x02, CommandOutcome::OpCodeNotSupported),
        (0x03, CommandOutcome::InvalidParameter),
        (0x04, CommandOutcome::OperationFailed),
    ] {
        let mut script = script_on_an_incline();
        script.incline_answer = Some(Answer::Result(code));
        script.intent(Intent::StopNow);
        script.elapse(30_000);
        // The Stop, then one attempt to level the deck. It is not repeated.
        assert_eq!(script.writes, [vec![0x08, 0x01], vec![0x03, 0, 0]]);
        // The run ended cleanly: the stop is confirmed and no command is reported as failed.
        assert!(script.effects.contains(&Effect::Stopped));
        assert_eq!(command_failures(&script.effects), 0);
        assert!(!script.effects.contains(&Effect::StopOnConsole));
        assert_eq!(script.belt.stop_state(), StopState::Idle);
        assert_eq!(
            script
                .effects
                .iter()
                .find(|effect| matches!(effect, Effect::LevelFailed { .. })),
            Some(&Effect::LevelFailed {
                incline: percent(0),
                outcome,
            })
        );
        assert_eq!(level_failures(&script.effects), vec![outcome]);
        // The shown target is what the machine last accepted (rule 7), and the answer of a
        // stopped machine does not take incline control away for the next run.
        assert_eq!(script.belt.view().incline, Some(percent(50)));
        assert!(script.belt.incline_bounds().is_ok());
        assert_eq!(script.belt.mode(), Some(ProductMode::FullControl));
    }
}

#[test]
fn incline_write_unanswered_after_the_stop_times_out_quietly() {
    let mut script = script_on_an_incline();
    script.incline_answer = Some(Answer::Silence);
    script.intent(Intent::StopNow);
    assert!(script.effects.contains(&Effect::Stopped));
    script.elapse(999);
    assert_eq!(level_failures(&script.effects), vec![]);
    script.elapse(1);
    assert_eq!(
        level_failures(&script.effects),
        vec![CommandOutcome::Timeout]
    );
    // The deck may be on its way to level or not: the incline of the run is not shown any more.
    assert_eq!(script.belt.view().incline, None);
    script.elapse(30_000);
    assert_eq!(script.writes, [vec![0x08, 0x01], vec![0x03, 0, 0]]);
    assert_eq!(command_failures(&script.effects), 0);
}

#[test]
fn stop_asked_for_while_the_level_write_is_unanswered_is_the_next_write() {
    let mut script = script_on_an_incline();
    script.incline_answer = Some(Answer::Silence);
    script.intent(Intent::StopNow);
    assert_eq!(script.writes, [vec![0x08, 0x01], vec![0x03, 0, 0]]);
    // The belt is started on the console while the machine still owes the answer.
    script.notify(Characteristic::Status, &[0x04]);
    script.data(500);
    script.intent(Intent::StopNow);
    // The Stop does not wait for the answer or the timeout: it is written at once.
    assert_eq!(script.writes[2], vec![0x08, 0x01]);
    assert_eq!(script.stop_writes(), 2);
}

#[test]
fn machine_without_its_own_stop_is_levelled_when_the_belt_is_stopped_on_the_console() {
    let mut rig = running_on_an_incline(no_machine_stop(), ControlConfig::default());
    rig.intent(Intent::Stop);
    rig.run(30_000);
    // Ramped down to the minimum; the belt still runs, and the deck stays where it is.
    assert!(rig.saw(&Effect::StopOnConsole));
    assert_eq!(rig.sim.state().belt, BeltState::Running);
    assert_eq!(rig.sim.state().target_speed, 100);
    assert_eq!(rig.incline_writes(), vec![]);
    rig.clear();
    rig.sim.console_stop();
    rig.pump();
    assert_eq!(rig.writes, vec![LEVEL]);
    rig.run(15_000);
    assert_eq!(rig.sim.state().incline, 0);
    assert_eq!(rig.writes, vec![LEVEL]);
}

#[test]
fn incline_asked_for_after_the_stop_replaces_the_levelling() {
    let mut rig = running_on_an_incline(no_machine_stop(), ControlConfig::default());
    rig.intent(Intent::Stop);
    rig.run(30_000);
    rig.clear();
    rig.intent(Intent::SetIncline(percent(30)));
    rig.run(1000);
    rig.sim.console_stop();
    rig.pump();
    rig.run(15_000);
    assert_eq!(rig.incline_writes(), vec![30]);
    assert_eq!(rig.sim.state().target_incline, 30);
}

#[test]
fn rule_4_console_incline_change_after_the_stop_is_not_overwritten_by_the_levelling() {
    let mut rig = running_on_an_incline(no_machine_stop(), ControlConfig::default());
    rig.intent(Intent::Stop);
    rig.run(30_000);
    rig.clear();
    rig.sim.console_set_incline(80);
    rig.pump();
    rig.sim.console_stop();
    rig.pump();
    rig.run(15_000);
    assert_eq!(rig.writes, vec![]);
    assert_eq!(rig.sim.state().target_incline, 80);
}

#[test]
fn levelling_goes_through_the_gate_and_never_through_the_reduce_only_path() {
    let controller = CONTROLLER;
    let level = controller
        .split("fn level_deck(&mut self) -> bool {")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .unwrap_or("");
    assert_eq!(
        level
            .matches("self.authorized(BeltWrite::Incline(level))")
            .count(),
        1
    );
    assert!(!level.contains("authorize_reduction"));
    assert!(!level.contains("submit"));
    // The reduce-only path is still entered at one site, with a speed.
    assert_eq!(controller.matches(".authorize_reduction(").count(), 1);
    assert_eq!(controller.matches("BeltWrite::Incline(").count(), 2);
}

// --- after a latched Stop the levelling is offered, and written only once confirmed ---------

/// Every reconnect offer the app was told, in order.
fn offers(effects: &[Effect]) -> Vec<ReconnectOffer> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            Effect::ConfirmReconnect(offer) => Some(*offer),
            _ => None,
        })
        .collect()
}

/// Whether levelling the deck is offered, by the offer the app was told last.
fn level_offered(rig: &Rig) -> Option<Incline> {
    let offers = offers(&rig.effects);
    let Some(last) = offers.last() else {
        unreachable!("no reconnect offer was made")
    };
    last.level
}

const CONFIRM: Intent = Intent::ConfirmReconnect { resume: true };

/// A Stop held with the link down was carried out on the reconnect: the belt is stopped, the
/// deck is still at 2.0 %, and the confirmation is pending.
fn stopped_by_a_latched_stop() -> Rig {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    rig.connect();
    rig.run(5000);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert_eq!(rig.sim.state().incline, 20);
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    assert_eq!(rig.incline_writes(), vec![]);
    assert_eq!(level_offered(&rig), Some(percent(0)));
    rig.clear();
    rig
}

#[test]
fn levelling_offered_after_a_latched_stop_is_written_once_after_the_confirmation() {
    let mut rig = stopped_by_a_latched_stop();
    // Unanswered, nothing happens.
    rig.run(60_000);
    assert_eq!(rig.writes, vec![]);
    rig.intent(CONFIRM);
    assert_eq!(rig.belt.gate(), GateState::Open);
    // Exactly one incline write, at once: the belt is stopped already.
    assert_eq!(rig.writes, vec![LEVEL]);
    rig.run(60_000);
    assert_eq!(rig.writes, vec![LEVEL]);
    assert_eq!(rig.sim.state().incline, 0);
    assert_eq!(rig.belt.view().incline, Some(percent(0)));
    assert_eq!(level_failures(&rig.effects), vec![]);
    assert_eq!(command_failures(&rig.effects), 0);
}

#[test]
fn levelling_confirmed_while_the_stop_is_in_progress_waits_until_the_belt_is_stopped() {
    // No machine Stop: the latched Stop ramps down to the machine minimum.
    let mut rig = stop_latched_at(SimConfig::full_control(), without_machine_commands(), 800);
    rig.connect();
    rig.run(3000);
    assert_eq!(rig.belt.stop_state(), StopState::InProgress);
    assert_eq!(level_offered(&rig), Some(percent(0)));
    rig.intent(CONFIRM);
    assert_eq!(rig.belt.gate(), GateState::Open);
    // The ramp goes on to its end, one step at a time, and nothing else is written: not
    // during the ramp, and not while the belt still runs at the minimum.
    rig.run(60_000);
    assert_eq!(rig.belt.stop_state(), StopState::Idle);
    assert_eq!(rig.speed_writes().last(), Some(&100));
    assert_eq!(rig.sim.state().belt, BeltState::Running);
    assert_eq!(rig.incline_writes(), vec![]);
    // The user stops the belt on the console: now the deck is set level, once.
    rig.clear();
    rig.sim.console_stop();
    rig.pump();
    assert_eq!(rig.writes, vec![LEVEL]);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![LEVEL]);
}

#[test]
fn levelling_is_not_offered_after_the_latched_stop_expired() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    rig.run(60_000);
    assert!(rig.belt.stop_expired());
    rig.clear();
    rig.connect();
    rig.run(5000);
    // The Stop was dropped: the belt runs, maybe on purpose, and the deck is left alone.
    assert_eq!(rig.sim.state().belt, BeltState::Running);
    assert!(
        offers(&rig.effects)
            .iter()
            .all(|offer| offer.level.is_none())
    );
    // Not even once the belt is stopped by hand and the user confirms with "resume".
    rig.sim.console_stop();
    rig.pump();
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
    assert_eq!(rig.sim.state().target_incline, 20);
}

#[test]
fn levelling_confirmed_for_a_stop_that_then_expires_is_dropped() {
    let mut script = Script::running();
    script.link_down();
    script.intent(Intent::Stop);
    // No Stop of its own and no belt speed reported: the Stop keeps waiting with the link up.
    script.answer = Answer::Result(0x02);
    script.link_up();
    script.elapse(2000);
    script.answer = Answer::Result(0x01);
    assert_eq!(script.belt.stop_state(), StopState::InProgress);
    script.intent(CONFIRM);
    assert_eq!(script.belt.gate(), GateState::Open);
    // 60 s after the Stop was held it expires, one millisecond after it had not.
    script.elapse(57_999);
    assert!(!script.belt.stop_expired());
    script.elapse(1);
    assert!(script.belt.stop_expired());
    // The belt is reported standing later: no incline is written for the dropped Stop.
    script.data(0);
    script.elapse(30_000);
    assert!(
        !script
            .writes
            .iter()
            .any(|value| value.first() == Some(&0x03))
    );
}

#[test]
fn link_lost_while_the_stop_is_still_latched_keeps_the_levelling_on_offer() {
    let mut rig = stop_latched_at(SimConfig::full_control(), ControlConfig::default(), 800);
    // The link returns and is gone again before the machine reported anything.
    rig.connect();
    assert_eq!(level_offered(&rig), Some(percent(0)));
    rig.drop_link();
    assert_eq!(rig.belt.stop_state(), StopState::Latched);
    rig.clear();
    rig.connect();
    rig.run(5000);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert_eq!(level_offered(&rig), Some(percent(0)));
    assert_eq!(rig.incline_writes(), vec![]);
    rig.intent(CONFIRM);
    assert_eq!(rig.incline_writes(), vec![0]);
}

#[test]
fn link_lost_after_the_stop_was_carried_out_ends_the_offer() {
    let mut rig = stopped_by_a_latched_stop();
    rig.drop_link();
    rig.connect();
    rig.run(5000);
    // A second reconnect, never confirmed. What the machine did meanwhile is not known:
    // nothing is offered for the old Stop, and confirming writes nothing.
    assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation);
    assert!(
        offers(&rig.effects)
            .iter()
            .all(|offer| offer.level.is_none())
    );
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
    assert_eq!(rig.sim.state().target_incline, 20);
}

#[test]
fn link_lost_after_the_confirmation_drops_the_levelling_that_was_not_written_yet() {
    let mut rig = stop_latched_at(SimConfig::full_control(), without_machine_commands(), 800);
    rig.connect();
    rig.run(30_000);
    // Ramped down, confirmed, but the belt still runs at the minimum: nothing written yet.
    rig.intent(CONFIRM);
    assert_eq!(rig.incline_writes(), vec![]);
    rig.drop_link();
    rig.clear();
    rig.connect();
    rig.sim.console_stop();
    rig.run(5000);
    // Not written on the next link, and not offered there again.
    assert!(
        offers(&rig.effects)
            .iter()
            .all(|offer| offer.level.is_none())
    );
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
}

#[test]
fn levelling_is_not_offered_when_the_machine_reports_the_deck_level() {
    let mut rig = Rig::running(SimConfig::full_control());
    rig.intent(Intent::SetSpeed(kmh(800)));
    rig.run(20_000);
    rig.drop_link();
    rig.intent(Intent::Stop);
    rig.clear();
    rig.connect();
    // Until the machine has said where the deck is, it is not known to be level.
    assert_eq!(level_offered(&rig), Some(percent(0)));
    rig.run(5000);
    // It reports 0.0 %: the offer is taken back.
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert_eq!(level_offered(&rig), None);
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
}

#[test]
fn levelling_is_not_offered_on_a_machine_without_incline_control() {
    let config = SimConfig {
        inclination_target: Support::Refused(ResultCode::OpCodeNotSupported),
        ..SimConfig::full_control()
    };
    let mut rig = Rig::running(config);
    rig.sim.console_set_incline(50);
    rig.pump();
    rig.run(12_000);
    assert_eq!(rig.sim.state().incline, 50);
    rig.drop_link();
    rig.intent(Intent::Stop);
    rig.clear();
    rig.connect();
    rig.run(5000);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert!(
        offers(&rig.effects)
            .iter()
            .all(|offer| offer.level.is_none())
    );
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
    assert_eq!(rig.sim.state().incline, 50);
}

#[test]
fn levelling_is_not_offered_when_the_setting_is_off() {
    let control = ControlConfig {
        level_after_stop: false,
        ..ControlConfig::default()
    };
    let mut rig = stop_latched_at(SimConfig::full_control(), control, 800);
    rig.clear();
    rig.connect();
    rig.run(5000);
    assert_eq!(rig.sim.state().belt, BeltState::Stopped);
    assert!(
        offers(&rig.effects)
            .iter()
            .all(|offer| offer.level.is_none())
    );
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
}

#[test]
fn rule_4_belt_started_on_the_console_before_the_confirmation_withdraws_the_offer() {
    let mut rig = stopped_by_a_latched_stop();
    rig.sim.console_start();
    rig.pump();
    assert_eq!(level_offered(&rig), None);
    // Stopped again by hand: the offer belonged to the Stop that is over, and stays gone.
    rig.sim.console_stop();
    rig.pump();
    rig.run(5000);
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.incline_writes(), vec![]);
    assert_eq!(rig.sim.state().target_incline, 20);
}

#[test]
fn rule_4_console_incline_change_before_the_confirmation_withdraws_the_offer() {
    let mut rig = stopped_by_a_latched_stop();
    rig.sim.console_set_incline(80);
    rig.pump();
    assert_eq!(level_offered(&rig), None);
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![]);
    assert_eq!(rig.sim.state().target_incline, 80);
}

#[test]
fn start_asked_for_before_the_confirmation_withdraws_the_offer() {
    let mut rig = stopped_by_a_latched_stop();
    rig.intent(Intent::Start);
    assert!(rig.saw(&Effect::NotWritten {
        intent: Intent::Start,
        reason: Refusal::Gate(GateClosed::AwaitingConfirmation),
    }));
    assert_eq!(level_offered(&rig), None);
    rig.intent(CONFIRM);
    rig.run(30_000);
    assert_eq!(rig.writes, vec![]);
}

#[test]
fn incline_asked_for_before_the_confirmation_is_offered_in_place_of_the_levelling() {
    let mut rig = stopped_by_a_latched_stop();
    rig.intent(Intent::SetIncline(percent(30)));
    let offers = offers(&rig.effects);
    let Some(offer) = offers.last() else {
        unreachable!("the request changes the offer")
    };
    assert_eq!(offer.level, None);
    assert_eq!(
        offer.incline.map(|incline| incline.target.incline()),
        Some(percent(30))
    );
    rig.intent(CONFIRM);
    rig.run(30_000);
    // The one thing that was shown is the one thing written.
    assert_eq!(rig.writes, vec![Request::SetTargetInclination(30)]);
}

#[test]
fn levelling_refused_after_the_confirmation_is_reported_once_and_not_repeated() {
    let mut script = script_on_an_incline();
    script.link_down();
    script.intent(Intent::Stop);
    script.writes.clear();
    script.link_up();
    script.data(500);
    assert_eq!(script.writes, [vec![0x00], vec![0x08, 0x01]]);
    assert!(script.effects.contains(&Effect::Stopped));
    // The machine has not said where the deck is on this link: levelling is offered.
    assert_eq!(
        offers(&script.effects).last().map(|offer| offer.level),
        Some(Some(percent(0)))
    );
    script.incline_answer = Some(Answer::Result(0x04));
    script.intent(CONFIRM);
    script.elapse(30_000);
    assert_eq!(
        script.writes,
        [vec![0x00], vec![0x08, 0x01], vec![0x03, 0, 0]]
    );
    assert_eq!(
        level_failures(&script.effects),
        vec![CommandOutcome::OperationFailed]
    );
    assert_eq!(command_failures(&script.effects), 0);
}

#[test]
fn no_incline_is_written_before_the_confirmation_whatever_is_offered_or_asked_for() {
    for control in [ControlConfig::default(), without_machine_commands()] {
        let mut rig = stop_latched_at(SimConfig::full_control(), control, 800);
        rig.connect();
        let mut offered = false;
        // Everything but the confirmation, with time passing in between.
        for round in 0..9 {
            rig.run(4000);
            offered |= offers(&rig.effects)
                .iter()
                .any(|offer| offer.level.is_some());
            match round {
                0 => rig.intent(Intent::Stop),
                1 => {
                    rig.sim.console_stop();
                    rig.pump();
                }
                2 => rig.intent(Intent::StopNow),
                3 => rig.intent(Intent::SetCaps(caps(1500, 150))),
                4 => rig.intent(Intent::RequestControl),
                5 => {
                    rig.drop_link();
                    rig.intent(Intent::Stop);
                    rig.connect();
                }
                6 => rig.intent(Intent::SetIncline(percent(0))),
                7 => rig.intent(Intent::SetSpeed(kmh(600))),
                _ => rig.intent(Intent::Start),
            }
            assert_eq!(rig.belt.gate(), GateState::AwaitingConfirmation, "{round}");
            assert_eq!(rig.incline_writes(), vec![], "round {round}");
        }
        rig.run(60_000);
        assert!(offered, "the levelling was on offer meanwhile");
        assert_eq!(rig.incline_writes(), vec![]);
        assert_eq!(rig.wrote(Request::StartOrResume), 0);
        assert_eq!(rig.sim.state().target_incline, 20);
    }
}

#[test]
fn levelling_after_a_latched_stop_is_armed_only_by_the_confirmation_and_due_only_with_the_gate_open()
 {
    let controller = CONTROLLER;
    // One place arms the levelling outright, and it lies behind the gate's `confirm`, in the
    // arm that handles the user's answer.
    assert_eq!(controller.matches("self.level_armed = true;").count(), 1);
    let answer = controller
        .split("Intent::ConfirmReconnect { resume } => {")
        .nth(1)
        .and_then(|rest| rest.split("Intent::RequestControl =>").next())
        .unwrap_or("");
    let confirmed = answer
        .split("match self.gate.confirm(resume) {")
        .nth(1)
        .and_then(|rest| rest.split("None => fx.push").next())
        .unwrap_or("");
    assert!(confirmed.contains("if resume && level {\n"));
    assert_eq!(confirmed.matches("self.level_armed = true;").count(), 1);
    // The offer flag leads to a write nowhere else: it is read by `offer` and by the link
    // loss that carries it over, and that is all.
    assert_eq!(controller.matches("if self.level_offer").count(), 1);
    assert!(controller.contains("if self.level_offer && proposal.is_empty() => {"));
    assert_eq!(controller.matches("self.level_offer &&").count(), 2);
    assert_eq!(controller.matches("self.level_offer ||").count(), 1);
    // The write is due only with the gate open.
    let due = controller
        .split("fn level_due(&self) -> bool {")
        .nth(1)
        .and_then(|rest| rest.split("\n    }\n").next())
        .unwrap_or("");
    assert!(due.contains("&& self.gate.state() == GateState::Open"));
    assert!(due.contains("&& !self.gate.stop_latched()"));
    assert!(due.contains("&& self.stop == StopPhase::None"));
}

// --- the write gate cannot be bypassed ----------------------------------------------------

/// The files that make up the controller, without its tests and without `adapt.rs`, which
/// the tests below read by itself.
const CONTROLLER_FILES: [&str; 6] = [
    "mod.rs",
    "answers.rs",
    "goals.rs",
    "link.rs",
    "start.rs",
    "stop.rs",
];

/// The source of the controller: all of those files. The tests that read the source for a
/// guard read this, so a guard holds wherever in the module the code stands.
const CONTROLLER: &str = concat!(
    include_str!("mod.rs"),
    include_str!("answers.rs"),
    include_str!("goals.rs"),
    include_str!("link.rs"),
    include_str!("start.rs"),
    include_str!("stop.rs"),
);

#[test]
fn source_guards_read_every_file_of_the_controller() {
    // A file added to the module and not to the list above would be out of sight of the
    // guards below.
    let directory = concat!(env!("CARGO_MANIFEST_DIR"), "/src/control/belt");
    let Ok(entries) = std::fs::read_dir(directory) else {
        unreachable!("the sources of this crate are where it was built from")
    };
    let mut found: Vec<String> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name.ends_with(".rs") && name != "tests.rs" && name != "adapt.rs")
        .collect();
    found.sort();
    let mut listed = CONTROLLER_FILES.map(str::to_owned).to_vec();
    listed.sort();
    assert_eq!(found, listed);
    // And the text the guards read is those files, each in full.
    let total: usize = [
        include_str!("mod.rs"),
        include_str!("answers.rs"),
        include_str!("goals.rs"),
        include_str!("link.rs"),
        include_str!("start.rs"),
        include_str!("stop.rs"),
    ]
    .iter()
    .map(|source| source.len())
    .sum();
    assert_eq!(CONTROLLER.len(), total);
}

#[test]
fn rule_3_belt_moving_requests_are_built_only_behind_the_gate() {
    // The part of each source file before its tests.
    fn code(source: &str) -> &str {
        source
            .split("#[cfg(test)]\nmod tests {")
            .next()
            .unwrap_or("")
    }
    let controller = CONTROLLER;
    let gate = code(include_str!("../../safety/link.rs"));
    let others = [
        code(include_str!("adapt.rs")),
        code(include_str!("../targets.rs")),
        code(include_str!("../follow.rs")),
        code(include_str!("../../safety/caps.rs")),
    ];

    // The controller does not name the FTMS request type, so it cannot construct a request.
    // The only requests it can pass on come out of `AuthorizedWrite` and `SafeCommand`.
    assert!(!controller.contains("Request::"));
    assert!(!controller.contains("control_point"));
    assert_eq!(controller.matches("self.session.submit(").count(), 2);
    // The same two places hand a request over despite a refusal of control, and only in the
    // state the controller defines in one function.
    assert_eq!(controller.matches(".submit_despite_refusal(").count(), 2);
    assert_eq!(controller.matches("habits.despite_refusal").count(), 1);
    assert_eq!(controller.matches("write.request()").count(), 1);
    assert_eq!(controller.matches("command.request()").count(), 1);
    // The belt-moving requests are built in the gate only, after its checks: each once in
    // `authorize`, and Set Target Speed once more in `authorize_reduction`, the exception to
    // rule 3. That path cannot build an incline change or a Start: it has no constructor.
    for (constructor, sites) in [
        ("Request::SetTargetSpeed(", 2),
        ("Request::SetTargetInclination(", 1),
        ("Request::StartOrResume", 1),
    ] {
        assert_eq!(gate.matches(constructor).count(), sites, "{constructor}");
        for other in others {
            assert!(!other.contains(constructor), "{constructor}");
        }
    }
    // The proof type is made in those two functions and nowhere else.
    assert_eq!(gate.matches("Ok(AuthorizedWrite {").count(), 2);
    assert_eq!(gate.matches("AuthorizedWrite {").count(), 4);
    assert_eq!(gate.matches("-> Result<AuthorizedWrite, ").count(), 2);
    let reduction = gate
        .split("pub const fn authorize_reduction(")
        .nth(1)
        .unwrap_or("");
    assert_eq!(reduction.matches("Request::").count(), 1);
    assert_eq!(reduction.matches("Request::SetTargetSpeed(").count(), 1);
    // The controller enters the gate at three enumerated sites: Start and targets through
    // `authorize`, and the ramp of a latched Stop through `authorize_reduction`, with the belt
    // speed the machine reported as the ceiling.
    assert_eq!(controller.matches(".authorize(").count(), 2);
    assert_eq!(controller.matches(".authorize_reduction(").count(), 1);
    assert!(
        controller.contains(
            ".authorize_reduction(BeltWrite::Speed(value), self.follower.measured_speed())"
        )
    );
    for other in others {
        assert!(!other.contains(".authorize(") && !other.contains("authorize_reduction"));
    }
}

#[test]
fn heart_rate_has_no_path_into_the_belt_controller() {
    // Heart rate (from the treadmill or a separate sensor) is shown and recorded only. None of
    // the sources that make belt commands names it: not the controller, its inputs, the gate,
    // the caps, the follower, nor the workout engine that feeds it targets. So no belt input,
    // no engine tick and no target can carry a heart rate. A heart-rate-driven feature would
    // have to change one of these files, and this test with it, on purpose.
    for (file, source) in [
        ("control/belt, the controller", CONTROLLER),
        ("control/belt/adapt.rs", include_str!("adapt.rs")),
        ("control/targets.rs", include_str!("../targets.rs")),
        ("control/follow.rs", include_str!("../follow.rs")),
        ("control/mod.rs", include_str!("../mod.rs")),
        ("safety/link.rs", include_str!("../../safety/link.rs")),
        ("safety/caps.rs", include_str!("../../safety/caps.rs")),
        ("safety/mod.rs", include_str!("../../safety/mod.rs")),
        ("workout/engine.rs", include_str!("../../workout/engine.rs")),
        ("workout/target.rs", include_str!("../../workout/target.rs")),
        ("workout/model.rs", include_str!("../../workout/model.rs")),
        ("workout/plan.rs", include_str!("../../workout/plan.rs")),
        ("workout/quick.rs", include_str!("../../workout/quick.rs")),
    ] {
        let lower = source.to_lowercase();
        for word in ["heart", "bpm", "pulse"] {
            assert!(!lower.contains(word), "{file} names {word}");
        }
    }
}
