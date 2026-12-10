//! Tests of the app model, driven headlessly against the simulated treadmill on virtual time.
//!
//! [`Rig`] plays the driver: it performs the model's commands on a `SimLink` (every simulator
//! future completes on its first poll), feeds results and notifications back, and moves the
//! simulator clock and the model's clock together.

#![expect(
    clippy::expect_used,
    clippy::unwrap_used,
    clippy::panic,
    reason = "test code: a failed expectation is a failed test"
)]

mod chart;
mod check;
mod close;
mod cues;
mod editor;
mod free_run;
mod heart_rate;
mod limits;
mod notices;
mod profiles;
mod ramp_lead;
mod safety;
mod sensor;
mod settings;
mod workout;

use std::collections::VecDeque;
use std::pin::pin;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use fennecpace_core::session::UnixMillis;
use fennecpace_ftms::codec::control_point::Request;
use fennecpace_ftms::session::{Action, Characteristic, GattFailure};
use fennecpace_ftms::transport::{Transport, TransportError};
use fennecpace_scan::sim::Profile;
use fennecpace_sim::{Effort, SimConfig, SimHeartRateLink, SimLink, SimulatedHeartRateSensor};

use super::sensor::SensorId;
use super::settings::Settings;
use super::view::View;
use super::{App, Command, DeviceId, GattResult, Input, ScanFailure, SimOp, UiIntent};
use crate::driver::check as check_task;
use crate::simulator::{SimDevice, apply_sensor};

/// Default step of virtual time.
const STEP: Duration = Duration::from_millis(100);

fn poll_once<F: Future>(future: F) -> Poll<F::Output> {
    pin!(future).poll(&mut Context::from_waker(Waker::noop()))
}

fn ready<T>(poll: Poll<Result<T, TransportError>>) -> Result<T, TransportError> {
    match poll {
        Poll::Ready(result) => result,
        // Every simulator operation but `next_notification` completes on the first poll.
        Poll::Pending => panic!("simulator operation did not complete"),
    }
}

/// The model wired to a simulated treadmill.
pub struct Rig {
    pub app: App,
    pub device: SimDevice,
    link: Option<SimLink>,
    /// The simulated heart-rate sensor and its link, as the driver keeps them.
    pub sensor: SimulatedHeartRateSensor,
    sensor_link: Option<SimHeartRateLink>,
    /// Every control point write that reached the simulator, decoded, in order.
    pub writes: Vec<Request>,
    /// Every command the model gave.
    pub commands: Vec<Command>,
    pub now: Duration,
    /// The device of a check that was started and not cancelled: [`Rig::finish_check`] ends it.
    pub checking: Option<DeviceId>,
    /// The simulator profile the model chose last.
    pub profile: Profile,
    /// Every exported report: file name and text.
    pub exports: Vec<(String, String)>,
    /// What an export answers with instead of success.
    pub export_error: Option<String>,
    /// Control point indications are lost on the way: the machine acts, the app hears nothing.
    pub mute_indications: bool,
    /// The machine answers every Set Target Speed with "Operation Failed", whatever it did.
    pub fail_speed_answers: bool,
}

impl Rig {
    /// Default settings, simulator switched on by the environment override.
    pub fn new(config: SimConfig) -> Self {
        Self::with(Settings::default(), Some("simulated-treadmill"), config)
    }

    pub fn with(settings: Settings, env: Option<&str>, config: SimConfig) -> Self {
        Self {
            app: App::new(settings, env),
            device: SimDevice::new(config),
            link: None,
            sensor: SimulatedHeartRateSensor::new(),
            sensor_link: None,
            writes: Vec::new(),
            commands: Vec::new(),
            now: Duration::ZERO,
            checking: None,
            profile: Profile::FullControl,
            exports: Vec::new(),
            export_error: None,
            mute_indications: false,
            fail_speed_answers: false,
        }
    }

    /// A rig with full control, connected and ready.
    pub fn connected() -> Self {
        let mut rig = Self::new(SimConfig::full_control());
        rig.connect();
        rig
    }

    pub fn view(&self) -> View {
        self.app.view()
    }

    pub fn ui(&mut self, intent: UiIntent) {
        self.input(Input::Ui(intent));
    }

    pub fn input(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        while let Some(input) = queue.pop_front() {
            let commands = self.app.handle(input);
            for command in commands {
                self.commands.push(command.clone());
                queue.extend(self.perform(command));
            }
            if queue.is_empty() {
                queue.extend(self.notifications());
            }
        }
    }

    fn perform(&mut self, command: Command) -> Vec<Input> {
        match command {
            Command::Gatt(action) => vec![self.gatt(action)],
            Command::Connect(DeviceId::Simulator) => {
                if self.device.link_blocked {
                    vec![Input::ConnectFailed("link dropped".to_owned())]
                } else {
                    self.link = Some(self.device.sim.connect());
                    vec![Input::LinkUp]
                }
            }
            Command::Connect(DeviceId::Ble(_)) => {
                vec![Input::ConnectFailed("no Bluetooth here".to_owned())]
            }
            Command::Disconnect => match self.link.take() {
                Some(mut link) => {
                    let _ = poll_once(link.disconnect());
                    vec![Input::LinkDown]
                }
                None => Vec::new(),
            },
            Command::StartScan => vec![Input::ScanFailed(ScanFailure::NoAdapter)],
            Command::StopScan
            | Command::SaveSettings(_)
            | Command::SaveWorkouts(_)
            | Command::PlayCue(..) => Vec::new(),
            Command::Sim(op @ (SimOp::SensorContact(_) | SimOp::SensorInRange(_))) => {
                apply_sensor(&self.sensor, op);
                Vec::new()
            }
            Command::Sim(op) => {
                self.device.apply(op);
                vec![Input::Sim(self.device.snapshot())]
            }
            Command::ConnectSensor(SensorId::Simulator) => match self.sensor.connect() {
                Some(mut link) => {
                    let subscribed = ready(poll_once(
                        link.subscribe(fennecpace_ble::heart_rate::MEASUREMENT),
                    ));
                    assert!(subscribed.is_ok());
                    let location = ready(poll_once(
                        link.read(fennecpace_ble::heart_rate::BODY_SENSOR_LOCATION),
                    ))
                    .unwrap();
                    self.sensor_link = Some(link);
                    vec![Input::SensorUp, Input::SensorLocation(location)]
                }
                None => vec![Input::SensorConnectFailed("out of range".to_owned())],
            },
            Command::ConnectSensor(SensorId::Ble(_)) => {
                vec![Input::SensorConnectFailed("no Bluetooth here".to_owned())]
            }
            Command::DisconnectSensor => match self.sensor_link.take() {
                Some(mut link) => {
                    let _ = poll_once(link.disconnect());
                    vec![Input::SensorDown]
                }
                None => Vec::new(),
            },
            Command::StartCheck(device) => {
                self.checking = Some(device);
                Vec::new()
            }
            Command::CancelCheck => {
                self.checking = None;
                Vec::new()
            }
            Command::SimProfile(profile) => {
                assert!(
                    self.link.is_none(),
                    "the simulator changes only while unlinked"
                );
                self.profile = profile;
                self.device = SimDevice::new(profile.config());
                Vec::new()
            }
            Command::ExportReport {
                file_name,
                contents,
            } => {
                self.exports.push((file_name.clone(), contents));
                vec![Input::Exported(match &self.export_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(format!("Saved as /somewhere/{file_name}")),
                })]
            }
        }
    }

    /// Plays the driver's check task to its end: the scanner's read-only inspection of a
    /// fresh simulated machine of the chosen profile, on a paused clock.
    pub fn finish_check(&mut self) {
        let device = self.checking.take().expect("a check is running");
        assert_eq!(device, DeviceId::Simulator, "the rig has no Bluetooth");
        let (done, stages) = inspect_simulator(self.profile);
        for stage in stages {
            self.input(Input::CheckStage(stage));
            if stage == fennecpace_scan::inspect::Stage::Listening {
                // The listen time passes for the model too.
                self.tick_model(super::check::LISTEN);
            }
        }
        self.input(Input::CheckDone(Box::new(done)));
    }

    fn gatt(&mut self, action: Action) -> Input {
        let Some(link) = self.link.as_mut() else {
            return match action {
                Action::Subscribe(characteristic) => Input::Gatt(GattResult::Subscribed {
                    characteristic,
                    result: Err(GattFailure::Disconnected),
                }),
                Action::Read(characteristic) => Input::Gatt(GattResult::Read {
                    characteristic,
                    result: Err(GattFailure::Disconnected),
                }),
                Action::Write { id, .. } => Input::Gatt(GattResult::Written {
                    id,
                    result: Err(GattFailure::Disconnected),
                }),
            };
        };
        let failure = |e: TransportError| GattFailure::from(&e);
        match action {
            Action::Subscribe(characteristic) => Input::Gatt(GattResult::Subscribed {
                characteristic,
                result: ready(poll_once(link.subscribe(characteristic.uuid()))).map_err(failure),
            }),
            Action::Read(characteristic) => Input::Gatt(GattResult::Read {
                characteristic,
                result: ready(poll_once(link.read(characteristic.uuid()))).map_err(failure),
            }),
            Action::Write { id, value } => {
                let result = ready(poll_once(
                    link.write(Characteristic::ControlPoint.uuid(), &value),
                ))
                .map_err(failure);
                if result.is_ok()
                    && let Ok(request) = Request::decode(&value)
                {
                    self.writes.push(request);
                }
                Input::Gatt(GattResult::Written { id, result })
            }
        }
    }

    fn notifications(&mut self) -> Vec<Input> {
        let mut inputs = Vec::new();
        while let Some(link) = self.link.as_mut() {
            match poll_once(link.next_notification()) {
                Poll::Ready(Ok(n))
                    if self.mute_indications
                        && n.characteristic == Characteristic::ControlPoint.uuid() => {}
                Poll::Ready(Ok(mut n)) => {
                    // Response code 0x80, request op code 0x02 (Set Target Speed): the result
                    // becomes 0x04 (Operation Failed).
                    if self.fail_speed_answers
                        && n.characteristic == Characteristic::ControlPoint.uuid()
                        && n.value.starts_with(&[0x80, 0x02])
                        && let Some(result) = n.value.get_mut(2)
                    {
                        *result = 0x04;
                    }
                    inputs.push(Input::Notification {
                        characteristic: n.characteristic,
                        value: n.value,
                    });
                }
                Poll::Ready(Err(_)) => {
                    self.link = None;
                    inputs.push(Input::LinkDown);
                }
                Poll::Pending => break,
            }
        }
        while let Some(link) = self.sensor_link.as_mut() {
            match poll_once(link.next_notification()) {
                Poll::Ready(Ok(n)) => inputs.push(Input::SensorMeasurement(n.value)),
                Poll::Ready(Err(_)) => {
                    self.sensor_link = None;
                    inputs.push(Input::SensorDown);
                }
                Poll::Pending => break,
            }
        }
        inputs
    }

    /// Moves both clocks by `span` in steps of [`STEP`].
    pub fn advance(&mut self, span: Duration) {
        self.advance_by(span, STEP);
    }

    pub fn advance_by(&mut self, span: Duration, step: Duration) {
        let mut left = span;
        while !left.is_zero() {
            let d = left.min(step);
            left = left.saturating_sub(d);
            self.device.sim.advance(d);
            let state = self.device.sim.state();
            self.sensor.advance(
                d,
                Effort {
                    speed: state.speed,
                    incline: state.incline,
                },
            );
            self.now = self.now.saturating_add(d);
            let snapshot = self.device.snapshot();
            self.input(Input::Sim(snapshot));
            let now = UnixMillis(1_796_774_400_000 + u64::try_from(self.now.as_millis()).unwrap());
            self.input(Input::Tick { elapsed: d, now });
        }
    }

    /// Moves the model's clock only: the simulated machine stands still and sends nothing.
    pub fn tick_model(&mut self, span: Duration) {
        self.now = self.now.saturating_add(span);
        let now = UnixMillis(1_796_774_400_000 + u64::try_from(self.now.as_millis()).unwrap());
        self.input(Input::Tick { elapsed: span, now });
    }

    /// Connects the simulator and waits for the session.
    pub fn connect(&mut self) {
        self.ui(UiIntent::ConnectSimulator);
        self.advance(Duration::from_millis(500));
    }

    /// The belt runs at its console start speed.
    pub fn start_belt(&mut self) {
        self.ui(UiIntent::Sim(super::SimOp::StartBelt));
        self.advance(Duration::from_secs(2));
    }

    /// Number of control point writes so far, to compare later.
    pub fn write_count(&self) -> usize {
        self.writes.len()
    }

    /// The writes since `from`.
    pub fn writes_since(&self, from: usize) -> &[Request] {
        self.writes.get(from..).unwrap_or(&[])
    }

    /// Belt-moving writes (targets, start) since `from`.
    pub fn moving_writes_since(&self, from: usize) -> Vec<Request> {
        self.writes_since(from)
            .iter()
            .copied()
            .filter(|r| {
                matches!(
                    r,
                    Request::SetTargetSpeed(_)
                        | Request::SetTargetInclination(_)
                        | Request::StartOrResume
                )
            })
            .collect()
    }

    pub fn stopped_by_app(&self, from: usize) -> bool {
        self.writes_since(from).iter().any(|r| {
            matches!(
                r,
                Request::StopOrPause(fennecpace_ftms::codec::control_point::StopKind::Stop)
            )
        })
    }

    pub fn sim_target(&self) -> u16 {
        self.device.sim.state().target_speed
    }
}

/// What the driver's check task finds on a fresh simulated machine of this profile: the
/// scanner's read-only inspection, on a paused clock. With the stages it went through.
pub fn inspect_simulator(
    profile: Profile,
) -> (
    super::check::CheckDone,
    Vec<fennecpace_scan::inspect::Stage>,
) {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (_machine, mut transport, gatt, report) = check_task::simulated(profile);
        let stages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&stages);
        let mut stage = move |s| seen.lock().unwrap().push(s);
        let done = check_task::inspect(
            &mut transport,
            &gatt,
            report,
            &mut fennecpace_scan::abort::Abort::never(),
            &mut stage,
        )
        .await;
        let stages = stages.lock().unwrap().clone();
        (done, stages)
    })
}

pub fn secs(s: u64) -> Duration {
    Duration::from_secs(s)
}

/// A treadmill that takes speed and incline but has no Start, Stop or Pause for the app.
pub fn no_machine_stop() -> SimConfig {
    SimConfig {
        start_stop: fennecpace_sim::Support::Refused(
            fennecpace_ftms::codec::control_point::ResultCode::OpCodeNotSupported,
        ),
        ..SimConfig::full_control()
    }
}

/// A free run at 10 km/h and 2 % on this machine.
pub fn running_free_on(config: SimConfig) -> Rig {
    let mut rig = Rig::new(config);
    rig.connect();
    rig.ui(UiIntent::StartFreeRun);
    rig.start_belt();
    rig.ui(UiIntent::RequestSpeed(1000));
    rig.ui(UiIntent::RequestIncline(20));
    rig.advance(secs(30));
    assert_eq!(rig.sim_target(), 1000);
    rig
}

/// A free run at 10 km/h and 2 % with full control.
pub fn running_free() -> Rig {
    running_free_on(SimConfig::full_control())
}
