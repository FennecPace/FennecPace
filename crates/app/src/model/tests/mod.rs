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

mod cancel;
mod chart;
mod check;
mod close;
mod control_test;
mod cues;
mod data;
mod deck;
mod drafts;
mod dropout;
mod editor;
mod foot_pod;
mod free_run;
mod heart_rate;
mod held;
mod history;
mod journal;
mod kept_run;
mod level;
mod limits;
mod mute;
mod notices;
mod open_with;
mod pace;
mod profiles;
mod quick;
mod ramp_lead;
mod replay;
mod route;
mod run_files;
mod safety;
mod safety_notice;
mod saved;
mod screen;
mod sensor;
mod settings;
mod summary;
mod transfer;
mod typed;
mod update;
mod voice;
mod voices;
mod workout;
mod workout_share;

use std::collections::VecDeque;
use std::path::Path;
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
use super::view::{ToastTone, View};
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

/// The speeds among these control point writes, 0.01 km/h, in order.
fn speed_writes(writes: &[Request]) -> Vec<u16> {
    writes
        .iter()
        .filter_map(|r| match r {
            Request::SetTargetSpeed(speed) => Some(*speed),
            _ => None,
        })
        .collect()
}

/// The newest notice: title, text and tone; empty without one.
fn last_toast(rig: &Rig) -> (String, String, ToastTone) {
    let toast = rig
        .view()
        .notices
        .toasts
        .last()
        .cloned()
        .unwrap_or_default();
    (toast.title, toast.message, toast.tone)
}

/// Every source file of the app but its test modules in `tests` folders: path and text, for
/// the tests that look for what no source may do.
fn app_sources() -> Vec<(String, String)> {
    fn sources(dir: &Path, out: &mut Vec<(String, String)>) {
        for entry in std::fs::read_dir(dir).expect("src readable") {
            let path = entry.expect("entry").path();
            if path.is_dir() {
                if path.file_name().is_some_and(|n| n == "tests") {
                    continue;
                }
                sources(&path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let text = std::fs::read_to_string(&path).expect("readable");
                out.push((path.display().to_string(), text));
            }
        }
    }
    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    assert!(files.len() > 5);
    files
}

/// The part of [`app_sources`] that is the app model.
fn model_sources() -> Vec<(String, String)> {
    let model = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src")
        .join("model");
    let mut files = app_sources();
    files.retain(|(path, _)| Path::new(path).starts_with(&model));
    assert!(files.len() > 10, "the model's sources were found");
    files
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
    /// The offset of local time the rig hands the model with every tick, as the driver does
    /// once a second; UTC unless a test says otherwise.
    pub utc_offset: Option<crate::model::local_time::UtcOffset>,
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
    /// Every subscribe fails, as on a link that breaks while it is set up.
    pub fail_subscribes: bool,
    /// Bluetooth connects reach the simulated treadmill and sensor, as a driver with an adapter
    /// would; ids in [`Rig::absent`] are not found. Off: every Bluetooth connect fails.
    pub bluetooth: bool,
    /// Bluetooth ids that are switched off or out of range.
    pub absent: Vec<String>,
    /// Connects of the treadmill and the sensor (simulated ones too) are left in flight: no
    /// answer comes until the test sends one, as with a slow device.
    pub stall_connects: bool,
    /// Every saved-devices list the model asked to store, in order.
    pub stored_devices: Vec<Vec<super::saved::SavedDevice>>,
    /// The run store: the runs the model asked to save, minus deleted ones.
    pub stored_runs: Vec<super::history::StoredRun>,
    /// The run of the last delete, until it is restored or forgotten.
    pub deleted_run: Option<super::history::StoredRun>,
    /// The session log's tap, used exactly as the driver uses it. Inert unless a test sets one.
    pub tap: crate::runlog::Tap,
    /// Every debug export the model asked for: file name, `info.json`, check report.
    pub debug_exports: Vec<(String, String, Option<String>)>,
    /// Every exported run file: name, bytes, MIME type.
    pub run_files: Vec<(String, Vec<u8>, String)>,
    /// What a run export answers with instead of success.
    pub run_export_error: Option<String>,
    /// The store refuses workout writes with this message.
    pub workouts_save_error: Option<String>,
    /// What writing the safety notice's agreement answers with instead of success.
    pub agreement_save_error: Option<String>,
    /// The settings of every `SaveAgreement`, in order.
    pub agreements: Vec<Settings>,
    /// Every data export asked for: settings, workouts and devices handed over.
    pub data_exports: Vec<Command>,
    /// What a search for a data file to import finds.
    /// What `FindImport` lists for the app's own chooser; `None`: it answers with
    /// [`Rig::import_ready`] as a system picker would.
    pub import_choices: Option<crate::model::found_files::FileChoices>,
    /// Every `OpenImport` asked for: the path and the name.
    pub opened: Vec<(std::path::PathBuf, String)>,
    /// What an `OpenImport` answers.
    pub open_result: Result<crate::model::data::Preview, String>,
    pub import_ready: Result<super::data::Preview, String>,
    /// What applying it gives back (as the driver's `backup::apply` would).
    pub import_applied: Option<crate::backup::Imported>,
    /// The data set of the last `ReadCodes`, unpacked by the real code as the driver does.
    pub codes_read: Option<crate::backup::DataFile>,
    /// The search is not answered at once, as with the system's picker on Android: the test
    /// sends the answer itself.
    pub import_later: bool,
    /// Exports are not answered at once, as with the desktop's "Save as" dialog: the test
    /// sends the answer itself (saved, cancelled, or saved into the usual folder without a
    /// dialog).
    pub export_later: bool,
    /// Every workout file exported: its bytes, as the driver's export writes them.
    pub workout_files: Vec<Vec<u8>>,
    /// An export to Zwift is not answered: the test does it.
    pub hold_zwo: bool,
    /// What a pick of a workout file answers; `None`: no answer yet (the test sends it).
    pub workout_pick: Option<super::workout_share::FileAnswer>,
    /// What the next pick of a run file is answered with; `None`: the pick is cancelled.
    pub run_pick: Option<Result<Box<super::history::StoredRun>, String>>,
}

/// The exporter of [`Rig`]: keeps the files, or fails as told.
#[derive(Debug, Default)]
struct Shelf {
    files: std::sync::Mutex<Vec<(String, Vec<u8>, String)>>,
    error: Option<String>,
}

impl crate::export::ReportExporter for Shelf {
    fn export(&self, file_name: &str, contents: &str) -> Result<String, String> {
        self.export_bytes(
            crate::export::FileKind::CheckReport,
            file_name,
            contents.as_bytes(),
            "text/plain",
        )
    }

    fn export_bytes(
        &self,
        _: crate::export::FileKind,
        name: &str,
        bytes: &[u8],
        mime: &str,
    ) -> Result<String, String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        self.files
            .lock()
            .expect("lock")
            .push((name.to_owned(), bytes.to_vec(), mime.to_owned()));
        Ok(format!("Saved as /somewhere/{name}"))
    }
}

/// These settings with the safety notice agreed to: the user of almost every test has been
/// through it. A fresh install is not ([`Settings::default`]); the notice's own tests start
/// there ([`Rig::first_start`]).
pub(crate) fn agreed(settings: Settings) -> Settings {
    Settings {
        safety_notice: settings.safety_notice.max(super::safety_notice::VERSION),
        ..settings
    }
}

/// Speed limit the tests run with, 0.01 km/h: their own number, whatever the app starts with.
pub const RIG_CAP_SPEED: u16 = 1200;

/// The settings of a test: the defaults, with the tests' own speed limit.
pub fn rig_settings() -> Settings {
    Settings {
        cap_speed: RIG_CAP_SPEED,
        ..Settings::default()
    }
}

impl Rig {
    /// These settings as they are, the safety notice included: a first start when it was
    /// never agreed to.
    pub fn first_start(settings: Settings, env: Option<&str>, config: SimConfig) -> Self {
        let mut rig = Self::with(settings.clone(), env, config);
        rig.app = App::new(settings, env);
        rig
    }

    /// Default settings, simulator switched on by the environment override.
    pub fn new(config: SimConfig) -> Self {
        Self::with(rig_settings(), Some("simulated-treadmill"), config)
    }

    pub fn with(settings: Settings, env: Option<&str>, config: SimConfig) -> Self {
        Self {
            app: App::new(agreed(settings), env),
            device: SimDevice::new(config),
            link: None,
            sensor: SimulatedHeartRateSensor::new(),
            sensor_link: None,
            writes: Vec::new(),
            commands: Vec::new(),
            now: Duration::ZERO,
            utc_offset: Some(crate::model::local_time::UtcOffset::UTC),
            checking: None,
            profile: Profile::FullControl,
            exports: Vec::new(),
            export_error: None,
            mute_indications: false,
            fail_speed_answers: false,
            fail_subscribes: false,
            bluetooth: false,
            absent: Vec::new(),
            stall_connects: false,
            stored_devices: Vec::new(),
            stored_runs: Vec::new(),
            deleted_run: None,
            tap: crate::runlog::Tap::inert(),
            debug_exports: Vec::new(),
            run_files: Vec::new(),
            run_export_error: None,
            workouts_save_error: None,
            agreement_save_error: None,
            agreements: Vec::new(),
            data_exports: Vec::new(),
            import_choices: None,
            opened: Vec::new(),
            open_result: Err("not read".to_owned()),
            import_ready: Err("No data file found.".to_owned()),
            import_applied: None,
            codes_read: None,
            import_later: false,
            export_later: false,
            workout_files: Vec::new(),
            hold_zwo: false,
            workout_pick: None,
            run_pick: None,
        }
    }

    /// A rig with full control, connected and ready.
    pub fn connected() -> Self {
        let mut rig = Self::new(SimConfig::full_control());
        rig.connect();
        rig
    }

    /// The view as the driver pushes it: the model's, with the log status from the tap.
    pub fn view(&self) -> View {
        let mut view = self.app.view();
        view.troubleshooting.status = self.tap.status();
        view
    }

    /// The rig's virtual time as the session log's clock.
    fn log_ms(&self) -> i64 {
        i64::try_from(self.now.as_millis()).unwrap()
    }

    pub fn ui(&mut self, intent: UiIntent) {
        self.input(Input::Ui(intent));
    }

    pub fn input(&mut self, input: Input) {
        let mut queue = VecDeque::from([input]);
        while let Some(input) = queue.pop_front() {
            // The tap sits where the driver has it: the input, then the model's notes.
            let log_ms = self.log_ms();
            self.tap.input(log_ms, &input);
            let commands = self.app.handle(input);
            self.tap
                .notes(log_ms, self.app.recording(), self.app.take_notes());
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
            Command::ExportReport { .. }
            | Command::ExportDebug { .. }
            | Command::ExportRun { .. }
            | Command::ExportData { .. }
                if self.export_later =>
            {
                Vec::new()
            }
            Command::Connect(_) | Command::ConnectSensor(_) if self.stall_connects => Vec::new(),
            Command::Gatt(action) => vec![self.gatt(action)],
            Command::Connect(DeviceId::Simulator) => {
                if self.device.link_blocked {
                    vec![Input::ConnectFailed("link dropped".to_owned())]
                } else {
                    self.link = Some(self.device.sim.connect());
                    vec![Input::LinkUp]
                }
            }
            Command::Connect(DeviceId::Ble(id)) if self.bluetooth => {
                if self.absent.contains(&id) {
                    vec![Input::ConnectFailed(super::saved::NOT_FOUND.to_owned())]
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
            Command::SaveDevices(list) => {
                self.stored_devices.push(list);
                Vec::new()
            }
            Command::SaveRun(run) => {
                self.stored_runs.push(*run);
                Vec::new()
            }
            Command::KeepRun(_) | Command::ForgetKeptRun(_) => Vec::new(),
            Command::LoadRunSeries(id) => vec![Input::RunSeries(
                id,
                self.stored_runs
                    .iter()
                    .find(|r| r.info.id == id)
                    .map(|r| r.samples.clone()),
            )],
            Command::DeleteRun(id) => {
                if let Some(at) = self.stored_runs.iter().position(|r| r.info.id == id) {
                    self.deleted_run = Some(self.stored_runs.remove(at));
                }
                Vec::new()
            }
            Command::RestoreRun(id) => {
                if let Some(run) = self.deleted_run.take_if(|r| r.info.id == id) {
                    self.stored_runs.push(run);
                }
                Vec::new()
            }
            Command::ForgetDeletedRun => {
                self.deleted_run = None;
                Vec::new()
            }
            Command::DeleteAllRuns => {
                self.stored_runs.clear();
                self.deleted_run = None;
                Vec::new()
            }
            Command::ExportRun {
                info,
                samples,
                format,
                ..
            } => {
                // As the driver: the series from the store when the model does not have it.
                let samples = samples.or_else(|| {
                    self.stored_runs
                        .iter()
                        .find(|r| r.info.id == info.id)
                        .map(|r| r.samples.clone())
                });
                let shelf = Shelf {
                    files: std::sync::Mutex::default(),
                    error: self.run_export_error.clone(),
                };
                let result = crate::run_export::prepare(&info, samples.as_deref(), format)
                    .and_then(|(name, bytes)| {
                        crate::export::ReportExporter::export_bytes(
                            &shelf,
                            crate::export::FileKind::Run,
                            &name,
                            &bytes,
                            format.mime(),
                        )
                    });
                self.run_files
                    .extend(shelf.files.into_inner().expect("lock"));
                vec![Input::RunExported(result)]
            }
            command @ Command::ExportData { .. } => {
                self.data_exports.push(command);
                vec![Input::DataExported(Ok(
                    "Saved as /somewhere/data.json".to_owned()
                ))]
            }
            Command::FindImport if self.import_later => Vec::new(),
            Command::FindImport if self.import_choices.is_some() => {
                vec![Input::ImportChoices(
                    self.import_choices.clone().unwrap_or_default(),
                )]
            }
            Command::OpenImport { path, name } => {
                self.opened.push((path, name));
                vec![Input::ImportReady(self.open_result.clone())]
            }
            Command::FindImport => vec![Input::ImportReady(self.import_ready.clone())],
            Command::ApplyImport => vec![Input::Imported(
                self.import_applied
                    .clone()
                    .map(Box::new)
                    .ok_or_else(|| "nothing to apply".to_owned()),
            )],
            Command::ForgetImport
            | Command::LoadTiles(_)
            // The tests of the sync play its server themselves.
            | Command::Sync(..)
            | Command::StoreSyncedRuns(..)
            | Command::AdoptRuns(_)
            | Command::RemoveRun(_)
            | Command::SaveSync(_)
            | Command::KeepAllRuns(_)
            | Command::ReloadRuns
            | Command::OpenServerPage(_) => Vec::new(),
            // As the driver: the real unpacking and check of the set.
            Command::ReadCodes(packed) => {
                use crate::transfer::payload::Unpacked;
                let read = crate::transfer::payload::unpack(&packed.0);
                let answer = read
                    .as_ref()
                    .map(|unpacked| match unpacked {
                        Unpacked::Everything(data) => {
                            super::transfer::Received::Everything(crate::model::data::Preview {
                                file: "the codes you scanned".to_owned(),
                                workouts: data.workouts.len(),
                                devices: 0,
                                runs: 0,
                                scope: data.scope,
                            })
                        }
                        Unpacked::Workouts(file) => {
                            super::transfer::Received::Workouts(file.clone())
                        }
                    })
                    .map_err(|why| format!("The data cannot be imported: {why}."));
                self.codes_read = match read {
                    Ok(Unpacked::Everything(data)) => Some(*data),
                    _ => None,
                };
                vec![Input::CodesRead(answer)]
            }
            Command::ExportZwo(..) if self.hold_zwo => Vec::new(),
            Command::ExportZwo(workout, own) => {
                let result = crate::zwo::export(&workout, own).map(|bytes| {
                    self.workout_files.push(bytes);
                    "Saved as /somewhere/workout.zwo".to_owned()
                });
                vec![Input::WorkoutFile(
                    super::workout_share::FileAnswer::Exported(result),
                )]
            }
            Command::ExportWorkouts(list) => {
                let refs: Vec<_> = list.iter().collect();
                let result = crate::workout_file::export(&refs).map(|bytes| {
                    self.workout_files.push(bytes);
                    "Saved as /somewhere/workouts.fpworkouts".to_owned()
                });
                vec![Input::WorkoutFile(
                    super::workout_share::FileAnswer::Exported(result),
                )]
            }
            // A file from outside: read and checked by the driver's own code, as on a phone.
            Command::OpenWorkoutFile {
                path,
                name,
                copy: true,
            } => vec![Input::WorkoutFile(crate::driver::share::open(
                crate::backup::pick::Picked::File(crate::backup::pick::PickedFile {
                    path,
                    name,
                    copy: true,
                }),
            ))],
            Command::DiscardWorkoutFile(path) => {
                let _ = std::fs::remove_file(path);
                Vec::new()
            }
            Command::FindRunFile | Command::OpenRunFile { .. } => self
                .run_pick
                .take()
                .map(Input::RunFile)
                .into_iter()
                .collect(),
            Command::FindWorkoutFile | Command::OpenWorkoutFile { .. } => self
                .workout_pick
                .take()
                .map(Input::WorkoutFile)
                .into_iter()
                .collect(),
            // The scanner's reports and codes are the tests' to send (`UiIntent::Scanner`,
            // `UiIntent::ScannedLink`); its answers are kept in `commands`.
            Command::OpenScanner | Command::ScanAnswer(_) | Command::RecheckScanner => Vec::new(),
            // The platform's answers are the tests' to send (`Input::FootPod`).
            Command::FootPodStart | Command::FootPodStop | Command::FootPodSend(_) => Vec::new(),
            // The updater's answers are the tests' to send (`Input::Update`).
            Command::Update(_) | Command::OpenReleasePage(_) | Command::OpenDiscord => Vec::new(),
            // The voice downloads' answers are the tests' to send (`Input::Voice`).
            Command::UseVoice(_)
            | Command::DownloadVoice(_)
            | Command::CancelVoiceDownload(_)
            | Command::RemoveVoice(_) => Vec::new(),
            Command::StopScan
            | Command::SaveSettings(_)
            | Command::PlayCue(..)
            | Command::Speak(..)
            | Command::PrepareSpeech
            | Command::StopSpeech => Vec::new(),
            Command::SaveAgreement(settings) => {
                self.agreements.push(settings);
                vec![Input::AgreementSaved(
                    self.agreement_save_error.clone().map_or(Ok(()), Err),
                )]
            }
            Command::SaveWorkouts(_) => vec![Input::WorkoutsSaved(
                self.workouts_save_error.clone().map_or(Ok(()), Err),
            )],
            Command::Sim(op @ (SimOp::SensorContact(_) | SimOp::SensorInRange(_))) => {
                apply_sensor(&self.sensor, op);
                Vec::new()
            }
            Command::Sim(op) => {
                self.device.apply(op);
                vec![Input::Sim(self.device.snapshot())]
            }
            Command::ConnectSensor(SensorId::Ble(id)) if self.absent.contains(&id) => {
                vec![Input::SensorConnectFailed(
                    super::saved::NOT_FOUND.to_owned(),
                )]
            }
            Command::ConnectSensor(SensorId::Ble(_)) if self.bluetooth => self.connect_sim_sensor(),
            Command::ConnectSensor(SensorId::Ble(_)) => {
                vec![Input::SensorConnectFailed("no Bluetooth here".to_owned())]
            }
            Command::ConnectSensor(SensorId::Simulator) => self.connect_sim_sensor(),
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
            Command::ExportDebug {
                file_name,
                info,
                check_report,
            } => {
                let answer = match &self.export_error {
                    Some(error) => Err(error.clone()),
                    None => Ok(format!("Saved as /somewhere/{file_name}")),
                };
                self.debug_exports.push((file_name, info, check_report));
                vec![Input::DebugExported(answer)]
            }
        }
    }

    /// Connects the simulated sensor as the driver's sensor task would.
    fn connect_sim_sensor(&mut self) -> Vec<Input> {
        match self.sensor.connect() {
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
        self.tap.op(
            self.log_ms(),
            &crate::driver::log_op(&action),
            self.link.is_some(),
        );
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
            Action::Subscribe(characteristic) if self.fail_subscribes => {
                Input::Gatt(GattResult::Subscribed {
                    characteristic,
                    result: Err(GattFailure::Other),
                })
            }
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
            self.input(Input::UtcOffset(self.utc_offset));
            self.input(Input::Tick { elapsed: d, now });
        }
    }

    /// Moves the model's clock only: the simulated machine stands still and sends nothing.
    pub fn tick_model(&mut self, span: Duration) {
        self.now = self.now.saturating_add(span);
        let now = UnixMillis(1_796_774_400_000 + u64::try_from(self.now.as_millis()).unwrap());
        self.input(Input::UtcOffset(self.utc_offset));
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
        let (_machine, mut transport, gatt, report) =
            check_task::simulated(profile, profile.config());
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

/// A rig with these settings, connected, with the belt running.
fn rig_with(settings: Settings) -> Rig {
    let mut rig = Rig::with(
        settings,
        Some("simulated-treadmill"),
        SimConfig::full_control(),
    );
    rig.connect();
    rig.start_belt();
    rig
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
