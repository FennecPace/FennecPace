//! The app model: everything the app decides, without Slint, threads or a clock.
//!
//! [`App::handle`] takes one [`Input`] (a user intent, a transport result or notification, or
//! elapsed time) and returns the [`Command`]s for the driver to perform. [`App::view`] is the
//! plain view-state that the Slint binding copies into the globals.
//!
//! It owns the [`BeltController`] (the only source of GATT operations: every
//! [`Command::Gatt`] is an [`Effect::Gatt`] passed through unchanged), the workout [`Engine`] of
//! a running workout, the run [`Recorder`] and its [`chart`], the settings, the feature flags,
//! the workout list with its editor ([`workouts`], [`editor`]) and the toasts ([`toasts`]).
//!
//! Notices: blocking ones (a failed command: every write is acknowledged or surfaced;
//! "stop/start on the console"; an
//! unusable device) stay in the command banner until dismissed; a console change during a
//! workout opens the console sheet. Everything else is an informational toast that expires on
//! fed time (see [`toasts`]). A blocking notice removes a toast about the same thing.
//!
//! The ramp rate is fixed per belt controller. A change applies at once while no treadmill is
//! linked (the controller is rebuilt), otherwise with the controller of the next connection;
//! until then the settings show it as pending.
//!
//! How a run is timed: the run's timers (recorder, engine) run only while the belt is running,
//! the link is up with the write gate open, the user has not paused, and (in a workout) the
//! start was confirmed. The phase the UI shows follows from the same facts.
//!
//! Safety is the belt controller's job; this model adds the rules that need the run: a workout
//! feeds targets only after the start confirmation (confirm before a plan first changes the
//! belt); after a dropout during a run the clock and the plan go on as the person does, and the
//! run carries on by itself if the belt still runs as before. If it does not, the timers hold,
//! the reconnect sheet is shown and only its answer opens the gate; a console change is
//! shown and the workout stops pursuing that target for the step (the machine wins); Stop is
//! passed on in every state (Stop is always available), and the run screen stays until the belt
//! has stopped.
//!
//! Every way a run ends is that one Stop: the Stop button, a workout that reaches its end, the
//! close sheet and the end of a control test (a discarded run was ended by it before). After
//! it the belt controller sets the deck level again
//! ([`fennecpace_core::control::belt::ControlConfig::level_after_stop`]); a pause does not.
//! A run ended with the link down, or by a Stop that waited for the link, leaves the deck as
//! it is: no incline is written before the reconnect is confirmed. Once that Stop was carried
//! out and the belt is stopped, the reconnect sheet comes up in its "belt stopped" form, over
//! the summary or whatever page is open, and offers to set the deck level
//! ([`App::level_due`]). "Level the deck" is the confirmation, and the sheet lists the one
//! incline write it sends; "Leave the deck as it is" confirms too and sends nothing. The run
//! is ended and saved before the sheet is shown, so the sheet holds back neither.
//!
//! A Stop held while the link is down is latched by the belt controller and carried out when
//! the link is back, before the reconnect confirmation (the one exception to rule 3, see
//! [`fennecpace_core::safety::link`]). The run then ends as after any stop, and the reconnect
//! sheet is not shown while it is being stopped. The latch lasts one minute. If the belt could
//! not be reached in that time the Stop is dropped and nothing is written for it; the run is
//! ended and saved all the same, and the reconnect that follows is like any other: no
//! levelling is offered for a Stop that was dropped.
//!
//! The parts of [`App`] are in files of their own: `run.rs` (a run and how it ends),
//! `belt_effects.rs` (to the belt controller and back), `closing.rs` (closing the window and
//! leaving without a question), `check_app.rs` ("Check my treadmill"), `link.rs`, `devices.rs`,
//! `machine.rs` and `voice_app.rs`; what a page asks for is in the `*_intent.rs` files.

mod belt_effects;
pub mod chart;
pub mod check;
mod check_app;
mod closing;
pub mod data;
mod data_import;
pub mod deck;
mod devices;
pub mod editor;
pub mod fields;
pub mod foot_pod;
pub mod found_files;
pub mod history;
pub mod journal;
mod link;
pub mod local_time;
mod machine;
pub mod map;
mod miles;
mod pace_intent;
pub mod pace_zones;
mod present;
pub mod quick;
mod run;
mod run_files;
mod run_steps;
pub mod safety_notice;
pub mod saved;
pub mod sensor;
pub mod settings;
mod settings_intent;
pub mod steering;
pub mod sync;
pub mod text;
pub mod toasts;
pub mod transfer;
pub mod troubleshoot;
pub mod typed;
pub mod types;
mod update;
pub mod view;
pub mod voice;
mod voice_app;
pub mod voices;
mod workout_intent;
pub mod workout_share;
pub mod workouts;
pub mod zones;

#[cfg(test)]
pub(crate) mod tests;

use std::time::Duration;

use fennecpace_core::control::belt::{
    BeltController, Input as BeltInput, Intent, ReconnectOffer, StopState, TargetView,
};
use fennecpace_core::cues::Cue;
use fennecpace_core::features::{Feature, FeatureFlags};
use fennecpace_core::safety::link::ReconnectBackoff;
use fennecpace_core::session::{LapTrigger, UnixMillis};
use fennecpace_core::units::{Incline, Speed};
use fennecpace_core::workout::engine::TickInput;
use fennecpace_core::workout::model::Workout;
use fennecpace_core::workout::target::TodayOffset;
use fennecpace_ftms::codec::treadmill_data::TreadmillData;
use fennecpace_ftms::session::{Capabilities, Characteristic, Event};

use self::check::Check;
pub use self::closing::{CLOSE_WAIT_MARGIN, CloseOutcome, LEAVE_HURRY, LEAVE_WAIT};
use self::closing::{Closing, Leaving};
use self::history::History;
use self::journal::Journal;
use self::link::{CLOSED_WHILE_CONNECTING, Link};
pub use self::link::{CONNECT_RETRY_DELAY, CONNECT_TRIES};
use self::local_time::UtcOffset;
use self::machine::{incline_of, speed_of};
use self::run::{FinishedRun, RunState};
use self::saved::{SavedDevice, SavedDevices};
use self::sensor::{HrSensor, SensorId};
use self::settings::{INCLINE_STEP_PRESETS, RampPreset, Settings};
use self::steering::ControlFacts;
use self::text::Notice;
use self::toasts::{ToastKey, Toasts};
use self::troubleshoot::DebugExport;
pub use self::types::{
    AutoLapChoice, Command, Density, DeviceId, Found, FoundKind, GattResult, Input, ScanFailure,
    SettingKey, SimOp, SimSnapshot, UiIntent, Units, Volume,
};
use self::view::{NavRequest, Page, ToastTone};
use self::workouts::{Catalogue, Leave};
use crate::sync::records::run_key;

/// Treadmill Data older than this counts as not live.
pub const DATA_STALE_AFTER: Duration = Duration::from_secs(5);

/// Largest today offset accepted, s/km either way.
pub const MAX_TODAY_OFFSET: i16 = 300;

/// How long the Start button says that the belt is being started. Longer than the countdown
/// before a belt moves and the controller's one nudge after it
/// ([`fennecpace_core::control::belt::START_KICK_AFTER`]). Then Start can be pressed again.
pub const START_WAIT: Duration = Duration::from_secs(15);

/// Running time between two copies of an open run in the store: the most that a crash or an
/// empty battery costs.
const KEEP_RUN_EVERY: Duration = Duration::from_secs(30);

/// The grid of a workout's speeds: every 0.01 km/h. The belt controller writes speeds exactly and
/// rounds them, downwards, only for a machine that refuses them; rounding here as well would move
/// the belt off the planned speed, and above it half the time.
const EXACT_SPEED: Speed = Speed::from_centi_kmh(1);

/// What the UI sends for one press on + or − of the speed (0.01 km/h) and the incline (0.1 %),
/// whatever that press then moves.
const SPEED_PRESS: u16 = 10;
const INCLINE_PRESS: u16 = 5;

/// The value after pressing + or −, `delta` in the UI's unit, where one press is `press`. Each
/// press moves by `step`, or by `press` without one.
fn stepped(base: i64, delta: i32, press: u16, step: Option<u16>) -> i64 {
    let presses = (delta.unsigned_abs() / u32::from(press)).max(1);
    let change = i64::from(presses) * i64::from(step.unwrap_or(press));
    base + i64::from(delta.signum()) * change
}

/// The app model. See the [module documentation](self).
#[derive(Debug)]
pub struct App {
    settings: Settings,
    /// Features switched on by the environment override; never persisted.
    env_flags: FeatureFlags,
    belt: BeltController,
    device: Option<DeviceId>,
    link: Link,
    /// The last connect of this device failed.
    failed: Option<DeviceId>,
    backoff: ReconnectBackoff,
    /// How many times the connect the user asked for was tried.
    connect_tries: u8,
    /// A safety cue the user switched off: the sheet asks before it goes off.
    mute_pending: Option<voice::SafetyMute>,
    scanning: bool,
    scan_message: String,
    found: Vec<Found>,
    capabilities: Option<Capabilities>,
    /// Start/stop support learned from the machine's answers.
    start_stop: view::Support,
    offer: Option<ReconnectOffer>,
    targets: TargetView,
    last_data: Option<TreadmillData>,
    /// The parts so far of a record the machine splits over several notifications.
    data_parts: Option<TreadmillData>,
    since_data: Option<Duration>,
    run: Option<RunState>,
    /// The blocking notice of the command banner.
    notice: Option<Notice>,
    toasts: Toasts,
    catalogue: Catalogue,
    history: History,
    sim: Option<SimSnapshot>,
    /// The separate heart-rate sensor. Display and recording only: it never reaches `belt`.
    sensor: HrSensor,
    /// The Bluetooth devices the user has connected (never the simulated ones).
    saved: SavedDevices,
    /// What a control test found out about the simulated treadmill, until the app closes.
    sim_facts: Option<ControlFacts>,
    /// The real incline of the simulated treadmill at 0 %, kept until the app closes.
    sim_incline_offset: i16,
    /// Why the last connect of a treadmill failed, by its key, for its card.
    treadmill_note: Option<(String, String)>,
    /// Why the last connect of a sensor failed, by its key, for its card.
    sensor_note: Option<(String, String)>,
    /// Fault state of the simulated sensor as set from the console panel: (contact, in range).
    sim_sensor_faults: (bool, bool),
    nav: NavRequest,
    /// Start was pressed on a workout with no treadmill to run it on: the Devices page offers
    /// that workout's start (and a cancel) in place of the free run until a run starts. Only an
    /// offer: the belt moves on the user's tap and the start sheet, as always.
    start_wanted: bool,
    /// Phone: counts the times the workout editor was left for the list (Back), so the UI
    /// closes it once the draft is resolved.
    editor_closed: i32,
    /// Why the last thing typed on the Pace tab was refused; "" = fine.
    pub(crate) pace_error: String,
    now: UnixMillis,
    /// Offset of local time from UTC now ([`Input::UtcOffset`]); `None`: not known.
    utc_offset: Option<UtcOffset>,
    /// The run whose summary is on screen.
    finished: Option<FinishedRun>,
    /// What could not be read at the start, not said yet: title and reason.
    startup: Vec<(&'static str, String)>,
    /// The FIT export asked for by finishing a run is under way: its result is a toast.
    finish_export: bool,
    closing: Closing,
    /// The app is being left without a question ([`UiIntent::LeaveUnattended`]).
    leaving: Option<Leaving>,
    /// "Check my treadmill": the read-only check and the script of its control test. It
    /// never holds the belt controller; see [`check`].
    check: Check,
    /// "Your data": export and import of the user's data file.
    data: data::DataTransfer,
    /// The phone transfer's two sheets (feature `phone-transfer`): see [`transfer`].
    transfer: transfer::PhoneTransfer,
    /// Workout files of the library.
    share: workout_share::WorkoutShare,
    /// The maps of routes: see [`map`].
    maps: map::Maps,
    out: Vec<Command>,
    /// Notes for the session log. Written to, never read back: see [`journal`].
    journal: Journal,
    /// Where "Export debug info" stands.
    debug_export: DebugExport,
    /// The report of the last finished check of this session, for the debug export.
    last_check_report: Option<String>,
    /// The platform can keep the screen on (see [`Self::screen_on_wanted`]).
    screen_keeper: bool,
    /// The quick button editor's selected place in the speed and in the incline list.
    quick_selected: (usize, usize),
    /// The platform can speak (it has a speech engine for voice cues).
    voice_available: bool,
    /// Without speech: what the user can install to get it (shown in Settings).
    voice_hint: Option<String>,
    /// The platform offers the voice choice (the built-in voice can speak there).
    voices_offered: bool,
    /// The voice that ships with the app here ([`voices::VoiceChoice::BUNDLED`]); `None` on
    /// Android, where every voice is downloaded.
    bundled_voice: Option<voices::VoiceChoice>,
    /// The downloadable voices, by place in [`voices::VoiceChoice::ALL`].
    voice_stores: [voices::VoiceStore; voices::VoiceChoice::COUNT],
    /// The voice that speaks now (see [`voices::speaking`]).
    speaking: voices::VoiceChoice,
    /// "Send speed to a watch": the platform's foot pod. Data out only: see [`foot_pod`].
    foot_pod: foot_pod::FootPod,
    /// The update checker (Settings, "About"); `None`: this platform has none.
    updates: Option<fennecpace_update::Checker>,
    /// The sync with the user's own server.
    sync: sync::Sync,
    /// An app store updates this copy: About shows the version without the update controls.
    from_store: bool,
    /// Time since the model started, for the update checker's schedule.
    uptime: Duration,
    /// The safety notice: up from the start until the user agrees ([`safety_notice`]).
    safety: safety_notice::Notice,
}

impl App {
    /// A model with these settings. `env_features` is the value of
    /// [`fennecpace_core::features::ENV_VAR`], if set: it switches features on for this session
    /// only.
    #[must_use]
    pub fn new(settings: Settings, env_features: Option<&str>) -> Self {
        let settings = settings.sanitized();
        let mut env_flags = FeatureFlags::default();
        if let Some(value) = env_features {
            let _unknown = env_flags.apply_env_override(value);
        }
        let belt = BeltController::new(settings.control_config(), settings.caps());
        let safety = safety_notice::Notice::at_start(settings.safety_notice);
        let mut app = Self {
            safety,
            settings,
            env_flags,
            belt,
            device: None,
            link: Link::Idle,
            failed: None,
            backoff: ReconnectBackoff::default(),
            connect_tries: 0,
            mute_pending: None,
            scanning: false,
            scan_message: String::new(),
            found: Vec::new(),
            capabilities: None,
            start_stop: view::Support::Unknown,
            offer: None,
            targets: TargetView::default(),
            last_data: None,
            data_parts: None,
            startup: Vec::new(),
            since_data: None,
            run: None,
            notice: None,
            toasts: Toasts::default(),
            catalogue: Catalogue::new(),
            history: History::default(),
            sim: None,
            sensor: HrSensor::default(),
            saved: SavedDevices::default(),
            sim_facts: None,
            sim_incline_offset: 0,
            treadmill_note: None,
            sensor_note: None,
            sim_sensor_faults: (true, true),
            nav: NavRequest::default(),
            start_wanted: false,
            editor_closed: 0,
            pace_error: String::new(),
            now: UnixMillis(0),
            utc_offset: None,
            finished: None,
            finish_export: false,
            closing: Closing::No,
            leaving: None,
            check: Check::default(),
            data: data::DataTransfer::new(Some(crate::backup::pick::DIALOG_HINT.to_owned())),
            transfer: transfer::PhoneTransfer::default(),
            share: workout_share::WorkoutShare::default(),
            maps: map::Maps::default(),
            out: Vec::new(),
            journal: Journal::default(),
            debug_export: DebugExport::default(),
            last_check_report: None,
            screen_keeper: true,
            quick_selected: (0, 0),
            voice_available: false,
            voice_hint: None,
            voices_offered: false,
            bundled_voice: voices::VoiceChoice::BUNDLED,
            voice_stores: [voices::VoiceStore::Missing; voices::VoiceChoice::COUNT],
            speaking: voices::VoiceChoice::System,
            foot_pod: foot_pod::FootPod::default(),
            updates: None,
            sync: sync::Sync::default(),
            from_store: false,
            uptime: Duration::ZERO,
        };
        app.sync_zones();
        app
    }

    /// The same model on a platform that can (`true`, the default) or cannot keep the screen
    /// on. Without it the setting says so; the wanted state is reported all the same.
    #[must_use]
    pub const fn with_screen_keeper(mut self, available: bool) -> Self {
        self.screen_keeper = available;
        self
    }

    /// Whether the display should stay on now: a run is open (waiting for the belt, running,
    /// paused, stopping, or with the link lost) or its summary is on screen, and the setting
    /// "Keep the screen on" is on. Off before a run and from Finish or Discard on
    /// the summary on. The platform does the keeping; a failure there never touches the run.
    #[must_use]
    pub fn screen_on_wanted(&self) -> bool {
        (self.run.is_some() || self.finished.is_some()) && self.settings.keep_screen_on
    }

    /// The same model on a platform that imports a data file from where `import` says (the
    /// default: the desktop's file dialog) or, with `None`, cannot import one.
    #[must_use]
    pub fn with_data_import(mut self, import: Option<String>) -> Self {
        self.data = data::DataTransfer::new(import);
        self
    }

    /// The same model with the user's saved workouts (from `workouts.json`); the first is
    /// selected.
    #[must_use]
    pub fn with_workouts(mut self, saved: Vec<Workout>) -> Self {
        self.catalogue = std::mem::take(&mut self.catalogue).with_saved(saved);
        self.sync_zones();
        self
    }

    /// The same model with the devices the user connected before (from `devices.json`).
    /// Nothing is connected by this: a saved device connects when the user taps it.
    #[must_use]
    pub fn with_saved_devices(mut self, saved: SavedDevices) -> Self {
        self.saved = saved;
        self
    }

    /// The saved devices, most recently used first.
    #[must_use]
    pub fn saved_devices(&self) -> &[SavedDevice] {
        self.saved.list()
    }

    /// The workout list.
    #[must_use]
    pub const fn catalogue(&self) -> &Catalogue {
        &self.catalogue
    }

    /// The settings in force.
    #[must_use]
    pub const fn settings(&self) -> &Settings {
        &self.settings
    }

    /// The belt controller, for inspection.
    #[must_use]
    pub const fn belt(&self) -> &BeltController {
        &self.belt
    }

    /// The runs in the history.
    #[must_use]
    pub const fn history(&self) -> &History {
        &self.history
    }

    /// Whether a feature is on, stored or by the environment.
    #[must_use]
    pub fn feature(&self, feature: Feature) -> bool {
        self.settings.flags().is_enabled(feature) || self.env_flags.is_switched_on(feature)
    }

    /// Takes one input and returns what the driver must do, in order.
    pub fn handle(&mut self, input: Input) -> Vec<Command> {
        self.journal.begin(&self.recording(), &input);
        if self.safety.due && !self.safety.logged && self.journal.is_on() {
            self.safety.logged = true;
            self.journal.safety_notice(&false, &safety_notice::VERSION);
        }
        match input {
            Input::Ui(intent) => {
                self.intent(intent);
                self.sync_zones();
            }
            Input::Tick { elapsed, now } => self.tick(elapsed, now),
            Input::LinkUp => self.link_up(),
            Input::ConnectFailed(reason) => self.connect_failed(&reason),
            Input::LinkDown => self.link_down(),
            Input::Gatt(result) => self.gatt(&result),
            Input::Notification {
                characteristic,
                value,
            } => {
                self.check.packet(characteristic, &value);
                if let Some(characteristic) = Characteristic::from_uuid(characteristic) {
                    self.feed(BeltInput::Session(Event::Notification {
                        characteristic,
                        value: &value,
                    }));
                }
            }
            Input::ScanResult(found) => {
                self.scanning = false;
                self.scan_message.clear();
                self.found = found;
            }
            Input::DeviceSeen(found) => {
                // Live data for the card, as if a scan had found it; nothing connects for it.
                match self.found.iter_mut().find(|f| f.id == found.id) {
                    Some(known) => *known = found,
                    None => self.found.push(found),
                }
            }
            Input::ScanFailed(failure) => {
                self.scanning = false;
                self.found.clear();
                self.scan_message = match failure {
                    ScanFailure::NoAdapter => {
                        "Bluetooth is off or this computer has no Bluetooth adapter.".to_owned()
                    }
                    ScanFailure::Unavailable(reason) => {
                        format!("Bluetooth is not available: {reason}")
                    }
                };
            }
            Input::Sim(snapshot) => self.sim = Some(snapshot),
            Input::SensorUp => {
                self.sensor.up(&mut self.out);
                self.remember_sensor();
            }
            Input::SensorConnectFailed(reason) => {
                let wanted = self.sensor.wanted().map(|id| id.key().to_owned());
                if self.sensor.connect_failed() {
                    self.sensor_not_connected(wanted, &reason);
                }
            }
            Input::SensorDown => {
                let wanted = self.sensor.wanted().map(|id| id.key().to_owned());
                if self.sensor.down() {
                    self.sensor_not_connected(wanted, CLOSED_WHILE_CONNECTING);
                }
            }
            Input::SensorMeasurement(value) => self.sensor.measurement(&value),
            Input::SensorLocation(value) => {
                self.sensor.location(&value);
                if let (Some(SensorId::Ble(id)), [raw]) = (self.sensor.wanted(), value.as_slice())
                    && self.saved.learn_location(id, *raw)
                {
                    self.save_devices();
                }
            }
            Input::CheckStage(stage) => self.check.stage(stage),
            Input::CheckDone(done) => {
                self.check.done(*done);
                // One test: after the reading it goes on by itself, up to the question before
                // the belt moves.
                if !self.safety.due {
                    self.check_intent(UiIntent::StartControlTest);
                }
            }
            Input::CheckFailed(reason) => self.check.failed(reason),
            Input::Exported(result) => self.check.exported(result),
            Input::RunStoreFailed { title, why } => {
                self.toasts
                    .push(ToastKey::RunFile, title, &why, ToastTone::Warning);
            }
            Input::NotStored { title, why } => {
                self.toasts
                    .push(ToastKey::SettingsNotSaved, title, &why, ToastTone::Warning)
            }
            Input::RunsRecovered(count) => {
                let what = if count == 1 {
                    "A run that was cut off is in the history, up to its last half minute."
                } else {
                    "Runs that were cut off are in the history, up to their last half minute."
                };
                self.toasts
                    .push(ToastKey::RunFile, "Run recovered", what, ToastTone::Info);
            }
            Input::HeldRunsSaved(count) => {
                let what = if count == 1 {
                    "The run that could not be saved before is saved now."
                } else {
                    "The runs that could not be saved before are saved now."
                };
                self.toasts
                    .push(ToastKey::RunFile, "Run saved", what, ToastTone::Info);
            }
            Input::RunsLoaded(list) => {
                self.history.loaded(list);
                self.want_series();
                self.sync_runs_ready();
            }
            Input::RunSeries(id, samples) => self.history.series_loaded(id, samples),
            Input::UtcOffset(offset) => self.utc_offset = offset,
            Input::DebugExported(result) => self.debug_export.finished(result),
            Input::WorkoutsSaved(result) => {
                // The editor says itself why its workout was not saved.
                if let Err(why) = &result
                    && !self.catalogue.answers_draft()
                {
                    self.toasts.push(
                        ToastKey::SettingsNotSaved,
                        "Workouts not saved",
                        why,
                        ToastTone::Warning,
                    );
                }
                self.sync_workouts_saved(result.is_ok());
                if let Some(leave) = self.catalogue.write_done(result) {
                    self.do_leave(leave);
                }
            }
            Input::RunFile(read) => self.run_file_read(read),
            Input::RunExported(result) => {
                if self.finish_export {
                    // Asked for by Finish: there is no export sheet to show the result in.
                    self.finish_export = false;
                    let (title, tone) = match &result {
                        Ok(_) => ("FIT file exported", ToastTone::Info),
                        Err(_) => ("FIT file not exported", ToastTone::Warning),
                    };
                    let (Ok(text) | Err(text)) = &result;
                    self.toasts.push(ToastKey::RunExport, title, text, tone);
                    self.history.exported(result);
                    self.history.dismiss_export();
                } else {
                    self.history.exported(result);
                }
            }
            Input::DataExported(result) => self.data.exported(result),
            Input::WorkoutFile(answer) => self.share_answer(answer),
            Input::ExportCancelled(kind) => match kind {
                crate::export::FileKind::CheckReport => self.check.export_cancelled(),
                crate::export::FileKind::DebugInfo => self.debug_export.cancelled(),
                crate::export::FileKind::Run => {
                    self.finish_export = false;
                    self.history.export_cancelled();
                }
                crate::export::FileKind::Data => self.data.export_cancelled(),
                crate::export::FileKind::Workouts => {
                    self.share_answer(workout_share::FileAnswer::Cancelled);
                }
            },
            Input::ImportReady(preview) => self.import_ready(preview),
            Input::CodesRead(read) => self.codes_read(read),
            Input::ImportCancelled => self.data.nothing_picked(),
            Input::ImportChoices(choices) => {
                self.data.choices(choices);
                if self.import_refused() && self.data.cancel_choice() {
                    // Connected while the files were listed.
                    self.data.refuse(data::REFUSED);
                }
            }
            Input::Imported(result) => self.imported(result),
            Input::AgreementSaved(result) => self.agreement_saved(result),
            Input::FootPod(state) => self.foot_pod_report(state),
            Input::FootPodNote(text) => self.foot_pod_note(&text),
            Input::FootPodHint(hint) => self.foot_pod_hint(hint),
            Input::Update(report) => self.update_report(report),
            Input::Voice(report) => self.voice_report(report),
            Input::Tile(report) => self.tile_loaded(report),
            Input::Sync(report) => self.sync_report(report),
        }
        self.settle();
        self.want_tiles();
        self.sync_watch();
        std::mem::take(&mut self.out)
    }

    // --- belt controller ------------------------------------------------------------------

    /// Hands the stored caps to the belt controller and stores them. The caps are the user's
    /// own choice: a machine with a smaller range never lowers or rewrites them (nothing does
    /// so on connect). What is written is bounded by the belt controller, which combines the
    /// caps with the range of the machine on the link (`fennecpace_core::safety::caps`).
    fn apply_caps(&mut self) {
        let caps = self.settings.caps();
        self.intent_to_belt(Intent::SetCaps(caps));
        self.update_ramp_lead();
        self.save();
        self.sync_limit_changed();
    }

    /// Passes on settings that changed in more than one value or by a switch: to the belt
    /// controller (rebuilt only while nothing is linked and no run is open), the ramp lead and
    /// the voice, and stores them. `voice_was_on`: before the change.
    fn settings_replaced(&mut self, voice_was_on: bool) {
        self.rebuild_belt_if_idle();
        self.belt
            .set_gentle_stop(self.settings.gentle_stop_config());
        self.update_ramp_lead();
        self.save();
        self.follow_voice_switch(voice_was_on);
    }

    /// Changes the settings and stores them, if anything is different then.
    fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings != before {
            self.save();
        }
    }

    fn save(&mut self) {
        self.out.push(Command::SaveSettings(self.settings.clone()));
    }

    /// Whether a run is open.
    #[must_use]
    pub const fn run_is_open(&self) -> bool {
        self.run.is_some()
    }

    fn save_workouts(&mut self) {
        self.catalogue.note_write();
        self.out
            .push(Command::SaveWorkouts(self.catalogue.saved().to_vec()));
    }

    // --- time -----------------------------------------------------------------------------

    /// Something could not be read at the start: said once the safety notice, which covers the
    /// app, is agreed to.
    #[must_use]
    pub fn with_startup_problem(mut self, title: &'static str, why: &str) -> Self {
        self.startup.push((title, why.to_owned()));
        self
    }

    fn tell_startup_problems(&mut self) {
        if !self.safety.due {
            for (title, why) in std::mem::take(&mut self.startup) {
                self.toasts
                    .push(ToastKey::Startup(title), title, &why, ToastTone::Warning);
            }
        }
    }

    fn tick(&mut self, elapsed: Duration, now: UnixMillis) {
        self.now = now;
        self.tell_startup_problems();
        self.toasts.tick(elapsed);
        self.catalogue.undo_tick(elapsed);
        if self.history.undo_tick(elapsed) {
            self.out.push(Command::ForgetDeletedRun);
        }
        self.transfer_tick(elapsed);
        self.history.replay_tick(elapsed);
        self.feed(BeltInput::Session(Event::Elapsed(elapsed)));
        self.since_data = self.since_data.map(|age| age.saturating_add(elapsed));
        self.reconnect_due(elapsed);
        self.sensor.tick(elapsed, &mut self.out);
        self.check.tick(elapsed);
        self.update_tick(elapsed);
        if let Closing::Stopping { waited, limit } = self.closing {
            self.closing = Closing::Stopping {
                waited: waited.saturating_add(elapsed),
                limit,
            };
        }
        if let Some(run) = &mut self.run
            && let Some(console) = &mut run.console
        {
            console.age = console.age.saturating_add(elapsed);
            if console.age >= toasts::BASE_LIFETIME {
                run.console = None;
            }
        }
        let running = self.belt.machine().belt_running();
        if let Some(run) = &mut self.run {
            run.start_asked = run
                .start_asked
                .map(|age| age.saturating_add(elapsed))
                .filter(|&age| !running && age < START_WAIT);
        }
        if let Some(leaving) = &mut self.leaving {
            leaving.waited = leaving.waited.saturating_add(elapsed);
        }
        self.sync_timers();
        let link_ok = self.link_ok();
        let reading = self.reading();
        let (speed, incline) = self.measured();
        let heart_rate = self.heart_rate();
        let (kcal, climb) = self.machine_totals();
        let mut events = Vec::new();
        let mut laps = Vec::new();
        if let Some(run) = &mut self.run {
            if !link_ok {
                run.link_lost = run.link_lost.saturating_add(elapsed);
            }
            run.cue_elapsed = run.cue_elapsed.saturating_add(elapsed);
            if run.recorder.is_paused() && !elapsed.is_zero() {
                let at = run.recorder.summary().active_time;
                match run.pauses.last_mut() {
                    Some(pause) if pause.at == at => {
                        pause.length = pause.length.saturating_add(elapsed);
                    }
                    _ => run.pauses.push(history::Pause {
                        at,
                        length: elapsed,
                    }),
                }
            }
            if let Some(lap) = run.recorder.tick(elapsed, &reading) {
                laps.push(lap);
            }
            run.kcal.report(kcal);
            run.climb.report(climb);
            if run.timers_running {
                let active = run.recorder.summary().active_time;
                run.chart.sample(active, speed, incline, heart_rate);
            }
            if let Some(w) = &mut run.workout {
                events = w.engine.tick(TickInput {
                    elapsed,
                    total_distance: reading.total_distance,
                    speed: Some(reading.speed),
                });
            }
        }
        for lap in laps {
            self.flash(lap);
        }
        self.engine_events(events);
        self.foot_pod_tick(elapsed);
        self.keep_run();
        self.sync_tick(elapsed);
    }

    /// Runs after every input: timers, workout targets, end of a stopping run.
    fn settle(&mut self) {
        if self.linked() {
            let beyond_control = !self.belt.can_stop_or_slow();
            if let Some(run) = &mut self.run {
                run.beyond_control = beyond_control;
            }
        }
        if self.belt_reported_stopped()
            && let Some(finished) = &mut self.finished
        {
            finished.belt_may_move = false;
        }
        self.sync_timers();
        self.push_targets();
        // A stop that still waits for the machine's first report after a reconnect is not
        // over, and one that expired did not stop anything: "no speed reported yet" is not
        // "the belt stands".
        let finished = self.run.as_ref().is_some_and(|run| {
            run.stopping
                && self.linked()
                && !(self.belt.machine().belt_moving() && self.check.waits_for_standstill())
                && (run.stop_confirmed
                    || (self.belt.stop_state() == StopState::Idle
                        && !self.belt.stop_expired()
                        && !self.belt.machine().belt_moving()))
        });
        // A Stop that was held but could not be sent within its minute: nothing is written for
        // it any more, and the run ends as a stopped run. While a close is being asked the run
        // stays, so that the sheet can ask again.
        let expired = self.closing == Closing::No
            && self.belt.stop_expired()
            && self.run.as_ref().is_some_and(|run| run.stopping);
        // The app has no way left to stop or slow this machine: only the user can. The run does
        // not wait for that. A close and a control test end their run themselves.
        let beyond_control = self.closing == Closing::No
            && !self.check.is_testing()
            && self.linked()
            && self.belt.stop_state() == StopState::Idle
            && !self.belt.can_stop_or_slow()
            && self.run.as_ref().is_some_and(|run| run.stopping);
        if finished || expired || beyond_control {
            self.finish_run(true);
        }
        self.settle_close();
        self.poll_check();
        self.update_cues();
        self.learn_machine();
        self.foot_pod_settle();
        if self.journal.is_on() {
            // The facts borrow the model, so the journal steps out for the call.
            let mut journal = std::mem::take(&mut self.journal);
            journal.observe(&self.journal_facts());
            self.journal = journal;
        }
    }

    fn navigate(&mut self, page: Page) {
        self.nav = NavRequest {
            serial: self.nav.serial.wrapping_add(1).max(1),
            page,
        };
    }

    /// Asks the store for the selected run's series if it is not in memory yet.
    fn want_series(&mut self) {
        if let Some(id) = self.history.want_series() {
            self.out.push(Command::LoadRunSeries(id));
        }
    }

    // --- intents --------------------------------------------------------------------------

    #[expect(
        clippy::too_many_lines,
        reason = "one arm per UI callback; each arm is a call or a guard"
    )]
    fn intent(&mut self, intent: UiIntent) {
        // The safety notice covers the whole app: only what it allows gets through, so nothing
        // can connect, start or change while it is up (Stop always does).
        if self.safety.due && !safety_notice::allowed(&intent) {
            return;
        }
        match intent {
            UiIntent::AgreeSafetyNotice => self.agree_safety_notice(),
            UiIntent::StartScan => {
                if !self.scanning {
                    self.scanning = true;
                    self.scan_message.clear();
                    self.journal.scan_started();
                    self.out.push(Command::StartScan);
                }
            }
            UiIntent::StopScan => {
                if self.scanning {
                    self.scanning = false;
                    self.out.push(Command::StopScan);
                }
            }
            // The check screen covers the pages: nothing connects under it.
            UiIntent::Connect(_) | UiIntent::ConnectSimulator if self.check.is_open() => {}
            UiIntent::Connect(id) => match self
                .found
                .iter()
                .find(|f| f.id == id)
                .map(|f| f.kind)
                .or_else(|| self.saved.get(&id).map(|d| d.kind))
            {
                Some(FoundKind::Treadmill) => self.connect(DeviceId::Ble(id)),
                Some(FoundKind::HeartRateSensor) => self.connect_sensor(SensorId::Ble(id)),
                None if id == sensor::SIM_SENSOR_KEY => self.connect_sensor(SensorId::Simulator),
                None => {}
            },
            UiIntent::ForgetDevice(id) => self.forget(&id),
            UiIntent::ConnectSimulator => {
                if self.feature(Feature::SimulatedTreadmill) {
                    self.connect(DeviceId::Simulator);
                }
            }
            // The card's action slot says "Cancel" while it connects.
            UiIntent::Disconnect(key)
                if self.treadmill_cancellable(&key) || self.sensor_cancellable(&key) =>
            {
                self.cancel_connect(&key);
            }
            UiIntent::Disconnect(key) => {
                if self.sensor.disconnect(&key, &mut self.out) {
                    // The user let it go: it is no longer the stored sensor. Its saved
                    // entry stays, with its one-tap connect.
                    self.release_sensor();
                } else {
                    self.disconnect(&key);
                }
            }
            UiIntent::RequestControl => {
                if self.session_ready() {
                    self.intent_to_belt(Intent::RequestControl);
                }
            }
            UiIntent::StartFreeRun => {
                // A new run starts only after the summary of the last one was left.
                if !self.check.is_open() && self.finished.is_none() {
                    self.start_free_run();
                }
            }
            UiIntent::RequestSpeed(value) => {
                if self.can_request() {
                    self.intent_to_belt(Intent::SetSpeed(speed_of(self.machine_speed(value))));
                }
            }
            UiIntent::RequestSpeedDelta(delta) => {
                if self.can_request() {
                    let base = self.speed_step_base().map_or(0, Speed::centi_kmh);
                    let next = if self.counts_in_miles() {
                        miles::stepped(base, delta)
                    } else if self.settings.units == Units::Imperial {
                        let step = self.speed_range().map_or(0, |range| range.increment());
                        miles::stepped_on_display(base, delta, step)
                    } else {
                        let step = self.speed_range().map(|range| range.increment());
                        stepped(base.into(), delta, SPEED_PRESS, step)
                    };
                    self.intent_to_belt(Intent::SetSpeed(speed_of(next)));
                }
            }
            UiIntent::RequestIncline(value) => {
                if self.can_request() {
                    self.hold_incline();
                    self.intent_to_belt(Intent::SetIncline(incline_of(i64::from(value))));
                }
            }
            UiIntent::RequestInclineDelta(delta) => {
                if self.can_request() {
                    let base = self.incline_step_base().map_or(0, Incline::deci_percent);
                    let step = Some(self.incline_press());
                    let next = stepped(base.into(), delta, INCLINE_PRESS, step);
                    self.hold_incline();
                    self.intent_to_belt(Intent::SetIncline(incline_of(next)));
                }
            }
            UiIntent::Lap => {
                if let Some(run) = &mut self.run
                    && run.timers_running
                    && let Some(lap) = run.recorder.lap(LapTrigger::Manual)
                {
                    self.flash(lap);
                }
            }
            UiIntent::StartBelt => {
                if self.can_start_belt()
                    && let Some(run) = &mut self.run
                    && run.start_asked.is_none()
                {
                    run.start_asked = Some(Duration::ZERO);
                    self.notice = None;
                    self.intent_to_belt(Intent::Start);
                }
            }
            UiIntent::Pause => {
                if !self.check.is_testing()
                    && self
                        .run
                        .as_ref()
                        .is_some_and(|r| !r.stopping && !r.held_by_user)
                {
                    self.intent_to_belt(Intent::Pause);
                }
            }
            UiIntent::Resume => {
                if self
                    .run
                    .as_ref()
                    .is_some_and(|r| !r.stopping && r.held_by_user)
                {
                    self.intent_to_belt(Intent::Start);
                }
            }
            UiIntent::Stop => self.stop(),
            UiIntent::SkipStep => {
                let events = self
                    .active_workout()
                    .and_then(|w| w.engine.skip().ok())
                    .unwrap_or_default();
                self.engine_events(events);
            }
            UiIntent::ExtendStep(seconds) => {
                if seconds > 0
                    && let Some(w) = self.active_workout()
                {
                    // Refused only for a step that is not timed or a counter overflow: then
                    // nothing changes, and the run screen shows the step as it is.
                    let _ = w.engine.extend_step();
                }
            }
            UiIntent::AddRep => {
                if let Some(w) = self.active_workout() {
                    // Refused outside a repeat or on overflow: nothing changes then.
                    let _ = w.engine.add_rep();
                }
            }
            UiIntent::SetTodayOffset(offset) => {
                if let Some(w) = self.workout_mut() {
                    let offset = i16::try_from(
                        offset.clamp(-i32::from(MAX_TODAY_OFFSET), i32::from(MAX_TODAY_OFFSET)),
                    )
                    .unwrap_or(0);
                    w.engine
                        .set_today_offset(TodayOffset::from_secs_per_km(offset));
                }
            }
            UiIntent::ConfirmStart => self.confirm_start(),
            UiIntent::CancelStart => self.cancel_start(),
            UiIntent::KeepConsoleValue | UiIntent::DismissConsoleOverride => {
                if let Some(run) = &mut self.run {
                    run.console = None;
                }
            }
            UiIntent::BackToPlan => {
                if let Some(run) = &mut self.run
                    && run.console.take().is_some()
                    && let Some(w) = &mut run.workout
                    && w.engine.back_to_plan().is_ok()
                {
                    w.sent_speed = None;
                    w.sent_incline = None;
                }
            }
            UiIntent::FollowHills => self.follow_hills(),
            UiIntent::Map(intent) => self.map_intent(intent),
            UiIntent::RetryLink => self.retry_now(),
            UiIntent::EndRunAndSave => {
                // Offered on the link-lost banner: the belt cannot be reached from here.
                if self.run.is_some() && !self.link_ok() {
                    self.finish_run(true);
                }
            }
            UiIntent::SendAndResume => self.answer_reconnect(true),
            UiIntent::KeepBeltAsIs => self.answer_reconnect(false),
            UiIntent::DismissCommandFailure => self.notice = None,
            UiIntent::DismissToast(id) => self.toasts.dismiss(id),
            UiIntent::HoldToast(id, held) => self.toasts.hold(id, held),
            UiIntent::CancelWantedStart => self.start_wanted = false,
            UiIntent::StartSelected => {
                if !self.check.is_open() && self.finished.is_none() {
                    self.leave_workout(Leave::Start);
                }
            }
            UiIntent::SelectRun(index) => {
                self.history.select(index);
                self.want_series();
            }
            UiIntent::DeleteRun(index) => {
                if let Some(id) = self.history.delete(index) {
                    self.out.push(Command::DeleteRun(id));
                    self.note_deleted([run_key(id)]);
                    self.want_series();
                }
            }
            UiIntent::UndoDeleteRun => {
                if let Some(id) = self.history.undo_delete() {
                    self.out.push(Command::RestoreRun(id));
                    self.want_series();
                }
            }
            UiIntent::DismissRunUndo => {
                if self.history.dismiss_undo() {
                    self.out.push(Command::ForgetDeletedRun);
                }
            }
            UiIntent::DeleteAllRuns => {
                let all: Vec<_> = self.history.runs().iter().map(|r| run_key(r.id)).collect();
                if self.history.delete_all() {
                    self.out.push(Command::DeleteAllRuns);
                    self.note_deleted(all);
                }
            }
            UiIntent::SetUnits(units) => {
                self.change_settings(|s| s.units = units);
            }
            UiIntent::ChangeCustomLap(delta) => self.change_custom_lap(delta),
            UiIntent::SetAutoLap(choice) => {
                self.change_settings(|s| s.auto_lap = choice);
            }
            UiIntent::SetProfileCollapsed(on) => {
                self.change_settings(|s| s.workout_profile_collapsed = on);
            }
            // Zones need heart-rate sensors: switching them on is refused while sensors are
            // off (Settings shows the switch disabled). Switching sensors off keeps the
            // zones' choice; they are out of use until sensors are back on.
            UiIntent::SetOption(SettingKey::HeartRateZones, true)
                if !self.settings.heart_rate_sensors => {}
            // Switching off a cue that warns of a lost link asks first (see `SafetyMute`).
            UiIntent::SetOption(SettingKey::VoiceCues, false)
                if self.voice_on() && self.settings.voice_messages.connection_lost =>
            {
                self.mute_pending = Some(voice::SafetyMute::VoiceCues);
            }
            UiIntent::SetVoiceMessage(index, false)
                if voice::VoiceCategory::from_index(index)
                    == Some(voice::VoiceCategory::ConnectionLost)
                    && self.settings.voice_messages.connection_lost =>
            {
                self.mute_pending = Some(voice::SafetyMute::ConnectionLost);
            }
            UiIntent::ConfirmMute => match self.mute_pending.take() {
                Some(voice::SafetyMute::VoiceCues) => {
                    let voice_was_on = self.voice_on();
                    self.settings.set_option(SettingKey::VoiceCues, false);
                    self.settings_replaced(voice_was_on);
                }
                Some(voice::SafetyMute::ConnectionLost) => {
                    self.change_settings(|s| {
                        s.voice_messages
                            .set(voice::VoiceCategory::ConnectionLost, false);
                    });
                }
                None => {}
            },
            UiIntent::KeepCue => self.mute_pending = None,
            UiIntent::SetOption(key, on) => {
                let voice_was_on = self.voice_on();
                self.settings.set_option(key, on);
                self.settings_replaced(voice_was_on);
            }
            UiIntent::SetVoiceMessage(index, on) => {
                if let Some(category) = voice::VoiceCategory::from_index(index) {
                    self.change_settings(|s| s.voice_messages.set(category, on));
                }
            }
            UiIntent::ChangeCapSpeed(delta) => self.change_cap_speed(delta),
            UiIntent::ChangeCapIncline(delta) => self.change_cap_incline(delta),
            UiIntent::ChangeInclineOffset(delta) => self.change_incline_offset(delta),
            UiIntent::SetInclineStepPreset(index) => {
                let step = usize::try_from(index)
                    .ok()
                    .and_then(|i| INCLINE_STEP_PRESETS.get(i).copied());
                if let Some(step) = step {
                    self.change_settings(|s| s.incline_step = step);
                }
            }
            UiIntent::ChangeInclineStep(delta) => self.change_incline_step(delta),
            UiIntent::SetRampPreset(index) => {
                if let Some(preset) = RampPreset::from_index(index) {
                    self.set_ramp_rate(preset.rate());
                }
            }
            UiIntent::ChangeHrMax(delta) => self.change_hr_zones(|z| z.change_max(delta)),
            UiIntent::ChangeHrZoneUpper(number, delta) => {
                self.change_hr_zones(|z| z.change_upper(number, delta));
            }
            UiIntent::ResetHrZones => self.change_hr_zones(zones::HrZones::reset),
            UiIntent::ZwoPace(edit) => self.edit_zwo_pace(&edit),
            UiIntent::PaceZone(action, index, steps, text) => {
                self.pace_intent(action, index, steps, &text);
            }
            UiIntent::TypeValue(target, text) => self.type_value(target, &text),
            UiIntent::SetDensity(density) => {
                self.change_settings(|s| s.density = density);
            }
            UiIntent::SetVolume(volume) => {
                self.change_settings(|s| s.volume = volume);
                // Let the user hear the new level.
                self.out.push(Command::PlayCue(Cue::StepStart, volume));
            }
            UiIntent::TestSound => {
                self.out
                    .push(Command::PlayCue(Cue::StepStart, self.settings.volume));
            }
            UiIntent::SetVoice(index) => self.set_voice(index),
            UiIntent::VoiceAction => self.voice_action(),
            UiIntent::TestVoice => {
                if self.voice_available {
                    self.out.push(Command::Speak(
                        voices::TEST_SENTENCE.to_owned(),
                        self.settings.volume,
                    ));
                }
            }
            UiIntent::SetFeature(key, on) if key == Feature::RunLog.key() => {
                self.set_record_logs(on);
            }
            UiIntent::SetFeature(key, on) => {
                if self.settings.set_feature(&key, on) {
                    self.save();
                }
                // Switched off, the simulator's cards are gone, and with them every Disconnect.
                if key == Feature::SimulatedTreadmill.key()
                    && !self.feature(Feature::SimulatedTreadmill)
                {
                    for simulated in [types::SIMULATOR_KEY, sensor::SIM_SENSOR_KEY] {
                        self.intent(UiIntent::Disconnect(simulated.to_owned()));
                    }
                }
            }
            UiIntent::Sim(op) => self.sim_op(op),
            UiIntent::SelectWorkout(_)
            | UiIntent::NewWorkout
            | UiIntent::ShowTemplates(_)
            | UiIntent::DuplicateWorkout(_)
            | UiIntent::RenameWorkout(..)
            | UiIntent::DeleteWorkout(_)
            | UiIntent::UndoDelete
            | UiIntent::DismissUndo
            | UiIntent::AddStep
            | UiIntent::AddRepeat
            | UiIntent::AddStepToRepeat(_)
            | UiIntent::AddRepeatToRepeat(_)
            | UiIntent::SplitRounds(_)
            | UiIntent::SuggestInclines
            | UiIntent::RemoveRow { .. }
            | UiIntent::MoveRow { .. }
            | UiIntent::SetStepKind { .. }
            | UiIntent::SetStepEnd { .. }
            | UiIntent::SetTargetMode { .. }
            | UiIntent::SetField { .. }
            | UiIntent::SetSkipLastRecovery(..)
            | UiIntent::PasteEdited(_)
            | UiIntent::PasteApply(_)
            | UiIntent::SaveWorkout
            | UiIntent::DiscardWorkout
            | UiIntent::KeepEditing
            | UiIntent::LeaveEditor
            | UiIntent::LeaveToPage(_) => self.workout_intent(intent),
            UiIntent::CheckDevice(_)
            | UiIntent::CancelCheck
            | UiIntent::CloseCheck
            | UiIntent::ExportCheck
            | UiIntent::StartControlTest
            | UiIntent::AnswerControlTest(_)
            | UiIntent::AllowDespiteRefusal(_)
            | UiIntent::ConfirmControlTest
            | UiIntent::CancelControlTest
            | UiIntent::SetCheckProfile(_) => self.check_intent(intent),
            UiIntent::CloseRequested => self.close_requested(),
            UiIntent::ConfirmClose => self.confirm_close(),
            UiIntent::LeaveUnattended => self.leave_unattended(),
            UiIntent::CancelClose => self.cancel_close(),
            UiIntent::SetRecordLogs(on) => self.set_record_logs(on),
            UiIntent::ExportDebug => self.export_debug(),
            UiIntent::SetCheckUpdates(on) => self.set_check_updates(on),
            UiIntent::CheckForUpdates => self.check_for_updates(),
            UiIntent::UpdateNow => self.update_now(),
            UiIntent::OpenReleasePage => self.open_release_page(),
            UiIntent::OpenDiscord => self.out.push(Command::OpenDiscord),
            UiIntent::FinishRun => self.finish_summary(),
            UiIntent::DiscardRun => self.discard_summary(),
            UiIntent::ExportRun(format) => {
                // On the summary the export is of the run it shows.
                if self.finished.is_some() && !self.select_finished() {
                    return;
                }
                if let Some((info, samples)) = self.history.start_export() {
                    self.out.push(Command::ExportRun {
                        info: Box::new(info),
                        samples,
                        format,
                        ask: true,
                    });
                }
            }
            UiIntent::DismissRunExport => self.history.dismiss_export(),
            UiIntent::ImportRun => {
                // Nothing is read during a run: the History is not shown then either.
                if self.run.is_none() {
                    self.out.push(Command::FindRunFile);
                }
            }
            UiIntent::ReplayOpen => self.history.replay_open(),
            UiIntent::ReplayClose => self.history.replay_close(),
            UiIntent::ReplayPlay(on) => self.history.replay_play(on),
            UiIntent::ReplayRate(rate) => self.history.replay_rate(rate),
            UiIntent::ReplayRateStep(step) => self.history.replay_rate_step(step),
            UiIntent::ReplaySeek(second) => self.history.replay_seek(second),
            UiIntent::ExportData => {
                if self.data.idle() {
                    self.data.export_started();
                    self.out.push(Command::ExportData {
                        settings: Box::new(self.settings.clone()),
                        workouts: self.catalogue.saved().to_vec(),
                        devices: self.saved.list().to_vec(),
                    });
                }
            }
            UiIntent::ImportData => {
                if !self.data.import_available() || !self.data.idle() {
                    return;
                }
                if self.import_refused() {
                    self.data.refuse(data::REFUSED);
                } else {
                    self.data.finding();
                    self.out.push(Command::FindImport);
                }
            }
            UiIntent::ConfirmImport => {
                if self.import_refused() {
                    if self.data.cancel() {
                        self.out.push(Command::ForgetImport);
                    }
                    self.data.refuse(data::REFUSED);
                    self.transfer_import_answered(false);
                } else if self.data.confirm() {
                    self.out.push(Command::ApplyImport);
                    self.transfer_import_answered(true);
                }
            }
            UiIntent::CancelImport => {
                if self.data.cancel() {
                    self.out.push(Command::ForgetImport);
                    self.transfer_import_answered(false);
                }
            }
            UiIntent::ChooseImport(index) => {
                if self.import_refused() {
                    if self.data.cancel_choice() {
                        self.data.refuse(data::REFUSED);
                    }
                } else if let Some((path, name)) = self.data.choose(index) {
                    self.out.push(Command::OpenImport { path, name });
                }
            }
            UiIntent::CancelImportChoice => {
                self.data.cancel_choice();
            }
            UiIntent::SendToPhone
            | UiIntent::SendWorkouts
            | UiIntent::SendWhat(_)
            | UiIntent::SendPick(..)
            | UiIntent::SendPickAll(_)
            | UiIntent::MakeCodes
            | UiIntent::SendWithoutWorkouts
            | UiIntent::NextCode
            | UiIntent::PreviousCode
            | UiIntent::TurnCodes(_)
            | UiIntent::CloseSend
            | UiIntent::ReceiveData
            | UiIntent::OpenLink(_)
            | UiIntent::CloseReceive
            | UiIntent::ScanCodes
            | UiIntent::ScannedLink(_)
            | UiIntent::Scanner(_) => self.transfer_intent(intent),
            UiIntent::WorkoutShare(intent) => self.share_intent(intent),
            UiIntent::Sync(intent) => self.sync_intent(intent),
            UiIntent::ChangeRampRate(delta) => self.change_ramp_rate(delta),
            UiIntent::ChangeGentleStopSpeed(delta) => self.change_gentle_stop_speed(delta),
            UiIntent::SwitchFootPod(on) => self.switch_foot_pod(on),
            UiIntent::RetryFootPod => self.retry_foot_pod(),
            UiIntent::QuickSpeed(_)
            | UiIntent::QuickIncline(_)
            | UiIntent::QuickSelect(..)
            | UiIntent::QuickEdit(..) => self.quick_intent(intent),
        }
    }

    fn sim_op(&mut self, op: SimOp) {
        if let SimOp::SensorContact(_) | SimOp::SensorInRange(_) = op {
            // Restoring is always allowed, so a fault cannot outlive the connection it was
            // set for.
            let restores = matches!(op, SimOp::SensorContact(true) | SimOp::SensorInRange(true));
            if restores || self.sensor.wanted() == Some(&SensorId::Simulator) {
                match op {
                    SimOp::SensorContact(on) => self.sim_sensor_faults.0 = on,
                    SimOp::SensorInRange(on) => self.sim_sensor_faults.1 = on,
                    _ => {}
                }
                self.out.push(Command::Sim(op));
            }
            return;
        }
        if self.device != Some(DeviceId::Simulator) || self.link == Link::Idle {
            return;
        }
        self.out.push(Command::Sim(op));
        if op == SimOp::RestoreLink {
            self.retry_now();
        }
    }
}
